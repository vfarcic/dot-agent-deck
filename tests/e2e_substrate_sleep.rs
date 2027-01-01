#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M4: an agent on a host that can sleep, through a real daemon on
//! the direct transport with the stand-in suspend switched on
//! (`DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP=1`). The stand-in stops the agent's
//! process group and its host with `SIGSTOP` and records `suspended` in the
//! host directory's `e2e-sleep-state`; a wake continues them and records
//! `running`.
//!
//! Linux only: the stand-in host reads its process table from `/proc`,
//! which macOS does not have, so there the daemon's process check cannot
//! tell the agent is idle and it never sleeps. The agent host in a real
//! actor runs on Linux.

dot_agent_deck_test_harness::link!();

// Shared with `e2e_substrate_agent.rs`, which uses the helpers this file
// does not.
#[allow(dead_code)]
#[path = "support/substrate_agent.rs"]
mod substrate_agent;

#[path = "support/directory_repository.rs"]
mod directory;

#[path = "support/substrate_team.rs"]
mod team;

use std::path::Path;
use std::time::Duration;

use dot_agent_deck::agent_link::direct::{RESUME_FAIL_FILE, SLEEP_STATE_FILE};
use dot_agent_deck::agent_pty::{AgentRecord, LinkView};
use dot_agent_deck::daemon_client::{AttachConnection, DaemonClient};
use dot_agent_deck::inbox_hub::PostOrigin;
use spec::spec;
use substrate_agent::*;

/// The delay before an idle, unviewed agent sleeps, for these tests.
const SLEEP_AFTER_MS: u64 = 1500;

/// Longer than the delay plus a few monitor ticks: what "it did not sleep"
/// waits for.
const PAST_THE_DELAY: Duration = Duration::from_millis(SLEEP_AFTER_MS * 3);

/// The size these tests' agents start at and their viewers declare. An attach
/// at another size resizes the pane, and a resize drops the output kept for
/// the next attach (PRD #104 M3): a shell does not draw its `READY` again, so
/// a viewer that attached after it never saw it.
const PANE_SIZE: (u16, u16) = (24, 100);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A shell agent that reports itself idle at once and then does what it is
/// typed: `fetch` reads its mail, `background` starts a command in a session
/// of its own (as Claude Code runs a Bash-tool command) and records its pid,
/// and `orphan` does the same from a subshell that exits at once, so the
/// command is left with no parent in the agent.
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
        orphan)
            ( setsid sh -c 'printf "%s\n" "$$" > "$FIXTURE/bg.pid"; exec sleep 300' </dev/null >/dev/null 2>&1 & )
            while [ ! -s "$FIXTURE/bg.pid" ]; do sleep 0.02; done
            printf 'ORPHAN:started\n'
            "$DOT_AGENT_DECK_EXE" agent-event --type finished
            ;;
    esac
done
"#;

fn spawn_daemon() -> common::DaemonProc {
    spawn_daemon_with(&[])
}

fn spawn_daemon_with(more: &[(&str, &str)]) -> common::DaemonProc {
    common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[
            more,
            &[
                ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
                ("PATH", &directory::path(None)),
                ("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1"),
                (
                    "DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS",
                    &SLEEP_AFTER_MS.to_string(),
                ),
                ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
            ],
        ]
        .concat(),
    )
}

fn start(daemon: &common::DaemonProc, fixture: &Path, pane: &str) -> String {
    let script = fixture.join("stand-in.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let reply = directory::start(
        &daemon.attach_socket,
        serde_json::json!({"op":"start-agent",
            // In the command: the sandbox gets none of the deck's other
            // variables.
            "command":format!(
                "env FIXTURE={} sh {}",
                shlex::try_quote(&fixture.to_string_lossy()).unwrap(),
                shlex::try_quote(&script.to_string_lossy()).unwrap()
            ),
            "cwd":fixture,"agent_type":"pi","rows":PANE_SIZE.0,"cols":PANE_SIZE.1,
            "env":[["DOT_AGENT_DECK_PANE_ID",pane]]}),
    );
    assert_eq!(reply["ok"], true, "start the direct-host pane: {reply}");
    reply["id"].as_str().unwrap().into()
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
    // The deck has the agent's first line before the viewer attaches, so the
    // viewer reads it from the replay whichever of the two was first.
    {
        let mut first = rt.block_on(client.attach(&id)).expect("a first attach");
        read_until(&rt, &mut first, &mut String::new(), "READY");
    }
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, PANE_SIZE, false))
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
    own_session_command_keeps_the_agent_awake(
        "substrate-sleep-010",
        "background",
        "BACKGROUND:started",
    );
}

