#![cfg(all(feature = "e2e", unix))]

//! Production startup-loop coverage with a protocol-faithful, synthetic daemon.
//! An accepted A attach is delayed while the subscriber reconnects to B, as can
//! happen when the two independent sockets finish in a different order.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use dot_agent_deck::agent_pty::AgentRecord;
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, CAP_AUTO_RESTORE, CAP_HELLO_FOLLOW_ON, CAP_INTERRUPTED_WORK,
    KIND_EVENT, KIND_REQ, PROTOCOL_VERSION, RunningAgentsSummary, read_frame, write_frame,
    write_resp,
};
use serde_json::json;
use spec::spec;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};

struct StartupScript {
    restart: bool,
    after_gate: bool,
    after_commit: bool,
    fail_relist: bool,
    /// The deck restarts again, B to C, while B's startup listing attaches:
    /// both startup listings are then from a process the stream moved past.
    double_restart: bool,
    /// The next `ListAgents` is refused, as a listing that fails or times
    /// out is: once, then the flag clears.
    fail_startup_list: AtomicBool,
    /// Journal/restore/275: A's subscription draws its marker card as a
    /// shell named `shell` in [`Self::repo`] (the saved shell's folder and
    /// name), then forwards [`Self::injected`] as they are queued.
    shell_marker: AtomicBool,
    repo: PathBuf,
    injected: Mutex<Vec<dot_agent_deck::event::BroadcastMsg>>,
    injected_notice: tokio::sync::Notify,
    relist_ready: AtomicBool,
    switched: AtomicBool,
    switched_notice: tokio::sync::Notify,
    switched_again: AtomicBool,
    switched_again_notice: tokio::sync::Notify,
    applied_log: PathBuf,
    records: Mutex<Vec<AgentRecord>>,
    successor: AgentRecord,
    /// C's agent: a shell matching the saved one.
    third: AgentRecord,
    trace: Mutex<Vec<String>>,
}

impl StartupScript {
    fn note(&self, message: impl Into<String>) {
        self.trace.lock().unwrap().push(message.into());
    }

    async fn wait_applied(&self, pane: &str) {
        let line = format!("{pane}\tSessionStart");
        let expected = line.clone();
        let log = self.applied_log.clone();
        let applied = tokio::task::spawn_blocking(move || {
            common::wait_until(Duration::from_secs(2), || {
                std::fs::read_to_string(&log)
                    .is_ok_and(|log| log.lines().any(|entry| entry == expected))
            })
        })
        .await
        .unwrap();
        assert!(
            applied,
            "fixture: subscriber did not apply {line:?}; trace: {:?}",
            self.trace.lock().unwrap()
        );
        self.note(format!("applied:{pane}"));
    }
}

struct StartupDaemon {
    path: PathBuf,
    script: Arc<StartupScript>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    dir: tempfile::TempDir,
}

impl StartupDaemon {
    fn new(orchestration: bool, restart: bool) -> Self {
        Self::with_window(orchestration, restart, false)
    }

    fn with_window(orchestration: bool, restart: bool, after_gate: bool) -> Self {
        Self::with_windows(orchestration, restart, after_gate, false, false)
    }

    fn with_windows(
        orchestration: bool,
        restart: bool,
        after_gate: bool,
        after_commit: bool,
        fail_relist: bool,
    ) -> Self {
        Self::build(
            orchestration,
            restart,
            after_gate,
            after_commit,
            fail_relist,
            false,
        )
    }

    /// A deck that restarts twice during startup, A to B and B to C, each
    /// while the listing of the process before it attaches.
    fn double_restart() -> Self {
        Self::build(false, true, false, false, false, true)
    }