/// Scenario: Start a shell agent in Substrate that reports itself idle, then type `orphan` so a subshell starts `sleep 300` in a session of its own and exits at once, leaving the command with no parent in the agent, and the agent reports idle again with no client showing its pane. It stays awake well past the delay while that command runs; once the command is killed, it sleeps.
#[spec("substrate/sleep/030")]
#[test]
fn sleep_030_an_orphaned_command_in_its_own_session_keeps_the_agent_awake() {
    own_session_command_keeps_the_agent_awake("substrate-sleep-030", "orphan", "ORPHAN:started");
}

/// [`sleep_010_a_command_in_its_own_session_keeps_the_agent_awake`] and
/// [`sleep_030_an_orphaned_command_in_its_own_session_keeps_the_agent_awake`]:
/// type `command` into an idle agent, wait for `started`, and check the
/// command keeps the agent awake until it is killed.
fn own_session_command_keeps_the_agent_awake(pane: &str, command: &str, started: &str) {
    let fixture = common::harness_tempdir().unwrap();
    let _background = KillBackground(fixture.path().join("bg.pid"));
    let daemon = spawn_daemon();
    let id = start(&daemon, fixture.path(), pane);
    let host = host_dir(&daemon.home, pane);
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, PANE_SIZE, false))
        .expect("attach without showing the pane");
    let mut output = String::new();
    read_until(&rt, &mut hidden, &mut output, "READY");
    // The first idle is the baseline; typing wakes it if it already slept.
    rt.block_on(hidden.write_input(format!("{command}\n").as_bytes()))
        .unwrap();
    read_until(&rt, &mut hidden, &mut output, started);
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
        .block_on(client.attach_as_viewer_shown(&id, PANE_SIZE, false))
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

/// What `daemon status` prints for `pane` under its table, and the same hold
/// in `--json` as `hold/cause`.
fn held(daemon: &common::DaemonProc, pane: &str) -> (Vec<String>, String) {
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(["daemon", "status"])
            .args(args)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &daemon.attach_socket)
            .env("DOT_AGENT_DECK_SOCKET", &daemon.hook_socket)
            .output()
            .expect("run `daemon status`");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let json: serde_json::Value = serde_json::from_str(&run(&["--json"])).unwrap();
    let inbox = json["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["pane_id"] == pane)
        .map(|agent| agent["inbox"].clone())
        .unwrap_or_default();
    let codes = format!(
        "{}/{}",
        inbox["wake_hold"].as_str().unwrap_or("-"),
        inbox["hold_detail"]["cause"].as_str().unwrap_or("-")
    );
    let lines = run(&[])
        .lines()
        .filter(|line| line.contains("messages held"))
        .map(str::to_string)
        .collect();
    (lines, codes)
}