    fn build(
        orchestration: bool,
        restart: bool,
        after_gate: bool,
        after_commit: bool,
        fail_relist: bool,
        double_restart: bool,
    ) -> Self {
        let dir = common::harness_tempdir().unwrap();
        if after_gate || after_commit {
            let controls = dir.path().join("home/startup-pause");
            std::fs::create_dir_all(&controls).unwrap();
            let seam = if after_commit {
                "startup-hydration-committed"
            } else {
                "startup-hydration-after-cards"
            };
            std::fs::write(controls.join(format!("{seam}.armed")), "").unwrap();
        }
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let path = dir.path().join("daemon.sock");
        let listener = StdUnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut old = record(
            "7",
            "1",
            if orchestration {
                "old-coordinator"
            } else {
                "shell"
            },
            &repo,
        );
        if orchestration {
            old.tab_membership = Some(
                serde_json::from_value(json!({
                    "kind": "orchestration", "name": "old-team", "role_index": 0,
                    "role_name": "coordinator", "is_start_role": true,
                    "orchestration_cwd": repo, "display_title": "old-team",
                    "orchestration_id": "old-team-process-a"
                }))
                .unwrap(),
            );
        }
        let successor = record(
            "8",
            if orchestration { "1" } else { "20" },
            if after_commit { "shell" } else { "ordinary-b" },
            &repo,
        );
        let third = record("10", "30", "shell", &repo);
        let script = Arc::new(StartupScript {
            restart,
            after_gate,
            after_commit,
            fail_relist,
            double_restart,
            fail_startup_list: AtomicBool::new(false),
            shell_marker: AtomicBool::new(false),
            repo: repo.clone(),
            injected: Mutex::new(Vec::new()),
            injected_notice: tokio::sync::Notify::new(),
            relist_ready: AtomicBool::new(false),
            switched: AtomicBool::new(false),
            switched_notice: tokio::sync::Notify::new(),
            switched_again: AtomicBool::new(false),
            switched_again_notice: tokio::sync::Notify::new(),
            applied_log: dir.path().join("applied.log"),
            records: Mutex::new(vec![old]),
            successor,
            third,
            trace: Mutex::new(Vec::new()),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let script_for_thread = Arc::clone(&script);
        let shutdown_for_thread = Arc::clone(&shutdown);
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = UnixListener::from_std(listener).unwrap();
                    loop {
                        let (stream, _) = listener.accept().await.unwrap();
                        if shutdown_for_thread.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::spawn(serve_startup(stream, Arc::clone(&script_for_thread), None));
                    }
                });
        });
        Self {
            path,
            script,
            shutdown,
            thread: Some(thread),
            dir,
        }
    }

    fn session_path(&self) -> PathBuf {
        self.dir.path().join("session.toml")
    }

    fn launch(&self, saved_shell: bool) -> TuiDeck {
        // Start on the Dashboard so restart assertions observe B's ordinary
        // card rather than an orchestration's selected role slot.
        let saved = json!({
            "panes": if saved_shell { vec![json!({
                "dir": self.dir.path().join("repo"), "name": "shell", "command": ""
            })] } else { Vec::new() },
            "focus": { "version": 1, "dashboard_active": true }
        });
        let saved: dot_agent_deck::config::SavedSession = serde_json::from_value(saved).unwrap();
        std::fs::write(self.session_path(), toml::to_string(&saved).unwrap()).unwrap();
        self.launch_with_saved_session()
    }

    /// Start the TUI on whatever `session.toml` holds now, as a later start
    /// of the same deck does.
    fn launch_with_saved_session(&self) -> TuiDeck {
        let session = self.session_path();
        let mut builder = TuiDeck::builder()
            .with_pty_size(240, 40)
            .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", self.path.to_string_lossy())
            .with_env("DOT_AGENT_DECK_SESSION", session.to_string_lossy())
            .with_env(
                "DOT_AGENT_DECK_E2E_APPLIED_LOG",
                self.script.applied_log.to_string_lossy(),
            );
        if self.script.after_gate || self.script.after_commit {
            builder = builder
                .with_env("HOME", self.dir.path().join("home").to_string_lossy())
                .with_env("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "startup-pause");
        }
        builder.launch_with_fixture("tab-close-targets")
    }

    fn resume_after_gate(&self) {
        self.resume_at("startup-hydration-after-cards");
    }

    fn resume_at(&self, seam: &str) {
        let controls = self.dir.path().join("home/startup-pause");
        assert!(
            common::wait_until(Duration::from_secs(10), || controls
                .join(format!("{seam}.reached"))
                .exists()),
            "fixture: startup did not reach the {seam} pause; trace: {:?}",
            self.trace()
        );
        self.script.note(format!("pause:{seam}"));
        if self.script.restart {
            *self.script.records.lock().unwrap() = vec![self.script.successor.clone()];
            self.script.switched.store(true, Ordering::SeqCst);
            self.script.switched_notice.notify_one();
            let applied = format!(
                "{}\tSessionStart",
                self.script.successor.pane_id_env.as_deref().unwrap()
            );
            assert!(
                common::wait_until(Duration::from_secs(5), || {
                    std::fs::read_to_string(&self.script.applied_log)
                        .is_ok_and(|log| log.lines().any(|entry| entry == applied))
                }),
                "fixture: B was not carded while startup was paused; trace: {:?}",
                self.trace()
            );
            self.script.note(format!("applied:B-at-{seam}"));
        }
        assert!(!controls.join(format!("{seam}.timed-out")).exists());
        self.script.note(format!("resume:{seam}"));
        self.script.relist_ready.store(true, Ordering::SeqCst);
        std::fs::write(controls.join(format!("{seam}.release")), "").unwrap();
    }

    fn trace(&self) -> Vec<String> {
        self.script.trace.lock().unwrap().clone()
    }

    fn assert_superseded_attach(&self) {
        let trace = self.trace();
        let successor_applied = format!(
            "applied:{}",
            self.script.successor.pane_id_env.as_deref().unwrap()
        );
        let applied = trace
            .iter()
            .position(|line| line == &successor_applied)
            .unwrap();
        let released = trace
            .iter()
            .position(|line| line == "release:A-attach")
            .unwrap();
        assert!(
            applied < released,
            "fixture: B must be carded before A hydration returns: {trace:?}"
        );
    }
}

impl Drop for StartupDaemon {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = StdUnixStream::connect(&self.path);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn record(id: &str, pane: &str, name: &str, repo: &std::path::Path) -> AgentRecord {
    serde_json::from_value(json!({
        "id": id, "pane_id_env": pane, "display_name": name,
        "cwd": repo, "rows": 24, "cols": 80,
        "agent_type": match name {
            "shell" => "none",
            "ordinary-b" => "codex",
            _ => "claude_code",
        }
    }))
    .unwrap()
}

async fn surface(stream: &mut UnixStream, pane: &str, id: &str, name: &str) {
    let payload = json!({
        "kind": "event",
            "session_id": format!("startup-{name}"),
            "agent_type": match name {
                "ordinary-b" => "codex",
                "shell" => "none",
                _ => "claude_code",
            },
            "event_type": "session_start", "timestamp": chrono::Utc::now(),
            "pane_id": pane, "agent_id": id, "cwd": "/repo", "display_name": name
    });
    // Decode the fixture through the production schema before putting it on
    // the wire, so malformed fixture frames cannot masquerade as a regression.
    let broadcast: dot_agent_deck::event::BroadcastMsg = serde_json::from_value(payload).unwrap();
    write_frame(stream, KIND_EVENT, &serde_json::to_vec(&broadcast).unwrap())
        .await
        .unwrap();
}

/// Journal/restore/275: an event on A's marker pane `9`, drawn as a shell in
/// the repo named `name`; `closed` marks it the daemon's announcement that
/// the pane is gone, as another client's close is announced.
fn marker_shell_event(
    script: &StartupScript,
    event_type: &str,
    name: &str,
    closed: bool,
) -> dot_agent_deck::event::BroadcastMsg {
    let mut metadata = json!({ "display_name": name });
    if closed {
        metadata[dot_agent_deck::event::DAEMON_PANE_CLOSED_METADATA_KEY] = json!("1");
    }
    serde_json::from_value(json!({
        "kind": "event", "session_id": "startup-shell", "agent_type": "none",
        "event_type": event_type, "timestamp": chrono::Utc::now(),
        "pane_id": "9", "agent_id": "9", "cwd": script.repo,
        "metadata": metadata,
    }))
    .unwrap()
}

impl StartupDaemon {
    /// Journal/restore/275: put `event` on A's open subscription.
    fn inject(&self, event: dot_agent_deck::event::BroadcastMsg) {
        self.script.injected.lock().unwrap().push(event);
        self.script.injected_notice.notify_one();
    }
}

/// The process answering now: 0 for A, 1 for B, 2 for C.
fn process_now(script: &StartupScript) -> u8 {
    if script.switched_again.load(Ordering::SeqCst) {
        2
    } else {
        u8::from(script.switched.load(Ordering::SeqCst))
    }
}

fn process_name(process: u8) -> &'static str {
    ["A", "B", "C"][usize::from(process)]
}