/// Scenario: Start a shell agent in Substrate that reports itself idle, on a daemon with no `DOT_AGENT_DECK_LOG`, and hold its link down while mail waits for it: `daemon status` says under its table, and in `--json`, that the deck is reconnecting to it, and nothing else about why it waits. With the link back and the mail fetched the line goes. Once the agent sleeps and the cluster refuses to wake it for more mail, the line says the deck could not wake it. The daemon's own log names both causes and holds neither message's text.
#[spec("substrate/sleep/033")]
#[test]
fn sleep_033_mail_for_an_agent_out_of_reach_says_why_it_waits() {
    let words: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/inbox-display.json")).unwrap();
    let fixture = common::harness_tempdir().unwrap();
    let daemon = spawn_daemon_with(&[("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "300")]);
    let pane = "substrate-sleep-033";
    let id = start(&daemon, fixture.path(), pane);
    let host = host_dir(&daemon.home, pane);
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    // Shown, so the agent does not sleep before its link is cut.
    let mut viewer = rt
        .block_on(client.attach_as_viewer_shown(&id, PANE_SIZE, true))
        .expect("attach, showing the pane");
    let token = viewer.viewer().expect("a viewer").to_string();
    let mut output = String::new();
    read_until(&rt, &mut viewer, &mut output, "READY");

    let says = |cause: &str| {
        let line = format!(
            "{pane}: messages held (not_woken/{cause}): {}",
            words["holdReasons"][cause].as_str().unwrap()
        );
        let codes = format!("not_woken/{cause}");
        assert!(
            common::wait_until(LIMIT, || held(&daemon, pane)
                == (vec![line.clone()], codes.clone())),
            "{line}\n{:?}",
            held(&daemon, pane)
        );
    };
    let post = |body: &str| {
        rt.block_on(client.post_message(pane, None, "work", body, None, PostOrigin::Seed))
            .expect("post mail");
    };

    let cut = host.join(dot_agent_deck::agent_host::E2E_DROP_LINK_FILE);
    std::fs::write(&cut, "held").unwrap();
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::Reconnecting)),
        "the link is down: {:?}",
        record(&rt, &client, &id).placement
    );
    post("sleep-033-first-body");
    says("sandbox_reconnecting");

    std::fs::remove_file(&cut).unwrap();
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::Connected)),
        "the link is back: {:?}",
        record(&rt, &client, &id).placement
    );
    rt.block_on(viewer.write_input(b"fetch\n")).unwrap();
    read_until(&rt, &mut viewer, &mut output, "sleep-033-first-body");
    let nothing = (Vec::new(), "-/-".to_string());
    assert!(
        common::wait_until(LIMIT, || held(&daemon, pane) == nothing),
        "taking the message clears the reason: {:?}",
        held(&daemon, pane)
    );

    std::fs::write(host.join(RESUME_FAIL_FILE), "the cluster has no room").unwrap();
    rt.block_on(client.set_viewer_shown(&id, &token, false))
        .unwrap();
    wait_sleep_state(&host, "suspended", LIMIT, "an idle, unviewed agent sleeps");
    post("sleep-033-second-body");
    says("sandbox_wake_failed");

    let log = daemon
        .home
        .parent()
        .unwrap()
        .join("state")
        .join(dot_agent_deck::daemon_log::FILE_NAME);
    let log = std::fs::read_to_string(log).unwrap();
    for cause in ["SandboxReconnecting", "SandboxWakeFailed"] {
        assert!(
            log.lines().any(|line| line.contains("doorbell hold")
                && line.contains(&format!("cause=Some({cause})"))),
            "{cause}:\n{log}"
        );
    }
    assert!(!log.contains("-body"), "{log}");
    std::fs::remove_file(host.join(RESUME_FAIL_FILE)).unwrap();
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// Scenario: Open a team on a cluster deck in the attached TUI and leave its idle worker undrawn until its card says asleep and its host is suspended. Showing it wakes it and keeps it awake; input sent while it sleeps arrives once, and a refused wake displays its reason in the card and pane. Remove the refusal and type through the TUI to retry, checking the worker received each line exactly once.
#[spec("substrate/sleep/009")]
#[test]
fn sleep_009_the_tui_shows_sleep_wake_failure_and_lossless_input() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", directory::path(None))
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1")
        .with_env(
            "DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS",
            SLEEP_AFTER_MS.to_string(),
        )
        .with_env("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let receipts = deck.workdir().join("sleep-009-inputs.txt");
    let idle = r#"printf '{"hook_event_name":"Stop","session_id":"sleep-009-%s","cwd":"%s","last_assistant_message":"idle"}' "$DOT_AGENT_DECK_AGENT_ID" "$PWD" | "$DOT_AGENT_DECK_EXE" hook --agent claude-code"#;
    let script = format!(
        "stty -echo; printf 'SLEEP-009-READY\\n'; {idle}; \
         while IFS= read -r line; do printf '%s\\n' \"$line\" >> {}; printf 'RECEIVED:%s\\n' \"$line\"; \
         {idle}; done",
        shlex::try_quote(&receipts.to_string_lossy()).unwrap()
    );
    let command = format!("exec sh -c {}", shlex::try_quote(&script).unwrap());
    team::configure(&deck, &command, false);
    let orchestrator = team::start(&deck, "orchestrator", &team::shell_command());
    team::wait_output(&deck, &orchestrator, "TEAM-READY:", LIMIT);
    let worker = team::start(&deck, "worker", &command);
    team::wait_output(&deck, &worker, "SLEEP-009-READY", LIMIT);
    let host = std::path::PathBuf::from(
        std::fs::read_to_string(deck.workdir().join("state/sd/worker.current"))
            .unwrap()
            .trim(),
    );
    let _host_log = HostLogOnPanic(host.clone());
    let (col, row) = deck.wait_for_in_grid("substrate-team");
    deck.click(col, row);
    team::badge(&deck, "orchestrator", "TEAM-READY:");
    let asleep = || {
        deck.wait_until_grid("the undrawn worker's card says asleep", |grid| {
            grid.contains("Substrate · asleep")
        });
        wait_sleep_state(&host, "suspended", LIMIT, "the worker's host is suspended");
    };
    asleep();

    team::badge(&deck, "worker", "SLEEP-009-READY");
    wait_sleep_state(&host, "running", LIMIT, "showing the pane wakes it");
    deck.wait_until_grid("the awake worker's badge clears", |grid| {
        !grid.contains("Substrate · asleep") && !grid.contains("Substrate · waking")
    });
    assert!(
        !common::wait_until(PAST_THE_DELAY, || sleep_state(&host) != "running"),
        "the drawn idle worker must stay awake:\n{}",
        deck.snapshot_grid()
    );

    team::badge(&deck, "orchestrator", "TEAM-READY:");
    asleep();
    // Keep this viewer hidden: opening the worker in the TUI would itself
    // wake it before the input could exercise the sleeping writer.
    let rt = runtime();
    let client = DaemonClient::new(deck.attach_socket_path().into())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&worker, (50, 220), false))
        .unwrap();
    rt.block_on(hidden.write_input(b"sleep-009-once\n"))
        .unwrap();
    wait_sleep_state(
        &host,
        "running",
        LIMIT,
        "input into a sleeping pane wakes it",
    );
    team::badge(&deck, "worker", "RECEIVED:sleep-009-once");

    team::badge(&deck, "orchestrator", "TEAM-READY:");
    asleep();
    let why = "the cluster has no room for the agent";
    std::fs::write(host.join(RESUME_FAIL_FILE), why).unwrap();
    let (col, row) = deck.wait_for_in_grid("· worker");
    deck.click(col, row);
    deck.wait_until_grid(
        "the card and pane show the failed wake and its reason",
        |grid| {
            grid.contains("Substrate · wake failed")
                && common::role_pane_column(grid, "worker")
                    .is_some_and(|pane| pane.contains("could not be woken") && pane.contains(why))
        },
    );
    assert_eq!(sleep_state(&host), "suspended");
    std::fs::remove_file(host.join(RESUME_FAIL_FILE)).unwrap();
    deck.send_keys(b"\x04");
    deck.wait_for_string("[Command Mode");
    deck.send_keys(b"sleep-009-retry\r");
    deck.wait_until_grid(
        "typing retries the wake and reaches the live terminal",
        |grid| {
            common::role_pane_column(grid, "worker")
                .is_some_and(|pane| pane.contains("RECEIVED:sleep-009-retry"))
                && common::role_pane_border_title(grid, "worker")
                    .is_some_and(|title| title.contains("Substrate") && !title.contains("failed"))
                && !grid.contains("Substrate · wake failed")
        },
    );
    wait_sleep_state(&host, "running", LIMIT, "typing successfully retries");
    // A FIFO barrier makes a duplicated earlier line observable before
    // checking the file, rather than counting a transient terminal snapshot.
    deck.send_keys(b"sleep-009-barrier\r");
    deck.wait_for_string("RECEIVED:sleep-009-barrier");
    assert_eq!(
        std::fs::read_to_string(&receipts).unwrap(),
        "sleep-009-once\nsleep-009-retry\nsleep-009-barrier\n",
        "sleep/wake must preserve each typed line exactly once"
    );
    rt.block_on(client.stop_agent(&worker)).unwrap();
}