async fn serve_startup(mut stream: UnixStream, script: Arc<StartupScript>, process: Option<u8>) {
    let Some((kind, payload)) = read_frame(&mut stream).await.unwrap() else {
        return;
    };
    assert_eq!(kind, KIND_REQ);
    let request: AttachRequest = serde_json::from_slice(&payload).unwrap();
    let p = process.unwrap_or_else(|| process_now(&script));
    let b = p >= 1;
    let c = p == 2;
    match request {
        AttachRequest::Hello { follow_on, .. } => {
            let mut response = AttachResponse::hello(PROTOCOL_VERSION).with_running_agents(
                RunningAgentsSummary::from_records(&script.records.lock().unwrap()),
            );
            response.instance_id = Some(format!("startup-{}", process_name(p)));
            response.capabilities = Some(vec![
                CAP_HELLO_FOLLOW_ON.into(),
                CAP_AUTO_RESTORE.into(),
                CAP_INTERRUPTED_WORK.into(),
            ]);
            // A probe in flight can be cancelled when the TUI detaches.
            if write_resp(&mut stream, &response).await.is_err() {
                return;
            }
            if follow_on {
                Box::pin(serve_startup(stream, script, Some(p))).await;
            }
        }
        AttachRequest::ListAgents => {
            script.note(format!("list:{}", process_name(p)));
            if script.fail_startup_list.swap(false, Ordering::SeqCst) {
                script.note(format!("list:{}:failed", process_name(p)));
                return;
            }
            if b && script.fail_relist && script.relist_ready.load(Ordering::SeqCst) {
                // Refuse only the re-list RPC. Hello, the subscriber and
                // StartAgent remain reachable on B, so this is not an outage.
                script.note("list:B:failed");
                return;
            }
            let snapshot = script.records.lock().unwrap().clone();
            write_resp(&mut stream, &AttachResponse::agent_records(snapshot))
                .await
                .unwrap();
        }
        AttachRequest::AttachStream { .. } => {
            if !b && (script.after_gate || script.after_commit) {
                // The gate must see A's learned stream incarnation. The test
                // switches the subscriber only once startup reaches its seam.
                script.wait_applied("9").await;
            } else if !b && script.restart {
                script.wait_applied("9").await;
                *script.records.lock().unwrap() = vec![script.successor.clone()];
                script.switched.store(true, Ordering::SeqCst);
                script.switched_notice.notify_one();
                script
                    .wait_applied(script.successor.pane_id_env.as_deref().unwrap())
                    .await;
                script.note("release:A-attach");
            } else if b && !c && script.double_restart {
                // B's startup listing attaches while the deck restarts again.
                *script.records.lock().unwrap() = vec![script.third.clone()];
                script.switched_again.store(true, Ordering::SeqCst);
                script.switched_again_notice.notify_one();
                script
                    .wait_applied(script.third.pane_id_env.as_deref().unwrap())
                    .await;
                script.note("release:B-attach");
            }
            write_resp(&mut stream, &AttachResponse::ok())
                .await
                .unwrap();
            // End A's accepted socket after the delayed reply. Its production
            // StreamBackend then sees B on reconnect and marks DeckRestarted.
            if !b && script.restart && !script.after_gate && !script.after_commit {
                return;
            }
            if b && !c && script.double_restart {
                return;
            }
            while read_frame(&mut stream).await.ok().flatten().is_some() {}
        }
        AttachRequest::SubscribeEvents { .. } => {
            write_resp(&mut stream, &AttachResponse::ok())
                .await
                .unwrap();
            if c {
                surface(
                    &mut stream,
                    script.third.pane_id_env.as_deref().unwrap(),
                    "10",
                    script.third.display_name.as_deref().unwrap(),
                )
                .await;
            } else if b {
                surface(
                    &mut stream,
                    script.successor.pane_id_env.as_deref().unwrap(),
                    "8",
                    script.successor.display_name.as_deref().unwrap(),
                )
                .await;
                if script.double_restart {
                    while !script.switched_again.load(Ordering::SeqCst) {
                        script.switched_again_notice.notified().await;
                    }
                    return;
                }
            } else {
                if script.shell_marker.load(Ordering::SeqCst) {
                    let shell = marker_shell_event(&script, "session_start", "shell", false);
                    write_frame(
                        &mut stream,
                        KIND_EVENT,
                        &serde_json::to_vec(&shell).unwrap(),
                    )
                    .await
                    .unwrap();
                } else {
                    // This old-process card gives the first frame a pending restart
                    // drop, as well as proving that A's subscription was learned.
                    surface(&mut stream, "9", "9", "old-stream-marker").await;
                }
                if script.restart {
                    while !script.switched.load(Ordering::SeqCst) {
                        script.switched_notice.notified().await;
                    }
                    return;
                }
                loop {
                    tokio::select! {
                        () = script.injected_notice.notified() => {
                            let events = std::mem::take(&mut *script.injected.lock().unwrap());
                            for event in events {
                                write_frame(&mut stream, KIND_EVENT, &serde_json::to_vec(&event).unwrap())
                                    .await
                                    .unwrap();
                            }
                        }
                        frame = read_frame(&mut stream) => {
                            if !matches!(frame, Ok(Some(_))) {
                                return;
                            }
                        }
                    }
                }
            }
            while read_frame(&mut stream).await.ok().flatten().is_some() {}
        }
        AttachRequest::ListInterruptedWork { .. } => {
            script.note(format!("restore-status:{}", process_name(p)));
            let mut response = AttachResponse::ok();
            response.interrupted_work = Some(serde_json::from_value(json!({
                "items": [], "incomplete": false, "omitted": 0,
                "auto_restore": {
                    "process": format!("startup-{}", process_name(p)),
                    "phase": "running", "claimed": [], "outcomes": [],
                    "starting": script.records.lock().unwrap().iter().map(|record| record.id.clone()).collect::<Vec<_>>()
                }
            })).unwrap());
            write_resp(&mut stream, &response).await.unwrap();
        }
        AttachRequest::StartAgent {
            cwd,
            display_name,
            env,
            ..
        } => {
            script.note(format!(
                "start:{}:{}",
                process_name(p),
                display_name.as_deref().unwrap_or("")
            ));
            let pane = env
                .iter()
                .find(|(key, _)| key == "DOT_AGENT_DECK_PANE_ID")
                .unwrap()
                .1
                .clone();
            let restored = record(
                "restored-shell",
                &pane,
                display_name.as_deref().unwrap_or("shell"),
                std::path::Path::new(cwd.as_deref().unwrap()),
            );
            script.records.lock().unwrap().push(restored);
            write_resp(
                &mut stream,
                &AttachResponse::with_id("restored-shell".into()),
            )
            .await
            .unwrap();
        }
        AttachRequest::Resize { .. } | AttachRequest::SetAgentLabel { .. } => {
            write_resp(&mut stream, &AttachResponse::ok())
                .await
                .unwrap();
        }
        other => panic!("unexpected startup fixture request: {other:?}"),
    }
}

/// Scenario: Start the real TUI while daemon A's coordinator attach is delayed, then let its subscriber reconnect to daemon B's ordinary agent on reused pane 1. After production restart cleanup, B must have no ORCHESTRATOR badge or A tab; without the restart, A's coordinator keeps both.
#[spec("journal/restore/201")]
#[test]
fn journal_restore_201_superseded_startup_cannot_badge_the_successor_as_orchestrator() {
    {
        let control = StartupDaemon::new(true, false);
        let deck = control.launch(false);
        let (col, row) = deck.wait_for_in_grid("old-team [×]");
        deck.click(col + 2, row);
        deck.wait_for_in_grid("ORCHESTRATOR");
        assert!(deck.snapshot_grid().contains("old-coordinator"));
    }
    let daemon = StartupDaemon::new(true, true);
    let deck = daemon.launch(false);
    deck.wait_for_in_grid("ordinary-b");
    deck.wait_for_in_grid("The deck restarted; these agents were stopped");
    daemon.assert_superseded_attach();
    deck.wait_until_grid("A's tab removed by production restart cleanup", |grid| {
        !grid.contains("old-team [×]")
    });
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("ORCHESTRATOR"),
        "superseded startup gave daemon B's ordinary agent A's ORCHESTRATOR badge after restart cleanup; trace: {:?}\n{grid}",
        daemon.trace()
    );
    assert!(
        !grid.contains("old-team [×]"),
        "superseded A orchestration tab survived:\n{grid}"
    );
}

/// Scenario: Start the real TUI with a saved shell while daemon A's matching shell attach is delayed, then reconnect its subscriber to daemon B, which lacks the shell. Missing-shell recovery must start the saved shell on B; no-restart controls keep an existing shell without a duplicate and restore one when it is missing.
#[spec("journal/restore/202")]
#[test]
fn journal_restore_202_superseded_startup_cannot_suppress_a_saved_shell() {
    {
        let control = StartupDaemon::new(false, false);
        let deck = control.launch(true);
        deck.wait_for_in_grid("shell");
        assert_eq!(
            control
                .script
                .records
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.display_name.as_deref() == Some("shell"))
                .count(),
            1
        );
        assert!(
            !control
                .trace()
                .iter()
                .any(|line| line.starts_with("start:")),
            "control must keep the existing shell without a duplicate"
        );
    }
    {
        let control = StartupDaemon::new(false, false);
        *control.script.records.lock().unwrap() = vec![record(
            "7",
            "1",
            "ordinary-a",
            &control.dir.path().join("repo"),
        )];
        let deck = control.launch(true);
        deck.wait_until_grid("control: saved shell restored when A lacks it", |grid| {
            shell_card_visible(grid) && control.trace().iter().any(|line| line == "start:A:shell")
        });
    }
    let daemon = StartupDaemon::new(false, true);
    let deck = daemon.launch(true);
    deck.wait_for_in_grid("ordinary-b");
    deck.wait_for_in_grid("The deck restarted; these agents were stopped");
    daemon.assert_superseded_attach();
    assert!(
        daemon.trace().iter().any(|line| line == "restore-status:B"),
        "fixture: saved-workspace recovery must ask B's automatic restore status"
    );
    let expected = format!(
        "saved shell restored on B after superseded A hydration; startup trace: {:?}",
        daemon.trace()
    );
    deck.wait_until_grid(&expected, |grid| {
        shell_card_visible(grid) && daemon.trace().iter().any(|line| line == "start:B:shell")
    });
    assert!(
        daemon
            .script
            .records
            .lock()
            .unwrap()
            .iter()
            .any(|record| record.display_name.as_deref() == Some("shell")),
        "B must own the restored saved shell"
    );
}

fn shell_card_visible(grid: &str) -> bool {
    grid.lines()
        .any(|line| line.contains(" · shell") && (line.contains('━') || line.contains('─')))
}

/// Scenario: Start the real TUI on A's coordinator, pause after its startup listing passes the gate and seeds its cards, then reconnect the subscriber to B's ordinary agent on reused pane 1. Resuming startup must leave B without an ORCHESTRATOR badge after restart cleanup; the same flow without a restart keeps A's coordinator badge.
#[spec("journal/restore/211")]
#[test]
fn journal_restore_211_restart_after_startup_gate_cannot_badge_the_successor() {
    {
        let control = StartupDaemon::with_window(true, false, true);
        let deck = control.launch(false);
        control.resume_after_gate();
        let (col, row) = deck.wait_for_in_grid("old-team [×]");
        deck.click(col + 2, row);
        deck.wait_for_in_grid("ORCHESTRATOR");
        assert!(deck.snapshot_grid().contains("old-coordinator"));
    }
    let daemon = StartupDaemon::with_window(true, true, true);
    let deck = daemon.launch(false);
    daemon.resume_after_gate();
    // Restart cleanup also removes startup's stale display-name map. Identify
    // B by its distinct visible agent type rather than that discarded name.
    deck.wait_for_in_grid("Codex");
    deck.wait_for_in_grid("The deck restarted; these agents were stopped");
    deck.wait_until_grid("after-gate A tab removed by restart cleanup", |grid| {
        !grid.contains("old-team [×]")
    });
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("ORCHESTRATOR"),
        "restart after the startup gate gave B's ordinary agent A's ORCHESTRATOR badge after restart cleanup; trace: {:?}\n{grid}",
        daemon.trace()
    );
}

/// Scenario: Start the real TUI with A's matching saved shell, pause after its listing passes the startup gate and seeds the shell card, then reconnect the subscriber to B, which lacks the shell. Resuming startup must restore the saved shell on B; no-restart controls keep an existing shell without duplication and restore one when it is missing.
#[spec("journal/restore/212")]
#[test]
fn journal_restore_212_restart_after_startup_gate_cannot_suppress_a_saved_shell() {
    for existing in [true, false] {
        let control = StartupDaemon::with_window(false, false, true);
        if !existing {
            *control.script.records.lock().unwrap() = vec![record(
                "7",
                "1",
                "ordinary-a",
                &control.dir.path().join("repo"),
            )];
        }
        let deck = control.launch(true);
        control.resume_after_gate();
        deck.wait_until_grid("control: saved shell is visible", shell_card_visible);
        assert_eq!(
            control
                .trace()
                .iter()
                .filter(|line| *line == "start:A:shell")
                .count(),
            usize::from(!existing),
            "control must start exactly the missing shell"
        );
    }
    let daemon = StartupDaemon::with_window(false, true, true);
    let deck = daemon.launch(true);
    daemon.resume_after_gate();
    deck.wait_for_in_grid("ordinary-b");
    deck.wait_for_in_grid("The deck restarted; these agents were stopped");
    assert!(
        daemon.trace().iter().any(|line| line == "restore-status:B"),
        "fixture: saved-workspace recovery must ask B's automatic restore status"
    );
    let expected = format!(
        "saved shell restored on B after restart beyond the startup gate; startup trace: {:?}",
        daemon.trace()
    );
    deck.wait_until_grid(&expected, |grid| {
        shell_card_visible(grid) && daemon.trace().iter().any(|line| line == "start:B:shell")
    });
}

/// Scenario: Start the real TUI with A's saved shell and pause after its hydration commits, then let the subscriber card B's already-running matching shell. When startup resumes, a failed decision-time re-list must leave that shell alone with no duplicate card or new shell start; a successful B re-list is the control.
#[spec("journal/restore/223")]
#[test]
fn journal_restore_223_failed_relist_cannot_duplicate_the_successors_saved_shell() {
    for fail_relist in [false, true] {
        let daemon = StartupDaemon::with_windows(false, true, false, true, fail_relist);
        let deck = daemon.launch(true);
        daemon.resume_at("startup-hydration-committed");
        deck.wait_for_in_grid("The deck restarted; these agents were stopped");
        deck.wait_until_grid("B's existing shell remains visible", shell_card_visible);
        let trace = daemon.trace();
        let resumed = trace
            .iter()
            .position(|line| line == "resume:startup-hydration-committed")
            .unwrap();
        assert!(
            trace[resumed..].iter().any(|line| line == "list:B"),
            "fixture: startup must re-list B after A's hydration committed; trace: {trace:?}"
        );
        assert_eq!(
            trace.iter().any(|line| line == "list:B:failed"),
            fail_relist,
            "fixture: only the failure case refuses B's decision-time list; trace: {trace:?}"
        );
        let grid = deck.snapshot_grid();
        let shell_cards = grid.lines().filter(|line| shell_card_visible(line)).count();
        assert!(
            shell_cards == 1 && !trace.iter().any(|line| line.starts_with("start:")),
            "a failed re-list means unknown, not an empty daemon: keep B's existing saved shell without replay or duplicate cards (fail_relist={fail_relist}, shell_cards={shell_cards}); trace: {trace:?}\n{grid}"
        );
        assert_eq!(
            daemon.script.records.lock().unwrap().len(),
            1,
            "B must still own exactly its original shell"
        );
    }
}

/// Scenario: Start the real TUI with a saved shell while the deck restarts twice during startup: A's listing attaches while the subscriber moves to B, and B's while it moves on to C, which already runs the matching shell. Both startup listings are then from a process the stream moved past. Startup must not take that for an empty daemon: C's shell stays the only one, with no duplicate card and no new shell started.
#[spec("journal/restore/244")]
#[test]
fn journal_restore_244_exhausted_startup_listings_cannot_replay_the_saved_workspace() {
    let daemon = StartupDaemon::double_restart();
    let deck = daemon.launch(true);
    deck.wait_for_in_grid("The deck restarted; these agents were stopped");
    deck.wait_until_grid("C's existing shell is visible", shell_card_visible);
    let trace = daemon.trace();
    for line in ["list:A", "list:B", "release:A-attach", "release:B-attach"] {
        assert!(
            trace.iter().any(|seen| seen == line),
            "fixture: both startup listings must be dropped ({line}); trace: {trace:?}"
        );
    }
    let grid = deck.snapshot_grid();
    let shell_cards = grid.lines().filter(|line| shell_card_visible(line)).count();
    assert!(
        shell_cards == 1 && !trace.iter().any(|line| line.starts_with("start:")),
        "startup listings that were all dropped mean what runs is not known, not an empty \
         daemon: keep C's saved shell without replay or duplicate cards \
         (shell_cards={shell_cards}); trace: {trace:?}\n{grid}"
    );
    assert_eq!(
        daemon.script.records.lock().unwrap().len(),
        1,
        "C must still own exactly its original shell"
    );
}

/// Scenario: Start the real TUI with a saved shell against a deck that already runs the matching shell, and refuse the TUI's startup listing of that deck. Startup must not take the failed listing for an empty deck: no shell is started, and the status line says the saved workspace was not restored because the deck's agents could not be listed.
#[spec("journal/restore/252")]
#[test]
fn journal_restore_252_a_failed_startup_listing_cannot_replay_the_saved_workspace() {
    let daemon = StartupDaemon::new(false, false);
    daemon
        .script
        .fail_startup_list
        .store(true, Ordering::SeqCst);
    let deck = daemon.launch(true);
    deck.wait_until_grid("startup decided about the saved workspace", |grid| {
        grid.contains("Saved workspace not restored")
            || daemon.trace().iter().any(|line| line.starts_with("start:"))
    });
    let trace = daemon.trace();
    assert!(
        trace.iter().any(|line| line == "list:A:failed"),
        "fixture: the startup listing must be refused; trace: {trace:?}"
    );
    let grid = deck.snapshot_grid();
    assert!(
        !trace.iter().any(|line| line.starts_with("start:"))
            && grid.contains("Saved workspace not restored"),
        "a startup listing that failed means what runs is not known, not an empty deck: \
         start no saved shell and say why; trace: {trace:?}\n{grid}"
    );
    assert_eq!(
        daemon.script.records.lock().unwrap().len(),
        1,
        "the deck must still own exactly its original shell"
    );
}

/// Scenario: Start the real TUI with a saved shell against a deck whose startup listing is refused, so the saved workspace is held back, then quit it. Start the TUI again with the listing working: the saved shell must still be in the saved session and is started, rather than lost to the quit of a session that never saw it.
#[spec("journal/restore/258")]
#[test]
fn journal_restore_258_a_quit_after_a_failed_startup_listing_keeps_the_saved_workspace() {
    let daemon = StartupDaemon::new(false, false);
    // The deck runs an agent other than the saved shell, so a start whose
    // listing works has the shell to restore.
    *daemon.script.records.lock().unwrap() = vec![record(
        "7",
        "1",
        "ordinary-a",
        &daemon.dir.path().join("repo"),
    )];
    daemon
        .script
        .fail_startup_list
        .store(true, Ordering::SeqCst);
    let mut deck = daemon.launch(true);
    deck.wait_for_in_grid("Saved workspace not restored");
    assert!(
        daemon.trace().iter().any(|line| line == "list:A:failed")
            && !daemon.trace().iter().any(|line| line.starts_with("start:")),
        "fixture: the first start's listing is refused and starts nothing; trace: {:?}",
        daemon.trace()
    );
    deck.send_keys(b"\x03");
    deck.wait_for_in_grid("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(common::child_boot_budget()),
        Some(true),
        "the first TUI must quit cleanly"
    );
    drop(deck);
    let saved = std::fs::read_to_string(daemon.session_path()).unwrap_or_default();
    assert!(
        saved.contains("name = \"shell\""),
        "a quit that never saw the saved workspace must not erase it; session.toml:\n{saved}"
    );
    let deck = daemon.launch_with_saved_session();
    let expected = format!(
        "the saved shell is restored on the next start; trace: {:?}",
        daemon.trace()
    );
    deck.wait_until_grid(&expected, |grid| {
        shell_card_visible(grid) && daemon.trace().iter().any(|line| line == "start:A:shell")
    });
}

/// Scenario: Start the real TUI on a saved shell while the daemon's agents cannot be listed, so the shell is held. A shell with that folder and name, opened by another client, reaches the dashboard and is never focused here; another client renames it, which the dashboard shows and the saved workspace follows, and then closes it. After a clean quit the saved workspace no longer holds it.
#[spec("journal/restore/275")]
#[test]
fn journal_restore_275_another_clients_close_of_an_unfocused_reopened_shell_stays_closed() {
    let daemon = StartupDaemon::new(false, false);
    daemon.script.shell_marker.store(true, Ordering::SeqCst);
    daemon
        .script
        .fail_startup_list
        .store(true, Ordering::SeqCst);
    let mut deck = daemon.launch(true);
    deck.wait_for_in_grid("Saved workspace not restored");
    deck.wait_for_in_grid("shell");
    daemon.inject(marker_shell_event(
        &daemon.script,
        "idle",
        "held-renamed",
        false,
    ));
    deck.wait_for_in_grid("held-renamed");
    assert!(
        common::wait_until(Duration::from_secs(10), || {
            std::fs::read_to_string(daemon.session_path())
                .is_ok_and(|saved| saved.contains("held-renamed"))
        }),
        "precondition: the reopened shell stands for the held one, so the saved workspace follows its new name"
    );
    daemon.inject(marker_shell_event(
        &daemon.script,
        "session_end",
        "held-renamed",
        true,
    ));
    deck.wait_until_grid("another client's close removes the card", |grid| {
        !grid.contains("held-renamed")
    });
    deck.send_keys(b"\x03");
    deck.wait_for_in_grid("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(common::child_boot_budget()),
        Some(true)
    );
    let saved = std::fs::read_to_string(daemon.session_path()).unwrap_or_default();
    assert!(
        !saved.contains("held-renamed"),
        "the shell another client closed must not come back:\n{saved}"
    );
}
