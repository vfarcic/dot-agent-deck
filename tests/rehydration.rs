//! PRD #76 M2.x — TUI session-list rehydration on bootstrap.
//!
//! The bug: in external-daemon mode the TUI never queried the daemon for
//! existing agents on startup, so an ssh-reconnect via `dot-agent-deck
//! connect` showed "No active agents" even though the daemon had live
//! agents from the previous TUI session. `DaemonClient::list_agents` had
//! zero production callers.
//!
//! These tests pin the new bootstrap step in
//! [`EmbeddedPaneController::hydrate_from_daemon`]:
//!   - happy path: every `list_agents` id ends up as a stream-backed pane
//!     and STREAM_OUT bytes from each agent reach the corresponding vt100
//!     parser (the daemon-replayed scrollback snapshot, then live bytes);
//!   - empty list: hydrate returns no panes and does not error;
//!   - `list_agents` failure: hydrate logs at debug and returns no panes
//!     (the user can retry by reconnecting);
//!   - race: an agent terminates between `list_agents` and `attach` — the
//!     missing one is skipped, the rest still attach.

// Issue #322. This crate is fast-tier and deliberately does NOT link
// `tests/common/lib.rs`; pulling the PTY harness in would duplicate its ~530
// executions here. But its eight scratch dirs each hold an `attach.sock`, so
// they were the largest single source of live `/tmp/.tmp*` directories during a
// recorded `cargo test-e2e` — sampling attributed most of the 49 observed to
// this file. Sharing the ~40-line crate-internal resolver by path costs one
// module and two extra test executions instead. See
// `docs/develop/e2e-temp-dirs.md`.
#[path = "../src/test_temp.rs"]
mod test_temp;

/// PRD #1885: approve every orchestration of the config in `dir`, through the
/// real store API, in a store private to this test process — a spawn that reads
/// its orchestration from the directory runs only an approved one.
fn approve(dir: &std::path::Path) {
    use dot_agent_deck::project_trust::{TrustStore, approve_all};
    static STORE: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let store = STORE.get_or_init(|| test_temp::tempdir().expect("mint the trust store dir"));
    let _ = TrustStore::use_state_dir_for_this_process(store.path().to_path_buf());
    approve_all(&TrustStore::default_location(), dir).expect("approve the fixture config");
}
// Issue #668: same shape, same reason — the wrapped-child lifetime bound this
// file's registry spawns and in-process daemon need, in a file small enough to
// include on its own instead of pulling in the harness. `common::init_test_env`
// calls the same `arm()`.
#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

#[cfg(unix)]
#[path = "common/hook_capability.rs"]
mod hook_capability;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dot_agent_deck::platform::ipc::{IpcListener, IpcStream};
use tempfile::TempDir;
use tokio::task::JoinHandle;

use chrono::Utc;
use dot_agent_deck::agent_pty::{
    AgentPtyRegistry, AgentRecord, DISPLAY_NAME_MAX_LEN, DOT_AGENT_DECK_PANE_ID, SpawnOptions,
    TabMembership,
};
use dot_agent_deck::daemon::{Daemon, run_daemon_with};
use dot_agent_deck::daemon_client::{DaemonClient, StartAgentOptions};
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, KIND_REQ, KIND_RESP, bind_attach_listener, read_frame,
    serve_attach, serve_attach_with_counter, write_frame,
};
use dot_agent_deck::embedded_pane::EmbeddedPaneController;
use dot_agent_deck::event::{AgentEvent, AgentType, BroadcastMsg, EventType, Writable};
use dot_agent_deck::state::{
    ActiveTool, AppState, OrchestrationIdentity, SessionSnapshot, SessionState, SessionStatus,
    SharedState,
};
use dot_agent_deck::ui::{
    dead_slot_pane_id, fill_dead_slots_with_placeholders, is_dead_slot_pane_id,
    partition_hydrated_panes, render_card_grid_to_buffer, resolve_orch_config_for_hydration,
};
use dot_agent_deck::untrusted_text::is_bidi_format_char;
use spec::spec;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicUsize;

// `bind_attach_listener` flips the process-global umask while binding; share
// the lock with the other M-series tests so concurrent tempdir creation
// can't inherit a 0o600 dir during that window.
static HARNESS_BIND_LOCK: Mutex<()> = Mutex::new(());

/// The endpoint `name` of the daemon whose files are in `dir`: a socket there,
/// or on Windows a pipe named after it.
fn endpoint(dir: &TempDir, name: &str) -> PathBuf {
    #[cfg(unix)]
    return dir.path().join(name);
    #[cfg(windows)]
    {
        let unique = dir.path().file_name().unwrap().to_string_lossy();
        format!(r"\\.\pipe\dot-agent-deck-{unique}-{name}").into()
    }
}

/// Serve a mock daemon on `path`, for this account alone.
fn bind_mock(path: &Path) -> IpcListener {
    let listener = IpcListener::bind(path).expect("bind mock attach endpoint");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    listener
}

/// A pane's command that runs for half a minute.
#[cfg(unix)]
const SLEEPS: &str = "sh -c 'sleep 30'";
#[cfg(windows)]
const SLEEPS: &str = "ping -n 31 127.0.0.1";

/// A pane's command that runs until the pane closes.
#[cfg(unix)]
const WAITS: &str = "cat";
#[cfg(windows)]
const WAITS: &str = "findstr x";

struct Server {
    _dir: TempDir,
    path: PathBuf,
    registry: Arc<AgentPtyRegistry>,
    handle: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[cfg(unix)]
const CLI_REHYDRATION_PANE: &str = "live-cli-rehydrate-pane-53d9a7";

/// Full in-process daemon used only by `session/live/011`: unlike this file's
/// attach-only servers, it owns both the hook socket consumed by the real
/// `agent-event` CLI and the attach socket consumed by a fresh TUI hydrate.
struct AgentEventDaemon {
    _dir: TempDir,
    #[cfg_attr(not(unix), allow(dead_code))] // Read by `session/live/011`.
    hook_path: PathBuf,
    attach_path: PathBuf,
    registry: Arc<AgentPtyRegistry>,
    #[cfg_attr(not(unix), allow(dead_code))] // Read by `session/live/011`.
    event_tx: tokio::sync::broadcast::Sender<BroadcastMsg>,
    state: SharedState,
    handle: JoinHandle<()>,
}

impl Drop for AgentEventDaemon {
    fn drop(&mut self) {
        self.handle.abort();
        self.registry.shutdown_all();
    }
}

async fn start_agent_event_daemon() -> AgentEventDaemon {
    // Issue #668: this harness runs a real daemon in-process and hands its
    // registry to the test, so arm the wrapped-child lifetime bound before
    // anything it spawns exists.
    child_lifetime_bound::arm();

    let dir = test_temp::tempdir().expect("allocate real-agent-event daemon tempdir");
    let hook_path = endpoint(&dir, "hook.sock");
    let attach_path = endpoint(&dir, "attach.sock");
    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    let daemon = Daemon::with_attach(state.clone(), attach_path.clone())
        .with_idle_shutdown(None)
        .with_lock_dir_override(Some(dir.path().join("locks")));
    let registry = daemon.pty_registry.clone();
    let event_tx = daemon.event_tx.clone();
    let hook_for_task = hook_path.clone();
    let handle = tokio::spawn(async move {
        let _ = run_daemon_with(&hook_for_task, daemon).await;
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let hook_ready = IpcStream::connect(&hook_path).await.is_ok();
        let attach_ready = IpcStream::connect(&attach_path).await.is_ok();
        if hook_ready && attach_ready {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "full in-process daemon sockets were not accepting connections within 5s: hook={} attach={}",
            hook_path.display(),
            attach_path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    AgentEventDaemon {
        _dir: dir,
        hook_path,
        attach_path,
        registry,
        event_tx,
        state,
        handle,
    }
}

/// Run the real lifecycle CLI with exactly the pane/agent identity a daemon
/// injects, then await its daemon broadcast so hydration cannot race ingestion.
#[cfg(unix)]
async fn run_real_agent_event(
    daemon: &AgentEventDaemon,
    pane_id: &str,
    agent_id: &str,
    cwd: &Path,
) -> AgentEvent {
    let mut events = daemon.event_tx.subscribe();
    let hook_path = daemon.hook_path.clone();
    let pane_id_owned = pane_id.to_string();
    let agent_id_owned = agent_id.to_string();
    let token = hook_capability::recorded_hook_capability(cwd, agent_id)
        .await
        .expect("managed capability");
    let cwd = cwd.to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .arg("agent-event")
            .arg("--type")
            .arg("running")
            .current_dir(&cwd)
            .env_clear()
            .env("HOME", &cwd)
            .env("DOT_AGENT_DECK_SOCKET", &hook_path)
            .env(DOT_AGENT_DECK_PANE_ID, &pane_id_owned)
            .env(
                dot_agent_deck::agent_pty::DOT_AGENT_DECK_AGENT_ID,
                &agent_id_owned,
            )
            .env("DOT_AGENT_DECK_PANE_CAPABILITY", token)
            .output()
            .expect("run real agent-event CLI for reconnect")
    })
    .await
    .expect("agent-event subprocess task did not panic");
    assert!(
        output.status.success(),
        "real `agent-event --type running` failed: status={:?} stdout={:?} stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(BroadcastMsg::Event(event))
                    if event.pane_id.as_deref() == Some(pane_id)
                        && event.agent_id.as_deref() == Some(agent_id) =>
                {
                    break event;
                }
                Ok(_) => continue,
                Err(error) => panic!("daemon event broadcast closed before CLI event: {error}"),
            }
        }
    })
    .await
    .expect("daemon did not broadcast the real CLI event within 5s")
}

async fn start_real_server() -> Server {
    // Issue #668: the arming point for the twelve tests that reach a registry
    // through this harness.
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_attach_listener(&path).expect("bind attach listener");
        (dir, path, listener)
    };
    let registry_for_task = registry.clone();
    let (event_tx, _) = tokio::sync::broadcast::channel(16);
    let handle = tokio::spawn(async move {
        let _ = serve_attach(listener, registry_for_task, event_tx).await;
    });
    Server {
        _dir: dir,
        path,
        registry,
        handle,
    }
}

/// PRD #162: variant of [`start_real_server`] that serves with the daemon's
/// real, caller-supplied `state: SharedState` via `serve_attach_with_counter`
/// instead of `serve_attach`'s empty dummy state. This is the production path
/// the `ListAgents` handler reads to attach the live `SessionSnapshot`. The
/// caller owns the `registry` (so it can pre-spawn agents into it) and the
/// `state` (so it can populate `AppState.sessions` via `apply_event`). Returns
/// the tempdir (keep it alive — drop removes the socket) and the join handle
/// (abort it at teardown).
async fn start_server_with_state(
    registry: Arc<AgentPtyRegistry>,
    state: SharedState,
) -> (TempDir, PathBuf, JoinHandle<()>) {
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_attach_listener(&path).expect("bind attach listener");
        (dir, path, listener)
    };
    let (event_tx, _rx) = tokio::sync::broadcast::channel(16);
    let client_count = Arc::new(AtomicUsize::new(0));
    let scheduler = Arc::new(dot_agent_deck::scheduler::Scheduler::with_stderr_notifier());
    let reuse = dot_agent_deck::spawn::new_reuse_registry();
    // `serve_attach_with_counter` takes the daemon's worktree registry; this
    // rehydration harness dispatches nothing, so it passes an empty one.
    let worktrees = dot_agent_deck::worktree::new_worktree_registry();
    let registry_for_task = registry.clone();
    let handle = tokio::spawn(async move {
        let _ = serve_attach_with_counter(
            listener,
            registry_for_task,
            event_tx,
            client_count,
            state,
            None,
            scheduler,
            reuse,
            worktrees,
        )
        .await;
    });
    (dir, path, handle)
}

/// PRD #162: drive an `AppState` session via the same `apply_event` path the
/// daemon uses for hook events, until the session is `Working` with an active
/// tool, `tool_count > 0`, an event-derived `agent_type` of ClaudeCode, and a
/// recorded first/last prompt. Mirrors the status/transition apply_event flow:
/// SessionStart → Thinking(prompt) → ToolStart(Read) → ToolEnd → ToolStart(Edit).
fn drive_session_to_working(state: &mut AppState, session_id: &str, pane_id: &str, agent_id: &str) {
    let mk = |event_type: EventType,
              tool_name: Option<&str>,
              tool_detail: Option<&str>,
              user_prompt: Option<&str>| AgentEvent {
        session_id: session_id.to_string(),
        agent_type: AgentType::ClaudeCode,
        event_type,
        tool_name: tool_name.map(str::to_string),
        tool_detail: tool_detail.map(str::to_string),
        cwd: None,
        timestamp: Utc::now(),
        user_prompt: user_prompt.map(str::to_string),
        metadata: HashMap::new(),
        pane_id: Some(pane_id.to_string()),
        agent_id: Some(agent_id.to_string()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    };
    state.apply_event(mk(EventType::SessionStart, None, None, None));
    state.apply_event(mk(
        EventType::Thinking,
        None,
        None,
        Some("build the feature"),
    ));
    state.apply_event(mk(
        EventType::ToolStart,
        Some("Read"),
        Some("src/main.rs"),
        None,
    ));
    state.apply_event(mk(EventType::ToolEnd, None, None, None));
    state.apply_event(mk(
        EventType::ToolStart,
        Some("Edit"),
        Some("src/lib.rs"),
        None,
    ));
}

/// PRD #162: serve the *empty dummy-state* `serve_attach` path on a
/// caller-owned registry (so the same spawned agent can be queried over both
/// the populated and the dummy path). This is the older-daemon / test-harness
/// shape whose `ListAgents` must yield `live == None`.
async fn start_dummy_server_on(
    registry: Arc<AgentPtyRegistry>,
) -> (TempDir, PathBuf, JoinHandle<()>) {
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_attach_listener(&path).expect("bind attach listener");
        (dir, path, listener)
    };
    let (event_tx, _rx) = tokio::sync::broadcast::channel(16);
    let registry_for_task = registry.clone();
    let handle = tokio::spawn(async move {
        let _ = serve_attach(listener, registry_for_task, event_tx).await;
    });
    (dir, path, handle)
}

/// PRD #162: hand-build a `SessionState` for the newest-wins join test
/// (session/live/003). Bypasses `apply_event` on purpose so two sessions can
/// coexist on the same `agent_id` + `pane_id` (the `/clear`-restart stale-entry
/// case `apply_event`'s reuse guard would otherwise collapse).
fn make_session(
    session_id: &str,
    pane_id: &str,
    agent_id: &str,
    status: SessionStatus,
    last_prompt: &str,
    last_activity: chrono::DateTime<Utc>,
) -> SessionState {
    SessionState {
        reporting_agent: None,
        session_id: session_id.to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: None,
        status,
        blocked: None,
        active_tool: None,
        started_at: last_activity,
        last_activity,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: Some(last_prompt.to_string()),
        first_prompts: vec![last_prompt.to_string()],
        pane_id: Some(pane_id.to_string()),
        agent_id: Some(agent_id.to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    }
}

async fn wait_for<F: FnMut() -> bool>(timeout: Duration, interval: Duration, mut pred: F) -> bool {
    let start = tokio::time::Instant::now();
    while tokio::time::Instant::now() - start < timeout {
        if pred() {
            return true;
        }
        tokio::time::sleep(interval).await;
    }
    pred()
}

fn screen_contains(ctrl: &EmbeddedPaneController, pane_id: &str, needle: &str) -> bool {
    let Some(screen) = ctrl.get_screen(pane_id) else {
        return false;
    };
    let parser = screen.lock().unwrap();
    parser.screen().contents().contains(needle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_creates_panes_for_existing_agents() {
    // Spawn three agents via StartAgent — each writes a unique marker — then
    // build a fresh controller and hydrate. Every agent id must surface as a
    // pane, and the daemon-replayed scrollback snapshot must put each marker
    // into the corresponding vt100 parser. This is the regression check for
    // the bug: before the fix, the controller would have been empty here.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let mut started_ids = Vec::new();
    for i in 0..3 {
        let id = client
            .start_agent(StartAgentOptions {
                command: Some(format!("echo HYDRATE_MARKER_{i}&& {SLEEPS}")),
                ..Default::default()
            })
            .await
            .expect("start_agent should succeed");
        started_ids.push(id);
    }

    // Give the daemon a moment to drain each agent's first stdout chunk into
    // its scrollback ring so the snapshot replayed on attach contains the
    // marker. Without this the `attach` could land before the agent has
    // emitted its echo, and the parser assertion below would race.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));

    // hydrate_from_daemon block_on's the daemon client; run on a blocking
    // thread so the runtime keeps polling the in-process server.
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(
        hydrated.len(),
        started_ids.len(),
        "every started agent should be hydrated as a pane"
    );

    let hydrated_ids: Vec<String> = hydrated.iter().map(|h| h.agent_id.clone()).collect();
    for id in &started_ids {
        assert!(
            hydrated_ids.contains(id),
            "agent id {id} missing from hydrated set {hydrated_ids:?}"
        );
    }

    // Each pane should receive its corresponding marker via the daemon's
    // scrollback snapshot. Tie the assertion to the agent id so a mis-paired
    // wiring (e.g. all panes attached to the same agent) would be caught.
    for h in &hydrated {
        let idx = started_ids
            .iter()
            .position(|id| id == &h.agent_id)
            .expect("hydrated agent_id must be one we started");
        let needle = format!("HYDRATE_MARKER_{idx}");
        let ctrl_for_wait = ctrl.clone();
        let pane_for_wait = h.pane_id.clone();
        let needle_for_wait = needle.clone();
        let saw = wait_for(
            Duration::from_secs(5),
            Duration::from_millis(50),
            move || screen_contains(&ctrl_for_wait, &pane_for_wait, &needle_for_wait),
        )
        .await;
        assert!(
            saw,
            "expected marker '{needle}' to reach pane {} via STREAM_OUT scrollback replay",
            h.pane_id
        );
    }

    // Cleanup so the test doesn't leak the `sleep 30` children.
    drop(ctrl);
    for id in &started_ids {
        let _ = server.registry.close_agent(id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_returns_empty_when_no_agents_exist() {
    // Empty `list_agents` result: dashboard should fall through to its
    // normal "No active agents..." view. The hydrate call must not error
    // and must not create any panes.
    let server = start_real_server().await;
    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert!(
        hydrated.is_empty(),
        "no agents → no hydrated panes; got {hydrated:?}"
    );
    assert!(
        ctrl.pane_ids().is_empty(),
        "no panes should have been registered"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_reports_list_agents_failure() {
    // No daemon running at the configured path: list_agents will fail with
    // ECONNREFUSED / ENOENT. The TUI must not error out, and must not read the
    // failure as an empty daemon either: it answers `None` (PR #2660 review,
    // journal/restore/252), and the user can reconnect.
    let dir = test_temp::tempdir().unwrap();
    let missing = endpoint(&dir, "does-not-exist.sock");

    let ctrl = Arc::new(EmbeddedPaneController::new(
        missing,
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || ctrl.hydrate_from_daemon())
            .await
            .unwrap()
    };

    assert!(
        hydrated.is_none(),
        "list_agents failure must surface as a failed listing, not an empty one; got {hydrated:?}"
    );
    assert!(
        ctrl.pane_ids().is_empty(),
        "no panes should have been registered on list_agents failure"
    );
}

// ---------------------------------------------------------------------------
// Mock daemon for the "agent disappears between list and attach" test.
// ---------------------------------------------------------------------------

/// Minimal mock that returns two agent ids on `ListAgents` but rejects the
/// `AttachStream` for one of them. Mirrors the real daemon's response shape
/// so the controller's `attach` call surfaces a typed `Server` error rather
/// than a malformed-frame error.
async fn run_partial_attach_server(listener: IpcListener) {
    loop {
        let mut stream = match listener.accept().await {
            Ok(s) => s,
            Err(_) => return,
        };
        tokio::spawn(async move {
            let req = match read_frame(&mut stream).await {
                Ok(Some((KIND_REQ, payload))) => {
                    match serde_json::from_slice::<AttachRequest>(&payload) {
                        Ok(r) => r,
                        Err(_) => return,
                    }
                }
                _ => return,
            };
            match req {
                AttachRequest::ListAgents => {
                    let resp = AttachResponse {
                        ok: true,
                        agents: Some(vec!["agent-alive".to_string(), "agent-gone".to_string()]),
                        ..Default::default()
                    };
                    let _ = write_resp(&mut stream, &resp).await;
                }
                AttachRequest::AttachStream { id, .. } => {
                    if id == "agent-gone" {
                        // Simulate the race: the agent terminated between
                        // ListAgents and AttachStream. The real daemon
                        // returns a typed error here.
                        let resp = AttachResponse::err("agent not found");
                        let _ = write_resp(&mut stream, &resp).await;
                        return;
                    }
                    // For the surviving agent, ack the attach and keep the
                    // connection open so the controller's reader can park
                    // on `read_frame` indefinitely (the test does not need
                    // STREAM_OUT bytes — only that the pane is wired up).
                    let _ = write_resp(&mut stream, &AttachResponse::ok()).await;
                    loop {
                        match read_frame(&mut stream).await {
                            Ok(None) | Err(_) => break,
                            Ok(Some(_)) => continue,
                        }
                    }
                }
                _ => {
                    let _ = write_resp(&mut stream, &AttachResponse::ok()).await;
                }
            }
        });
    }
}

async fn write_resp(s: &mut IpcStream, resp: &AttachResponse) -> std::io::Result<()> {
    let payload = serde_json::to_vec(resp).expect("AttachResponse must serialize");
    write_frame(s, KIND_RESP, &payload).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_preserves_pane_id_from_agent_env() {
    // Regression for the hook-routing bug: before this fix the hydrator
    // allocated a *fresh* local pane id, so hook events emitted by the
    // rehydrated agent (which still carry the original DOT_AGENT_DECK_PANE_ID
    // in its env) were silently dropped by `AppState::apply_event`. The fix
    // captures the spawn-time env on the daemon side and threads it through
    // `AttachResponse::agent_records`; rehydration must reuse that exact id.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let pane_env = "pane-from-env-7";
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            env: vec![("DOT_AGENT_DECK_PANE_ID".to_string(), pane_env.to_string())],
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(hydrated.len(), 1, "single agent should hydrate as one pane");
    assert_eq!(
        hydrated[0].pane_id, pane_env,
        "hydrated pane must reuse the spawn-time DOT_AGENT_DECK_PANE_ID, not allocate_id()"
    );
    assert_eq!(hydrated[0].agent_id, agent_id);

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

// ---------------------------------------------------------------------------
// Mock daemon for the "older daemon (no agent_records)" test.
// ---------------------------------------------------------------------------

/// Mock that mimics an older daemon: replies to ListAgents with the legacy
/// `agents` field only (no `agent_records`). Verifies that a newer client
/// stays forward-compatible — pane hydrates with an allocated id, no panic.
async fn run_legacy_list_server(listener: IpcListener) {
    loop {
        let mut stream = match listener.accept().await {
            Ok(s) => s,
            Err(_) => return,
        };
        tokio::spawn(async move {
            let req = match read_frame(&mut stream).await {
                Ok(Some((KIND_REQ, payload))) => {
                    match serde_json::from_slice::<AttachRequest>(&payload) {
                        Ok(r) => r,
                        Err(_) => return,
                    }
                }
                _ => return,
            };
            match req {
                AttachRequest::ListAgents => {
                    // Older daemons only knew about `agents`. The newer
                    // `agent_records` field must be left at None to model
                    // the legacy wire shape exactly.
                    let resp = AttachResponse {
                        ok: true,
                        agents: Some(vec!["legacy-agent".to_string()]),
                        agent_records: None,
                        ..Default::default()
                    };
                    let _ = write_resp(&mut stream, &resp).await;
                }
                AttachRequest::AttachStream { .. } => {
                    let _ = write_resp(&mut stream, &AttachResponse::ok()).await;
                    loop {
                        match read_frame(&mut stream).await {
                            Ok(None) | Err(_) => break,
                            Ok(Some(_)) => continue,
                        }
                    }
                }
                _ => {
                    let _ = write_resp(&mut stream, &AttachResponse::ok()).await;
                }
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_falls_back_to_allocated_id_for_legacy_daemon() {
    // Backward-compat: a daemon predating this fix returns `agents: Some(..)`
    // with `agent_records: None`. The hydrator must still produce a pane
    // (with a freshly-allocated id, since the daemon doesn't know the
    // original env) without panicking — losing hook routing on reconnect
    // matches the pre-fix behavior, but startup must not regress.
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_mock(&path);
        (dir, path, listener)
    };
    let server_handle = tokio::spawn(async move {
        run_legacy_list_server(listener).await;
    });

    let ctrl = Arc::new(EmbeddedPaneController::new(
        path,
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(
        hydrated.len(),
        1,
        "legacy daemon listing must still hydrate one pane; got {hydrated:?}"
    );
    assert_eq!(hydrated[0].agent_id, "legacy-agent");
    // pane_id must be a parseable u64 (allocate_id output), not the agent id.
    assert!(
        hydrated[0].pane_id.parse::<u64>().is_ok(),
        "legacy fallback should use allocate_id() — got {:?}",
        hydrated[0].pane_id
    );

    drop(ctrl);
    server_handle.abort();
    drop(dir);
}

// ---------------------------------------------------------------------------
// Mock daemon for the "list_agents hangs past timeout" test.
// ---------------------------------------------------------------------------

/// Mock that accepts the ListAgents REQ and never replies. Used to verify
/// the hydration list-call timeout path: the controller must give up and
/// return an empty hydration rather than blocking TUI startup forever.
async fn run_silent_list_server(listener: IpcListener) {
    loop {
        let mut stream = match listener.accept().await {
            Ok(s) => s,
            Err(_) => return,
        };
        tokio::spawn(async move {
            // Read the REQ but never write a RESP. Hold the stream so the
            // client doesn't see an EOF either — purely a hang.
            let _ = read_frame(&mut stream).await;
            std::future::pending::<()>().await;
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_reports_list_agents_timeout() {
    // A daemon that accepts the connection but never answers must not pin
    // TUI startup. The HYDRATE_LIST_TIMEOUT bound in `hydrate_from_daemon`
    // gives up and reports the listing as failed, not as an empty pane set
    // (PR #2660 review, journal/restore/252), so the user can see the
    // dashboard and reconnect.
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_mock(&path);
        (dir, path, listener)
    };
    let server_handle = tokio::spawn(async move {
        run_silent_list_server(listener).await;
    });

    let ctrl = Arc::new(EmbeddedPaneController::new(
        path,
        tokio::runtime::Handle::current(),
    ));

    // Outer guard: even if the timeout regressed, this catches the regression
    // before the test runner's global timeout. HYDRATE_LIST_TIMEOUT is 5s; we
    // give 10s headroom for slow CI.
    let hydrated_result = tokio::time::timeout(Duration::from_secs(10), {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || ctrl.hydrate_from_daemon())
    })
    .await
    .expect("hydrate_from_daemon must not hang past HYDRATE_LIST_TIMEOUT")
    .expect("blocking task should not panic");

    assert!(
        hydrated_result.is_none(),
        "list_agents timeout must surface as a failed listing, not an empty one; got {hydrated_result:?}"
    );

    drop(ctrl);
    server_handle.abort();
    drop(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_skips_agent_that_disappears_between_list_and_attach() {
    // Race coverage: ListAgents reports two ids; AttachStream succeeds for
    // one and fails for the other. The hydrator must skip the failing one
    // and continue with the rest — a single missing agent must not sink the
    // whole rehydration.
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_mock(&path);
        (dir, path, listener)
    };
    let server_handle = tokio::spawn(async move {
        run_partial_attach_server(listener).await;
    });

    let ctrl = Arc::new(EmbeddedPaneController::new(
        path,
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(
        hydrated.len(),
        1,
        "the surviving agent should hydrate; the disappeared one should be skipped — got {hydrated:?}"
    );
    assert_eq!(
        hydrated[0].agent_id, "agent-alive",
        "the kept pane should be the agent that successfully attached"
    );

    drop(ctrl);
    server_handle.abort();
    drop(dir);
}

// ---------------------------------------------------------------------------
// PRD #76 M2.x rehydration FIXUP-2: pane_id_env capture/hydrate validation.
// ---------------------------------------------------------------------------
// These three tests pin the defense-in-depth scrub for caller-supplied
// DOT_AGENT_DECK_PANE_ID values. Without it a buggy/hostile same-user peer
// reaching the attach socket can poison the daemon's stored copy (echoed
// via `agent_records`) or, in the duplicate case, get one rehydrated pane
// to silently overwrite another in `wire_stream_pane`'s HashMap.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_drops_oversize_pane_id_env_at_capture() {
    // 200-char pane id: comfortably above PANE_ID_ENV_MAX_LEN (64). The
    // daemon must store None for this agent's record, and the TUI must
    // hydrate with a freshly-allocated numeric id rather than the poison
    // value — otherwise a near-MAX_FRAME_LEN value could push the
    // cumulative `list_agents` response past the frame cap and break
    // hydration for *every* agent on reconnect.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let oversize: String = "a".repeat(200);
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            env: vec![("DOT_AGENT_DECK_PANE_ID".to_string(), oversize.clone())],
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    // Daemon-side: list_agents must report pane_id_env = None for this id.
    let records = client
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let record = records
        .iter()
        .find(|r| r.id == agent_id)
        .expect("just-spawned agent should be in list");
    assert!(
        record.pane_id_env.is_none(),
        "daemon must scrub oversize pane_id_env; got {:?}",
        record.pane_id_env
    );

    // Client-side: hydrate must produce a numeric (allocate_id) pane id.
    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(hydrated.len(), 1);
    assert_eq!(hydrated[0].agent_id, agent_id);
    assert!(
        hydrated[0].pane_id.parse::<u64>().is_ok(),
        "oversize pane_id_env must fall back to allocate_id() — got {:?}",
        hydrated[0].pane_id
    );
    assert_ne!(
        hydrated[0].pane_id, oversize,
        "the poison value must not surface as a pane id"
    );

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_drops_control_char_pane_id_env_at_capture() {
    // ANSI escape embedded in the pane id: anything outside [a-zA-Z0-9_-]
    // is rejected by `is_valid_pane_id_env`. The daemon stores None and
    // the client hydrates with a fresh numeric id — keeps debug-log output
    // free of injected color codes if anything ever prints a stored value.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let poison = "pane\x1b[31mctl";
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            env: vec![("DOT_AGENT_DECK_PANE_ID".to_string(), poison.to_string())],
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    let records = client
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let record = records
        .iter()
        .find(|r| r.id == agent_id)
        .expect("just-spawned agent should be in list");
    assert!(
        record.pane_id_env.is_none(),
        "daemon must scrub control-char pane_id_env; got {:?}",
        record.pane_id_env
    );

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(hydrated.len(), 1);
    assert!(
        hydrated[0].pane_id.parse::<u64>().is_ok(),
        "control-char pane_id_env must fall back to allocate_id() — got {:?}",
        hydrated[0].pane_id
    );
    assert_ne!(
        hydrated[0].pane_id, poison,
        "the poison value must not surface as a pane id"
    );

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_pane_id_env_is_rejected_at_spawn_time() {
    // CodeRabbit MAJOR (PRD #93 round-9): two agents must never share a
    // `pane_id_env`. A pane-keyed write keys off that string when routing
    // delegate/work-done writes, so a second spawn with the same id
    // would silently misroute every write to whichever `values().find`
    // entry the HashMap iterator happened to visit first.
    //
    // The pre-round-9 contract was looser: the daemon stored both, and
    // the client's `hydrate_from_daemon` deduped by keeping the first
    // reuse and falling the second back to `allocate_id()`. That
    // protected only the hydration HashMap-collision case in
    // `wire_stream_pane`; the delegate/work-done routing remained
    // broken because the daemon had no consistent winner. The new
    // contract: reject at spawn time, where the bad request originates.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let shared_pane_env = "shared-pane-id";
    let agent_a = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            env: vec![(
                "DOT_AGENT_DECK_PANE_ID".to_string(),
                shared_pane_env.to_string(),
            )],
            ..Default::default()
        })
        .await
        .expect("start_agent A should succeed");

    let err = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            env: vec![(
                "DOT_AGENT_DECK_PANE_ID".to_string(),
                shared_pane_env.to_string(),
            )],
            ..Default::default()
        })
        .await
        .expect_err("duplicate pane_id_env spawn must fail");
    let msg = format!("{err}");
    assert!(
        msg.to_lowercase().contains("duplicate"),
        "expected a duplicate-pane-id error, got: {msg}"
    );

    // First agent must survive the rejected duplicate spawn.
    let records = server.registry.agent_records();
    assert_eq!(
        records.iter().filter(|r| r.id == agent_a).count(),
        1,
        "first agent must survive the rejected duplicate spawn"
    );

    let _ = server.registry.close_agent(&agent_a);
}

// ---------------------------------------------------------------------------
// PRD #76 M2.13 fixup F2 — full hydration-path agent_type plumbing.
// ---------------------------------------------------------------------------
// Wire-format tests pin `StartAgent.agent_type` and `AgentRecord.agent_type`
// round-trips in isolation; the placeholder-seeding unit tests pin the
// `AppState` side. This test exercises the *full* path end-to-end so a future
// refactor that breaks any single link (StartAgent → daemon registry →
// AgentRecord → hydrate_from_daemon → HydratedPane → insert_placeholder_session)
// is caught before the dashboard goes back to rendering "No agent" on reconnect.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_preserves_agent_type_end_to_end() {
    // Spawn with an explicit `StartAgentOptions.agent_type = Some(ClaudeCode)`,
    // hydrate, then thread the hydrated value through `insert_placeholder_session`
    // exactly the way `ui.rs` does. The placeholder must end up with
    // `agent_type == ClaudeCode`, not `AgentType::None`.
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            agent_type: Some(AgentType::ClaudeCode),
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(hydrated.len(), 1, "single agent should hydrate as one pane");
    let h = &hydrated[0];
    assert_eq!(h.agent_id, agent_id);
    assert_eq!(
        h.agent_type,
        Some(AgentType::ClaudeCode),
        "hydrated pane must carry the StartAgent-supplied agent_type, \
         not None — got {:?}",
        h.agent_type
    );

    // Mirror `ui.rs` hydration: register the pane and seed the placeholder
    // with `h.agent_type`. Without M2.13 wiring this collapses to None.
    let mut state = AppState::default();
    state.register_pane(h.pane_id.clone());
    state.insert_placeholder_session(
        h.pane_id.clone(),
        h.cwd.clone(),
        h.agent_type.clone(),
        Some(h.agent_id.clone()),
    );

    let session = state
        .sessions
        .values()
        .find(|s| s.pane_id.as_deref() == Some(h.pane_id.as_str()))
        .expect("placeholder session must exist for the hydrated pane");
    assert_eq!(
        session.agent_type,
        AgentType::ClaudeCode,
        "placeholder session must inherit the daemon-recorded agent_type — \
         got {:?}",
        session.agent_type
    );

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

// PRD #76 M2.13: the wire field is an enum; a serde rename or variant
// addition that breaks `OpenCode` round-trip would slip past the
// ClaudeCode-only end-to-end test above. Re-run the same hydration chain
// with `OpenCode` so any single-variant regression in `AgentRecord.agent_type`
// (or downstream plumbing) fails loudly on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_preserves_agent_type_end_to_end_opencode() {
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            agent_type: Some(AgentType::OpenCode),
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(hydrated.len(), 1);
    let h = &hydrated[0];
    assert_eq!(h.agent_id, agent_id);
    assert_eq!(
        h.agent_type,
        Some(AgentType::OpenCode),
        "hydrated pane must carry the OpenCode agent_type, not None — got {:?}",
        h.agent_type
    );

    let mut state = AppState::default();
    state.register_pane(h.pane_id.clone());
    state.insert_placeholder_session(
        h.pane_id.clone(),
        h.cwd.clone(),
        h.agent_type.clone(),
        Some(h.agent_id.clone()),
    );

    let session = state
        .sessions
        .values()
        .find(|s| s.pane_id.as_deref() == Some(h.pane_id.as_str()))
        .expect("placeholder session must exist for the hydrated pane");
    assert_eq!(
        session.agent_type,
        AgentType::OpenCode,
        "placeholder session must inherit the daemon-recorded OpenCode \
         agent_type — got {:?}",
        session.agent_type
    );

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

/// Symptom 2 regression
/// (`.dot-agent-deck/agent-card-lifecycle-bugs.md`): a role whose daemon
/// agent has died (e.g., a `clear = false` `release` agent that runs
/// through its workflow and exits cleanly) is absent from
/// `agent_records()` on reconnect. The TUI's hydration partition
/// therefore receives sparse role slots — the bucket has one fewer
/// entry than the orchestration config declares. Pre-fix the missing
/// role's slot disappeared from the rebuilt orchestration tab
/// entirely.
///
/// This test pins the fix end-to-end at the integration boundary the
/// real reconnect path uses:
///   1. Spawn 5 orchestration role agents through `DaemonClient`,
///      mirroring the production `.dot-agent-deck.toml` layout
///      (orchestrator + coder + reviewer + auditor + release).
///   2. Kill the LAST agent (`release`-equivalent) the same way a
///      `clear = false` agent exiting cleanly would die — its
///      registry entry is pruned, `list_agents` no longer reports
///      it.
///   3. Hydrate. Verify `hydrate_from_daemon` returns 4 panes (the
///      live ones) — that's the underlying state the fix has to cope
///      with.
///   4. Build a `Vec<Option<String>>` of length 5 the way the
///      hydration loop in `ui.rs` does (one `Some(pane_id)` per
///      hydrated role slot, the dead role's slot is `None`).
///   5. Call `fill_dead_slots_with_placeholders` and assert every
///      slot now carries a non-empty id, the dead one is the
///      deterministic synthetic id, and a placeholder session has
///      been seeded so the orchestration tab's card filter
///      (`pane_id ∈ role_pane_ids`) finds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dead_role_stays_visible_on_reconnect_as_placeholder_card() {
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let orchestration_name = "tdd-cycle";
    // Issue #463: the daemon refuses an orchestration membership without its
    // per-tab token, so every role carries the tab's one token.
    const ORCHESTRATION_ID: &str = "orch-tdd-cycle-0";
    let cwd = server._dir.path().to_string_lossy().into_owned();
    let role_names = ["orchestrator", "coder", "reviewer", "auditor", "release"];
    let mut spawned_ids: Vec<String> = Vec::new();
    for (role_index, role_name) in role_names.iter().enumerate() {
        let pane_env = format!("pane-{role_name}");
        let id = client
            .start_agent(StartAgentOptions {
                command: Some(SLEEPS.to_string()),
                cwd: Some(cwd.clone()),
                display_name: Some((*role_name).to_string()),
                env: vec![("DOT_AGENT_DECK_PANE_ID".to_string(), pane_env)],
                tab_membership: Some(TabMembership::Orchestration {
                    name: orchestration_name.to_string(),
                    role_index,
                    role_name: (*role_name).to_string(),
                    is_start_role: role_index == 0,
                    orchestration_cwd: Some(cwd.clone()),
                    display_title: None,
                    orchestration_id: Some(ORCHESTRATION_ID.to_string()),
                }),
                ..Default::default()
            })
            .await
            .expect("start_agent should succeed");
        spawned_ids.push(id);
    }

    // Kill the LAST role (`release`-equivalent). Matches the
    // production failure mode: an agent that exits cleanly (or that
    // the user explicitly closed) is pruned from `agent_records()`
    // and disappears from `list_agents`.
    let release_id = spawned_ids.last().unwrap().clone();
    server
        .registry
        .close_agent(&release_id)
        .expect("close_agent for release should succeed");

    // Hydrate. Confirms the precondition the fix has to cope with:
    // only 4 panes are returned even though the orchestration
    // declares 5.
    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(
        hydrated.len(),
        4,
        "release agent was closed, so only 4 of 5 should hydrate; \
         got {hydrated:?}"
    );

    // Build `role_pane_ids` the way the hydration loop does. We map
    // each surviving role into its slot by role_index.
    let mut role_pane_ids: Vec<Option<String>> = vec![None; role_names.len()];
    for h in &hydrated {
        if let Some(TabMembership::Orchestration { role_index, .. }) = &h.tab_membership {
            role_pane_ids[*role_index] = Some(h.pane_id.clone());
        }
    }
    assert!(
        role_pane_ids[4].is_none(),
        "role_index 4 must be the dead slot"
    );

    // Apply the fix: every dead slot gets a synthetic id and a
    // placeholder session is seeded so the orchestration tab keeps
    // the role's card visible.
    let mut state = AppState::default();
    // Seed placeholders for the live hydrated panes too — mirrors the
    // hydration loop's normal path so the post-fix AppState looks like
    // the real run_tui's would.
    for h in &hydrated {
        state.register_pane(h.pane_id.clone());
        state.insert_placeholder_session(
            h.pane_id.clone(),
            h.cwd.clone(),
            h.agent_type.clone(),
            Some(h.agent_id.clone()),
        );
    }
    // The tab's routing identity is what namespaces the synthetic dead-slot id
    // (PRD #140 review).
    let identity = OrchestrationIdentity {
        id: ORCHESTRATION_ID.to_string(),
        name: orchestration_name.to_string(),
    };
    fill_dead_slots_with_placeholders(&mut role_pane_ids, &identity, &cwd, &mut state);

    // Every role slot is now filled.
    assert!(
        role_pane_ids.iter().all(Option::is_some),
        "all 5 role slots must have a pane id after the dead-slot fill; \
         got {role_pane_ids:?}"
    );
    let dead_id = role_pane_ids[4].as_deref().unwrap();
    assert_eq!(
        dead_id,
        dead_slot_pane_id(&identity, 4),
        "dead slot id must be the deterministic synthetic"
    );
    assert!(is_dead_slot_pane_id(dead_id));

    // The placeholder session backing the dead slot exists, has the
    // 'No agent' shape, and would be picked up by the orchestration
    // tab's card-filter (`pane_id ∈ role_pane_ids`).
    let dead_session = state
        .sessions
        .values()
        .find(|s| s.pane_id.as_deref() == Some(dead_id))
        .expect("dead-slot placeholder session must exist in AppState");
    assert_eq!(dead_session.agent_type, AgentType::None);

    // And we end up with one session per role — five total, not
    // four. Pre-fix this would have been four.
    let cards_per_pane: Vec<&str> = role_pane_ids
        .iter()
        .filter_map(|p| p.as_deref())
        .filter(|pid| {
            state
                .sessions
                .values()
                .any(|s| s.pane_id.as_deref() == Some(*pid))
        })
        .collect();
    assert_eq!(
        cards_per_pane.len(),
        5,
        "exactly one card must exist per role slot; got {cards_per_pane:?}"
    );

    drop(ctrl);
    // Clean up surviving agents so the test doesn't leak the `sleep 30`
    // children.
    for id in &spawned_ids[..spawned_ids.len() - 1] {
        let _ = server.registry.close_agent(id);
    }
}

// ---------------------------------------------------------------------------
// PRD #140 M3.1 — detach/reattach of two same-`(name, cwd)` orchestration tabs.
// ---------------------------------------------------------------------------
// Synthetic tier on purpose: the assertion is about a HYDRATION ROUND TRIP
// (does the daemon echo carry the per-tab token far enough for the TUI to
// rebuild two tabs?), not about anything an LLM does. Real agents would add
// cost and flake without touching the code under test. The PTY e2e
// (`orchestration/route/001`) covers the live two-tab case with real agents but
// never detaches, which is exactly the gap this fills.
//
// The path driven here is the production one end to end: `start_agent` stores
// `TabMembership` on the daemon's `AgentRecord` → `hydrate_from_daemon` reads it
// back over the attach socket via `ListAgents` (through
// `validate_tab_membership`) → `partition_hydrated_panes` buckets by
// `OrchestrationIdentity` → `resolve_orch_config_for_hydration` /
// `synthesize_from_bucket_metadata` rebuilds each bucket's config →
// `open_orchestration_tab_with_existing_role_panes` builds the tab.
//
// Written as a sync `#[test]` driving an explicit runtime for the same reason as
// `restore_007` above: the linkage-check scanner only recognises a plain `fn`
// after a `#[spec(...)]`.

/// Scenario: Spawn two orchestration tabs' worth of role agents
/// (`orchestrator` + `coder` each) on a warm daemon with byte-identical
/// orchestration `name` and `orchestration_cwd`, told apart only by their
/// per-tab `orchestration_id`, then detach and reattach by hydrating a fresh
/// controller. Asserts the reattach rebuilds the two pairs as TWO distinct
/// orchestration tabs with disjoint role panes (each keeping its own routing
/// group), and that a dead role slot in each tab mints its own placeholder card
/// instead of the two tabs aliasing one.
#[spec("orchestration/route/002")]
#[test]
fn route_002_reattach_rebuilds_two_same_cwd_orchestration_tabs() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(route_002_reattach_rebuilds_two_same_cwd_orchestration_tabs_inner());
}

async fn route_002_reattach_rebuilds_two_same_cwd_orchestration_tabs_inner() {
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    // ONE orchestration name, ONE directory — the ambiguity the PRD is about.
    let orchestration_name = "route-iso";
    let cwd = server._dir.path().to_string_lossy().into_owned();
    let role_names = ["orchestrator", "coder"];
    // Tab A and Tab B carry distinct per-tab tokens. Issue #463: there used to
    // be a third, token-less pair standing in for a client that predates PRD
    // #140; the daemon now refuses that start (`orchestration/identity/011`).
    //
    // Issue #555: the two tokened tabs carry distinct run TITLES, as the
    // `Ctrl+n` form's `<folder>-orchestrator-N` suggestion gives them. Two tabs
    // under one resolved title in one directory are two indistinguishable tab
    // labels, which the daemon now refuses; what this test is about is the
    // per-tab token, and the titles are no part of the identity it checks.
    let tabs: [(&str, &str, &str); 2] = [
        ("a", "orch-inst-aaaa1111", "route-iso-orchestrator-1"),
        ("b", "orch-inst-bbbb2222", "route-iso-orchestrator-2"),
    ];

    let mut spawned_ids: Vec<String> = Vec::new();
    for (tab_tag, orchestration_id, display_title) in tabs {
        for (role_index, role_name) in role_names.iter().enumerate() {
            let id = client
                .start_agent(StartAgentOptions {
                    command: Some(SLEEPS.to_string()),
                    cwd: Some(cwd.clone()),
                    display_name: Some(format!("{tab_tag}-{role_name}")),
                    env: vec![(
                        "DOT_AGENT_DECK_PANE_ID".to_string(),
                        format!("pane-{tab_tag}-{role_name}"),
                    )],
                    tab_membership: Some(TabMembership::Orchestration {
                        name: orchestration_name.to_string(),
                        role_index,
                        role_name: (*role_name).to_string(),
                        is_start_role: role_index == 0,
                        orchestration_cwd: Some(cwd.clone()),
                        display_title: Some(display_title.to_string()),
                        orchestration_id: Some(orchestration_id.to_string()),
                    }),
                    ..Default::default()
                })
                .await
                .expect("start_agent should succeed");
            spawned_ids.push(id);
        }
    }

    // ---- Detach + reattach: a FRESH controller hydrating from the warm daemon.
    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(
        hydrated.len(),
        4,
        "all four role panes across the two tabs should hydrate; got {hydrated:?}"
    );

    // The token survived the daemon echo + `validate_tab_membership` on every
    // pane — the precondition for the partition to tell the tabs apart at all.
    for h in &hydrated {
        let Some(TabMembership::Orchestration {
            orchestration_id, ..
        }) = &h.tab_membership
        else {
            panic!("hydrated pane lost its Orchestration tab membership: {h:?}");
        };
        let expected = if h.pane_id.starts_with("pane-a-") {
            Some("orch-inst-aaaa1111".to_string())
        } else {
            Some("orch-inst-bbbb2222".to_string())
        };
        assert_eq!(
            *orchestration_id, expected,
            "pane {} must round-trip its own orchestration_id",
            h.pane_id
        );
    }

    // ---- Partition: the reattach's tab-reconstruction decision.
    let partition = partition_hydrated_panes(&hydrated);
    assert!(
        partition.dashboard_pane_ids.is_empty(),
        "no orchestration role pane should fall through to the dashboard; got {:?}",
        partition.dashboard_pane_ids
    );
    assert_eq!(
        partition.orchestration_buckets.len(),
        2,
        "two tokened tabs must rebuild as TWO buckets (not one merged bucket of \
         four panes); got {:?}",
        partition
            .orchestration_buckets
            .iter()
            .map(|b| (b.orchestration_id.clone(), b.role_slots.len()))
            .collect::<Vec<_>>()
    );

    let bucket_for = |token: &str| {
        partition
            .orchestration_buckets
            .iter()
            .find(|b| b.orchestration_id == token)
            .unwrap_or_else(|| panic!("no bucket for orchestration_id {token:?}"))
    };
    let bucket_a = bucket_for("orch-inst-aaaa1111");
    let bucket_b = bucket_for("orch-inst-bbbb2222");

    for (label, bucket) in [("A", bucket_a), ("B", bucket_b)] {
        // Same name, same cwd across both — the identity is doing the work,
        // not the tuple.
        assert_eq!(bucket.orchestration_name, orchestration_name);
        assert_eq!(bucket.cwd, cwd);
        assert_eq!(
            bucket.role_slots.len(),
            2,
            "tab {label} must keep BOTH of its own role panes; got {:?}",
            bucket.role_slots
        );
    }

    // Each bucket owns its own panes — the merge failure mode (one tab holding
    // all four tokened panes while the other is orphaned) is excluded.
    let panes_of = |bucket: &dot_agent_deck::ui::OrchestrationHydrationBucket| {
        let mut ids: Vec<String> = bucket
            .role_slots
            .iter()
            .map(|s| s.pane_id.clone())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(
        panes_of(bucket_a),
        vec![
            "pane-a-coder".to_string(),
            "pane-a-orchestrator".to_string()
        ]
    );
    assert_eq!(
        panes_of(bucket_b),
        vec![
            "pane-b-coder".to_string(),
            "pane-b-orchestrator".to_string()
        ]
    );

    // The routing group each rebuilt tab retains: distinct for the two tabs.
    assert_ne!(
        bucket_a.identity(),
        bucket_b.identity(),
        "the two tokened tabs must remain distinct routing groups after reattach"
    );

    // ---- Rebuild the tabs, exactly as the hydration loop in `ui.rs` does.
    let mut tab_manager = dot_agent_deck::tab::TabManager::new(ctrl.clone());
    for bucket in &partition.orchestration_buckets {
        // `None` local config → the config is synthesised from the bucket's own
        // role metadata, the remote-reconnect path.
        let orch_config = resolve_orch_config_for_hydration(None, bucket);
        assert_eq!(
            orch_config.roles.len(),
            2,
            "synthesised config must carry both roles; got {orch_config:?}"
        );
        let mut role_pane_ids: Vec<Option<String>> = vec![None; orch_config.roles.len()];
        for slot in &bucket.role_slots {
            role_pane_ids[slot.role_index] = Some(slot.pane_id.clone());
        }
        tab_manager
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config,
                &bucket.cwd,
                role_pane_ids,
                bucket.display_title.as_deref(),
                Some(bucket.orchestration_id.as_str()),
            )
            .expect("rebuilding an orchestration tab from its bucket should succeed");
    }

    // Two orchestration tabs (plus the dashboard), each owning its own two
    // role panes and nothing else.
    let orchestration_tabs: Vec<&dot_agent_deck::tab::Tab> = tab_manager
        .tabs()
        .iter()
        .filter(|t| matches!(t, dot_agent_deck::tab::Tab::Orchestration { .. }))
        .collect();
    assert_eq!(
        orchestration_tabs.len(),
        2,
        "reattach must rebuild two distinct orchestration tabs"
    );
    for pane_id in [
        "pane-a-orchestrator",
        "pane-a-coder",
        "pane-b-orchestrator",
        "pane-b-coder",
    ] {
        let owning: Vec<usize> = tab_manager
            .tabs()
            .iter()
            .enumerate()
            .filter(|(_, t)| match t {
                dot_agent_deck::tab::Tab::Orchestration { role_pane_ids, .. } => {
                    role_pane_ids.iter().any(|p| p == pane_id)
                }
                _ => false,
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            owning.len(),
            1,
            "pane {pane_id} must belong to exactly one rebuilt tab; got tabs {owning:?}"
        );
    }

    // ---- PRD #140 review (B): a dead role slot must not alias across the two
    // partitioned tabs. Both tabs' `coder` role dies (a `clear = false` worker
    // that exited cleanly is absent from `list_agents`), so each tab rebuilds
    // with role_index 1 empty. Pre-fix the synthetic id was namespaced by
    // `(cwd, orchestration_name)` alone, so both tabs minted the SAME id and
    // their two distinct dead roles shared ONE placeholder card.
    let mut state = AppState::default();
    let mut dead_ids: Vec<String> = Vec::new();
    for bucket in [bucket_a, bucket_b] {
        let mut role_pane_ids: Vec<Option<String>> =
            vec![Some(format!("{}-orchestrator", bucket.cwd)), None];
        fill_dead_slots_with_placeholders(
            &mut role_pane_ids,
            &bucket.identity(),
            &bucket.cwd,
            &mut state,
        );
        let dead_id = role_pane_ids[1]
            .clone()
            .expect("the dead role slot must be filled with a synthetic id");
        assert!(is_dead_slot_pane_id(&dead_id));
        dead_ids.push(dead_id);
    }
    assert_ne!(
        dead_ids[0], dead_ids[1],
        "two partitioned same-(name, cwd) tabs must mint DISTINCT dead-slot ids"
    );
    let placeholder_cards = state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref().is_some_and(is_dead_slot_pane_id))
        .count();
    assert_eq!(
        placeholder_cards, 2,
        "each partitioned tab's dead role needs its OWN placeholder card"
    );

    drop(tab_manager);
    drop(ctrl);
    for id in &spawned_ids {
        let _ = server.registry.close_agent(id);
    }
}

// ---------------------------------------------------------------------------
// Issue #960 — a DISPATCHED orchestration's run-identifying tab label across a
// detach/reattach.
// ---------------------------------------------------------------------------
// Same tier and the same production chain as `route_002` above, driven from the
// other end: instead of hand-building the `TabMembership` a producer stamps,
// this starts at the REAL producer — `crate::spawn::spawn`, the primitive
// `dot-agent-deck dispatch` and the scheduler both call — and
// asks whether the label it paints live is the label a reattach comes back
// under.
//
// That question had no coverage anywhere, and it is how #960 shipped:
// `tab.rs`'s `orchestration_010_reattach_preserves_user_title` hand-feeds a
// title straight into `open_orchestration_tab_with_existing_role_panes`, so it
// never exercises a producer at all, and every orchestration fixture in this
// file used `display_title: None`, so the field was never observed surviving
// anything. `surface_spawned_orchestration` computed the title and put it on
// the transient `OrchestrationSurface` broadcast ALONE while the role loop
// stamped `display_title: None`; nothing persists a broadcast, so the live tab
// read `mixed · issue-950` and the reattached one read bare `mixed`.
//
// Four orchestration runs in one reattach, because the interesting claim is a
// comparison rather than a single label:
//   * `dispatch-team` — DISPATCHED into a worktree-shaped dir whose basename
//     differs from the orchestration name. The defect's own case.
//   * `interactive-team` — the CONTROL: the membership shape `tab.rs` stamps
//     for a `Ctrl+n` orchestration, which has carried its title since #158. It
//     passed before this fix and must keep passing, so a future regression says
//     WHICH producer broke rather than just "titles are lost".
//   * `dispatch-team` AGAIN, into the same dir while the first run is live —
//     issue #1339: the derived title names only the orchestration and the
//     directory, so the second run derived the first's label byte for byte.
//     The daemon now admits it under the first free suffix. This leg is why
//     the server here carries the daemon's REAL `AppState`, shared with the
//     spawn primitive: the title record both consult lives there.
//   * `bare-team` — DISPATCHED into a dir whose basename EQUALS the name, so
//     there is genuinely no per-run identity to add. The canonical name is the
//     right answer here, and this is the leg that fails if the fix ever stamps
//     `Some("")` (which both the hydration fallback and
//     `validate_tab_membership` read as "no title") instead of `None`.
//
// Written as a sync `#[test]` driving an explicit runtime for the same reason as
// `route_002` and `restore_007`: the linkage-check scanner only recognises a
// plain `fn` after a `#[spec(...)]`.

/// Surfaces a spawn failure that would otherwise be invisible — the assertions
/// below would report a missing tab rather than the reason for it.
struct LoudNotifier;
impl dot_agent_deck::scheduler::Notifier for LoudNotifier {
    fn notify(&self, event: dot_agent_deck::scheduler::NotifyEvent) {
        eprintln!("[spawn notifier] {event:?}");
    }
}

/// A two-role orchestration config whose roles are `sleep` stand-ins: enough to
/// hold a pane open through the reattach, and nothing else.
fn dispatch_orchestration_config(name: &str) -> String {
    format!(
        "[[orchestrations]]\nname = \"{name}\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"{SLEEPS}\"\nstart = true\n\n\
         [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"{SLEEPS}\"\n"
    )
}

/// Bring an orchestration up through the daemon's own dispatch primitive, from
/// a config on disk at `dir` — the shape `dot-agent-deck dispatch` resolves.
async fn dispatch_orchestration(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &tokio::sync::broadcast::Sender<BroadcastMsg>,
    dir: &Path,
    name: &str,
) -> dot_agent_deck::spawn::SpawnHandle {
    std::fs::create_dir_all(dir).expect("create the dispatched orchestration's cwd");
    std::fs::write(
        dir.join(".dot-agent-deck.toml"),
        dispatch_orchestration_config(name),
    )
    .expect("write the dispatched orchestration's config");
    approve(dir);
    dot_agent_deck::spawn::spawn(
        dot_agent_deck::spawn::SpawnRequest {
            repository: None,
            work_id: None,
            task_name: format!("dispatch-{name}"),
            working_dir: dir.to_string_lossy().into_owned(),
            command: None,
            prompt: "coordinate the team".to_string(),
            // The config on disk decides, exactly as a real dispatch does.
            resolved_target: None,
            compose_orchestrator_context: Some(
                dot_agent_deck::orchestrator_context::Attendance::Unattended,
            ),
            seed_reason: None,
        },
        registry,
        &LoudNotifier,
        Some(event_tx),
        // The scheduler setting: the prompt-delivery wait runs
        // detached, so this returns as soon as every role is spawned and
        // registered.
        true,
        // The daemon's own state, as every production caller passes it: where
        // the role maps and the run-title record live.
        Some(state),
    )
    .await
    .unwrap_or_else(|e| panic!("the dispatch spawn primitive must bring `{name}` up: {e:?}"))
}

/// Scenario: dispatch an orchestration through the daemon's own spawn primitive
/// into a worktree-shaped directory (`dispatch-team` in `.../repo-dispatch-960`), then
/// detach and reattach by hydrating a fresh controller from the warm daemon.
/// Asserts the rebuilt tab comes back under the run-identifying label the live
/// broadcast painted (`dispatch-team · repo-dispatch-960`) rather than the bare config
/// name, that a second live run of the same orchestration in the same directory
/// comes back as a tab whose label can be told apart from the first's
/// (`dispatch-team · repo-dispatch-960 · 2`, issue #1339), alongside a `Ctrl+n`-shaped
/// control that must keep its own title and a dispatch with genuinely no
/// per-run identity that must still fall back to the canonical name.
#[spec("orchestration/dispatch/005")]
#[test]
fn dispatch_005_a_dispatched_orchestration_keeps_its_tab_label_across_reattach() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(
        dispatch_005_a_dispatched_orchestration_keeps_its_tab_label_across_reattach_inner(),
    );
}

async fn dispatch_005_a_dispatched_orchestration_keeps_its_tab_label_across_reattach_inner() {
    child_lifetime_bound::arm();
    // Issue #1339: served with the daemon's REAL `AppState`, shared between the
    // attach handler and the spawn primitive exactly as `run_daemon_with` shares
    // it — the run-title record both paths consult lives there, and the empty
    // dummy state `serve_attach` hands its handler would hide every interaction
    // between them.
    let registry = Arc::new(AgentPtyRegistry::new());
    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    let (dir, path, handle) = start_server_with_state(registry.clone(), state.clone()).await;
    let client = DaemonClient::new(path.clone());

    // The spawn primitive's own broadcast, subscribed BEFORE any spawn so the
    // live `OrchestrationSurface` cannot be missed. This is the transient
    // channel `surface_one_orchestration` paints the live tab from — the one
    // half of the disagreement #960 is about.
    let (event_tx, mut event_rx) = tokio::sync::broadcast::channel::<BroadcastMsg>(256);

    // ---- Producer 1: a DISPATCH whose cwd basename is its per-run identity.
    // `repo-dispatch-960` stands in for the worktree `dispatch` creates.
    let dispatch_cwd = dir.path().join("repo-dispatch-960");
    let dispatched =
        dispatch_orchestration(&registry, &state, &event_tx, &dispatch_cwd, "dispatch-team").await;
    let expected_dispatch_title = "dispatch-team · repo-dispatch-960";

    // ---- Producer 1 again (issue #1339): a SECOND run of the same
    // orchestration into the same directory while the first is still live —
    // two schedules firing one repo's orchestration, or one fresh-tab schedule
    // firing again before its last run finished. Its derived title is
    // byte-identical to the first's, so unless the daemon admits it under a
    // title of its own the tab strip shows two tabs nobody can tell apart.
    let rerun =
        dispatch_orchestration(&registry, &state, &event_tx, &dispatch_cwd, "dispatch-team").await;
    let expected_rerun_title = "dispatch-team · repo-dispatch-960 · 2";

    // ---- Producer 2: a DISPATCH with nothing to add — the cwd basename IS the
    // orchestration name, so the canonical name is already the whole identity.
    let bare_cwd = dir.path().join("bare-team");
    let bare = dispatch_orchestration(&registry, &state, &event_tx, &bare_cwd, "bare-team").await;

    // ---- Producer 3 (the CONTROL): the membership shape `tab.rs` stamps on
    // every role pane of an interactive `Ctrl+n` orchestration, title included.
    let interactive_cwd = dir
        .path()
        .join("interactive")
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(&interactive_cwd).expect("create the control's cwd");
    let interactive_title = "My Custom Run";
    let mut interactive_ids: Vec<String> = Vec::new();
    for (role_index, role_name) in ["orchestrator", "coder"].iter().enumerate() {
        let id = client
            .start_agent(StartAgentOptions {
                command: Some(SLEEPS.to_string()),
                cwd: Some(interactive_cwd.clone()),
                display_name: Some((*role_name).to_string()),
                env: vec![(
                    "DOT_AGENT_DECK_PANE_ID".to_string(),
                    format!("pane-interactive-{role_name}"),
                )],
                tab_membership: Some(TabMembership::Orchestration {
                    name: "interactive-team".to_string(),
                    role_index,
                    role_name: (*role_name).to_string(),
                    is_start_role: role_index == 0,
                    orchestration_cwd: Some(interactive_cwd.clone()),
                    display_title: Some(interactive_title.to_string()),
                    orchestration_id: Some("orch-inst-interactive".to_string()),
                }),
                ..Default::default()
            })
            .await
            .expect("the control's role panes must start");
        interactive_ids.push(id);
    }

    // ---- What the LIVE tabs were labelled: the broadcasts the spawn primitive
    // published, read through the same `validate_orchestration_surface` gate the
    // TUI applies before painting them. Kept in arrival order, per run: two runs
    // of one orchestration share its name.
    let mut surfaces: Vec<(String, Option<String>)> = Vec::new();
    while let Ok(msg) = event_rx.try_recv() {
        if let BroadcastMsg::OrchestrationSurface(surface) = msg
            && let Some(surface) =
                dot_agent_deck::agent_pty::validate_orchestration_surface(surface)
        {
            surfaces.push((surface.name.clone(), surface.display_title.clone()));
        }
    }
    let surfaced = |name: &str| -> Vec<Option<String>> {
        surfaces
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, t)| t.clone())
            .collect()
    };
    assert_eq!(
        surfaced("dispatch-team"),
        vec![
            Some(expected_dispatch_title.to_string()),
            Some(expected_rerun_title.to_string()),
        ],
        "the first run must carry the run-identifying label, and a second live run of the \
         same orchestration in the same directory a label of its OWN — identical live labels \
         are issue #1339; surfaces = {surfaces:?}"
    );
    assert_eq!(
        surfaced("bare-team"),
        vec![None],
        "a dispatch whose cwd basename equals its name has no per-run identity to \
         add, so the live surface must carry no title at all — an empty `Some` \
         would defeat the fallback rather than replace it; surfaces = {surfaces:?}"
    );

    // ---- Detach + reattach: a FRESH controller hydrating from the warm daemon.
    let ctrl = Arc::new(EmbeddedPaneController::new(
        path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(
        hydrated.len(),
        8,
        "all eight role panes across the four orchestration runs should hydrate; got {hydrated:?}"
    );

    // The field that actually survives the round trip, per pane: the daemon
    // echoed each role's `TabMembership` back through `ListAgents` and
    // `validate_tab_membership`. Pre-fix every DISPATCHED pane arrived here with
    // `None` — the producer bug, observed one layer below the label.
    for (run, expected) in [
        (&dispatched, expected_dispatch_title),
        (&rerun, expected_rerun_title),
    ] {
        for pane_id in run.agents.iter().map(|a| a.pane_id.clone()) {
            let pane = hydrated
                .iter()
                .find(|h| h.pane_id == pane_id)
                .unwrap_or_else(|| panic!("dispatched role pane {pane_id} did not hydrate"));
            let Some(TabMembership::Orchestration { display_title, .. }) = &pane.tab_membership
            else {
                panic!(
                    "dispatched role pane {pane_id} lost its Orchestration membership: {pane:?}"
                );
            };
            assert_eq!(
                display_title.as_deref(),
                Some(expected),
                "EVERY role pane of a dispatched orchestration must carry its run's title, not \
                 just whichever one happens to be alive: the partition keeps the first \
                 non-`None` value it sees, so a title on only some panes is lost as soon as \
                 those exit (pane {pane_id})"
            );
        }
    }

    // ---- Partition: the reattach's tab-reconstruction decision.
    let partition = partition_hydrated_panes(&hydrated);
    assert!(
        partition.dashboard_pane_ids.is_empty(),
        "no orchestration role pane should fall through to the dashboard; got {:?}",
        partition.dashboard_pane_ids
    );
    assert_eq!(
        partition.orchestration_buckets.len(),
        4,
        "the four orchestration runs must rebuild as four buckets; got {:?}",
        partition
            .orchestration_buckets
            .iter()
            .map(|b| (b.orchestration_name.clone(), b.display_title.clone()))
            .collect::<Vec<_>>()
    );

    // ---- Rebuild the tabs, exactly as the hydration loop in `ui.rs` does.
    // `None` local config → synthesised from the bucket's own role metadata, the
    // remote-reconnect path; the title argument is independent of that choice,
    // and the FALLBACK it guards is the harsher one here (the synthesised
    // config's name).
    let mut tab_manager = dot_agent_deck::tab::TabManager::new(ctrl.clone());
    let mut labels: Vec<(String, String)> = Vec::new();
    for bucket in &partition.orchestration_buckets {
        let orch_config = resolve_orch_config_for_hydration(None, bucket);
        let mut role_pane_ids: Vec<Option<String>> = vec![None; orch_config.roles.len()];
        for slot in &bucket.role_slots {
            role_pane_ids[slot.role_index] = Some(slot.pane_id.clone());
        }
        let (tab_index, _) = tab_manager
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config,
                &bucket.cwd,
                role_pane_ids,
                bucket.display_title.as_deref(),
                Some(bucket.orchestration_id.as_str()),
            )
            .expect("rebuilding an orchestration tab from its bucket should succeed");
        labels.push((
            bucket.orchestration_name.clone(),
            tab_manager.tab_labels()[tab_index].clone(),
        ));
    }
    let labelled = |name: &str| -> Vec<String> {
        let mut found: Vec<String> = labels
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, l)| l.clone())
            .collect();
        found.sort();
        found
    };

    // ---- The user-visible claims, on the tab strip the user reads.
    let dispatch_labels = labelled("dispatch-team");
    assert_eq!(
        dispatch_labels.len(),
        2,
        "both live runs of `dispatch-team` must come back as tabs; labels = {labels:?}"
    );
    assert_ne!(
        dispatch_labels[0], dispatch_labels[1],
        "issue #1339: two live runs of one orchestration in one directory must not come back \
         as two tabs whose labels cannot be told apart. labels = {labels:?}"
    );
    assert_eq!(
        dispatch_labels,
        vec![
            expected_dispatch_title.to_string(),
            expected_rerun_title.to_string()
        ],
        "the label each live surface painted must survive a detach/reattach. Bare \
         `dispatch-team` here is issue #960: with N concurrent dispatches every tab \
         reattaches under the SAME label and the tab strip stops saying which run is \
         which. labels = {labels:?}"
    );
    assert_eq!(
        labelled("interactive-team"),
        vec![interactive_title.to_string()],
        "the CONTROL: the interactive `Ctrl+n` producer has carried its title since #158 \
         and must keep doing so — a failure HERE means the hydration side broke, not the \
         dispatch producer. labels = {labels:?}"
    );
    assert_eq!(
        labelled("bare-team"),
        vec!["bare-team".to_string()],
        "`resolve_orchestration_name` stays the FALLBACK: a dispatch with no per-run \
         identity to add is correctly labelled with its canonical name. labels = {labels:?}"
    );

    drop(tab_manager);
    drop(ctrl);
    for id in dispatched
        .agents
        .iter()
        .chain(rerun.agents.iter())
        .chain(bare.agents.iter())
        .map(|a| a.id.clone())
        .chain(interactive_ids)
    {
        let _ = registry.close_agent(&id);
    }
    handle.abort();
}

// ---------------------------------------------------------------------------
// PRD #104 R1 (reviewer): the M4 reproducer in `tests/snapshot_replay_dims.rs`
// pins `parser_init_dims` in isolation, but a regression that swapped the
// helper out for hard-coded `24, 80` at the `hydrate_from_daemon` call-site
// would still pass that test (it only proves the helper itself is correct).
//
// This test exercises the actual call-site: spawn a real agent at 40×120 on
// the in-process daemon, hydrate via `EmbeddedPaneController::hydrate_from_daemon`,
// and assert the pane's vt100 parser is sized to the daemon-reported dims.
// A regression that re-introduces the hard-coded fall-back would fail here
// even if `parser_init_dims` itself stayed correct.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_sizes_parser_to_daemon_reported_pty_dims() {
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    // Daemon-side spawn at non-default 40×120. Pre-PRD the client's parser
    // would have been built at 24×80 regardless; the fix wires `record.rows`
    // / `record.cols` through `parser_init_dims` into `vt100::Parser::new`.
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            rows: 40,
            cols: 120,
            ..Default::default()
        })
        .await
        .expect("start_agent should succeed");

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));

    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(hydrated.len(), 1, "single agent should hydrate as one pane");
    let pane_id = hydrated[0].pane_id.clone();

    let screen = ctrl
        .get_screen(&pane_id)
        .expect("hydrated pane must expose its vt100 parser");
    let size = {
        let parser = screen.lock().unwrap();
        dot_agent_deck::vt_grid::size(parser.screen())
    };
    assert_eq!(
        size,
        (40, 120),
        "PRD #104 R1: hydrate_from_daemon must size the parser to AgentRecord.rows/cols, \
         not the pre-PRD hard-coded 24×80 placeholder"
    );

    drop(ctrl);
    let _ = server.registry.close_agent(&agent_id);
}

// ---------------------------------------------------------------------------
// PRD #89 M2b.1 — warm-daemon orchestration-tab hydration regression guard.
// ---------------------------------------------------------------------------
// The snapshot-fallback restore branch (M2b.3) rebuilds an orchestration tab
// from the disk snapshot only when the daemon is EMPTY. The warm-daemon case
// is already covered by the PRD #76 M2.12 + #111 hydration path: each role
// agent carries `TabMembership::Orchestration` and `hydrate_from_daemon`
// echoes it back, so the TUI can place every role pane at its `role_index`
// and recover the start-role cursor. This test pins that end-to-end so a
// regression in warm-daemon orchestration hydration fails here rather than
// silently shifting work onto the snapshot path.
//
// Written as a sync `#[test]` driving an explicit multi-thread runtime rather
// than `#[tokio::test]`: the linkage-check (PRD #77 Decision 17) ties each
// `#[spec(...)]` to the next `fn` definition and the function-name prefix, and
// its scanner only recognises a plain `fn` (not `async fn`). `block_on` keeps
// the async daemon/hydrate flow intact while exposing a sync `fn` to the gate.

/// Scenario: Spawn three orchestration role agents (orchestrator + coder +
/// reviewer) on a warm in-process daemon, each tagged with its
/// `TabMembership::Orchestration` role_index / role_name / is_start_role and the
/// tab's `display_title`, then build a fresh controller and hydrate. Asserts
/// warm-daemon hydration reproduces every role as a pane, that placing each
/// hydrated pane at its `role_index` yields the orchestrator + role panes in
/// their saved display order, that the start (orchestrator) role — i.e. the
/// `start_role_index` cursor — is recoverable from `is_start_role`, and that
/// every pane brings the tab's `display_title` back with it.
#[spec("session/restore/007")]
#[test]
fn restore_007_warm_daemon_hydrates_orchestration_roles_in_order() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(restore_007_warm_daemon_hydrates_orchestration_roles_in_order_inner());
}

async fn restore_007_warm_daemon_hydrates_orchestration_roles_in_order_inner() {
    let server = start_real_server().await;
    let client = DaemonClient::new(server.path.clone());

    let orchestration_name = "tdd-cycle";
    let cwd = server._dir.path().to_string_lossy().into_owned();
    let role_names = ["orchestrator", "coder", "reviewer"];
    // Issue #960: deliberately NOT `None`. Every orchestration fixture in this
    // file used to omit the title, so the field was never observed surviving
    // anything — which is how a producer stamping `None` sat unnoticed. A title
    // distinct from `orchestration_name` is what makes the round trip
    // observable: a fallback to the canonical name would read as a pass if the
    // two were equal.
    let display_title = "TDD Cycle · run-42";
    let mut spawned_ids: Vec<String> = Vec::new();
    for (role_index, role_name) in role_names.iter().enumerate() {
        let pane_env = format!("pane-{role_name}");
        let id = client
            .start_agent(StartAgentOptions {
                command: Some(SLEEPS.to_string()),
                cwd: Some(cwd.clone()),
                display_name: Some((*role_name).to_string()),
                env: vec![("DOT_AGENT_DECK_PANE_ID".to_string(), pane_env)],
                tab_membership: Some(TabMembership::Orchestration {
                    name: orchestration_name.to_string(),
                    role_index,
                    role_name: (*role_name).to_string(),
                    is_start_role: role_index == 0,
                    orchestration_cwd: Some(cwd.clone()),
                    display_title: Some(display_title.to_string()),
                    orchestration_id: Some("orch-test-0".to_string()),
                }),
                ..Default::default()
            })
            .await
            .expect("start_agent should succeed");
        spawned_ids.push(id);
    }

    let ctrl = Arc::new(EmbeddedPaneController::new(
        server.path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };

    assert_eq!(
        hydrated.len(),
        role_names.len(),
        "every orchestration role should hydrate as a pane; got {hydrated:?}"
    );

    // Place each hydrated pane at its role_index, exactly as the production
    // hydration loop in ui.rs does, then assert the orchestrator + role panes
    // come back in their saved display order with the start role recoverable.
    let mut role_pane_ids: Vec<Option<String>> = vec![None; role_names.len()];
    let mut role_name_by_index: Vec<Option<String>> = vec![None; role_names.len()];
    let mut start_role_index: Option<usize> = None;
    for h in &hydrated {
        let Some(TabMembership::Orchestration {
            name,
            role_index,
            role_name,
            is_start_role,
            display_title: hydrated_title,
            ..
        }) = &h.tab_membership
        else {
            panic!("hydrated pane lost its Orchestration tab membership: {h:?}");
        };
        assert_eq!(
            name, orchestration_name,
            "hydrated pane must carry the orchestration name"
        );
        // Issue #960: the title is a per-TAB value stamped on every role pane,
        // and the partition keeps the FIRST non-`None` one it finds — so a title
        // that survives on only some panes is lost the moment those exit
        // (`agent_records` filters exited agents out). Asserted per pane rather
        // than once for the bucket for exactly that reason.
        assert_eq!(
            hydrated_title.as_deref(),
            Some(display_title),
            "pane {} must bring the tab's display_title back through the daemon echo",
            h.pane_id
        );
        assert!(
            *role_index < role_names.len(),
            "role_index {role_index} out of range"
        );
        role_pane_ids[*role_index] = Some(h.pane_id.clone());
        role_name_by_index[*role_index] = Some(role_name.clone());
        if *is_start_role {
            start_role_index = Some(*role_index);
        }
    }

    // Every role slot is filled — no gaps in the orchestrator + role panes.
    assert!(
        role_pane_ids.iter().all(Option::is_some),
        "every role slot must be filled by hydration; got {role_pane_ids:?}"
    );
    // The role names land back in their saved display order.
    let recovered_order: Vec<String> = role_name_by_index
        .into_iter()
        .map(|n| n.expect("each filled slot has a role name"))
        .collect();
    let expected_order: Vec<String> = role_names.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        recovered_order, expected_order,
        "warm-daemon hydration must reproduce the role panes in saved order"
    );
    // The start_role_index cursor (orchestrator at index 0) is recoverable.
    assert_eq!(
        start_role_index,
        Some(0),
        "the start (orchestrator) role must be recoverable from is_start_role"
    );

    drop(ctrl);
    for id in &spawned_ids {
        let _ = server.registry.close_agent(id);
    }
}

/// Scenario: Spawn a registry agent whose spawn-time `agent_type` is `None`
/// (the "No agent" case) and drive a live `AppState` session on the same
/// `agent_id` + `pane_id` to `Working` with an active tool, `tool_count > 0`,
/// an event-derived ClaudeCode type and a first prompt; calling `ListAgents`
/// over the real attach socket must return the record with `live = Some(...)`
/// carrying that status, the event-derived agent_type (overriding the `None`
/// spawn-time value), the active tool, the tool count and the prompts. The same
/// registry served via the empty dummy-state `serve_attach` path must return
/// the record with `live == None` — today's behavior, no harness regression.
#[spec("session/live/002")]
#[test]
fn live_002_list_agents_attaches_live_snapshot() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(live_002_list_agents_attaches_live_snapshot_inner());
}

async fn live_002_list_agents_attaches_live_snapshot_inner() {
    // Issue #668: bare registry, so it arms the wrapped-child lifetime bound
    // itself rather than inheriting it from `start_real_server`.
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "pane-live";

    // Registry record: spawn-time agent_type is None — the legacy "No agent"
    // case the PRD fixes. The event-derived type below must override it.
    let agent_id = registry
        .spawn_agent(SpawnOptions {
            command: Some(SLEEPS),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
            agent_type: None,
            ..SpawnOptions::default()
        })
        .expect("spawn should succeed");

    // Live, event-derived session state — the store the join must read.
    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    {
        let mut guard = state.write().await;
        drive_session_to_working(&mut guard, "sess-live", pane, &agent_id);
    }

    // Populated-state path: ListAgents must attach the snapshot.
    let (_dir, path, handle) = start_server_with_state(registry.clone(), state.clone()).await;
    let client = DaemonClient::new(path);
    let records = client
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let rec = records
        .iter()
        .find(|r| r.id == agent_id)
        .expect("spawned agent must appear in list_agents");

    assert!(
        rec.agent_type.is_none(),
        "precondition: this record's spawn-time agent_type is None"
    );
    let live = rec
        .live
        .as_ref()
        .expect("reconnect must attach the live SessionSnapshot");
    assert_eq!(live.status, SessionStatus::Working, "live status restored");
    assert_eq!(
        live.agent_type,
        Some(AgentType::ClaudeCode),
        "event-derived agent_type must override the None spawn-time type"
    );
    assert_eq!(
        live.active_tool.as_ref().map(|t| t.name.as_str()),
        Some("Edit"),
        "active tool name preserved across reconnect"
    );
    assert!(
        live.tool_count > 0,
        "tool_count must be > 0, got {}",
        live.tool_count
    );
    assert!(
        live.first_prompts
            .iter()
            .any(|p| p.as_str() == "build the feature"),
        "first prompt context preserved, got {:?}",
        live.first_prompts
    );
    assert_eq!(
        live.last_user_prompt.as_deref(),
        Some("build the feature"),
        "last_user_prompt preserved"
    );

    // Dummy-state path: serve_attach uses an empty AppState → no snapshot,
    // exactly today's behavior (older daemon / test harness). No regression.
    let (_ddir, dpath, dhandle) = start_dummy_server_on(registry.clone()).await;
    let dclient = DaemonClient::new(dpath);
    let drecords = dclient
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let drec = drecords
        .iter()
        .find(|r| r.id == agent_id)
        .expect("spawned agent must appear in dummy-state list_agents");
    assert!(
        drec.live.is_none(),
        "empty dummy-state serve_attach must yield live == None; got {:?}",
        drec.live
    );

    handle.abort();
    dhandle.abort();
    let _ = registry.close_agent(&agent_id);
}

/// Scenario: Spawn two registry agents over the real attach socket — one whose
/// spawn-time `agent_type` is `Codex` and which then drives a live session
/// reporting ClaudeCode, and one spawned with no agent type at all — and call
/// `ListAgents`. The first record must come back naming `claude`, the binary of
/// the identity the reply itself reports, never `codex`; the second must name
/// no binary at all. Served again from the same registry with an EMPTY state, so
/// no live session joins, the first record must name `codex` — the registry's
/// own identity, which is then the one the reply reports. Read raw off the
/// wire, the Claude Code record carries no `prompt_keys` (PRD #2875).
///
/// Issue #856: this is the daemon's half of the CLI column. The desktop used to
/// resolve the binary from its own compiled-in `agent_registry`, which is a fact
/// about the daemon's world answered by a client. The two halves of the
/// assertion are the two halves of the contract: the value is resolved from the
/// identity the record REPORTS (so the CLI column and the agent-type column can
/// never name different agents), and a daemon that can name no binary says
/// nothing rather than guessing — which is what lets the desktop render nothing
/// instead of falling back to a table the daemon may not share.
#[spec("session/live/015")]
#[test]
fn live_015_list_agents_reports_the_binary_the_daemon_resolved() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(live_015_list_agents_reports_the_binary_the_daemon_resolved_inner());
}

async fn live_015_list_agents_reports_the_binary_the_daemon_resolved_inner() {
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "pane-cli-name";

    // Spawn-time identity Codex; the live session below reports ClaudeCode, so
    // the two disagree and the reply has to pick the same one for both columns.
    let typed_id = registry
        .spawn_agent(SpawnOptions {
            command: Some(SLEEPS),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
            agent_type: Some(AgentType::Codex),
            ..SpawnOptions::default()
        })
        .expect("spawn should succeed");
    // No identity at all — the pane the registry can name no binary for.
    let untyped_id = registry
        .spawn_agent(SpawnOptions {
            command: Some(SLEEPS),
            env: vec![(
                DOT_AGENT_DECK_PANE_ID.to_string(),
                "pane-cli-name-2".to_string(),
            )],
            agent_type: None,
            ..SpawnOptions::default()
        })
        .expect("spawn should succeed");

    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    {
        let mut guard = state.write().await;
        drive_session_to_working(&mut guard, "sess-cli-name", pane, &typed_id);
    }

    let (_dir, path, handle) = start_server_with_state(registry.clone(), state.clone()).await;
    let client = DaemonClient::new(path.clone());
    let records = client
        .list_agents()
        .await
        .expect("list_agents should succeed");

    // PRD #2875: the record as it travels — read raw, so a field the typed
    // client no longer knows still shows — names its binary and carries no
    // prompt keys, which PRD #2875 removed with the reader they served.
    let mut raw = IpcStream::connect(&path).await.expect("connect raw");
    write_frame(&mut raw, KIND_REQ, br#"{"op":"list-agents"}"#)
        .await
        .expect("write raw list-agents");
    let (kind, payload) = read_frame(&mut raw)
        .await
        .expect("read raw list-agents")
        .expect("a list-agents reply");
    assert_eq!(kind, KIND_RESP);
    let wire: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    let wire_typed = wire["agent_records"]
        .as_array()
        .expect("agent_records on the wire")
        .iter()
        .find(|record| record["id"] == typed_id.as_str())
        .expect("the typed agent on the wire")
        .clone();
    assert_eq!(
        wire_typed["cli_name"], "claude",
        "control: the raw record is the one the reply reports: {wire_typed}"
    );
    assert!(
        wire_typed.get("prompt_keys").is_none(),
        "the agent record must carry no prompt_keys on the wire: {wire_typed}"
    );

    let typed = records
        .iter()
        .find(|r| r.id == typed_id)
        .expect("the typed agent must appear in list_agents");
    assert_eq!(
        typed.live.as_ref().and_then(|live| live.agent_type.clone()),
        Some(AgentType::ClaudeCode),
        "precondition: the live session reports ClaudeCode over the registry's Codex"
    );
    assert_eq!(
        typed.cli_name.as_deref(),
        Some("claude"),
        "the binary must follow the identity the reply reports, not the spawn-time one"
    );
    let untyped = records
        .iter()
        .find(|r| r.id == untyped_id)
        .expect("the untyped agent must appear in list_agents");
    assert_eq!(
        untyped.cli_name, None,
        "a record reporting no agent type names no binary; got {:?}",
        untyped.cli_name
    );

    // Same registry, empty state: nothing joins, so the reported identity is
    // the registry's own and the binary follows it there too.
    let (_ddir, dpath, dhandle) = start_dummy_server_on(registry.clone()).await;
    let dclient = DaemonClient::new(dpath);
    let drecords = dclient
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let dtyped = drecords
        .iter()
        .find(|r| r.id == typed_id)
        .expect("the typed agent must appear in dummy-state list_agents");
    assert!(
        dtyped.live.is_none(),
        "precondition: the empty dummy state joins no live session"
    );
    assert_eq!(
        dtyped.cli_name.as_deref(),
        Some("codex"),
        "with no live session the registry's own identity is what the reply reports"
    );

    handle.abort();
    dhandle.abort();
    let _ = registry.close_agent(&typed_id);
    let _ = registry.close_agent(&untyped_id);
}

/// Scenario: With two `SessionState`s in `AppState.sessions` that both map to
/// the same agent (same `agent_id` + `pane_id`, e.g. a `/clear` restart that
/// left a stale entry) but different `last_activity` and distinguishing
/// status/prompt, the `ListAgents` join must attach the snapshot from the entry
/// with the most-recent `last_activity` (the live session), not the dead
/// predecessor.
#[spec("session/live/003")]
#[test]
fn live_003_join_picks_newest_last_activity() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(live_003_join_picks_newest_last_activity_inner());
}

async fn live_003_join_picks_newest_last_activity_inner() {
    // Issue #668: bare registry, as in `live_002` above.
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "pane-dup";
    let agent_id = registry
        .spawn_agent(SpawnOptions {
            command: Some(SLEEPS),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
            agent_type: None,
            ..SpawnOptions::default()
        })
        .expect("spawn should succeed");

    let older = Utc::now() - chrono::Duration::seconds(120);
    let newer = Utc::now();
    let dead = make_session(
        "dead-sess",
        pane,
        &agent_id,
        SessionStatus::Idle,
        "STALE PROMPT",
        older,
    );
    let live = make_session(
        "live-sess",
        pane,
        &agent_id,
        SessionStatus::Working,
        "FRESH PROMPT",
        newer,
    );

    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    {
        let mut guard = state.write().await;
        // Insert the dead predecessor first; the live session is newer.
        guard.sessions.insert("dead-sess".to_string(), dead);
        guard.sessions.insert("live-sess".to_string(), live);
    }

    let (_dir, path, handle) = start_server_with_state(registry.clone(), state.clone()).await;
    let client = DaemonClient::new(path);
    let records = client
        .list_agents()
        .await
        .expect("list_agents should succeed");
    let rec = records
        .iter()
        .find(|r| r.id == agent_id)
        .expect("spawned agent must appear in list_agents");
    let snap = rec
        .live
        .as_ref()
        .expect("a live snapshot must be attached for the duplicated agent");
    assert_eq!(
        snap.status,
        SessionStatus::Working,
        "newest-wins: must take the live (newer last_activity) session's status, not the dead Idle predecessor"
    );
    assert_eq!(
        snap.last_user_prompt.as_deref(),
        Some("FRESH PROMPT"),
        "newest-wins: must take the newer session's prompt, not the stale predecessor"
    );

    handle.abort();
    let _ = registry.close_agent(&agent_id);
}

/// Scenario: A warm in-process daemon carries two agents — agent A whose
/// spawn-time `agent_type` is `None` (the "No agent" case) driven via
/// `apply_event` to a live `Working` session with an active `Edit` tool,
/// `tool_count > 0`, an event-derived `ClaudeCode` type and a first prompt; and
/// agent B (spawn-time `OpenCode`) with NO live session. Hydrating a fresh
/// controller from that daemon threads the live `SessionSnapshot` through
/// `HydratedPane.live` (agent A `Some`, agent B `None`); seeding each hydrated
/// session the way `ui.rs` does — `AppState::seed_hydrated_session` — makes
/// agent A's card carry the snapshot's `status` / `agent_type` (overriding the
/// `None` spawn-time value) / `active_tool` / `tool_count` / `first_prompts` /
/// `last_user_prompt` and the instant it went quiet an hour earlier (issue
/// #804), NOT a bare `Idle` / "No agent" placeholder, while agent
/// B's snapshot-absent card falls back to today's bare placeholder (Idle,
/// spawn-time `OpenCode`). Each pane seeds exactly one card — no duplicate.
#[spec("session/live/004")]
#[test]
fn live_004_hydrated_session_seeds_from_live_snapshot_with_fallback() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(live_004_hydrated_session_seeds_from_live_snapshot_with_fallback_inner());
}

async fn live_004_hydrated_session_seeds_from_live_snapshot_with_fallback_inner() {
    // Issue #668: bare registry, as in `live_002` / `live_003` above —
    // `start_server_with_state` takes the registry from its caller, so the
    // caller is where the bound has to be armed.
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
    let (_dir, path, handle) = start_server_with_state(registry.clone(), state.clone()).await;
    let client = DaemonClient::new(path.clone());

    // Agent A: spawn-time agent_type None — the "No agent" case. It WILL get a
    // live event-derived session below, which the snapshot must surface.
    let pane_a = "pane-live-a";
    let agent_a = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            agent_type: None,
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_a.to_string())],
            ..Default::default()
        })
        .await
        .expect("start_agent A should succeed");

    // Agent B: spawn-time agent_type OpenCode but NO live session → live None.
    // The fallback must seed the bare placeholder from this spawn-time value.
    let pane_b = "pane-bare-b";
    let agent_b = client
        .start_agent(StartAgentOptions {
            command: Some(SLEEPS.into()),
            agent_type: Some(AgentType::OpenCode),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_b.to_string())],
            ..Default::default()
        })
        .await
        .expect("start_agent B should succeed");

    // Drive ONLY agent A's session to Working (same apply_event flow the daemon
    // uses for hook events).
    {
        let mut guard = state.write().await;
        drive_session_to_working(&mut guard, "sess-a", pane_a, &agent_a);
    }

    // Issue #804: agent A then went quiet an hour ago. `drive_session_to_working`
    // stamps its frames with `Utc::now()`, which cannot be told apart from a
    // card minted at seed time, so move the daemon's high-water mark back to a
    // whole millisecond an hour old — the precision the snapshot carries it at.
    let quiet_since = chrono::DateTime::from_timestamp_millis(
        (Utc::now() - chrono::Duration::hours(1)).timestamp_millis(),
    )
    .expect("an hour ago is a representable instant");
    {
        let mut guard = state.write().await;
        guard
            .sessions
            .values_mut()
            .find(|s| s.pane_id.as_deref() == Some(pane_a))
            .expect("agent A's live session")
            .last_activity = quiet_since;
    }

    // Hydrate a fresh controller from the warm daemon.
    let ctrl = Arc::new(EmbeddedPaneController::new(
        path,
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let ctrl = ctrl.clone();
        tokio::task::spawn_blocking(move || {
            ctrl.hydrate_from_daemon()
                .expect("the listing must be read")
        })
        .await
        .unwrap()
    };
    assert_eq!(
        hydrated.len(),
        2,
        "both agents should hydrate; got {hydrated:?}"
    );

    let h_a = hydrated
        .iter()
        .find(|h| h.agent_id == agent_a)
        .expect("agent A must hydrate as a pane");
    let h_b = hydrated
        .iter()
        .find(|h| h.agent_id == agent_b)
        .expect("agent B must hydrate as a pane");

    // M2.1: the live snapshot threads through HydratedPane.live.
    let live_a = h_a
        .live
        .as_ref()
        .expect("agent A's hydrated pane must carry the live SessionSnapshot");
    assert_eq!(
        live_a.status,
        SessionStatus::Working,
        "live status threaded"
    );
    assert_eq!(
        live_a.agent_type,
        Some(AgentType::ClaudeCode),
        "event-derived agent_type must override the None spawn-time value"
    );
    assert_eq!(
        live_a.active_tool.as_ref().map(|t| t.name.as_str()),
        Some("Edit"),
        "active tool threaded through HydratedPane.live"
    );
    assert!(live_a.tool_count > 0, "tool_count threaded");
    assert!(
        live_a
            .first_prompts
            .iter()
            .any(|p| p.as_str() == "build the feature"),
        "first prompt threaded, got {:?}",
        live_a.first_prompts
    );
    assert_eq!(
        live_a.last_activity_ms,
        Some(quiet_since.timestamp_millis()),
        "the daemon's quiet instant threaded through HydratedPane.live"
    );
    assert!(
        h_b.live.is_none(),
        "agent B has no live session → HydratedPane.live must be None; got {:?}",
        h_b.live
    );

    // M2.2: seed each hydrated session exactly the way the ui.rs hydration loop
    // does — a snapshot-aware insert that seeds from `h.live` when present and
    // falls back to today's bare placeholder when absent. PRD #110 agent_id
    // minting is preserved on the seeded card.
    let mut tui_state = AppState::default();
    let before_seed = Utc::now();
    for h in &hydrated {
        tui_state.register_pane(h.pane_id.clone());
        tui_state.seed_hydrated_session(
            h.pane_id.clone(),
            h.cwd.clone(),
            h.agent_type.clone(),
            Some(h.agent_id.clone()),
            h.live.as_ref(),
        );
    }

    // Snapshot-seeded card (A): the real live state, NOT Idle / "No agent".
    let a_sessions: Vec<&SessionState> = tui_state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref() == Some(pane_a))
        .collect();
    assert_eq!(
        a_sessions.len(),
        1,
        "exactly one card for the live pane (no duplicate); got {a_sessions:?}"
    );
    let sess_a = a_sessions[0];
    assert_eq!(
        sess_a.status,
        SessionStatus::Working,
        "seeded card must show the live Working status, not Idle"
    );
    assert_eq!(
        sess_a.agent_type,
        AgentType::ClaudeCode,
        "seeded card must show the event-derived agent_type, not None ('No agent')"
    );
    assert_eq!(
        sess_a.active_tool.as_ref().map(|t| t.name.as_str()),
        Some("Edit"),
        "seeded card must keep its active tool across the reconnect"
    );
    assert!(
        sess_a.tool_count > 0,
        "seeded card must keep its tool count"
    );
    assert!(
        sess_a
            .first_prompts
            .iter()
            .any(|p| p.as_str() == "build the feature"),
        "seeded card must keep its first-prompt context, got {:?}",
        sess_a.first_prompts
    );
    assert_eq!(
        sess_a.last_user_prompt.as_deref(),
        Some("build the feature"),
        "seeded card must keep its last_user_prompt"
    );
    assert_eq!(
        sess_a.agent_id.as_deref(),
        Some(agent_a.as_str()),
        "PRD #110 agent_id minting must be preserved on the seeded card"
    );
    assert_eq!(
        sess_a.last_activity, quiet_since,
        "seeded card must say how long the agent has been quiet (issue #804), not reset to the \
         moment it was seeded"
    );

    // Fallback card (B): no snapshot → today's bare placeholder.
    let b_sessions: Vec<&SessionState> = tui_state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref() == Some(pane_b))
        .collect();
    assert_eq!(
        b_sessions.len(),
        1,
        "exactly one card for the bare pane (no duplicate); got {b_sessions:?}"
    );
    let sess_b = b_sessions[0];
    assert_eq!(
        sess_b.status,
        SessionStatus::Idle,
        "no snapshot must fall back to today's bare Idle placeholder"
    );
    assert_eq!(
        sess_b.agent_type,
        AgentType::OpenCode,
        "fallback must seed the spawn-time agent_type"
    );
    assert!(
        sess_b.active_tool.is_none(),
        "bare placeholder has no active tool"
    );
    assert!(
        sess_b.last_activity >= before_seed,
        "no snapshot must keep the placeholder's freshly minted last_activity; got {}",
        sess_b.last_activity
    );

    drop(ctrl);
    handle.abort();
    let _ = registry.close_agent(&agent_a);
    let _ = registry.close_agent(&agent_b);
}

/// Scenario: After hydration seeds a card from a live `SessionSnapshot` via
/// `AppState::seed_hydrated_session` (PRD #110 `agent_id` minted on the seeded
/// placeholder), a subsequent post-reconnect `SessionStart` event from the SAME
/// agent — same `pane_id` + `agent_id`, a distinct `session_id` — must remap
/// onto the hydrated card rather than spawning a second one. Asserts exactly one
/// session/pane survives for that agent (no duplicate) and the minted `agent_id`
/// is preserved through the remap.
#[spec("session/live/005")]
#[test]
fn live_005_post_reconnect_session_start_remaps_onto_seeded_card() {
    let pane = "pane-remap";
    let agent_id = "agent-remap-xyz";

    // The live snapshot the daemon would have attached on reconnect.
    let snap = SessionSnapshot {
        reporting_agent_type: None,
        output_set_status: false,
        startup_question: false,
        subagent_wait: None,
        status: SessionStatus::Working,
        agent_type: Some(AgentType::ClaudeCode),
        active_tool: Some(ActiveTool {
            name: "Read".into(),
            detail: Some("src/main.rs".into()),
        }),
        tool_count: 2,
        first_prompts: vec!["build the feature".into()],
        last_user_prompt: Some("build the feature".into()),
        live_target: None,
        last_activity_ms: None,
        blocked: None,
        hook_generation: None,
        delivery_notice: None,
        status_reason: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: None,
        background: None,
        background_revision: None,
        input_held: None,
    };

    // Hydration seeds the card from the snapshot; agent_id is minted on it so
    // the same-agent reuse guard in apply_event can remap a later SessionStart.
    let mut state = AppState::default();
    state.register_pane(pane.to_string());
    state.seed_hydrated_session(
        pane.to_string(),
        None,
        None, // spawn-time agent_type None — overridden by the snapshot
        Some(agent_id.to_string()),
        Some(&snap),
    );
    assert_eq!(
        state
            .sessions
            .values()
            .filter(|s| s.pane_id.as_deref() == Some(pane))
            .count(),
        1,
        "precondition: exactly one seeded card before the SessionStart"
    );

    // A post-reconnect SessionStart from the SAME agent (same pane + agent_id,
    // distinct session_id) must collapse onto the seeded card.
    state.apply_event(AgentEvent {
        session_id: "real-sess".into(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::SessionStart,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: Utc::now(),
        user_prompt: None,
        metadata: HashMap::new(),
        pane_id: Some(pane.to_string()),
        agent_id: Some(agent_id.to_string()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    });

    let sessions: Vec<&SessionState> = state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref() == Some(pane))
        .collect();
    assert_eq!(
        sessions.len(),
        1,
        "post-reconnect SessionStart from the same agent must remap onto the \
         hydrated card, not spawn a duplicate; got {sessions:?}"
    );
    assert_eq!(
        sessions[0].agent_id.as_deref(),
        Some(agent_id),
        "PRD #110 agent_id must be preserved through the remap"
    );
}

// ---------------------------------------------------------------------------
// Mock daemon for the wire-boundary hardening test (session/live/007).
// ---------------------------------------------------------------------------

/// Returns true if `s` carries any ASCII control byte (`< 0x20` or DEL
/// `0x7f`) — the same "no raw control bytes survive into the rendered cell"
/// policy `is_valid_cwd` / `is_valid_display_name` enforce elsewhere on the
/// `list_agents` wire boundary.
fn has_control_bytes(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Mock that mimics a hostile / malformed daemon: replies to ListAgents with
/// ONE `AgentRecord` whose `display_name` (issue #833) and whose live
/// `SessionSnapshot` carry ANSI escapes, NUL
/// bytes, and other control chars in `last_user_prompt`, in every
/// `first_prompts` entry, and in `active_tool.name` / `.detail`, where
/// `last_user_prompt`, `active_tool.name`, `active_tool.detail`, AND every
/// `first_prompts` entry are ALSO over-long (~100 KiB each), and where
/// `first_prompts` carries 6 entries (double `MAX_FIRST_PROMPTS`). The
/// TUI-side `list_agents` boundary must scrub control bytes from AND
/// length-clamp every one of these strings before they can corrupt a rebuilt
/// card — not just the `first_prompts` entries.
async fn run_hostile_live_list_server(listener: IpcListener) {
    loop {
        let mut stream = match listener.accept().await {
            Ok(s) => s,
            Err(_) => return,
        };
        tokio::spawn(async move {
            let req = match read_frame(&mut stream).await {
                Ok(Some((KIND_REQ, payload))) => {
                    match serde_json::from_slice::<AttachRequest>(&payload) {
                        Ok(r) => r,
                        Err(_) => return,
                    }
                }
                _ => return,
            };
            if let AttachRequest::ListAgents = req {
                let over_long = "a".repeat(100_000);
                let hostile = AgentRecord {
                    placement: None,
                    input_held: None,
                    input_discarded: None,
                    project_config_exists: None,
                    restore_warning: None,
                    id: "hostile-live-7".into(),
                    pane_id_env: Some("pane-hostile".into()),
                    // Issue #833: hostile in BOTH dimensions, like the live
                    // strings below — control bytes, a bidi override that the
                    // daemon's own `is_valid_display_name` gate accepts, and
                    // ~100 KiB of padding so the clamp has to apply here too.
                    // Multi-byte padding, unlike the ASCII `over_long` the live
                    // strings use: this field's ceiling is the daemon's own
                    // 128-byte `DISPLAY_NAME_MAX_LEN`, so the clamp has to snap
                    // back to a character boundary rather than slice a `\u{3bc}`.
                    display_name: Some(format!(
                        "de\x1bplo\u{202e}yer\x00 {}",
                        "\u{3bc}".repeat(400)
                    )),
                    cwd: None,
                    tab_membership: None,
                    agent_type: Some(AgentType::ClaudeCode),
                    rows: 0,
                    cols: 0,
                    live: Some(SessionSnapshot {
                        reporting_agent_type: None,
                        output_set_status: false,
                        startup_question: false,
                        subagent_wait: None,
                        status: SessionStatus::Working,
                        agent_type: Some(AgentType::ClaudeCode),
                        active_tool: Some(ActiveTool {
                            // Oversized in BOTH dimensions: control-laden AND
                            // over-long (~100 KiB) so the length clamp must
                            // apply here too, not only control-stripping.
                            name: format!("Ed\x1bit\x00{over_long}"),
                            detail: Some(format!("src/\x1b[2Jmain.rs\x07{over_long}")),
                        }),
                        tool_count: 3,
                        // Oversized in BOTH dimensions: 6 entries (> the
                        // MAX_FIRST_PROMPTS cap of 3), each control-laden and
                        // each over-long.
                        first_prompts: (0..6)
                            .map(|i| format!("p{i} \x1b[31m\x00{over_long}"))
                            .collect(),
                        // Oversized in BOTH dimensions, like the active-tool
                        // strings: control-laden AND over-long (~100 KiB).
                        last_user_prompt: Some(format!(
                            "run \x1b[31mhostile\x07 \x00prompt {over_long}"
                        )),
                        live_target: None,
                        last_activity_ms: None,
                        blocked: None,
                        hook_generation: None,
                        delivery_notice: None,
                        status_reason: None,
                        pending_question: None,
                        pull_request: None,
                        pull_request_revision: None,
                        background: None,
                        background_revision: None,
                        input_held: None,
                    }),
                    spawned_at_ms: None,
                    cli_name: None,
                    crashed: None,
                    orchestrator_context_path: None,
                    authoring_kind: None,
                    inbox: None,
                };
                let resp = AttachResponse {
                    ok: true,
                    agent_records: Some(vec![hostile]),
                    ..Default::default()
                };
                let _ = write_resp(&mut stream, &resp).await;
            } else {
                let _ = write_resp(&mut stream, &AttachResponse::ok()).await;
            }
        });
    }
}

/// Scenario: A hostile / malformed daemon advertises via `list_agents` an
/// `AgentRecord` whose `display_name` carries ANSI escapes, a NUL and a
/// right-to-left override and is ~800 bytes long (issue #833), and whose
/// `AgentRecord.live` prompt and active-tool strings carry ANSI escapes,
/// NUL bytes, and other control chars AND are over-long (~100 KiB each), and
/// whose `first_prompts` is oversized (6 entries, each also over-long).
/// Calling `DaemonClient::list_agents` against that daemon must return the
/// record with its `display_name` scrubbed of control bytes AND bidi overrides
/// and clamped to `DISPLAY_NAME_MAX_LEN` — rendering clean into the card title
/// that `ui.display_names` wins with — and with its live snapshot preserved
/// (the agent is real) but SCRUBBED —
/// no control bytes survive in `last_user_prompt`, any `first_prompts` entry,
/// or `active_tool.name` / `.detail` — and CLAMPED — every one of
/// `last_user_prompt`, `active_tool.name`, `active_tool.detail`, and each
/// `first_prompts` entry is length-bounded to <= 65536 bytes, and
/// `first_prompts` is cut to at most `MAX_FIRST_PROMPTS` (3) entries — so a
/// malformed daemon can't corrupt the rebuilt card (parallels
/// embed/attach/005's `tab_membership` scrub).
// Written as a sync `#[test]` driving an explicit multi-thread runtime rather
// than `#[tokio::test]`: the linkage-check (PRD #77 Decision 17) ties each
// `#[spec(...)]` to the next plain `fn` definition and the function-name
// prefix, and does not recognize a `#[tokio::test] async fn` — so the spec'd
// entry point must be a sync `#[test]` that block_on's the async body.
#[spec("session/live/007")]
#[test]
fn live_007_list_agents_sanitizes_and_clamps_hostile_live_snapshot() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread runtime");
    rt.block_on(live_007_list_agents_sanitizes_and_clamps_hostile_live_snapshot_inner());
}

async fn live_007_list_agents_sanitizes_and_clamps_hostile_live_snapshot_inner() {
    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = endpoint(&dir, "attach.sock");
        let listener = bind_mock(&path);
        (dir, path, listener)
    };
    let server_handle = tokio::spawn(async move {
        run_hostile_live_list_server(listener).await;
    });

    let client = DaemonClient::new(path);
    let records = client
        .list_agents()
        .await
        .expect("list_agents must succeed");
    assert_eq!(
        records.len(),
        1,
        "one hostile record advertised; got {records:?}"
    );

    // Issue #833. `display_name` is the title the card actually uses: hydration
    // copies this field into `ui.pane_display_names`, the dashboard loop fills
    // `ui.display_names` from that, and `render_card_grid` PREFERS that map over
    // the session's own name. It was the one string on this record the wire
    // boundary did not scrub, and the daemon-side gate that is supposed to keep
    // it clean (`agent_pty::is_valid_display_name`) is a byte-level ASCII
    // control check that accepts a bidi override — so a daemon can echo one back
    // having validated it.
    let name = records[0]
        .display_name
        .as_deref()
        .expect("a name with printable content survives as a name, scrubbed not dropped");
    assert!(
        !has_control_bytes(name),
        "display_name must be scrubbed of control bytes; got {name:?}"
    );
    assert!(
        !name.chars().any(is_bidi_format_char),
        "display_name must be scrubbed of bidi overrides; got {name:?}"
    );
    assert!(
        name.len() <= DISPLAY_NAME_MAX_LEN,
        "display_name must be clamped to the daemon's own ceiling MARKER \
         INCLUDED, so what the wire boundary returns is still a name that \
         ceiling's own gate would accept (Greptile, PR #902); got {} bytes",
        name.len()
    );
    let body = name.strip_suffix('\u{2026}').unwrap_or(name);
    assert!(
        body.ends_with('\u{3bc}'),
        "the clamp must snap back to a character boundary; got {body:?}"
    );

    // Render altitude: draw the returned name through the seam that runs the
    // deck's own `ui.display_names.get(id).or(session.display_name)` resolution,
    // which is where this string ends up, and check the CELLS. A control byte
    // here is written to the real terminal on the next flush; a U+202E reorders
    // the title text after it.
    let now = Utc::now();
    let session = SessionState {
        reporting_agent: None,
        session_id: "pane-hostile".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: None,
        status: SessionStatus::Working,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: Some("pane-hostile".to_string()),
        agent_id: Some("hostile-live-7".to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let (buffer, _) =
        render_card_grid_to_buffer(&[(&session, Some(name))], Some(0), 0, now, 80, 20);
    let area = *buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            for c in buffer[(x, y)].symbol().chars() {
                assert!(
                    !c.is_control() && !is_bidi_format_char(c),
                    "U+{:04X} reached cell ({x}, {y}) of the hydrated card title",
                    c as u32
                );
            }
        }
    }

    let live = records[0].live.as_ref().expect(
        "the live snapshot must be preserved (the agent is real) \u{2014} scrubbed/clamped, not dropped",
    );

    // No raw control bytes survive into any rendered string, AND each string
    // is length-bounded — a 100 KiB prompt or tool string must be clamped, not
    // passed through verbatim once the control bytes are stripped.
    let last = live.last_user_prompt.as_deref().unwrap_or_default();
    assert!(
        !has_control_bytes(last),
        "last_user_prompt must be scrubbed of control bytes; got {last:?}"
    );
    assert!(
        last.len() <= 65536,
        "last_user_prompt must be length-clamped, not passed through verbatim; got {} bytes",
        last.len()
    );
    let tool = live
        .active_tool
        .as_ref()
        .expect("active_tool must be preserved");
    assert!(
        !has_control_bytes(&tool.name),
        "active_tool.name must be scrubbed of control bytes; got {:?}",
        tool.name
    );
    assert!(
        tool.name.len() <= 65536,
        "active_tool.name must be length-clamped, not passed through verbatim; got {} bytes",
        tool.name.len()
    );
    let detail = tool.detail.as_deref().unwrap_or_default();
    assert!(
        !has_control_bytes(detail),
        "active_tool.detail must be scrubbed of control bytes; got {:?}",
        tool.detail
    );
    assert!(
        detail.len() <= 65536,
        "active_tool.detail must be length-clamped, not passed through verbatim; got {} bytes",
        detail.len()
    );

    // first_prompts clamped to <= MAX_FIRST_PROMPTS (3) entries, each scrubbed
    // and length-bounded so an over-long prompt can't blow up the card.
    assert!(
        live.first_prompts.len() <= 3,
        "first_prompts must be clamped to <= MAX_FIRST_PROMPTS (3); got {} entries",
        live.first_prompts.len()
    );
    for (i, p) in live.first_prompts.iter().enumerate() {
        assert!(
            !has_control_bytes(p),
            "first_prompts[{i}] must be scrubbed of control bytes; got {p:?}"
        );
        assert!(
            p.len() <= 65536,
            "first_prompts[{i}] must be length-clamped, not passed through verbatim; got {} bytes",
            p.len()
        );
    }

    server_handle.abort();
    drop(dir);
}

/// Scenario: A live `SessionState` whose EVENT-DERIVED `agent_type` is
/// `AgentType::None` (the agent has emitted events but never identified itself)
/// is snapshotted via `SessionState::live_snapshot` and seeded onto a
/// reconnected card whose SPAWN-TIME `agent_type` is `Some(ClaudeCode)`.
/// `live_snapshot` must map `AgentType::None` to `Option::None` so the snapshot
/// does NOT shadow the spawn-time fallback, and `seed_hydrated_session` must
/// therefore surface the REAL `ClaudeCode` type on the card — not "No agent".
#[spec("session/live/008")]
#[test]
fn live_008_event_none_agent_type_falls_back_to_spawn_time() {
    let pane = "pane-none-type";
    let agent_id = "agent-none-type";

    // A live session that has emitted events but never resolved its agent type.
    let session = SessionState {
        reporting_agent: None,
        session_id: format!("pane-{pane}"),
        agent_type: AgentType::None,
        cwd: None,
        status: SessionStatus::Working,
        blocked: None,
        active_tool: None,
        started_at: Utc::now(),
        last_activity: Utc::now(),
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: Some(pane.to_string()),
        agent_id: Some(agent_id.to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };

    // The fix lands here: an event-derived AgentType::None must snapshot as
    // Option::None so the spawn-time fallback in seed_hydrated_session wins.
    let snap = session.live_snapshot();
    assert_eq!(
        snap.agent_type, None,
        "live_snapshot must map event-derived AgentType::None to Option::None so it does \
         not shadow the spawn-time agent_type; got {:?}",
        snap.agent_type
    );

    // Seed a reconnected card: the spawn-time type is the REAL ClaudeCode.
    let mut state = AppState::default();
    state.register_pane(pane.to_string());
    state.seed_hydrated_session(
        pane.to_string(),
        None,
        Some(AgentType::ClaudeCode), // spawn-time agent_type — the real one
        Some(agent_id.to_string()),
        Some(&snap),
    );

    let sessions: Vec<&SessionState> = state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref() == Some(pane))
        .collect();
    assert_eq!(
        sessions.len(),
        1,
        "exactly one seeded card for the pane; got {sessions:?}"
    );
    assert_eq!(
        sessions[0].agent_type,
        AgentType::ClaudeCode,
        "event-derived AgentType::None must fall back to the spawn-time ClaudeCode, not \
         seed the card as 'No agent'"
    );
}

/// Scenario: Rehydrate one history-only Codex card and one view-only Codex card
/// from daemon `SessionSnapshot` JSON after a detach/reconnect. Each rebuilt
/// session must retain its non-live writability so input remains refused rather
/// than silently reverting to the legacy live default.
#[spec("session/live/010")]
#[test]
fn live_010_rehydrate_preserves_history_and_view_only_writability() {
    for (pane_id, writable, expected) in [
        ("pane-history", "history-only", Writable::HistoryOnly),
        ("pane-view", "none", Writable::None),
    ] {
        let snapshot_json = serde_json::json!({
            "status": "idle",
            "agent_type": "codex",
            "active_tool": null,
            "tool_count": 0,
            "first_prompts": [],
            "last_user_prompt": null,
            "live_target": {
                "kind": if writable == "history-only" { "process" } else { "none" },
                "writable": writable,
            }
        });
        let snapshot: SessionSnapshot = serde_json::from_value(snapshot_json)
            .expect("a reconnect snapshot with live_target must deserialize");
        let mut state = AppState::default();
        state.register_pane(pane_id.to_string());
        state.seed_hydrated_session(
            pane_id.to_string(),
            None,
            Some(AgentType::Codex),
            Some(format!("agent-{pane_id}")),
            Some(&snapshot),
        );

        let session = state
            .sessions
            .values()
            .find(|session| session.pane_id.as_deref() == Some(pane_id))
            .expect("rehydration creates one card for the pane");
        assert_eq!(
            session.writable(),
            expected,
            "reconnecting {writable} pane {pane_id} must preserve its input refusal"
        );
    }
}

/// Scenario: Spawn a managed pane through the daemon attach API, drive it to `Thinking` through the real `agent-event --type running` CLI with the daemon-injected pane and agent ids, then hydrate a fresh TUI controller. Assert the rebuilt card restores `Thinking` rather than falling back to the bare `Idle` placeholder.
#[cfg(unix)] // Its stand-in hands its token on through `sh`.
#[spec("session/live/011")]
#[test]
fn live_011_real_agent_event_cli_status_survives_reconnect() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build real-agent-event reconnect runtime");
    rt.block_on(live_011_real_agent_event_cli_status_survives_reconnect_inner());
}

#[cfg(unix)]
async fn live_011_real_agent_event_cli_status_survives_reconnect_inner() {
    let daemon = start_agent_event_daemon().await;
    let cwd = test_temp::tempdir().expect("allocate real-agent-event pane cwd");
    let client = DaemonClient::new(daemon.attach_path.clone());
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(hook_capability::capability_export_command("cat")),
            cwd: Some(cwd.path().to_string_lossy().into_owned()),
            env: vec![(
                DOT_AGENT_DECK_PANE_ID.to_string(),
                CLI_REHYDRATION_PANE.to_string(),
            )],
            agent_type: Some(AgentType::Pi),
            ..StartAgentOptions::default()
        })
        .await
        .expect("spawn the pane through the TUI's StartAgent attach path");
    let observed = run_real_agent_event(&daemon, CLI_REHYDRATION_PANE, &agent_id, cwd.path()).await;
    assert_eq!(observed.event_type, EventType::Thinking);
    assert_eq!(observed.pane_id.as_deref(), Some(CLI_REHYDRATION_PANE));
    assert_eq!(observed.agent_id.as_deref(), Some(agent_id.as_str()));

    let controller = Arc::new(EmbeddedPaneController::new(
        daemon.attach_path.clone(),
        tokio::runtime::Handle::current(),
    ));
    let hydrated = {
        let controller = controller.clone();
        tokio::task::spawn_blocking(move || controller.hydrate_from_daemon())
            .await
            .expect("fresh TUI hydration task did not panic")
            .expect("the listing must be read")
    };
    let pane = hydrated
        .iter()
        .find(|pane| pane.agent_id == agent_id)
        .unwrap_or_else(|| {
            panic!(
                "fresh TUI did not hydrate the CLI-driven agent {agent_id:?}; hydrated={hydrated:?}"
            )
        });

    let mut fresh_tui_state = AppState::default();
    fresh_tui_state.register_pane(pane.pane_id.clone());
    fresh_tui_state.seed_hydrated_session(
        pane.pane_id.clone(),
        pane.cwd.clone(),
        pane.agent_type.clone(),
        Some(pane.agent_id.clone()),
        pane.live.as_ref(),
    );
    let rebuilt = fresh_tui_state
        .sessions
        .values()
        .find(|session| session.pane_id.as_deref() == Some(CLI_REHYDRATION_PANE))
        .expect("fresh TUI must rebuild one card for the CLI-driven pane");
    assert_eq!(
        rebuilt.status,
        SessionStatus::Thinking,
        "the real CLI event reached the daemon with pane_id={:?} agent_id={:?}, but reconnect rebuilt the card as {:?} from hydrated.live={:?}",
        observed.pane_id,
        observed.agent_id,
        rebuilt.status,
        pane.live
    );

    drop(controller);
}

/// Optional wire observer for investigating #1786 without changing production
/// code. It forwards the real request/reply bytes, recording registry liveness
/// at ListAgents and the actual ListAgents/AttachStream responses. Only the
/// failure path prints the transcript; ordinary runs keep the original socket.
struct HydrationTrace {
    path: PathBuf,
    entries: Arc<Mutex<Vec<String>>>,
    handle: JoinHandle<()>,
}

fn hydration_diagnostics_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

/// A `MakeWriter` over a shared buffer, so a failing hydration can print what
/// the controller logged while it ran (issue #1786).
#[derive(Clone)]
struct HydrationLogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for HydrationLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for HydrationLogWriter {
    type Writer = HydrationLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The subscriber a hydration runs under: the controller's and the client's
/// debug lines, which name the step that absorbed an error, into `buffer`.
fn hydration_log_subscriber(buffer: Arc<Mutex<Vec<u8>>>) -> impl tracing::Subscriber + Send {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "dot_agent_deck::embedded_pane=debug,dot_agent_deck::daemon_client=debug",
        ))
        .with_writer(HydrationLogWriter(buffer))
        .with_ansi(false)
        .without_time()
        .finish()
}

/// Scenario: Run a hydration against an attach socket nothing listens on, under the subscriber the wrapped-pane reconnect test uses. The hydration comes back empty, and the recorded log names the `ListAgents` step that absorbed the error.
#[spec("session/live/017")]
#[test]
fn live_017_diagnostic_hydration_log_names_the_absorbed_step() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("build hydration-log control runtime");
    let dir = test_temp::tempdir().expect("allocate hydration-log control tempdir");
    let controller =
        EmbeddedPaneController::new(endpoint(&dir, "absent.sock"), rt.handle().clone());
    let log = Arc::new(Mutex::new(Vec::new()));
    let hydrated = tracing::subscriber::with_default(hydration_log_subscriber(log.clone()), || {
        controller.hydrate_from_daemon()
    });
    assert!(
        hydrated.is_none(),
        "nothing listens, so the listing fails rather than reading as empty"
    );
    let log = String::from_utf8_lossy(&log.lock().unwrap()).into_owned();
    assert!(
        log.contains("hydrate_from_daemon: list_agents failed"),
        "the recorded log must name the step that absorbed the error: {log:?}"
    );
}

fn hydration_registry_snapshot(registry: &AgentPtyRegistry) -> String {
    format!(
        "registry (record, observed_exited, termination_unconfirmed)={:?}",
        registry.agent_records_including_exited()
    )
}

/// Scenario: Render diagnostic snapshots of a registered live `cat` child and a retained child that exited normally. Both records remain in the snapshot with accurately labeled exit flags.
#[spec("session/live/017")]
#[test]
fn live_017_diagnostic_registry_labels_live_and_retained_exited_records() {
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build diagnostic control runtime");
    let _guard = rt.enter();
    let live = registry
        .spawn_agent(SpawnOptions {
            command: Some(WAITS),
            ..SpawnOptions::default()
        })
        .expect("spawn live diagnostic control");
    let exited = registry
        .spawn_agent(SpawnOptions {
            command: Some("exit 0"),
            ..SpawnOptions::default()
        })
        .expect("spawn retained exited diagnostic control");
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(5), registry.agent_exit_signal(&exited))
            .await
            .expect("diagnostic control child must exit within 5s");
    });
    let records = registry.agent_records_including_exited();
    for (id, observed_exited) in [(&live, false), (&exited, true)] {
        let record = records
            .iter()
            .find(|(record, _, _)| &record.id == id)
            .expect("both diagnostic control records remain registered");
        assert_eq!(record.1, observed_exited, "control exit flag for {id}");
    }
    let snapshot = hydration_registry_snapshot(&registry);
    // Stop the children owned by this registry before checking the printed snapshot.
    registry.shutdown_all();
    assert!(
        snapshot.starts_with("registry (record, observed_exited, termination_unconfirmed)="),
        "diagnostic must label the stored exit flag accurately: {snapshot}"
    );
    for (id, observed_exited) in [(&live, false), (&exited, true)] {
        let (record, _, _) = records
            .iter()
            .find(|(record, _, _)| &record.id == id)
            .unwrap();
        assert!(
            snapshot.contains(&format!("({record:?}, {observed_exited}, false)")),
            "diagnostic must print id={id} with observed_exited={observed_exited}: {snapshot}"
        );
    }
}

/// Scenario: Select the test-only hydration observer with a diagnostic option. Only the literal `1` enables it; an absent value, `0`, an empty value and other strings keep hydration on the original socket.
#[spec("session/live/017")]
#[test]
fn live_017_diagnostic_opt_in_requires_literal_one() {
    for (value, expected) in [
        (None, false),
        (Some("1"), true),
        (Some("0"), false),
        (Some(""), false),
        (Some("true"), false),
        (Some("01"), false),
        (Some(" 1"), false),
    ] {
        assert_eq!(
            hydration_diagnostics_enabled(value.map(std::ffi::OsStr::new)),
            expected,
            "diagnostic option {value:?} must enable tracing only for literal 1"
        );
    }
}

impl Drop for HydrationTrace {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl HydrationTrace {
    async fn start(daemon: &AgentEventDaemon) -> Self {
        let path = endpoint(&daemon._dir, "trace.sock");
        let listener = IpcListener::bind(&path).expect("bind test-only hydration observer");
        let entries = Arc::new(Mutex::new(Vec::new()));
        let transcript = entries.clone();
        let target = daemon.attach_path.clone();
        let registry = daemon.registry.clone();
        let handle = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok(mut downstream) = listener.accept().await {
                let target = target.clone();
                let transcript = transcript.clone();
                let registry = registry.clone();
                connections.spawn(async move {
                    let result: std::io::Result<()> = async {
                        let mut upstream = IpcStream::connect(&target).await?;
                        while let Some((kind, request)) = read_frame(&mut downstream).await? {
                            let parsed = serde_json::from_slice::<AttachRequest>(&request);
                            let listing = matches!(&parsed, Ok(AttachRequest::ListAgents));
                            let attaching =
                                matches!(&parsed, Ok(AttachRequest::AttachStream { .. }));
                            if listing {
                                transcript.lock().unwrap().push(format!(
                                    "before ListAgents {}",
                                    hydration_registry_snapshot(&registry)
                                ));
                            }
                            write_frame(&mut upstream, kind, &request).await?;
                            let response = read_frame(&mut upstream).await?;
                            if listing || attaching {
                                transcript.lock().unwrap().push(format!(
                                    "request={parsed:?}; raw response={:?}",
                                    response.as_ref().map(|(kind, bytes)| (
                                        *kind,
                                        String::from_utf8_lossy(bytes).into_owned()
                                    ))
                                ));
                            }
                            let Some((kind, response)) = response else {
                                break;
                            };
                            write_frame(&mut downstream, kind, &response).await?;
                            if attaching {
                                tokio::io::copy_bidirectional(&mut downstream, &mut upstream)
                                    .await?;
                                break;
                            }
                        }
                        Ok(())
                    }
                    .await;
                    if let Err(error) = result {
                        transcript
                            .lock()
                            .unwrap()
                            .push(format!("observer transport error: {error}"));
                    }
                });
            }
        });
        Self {
            path,
            entries,
            handle,
        }
    }
}

/// Scenario: A wrapped Codex pane runs under a real daemon, where Codex announced its conversation and the wrapper (reporting under `<pane>-session`) has spoken since; a fresh TUI hydrates through `ListAgents` after its event stream already delivered a wrapper frame. The reconnected TUI must hold the conversation the daemon's send guard holds, and must keep a genuine `SessionStart` it received after the daemon built its reply rather than roll back to the reply. Control: an older daemon's reply carries no generation, so the TUI keeps the id it built from events.
#[spec("session/live/017")]
#[test]
fn live_017_reconnect_adopts_the_daemons_pane_generation() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build wrapped-pane reconnect runtime");
    rt.block_on(live_017_reconnect_adopts_the_daemons_pane_generation_inner());
}

async fn live_017_reconnect_adopts_the_daemons_pane_generation_inner() {
    const PANE: &str = "pane-wrapped-reconnect";
    let wrapper_session = format!("{PANE}-session");
    let daemon = start_agent_event_daemon().await;
    let cwd = test_temp::tempdir().expect("allocate wrapped-reconnect pane cwd");
    let client = DaemonClient::new(daemon.attach_path.clone());
    let agent_id = client
        .start_agent(StartAgentOptions {
            command: Some(WAITS.to_string()),
            cwd: Some(cwd.path().to_string_lossy().into_owned()),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), PANE.to_string())],
            agent_type: Some(AgentType::Codex),
            ..StartAgentOptions::default()
        })
        .await
        .expect("spawn the pane through the TUI's StartAgent attach path");
    let base = Utc::now() - chrono::Duration::seconds(60);
    let frame = |session: &str, event_type: EventType, secs: i64| AgentEvent {
        session_id: session.to_string(),
        agent_type: AgentType::Codex,
        event_type,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: base + chrono::Duration::seconds(secs),
        user_prompt: None,
        metadata: Default::default(),
        pane_id: Some(PANE.to_string()),
        agent_id: Some(agent_id.clone()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    };

    // The daemon sees the whole history: the wrapper, Codex's announcement,
    // Codex working, and the wrapper again.
    {
        let mut state = daemon.state.write().await;
        state.apply_event(frame(&wrapper_session, EventType::Thinking, 1));
        state.apply_event(frame("codex-native", EventType::SessionStart, 2));
        state.apply_event(frame("codex-native", EventType::ToolStart, 3));
        state.apply_event(frame(&wrapper_session, EventType::Thinking, 4));
        assert_eq!(
            state.pane_hook_session_id(PANE).as_deref(),
            Some("codex-native"),
            "precondition: the daemon holds the conversation Codex announced"
        );
    }

    // A fresh TUI hydrates over the real attach socket (`ListAgents`).
    // Opt in when reproducing #1786; the default path has no proxy scheduling.
    let trace = if hydration_diagnostics_enabled(
        std::env::var_os("DAD_REHYDRATION_DIAGNOSTICS").as_deref(),
    ) {
        Some(HydrationTrace::start(&daemon).await)
    } else {
        None
    };
    let controller = Arc::new(EmbeddedPaneController::new(
        trace
            .as_ref()
            .map_or_else(|| daemon.attach_path.clone(), |trace| trace.path.clone()),
        tokio::runtime::Handle::current(),
    ));
    // Issue #1786: hydration absorbs a failed `ListAgents` or `AttachStream`
    // into an empty result and says why only in a debug line, so record those
    // lines on the hydrating thread alone. Unlike the opt-in observer above,
    // this changes nothing on the wire or in the daemon's scheduling.
    let hydration_log = Arc::new(Mutex::new(Vec::new()));
    let hydrated = {
        let controller = controller.clone();
        let subscriber = hydration_log_subscriber(hydration_log.clone());
        tokio::task::spawn_blocking(move || {
            tracing::subscriber::with_default(subscriber, || controller.hydrate_from_daemon())
        })
        .await
        .expect("fresh TUI hydration task did not panic")
        .unwrap_or_default()
    };
    let pane = hydrated
        .iter()
        .find(|pane| pane.agent_id == agent_id)
        .unwrap_or_else(|| {
            panic!(
                "the wrapped pane was not hydrated; hydrated={hydrated:?}; hydration log={:?}; \
                 after hydration {}; the agent's terminal output={:?}; wire trace={:?}",
                String::from_utf8_lossy(&hydration_log.lock().unwrap()),
                hydration_registry_snapshot(&daemon.registry),
                daemon
                    .registry
                    .snapshot(&agent_id)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
                trace
                    .as_ref()
                    .map(|trace| trace.entries.lock().unwrap().clone())
            )
        })
        .clone();
    if let Some(trace) = &trace {
        let entries = trace.entries.lock().unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.contains("request=Ok(ListAgents)"))
                && entries
                    .iter()
                    .any(|entry| entry.contains("request=Ok(AttachStream")),
            "the diagnostic observer must record both hydration steps; trace={entries:?}"
        );
    }
    assert!(
        pane.live.is_some(),
        "the daemon's reply must carry the pane's live snapshot"
    );

    // `before_seed` is what the TUI's event stream delivered between
    // subscribing and seeding; `after_seed` is Codex working afterwards.
    let reconnect = |live: Option<SessionSnapshot>, before_seed: Vec<AgentEvent>| {
        let mut tui = AppState::default();
        tui.register_pane(PANE.to_string());
        for event in before_seed {
            tui.apply_event(event);
        }
        tui.seed_hydrated_session(
            PANE.to_string(),
            pane.cwd.clone(),
            pane.agent_type.clone(),
            Some(agent_id.clone()),
            live.as_ref(),
        );
        tui.apply_event(frame("codex-native", EventType::ToolStart, 10));
        tui.pane_hook_session_id(PANE)
    };

    assert_eq!(
        reconnect(
            pane.live.clone(),
            vec![frame(&wrapper_session, EventType::Thinking, 5)]
        )
        .as_deref(),
        Some("codex-native"),
        "a wrapper frame that reached the TUI first must not outlast the daemon's generation (issue #532)"
    );
    assert_eq!(
        reconnect(
            pane.live.clone(),
            vec![frame("codex-cleared", EventType::SessionStart, 6)]
        )
        .as_deref(),
        Some("codex-cleared"),
        "a genuine SessionStart the TUI received after the daemon built its reply must survive seeding"
    );
    let older_daemon = pane.live.clone().map(|mut live| {
        assert!(
            live.hook_generation.take().is_some(),
            "a current daemon's reply carries the generation"
        );
        live
    });
    assert_eq!(
        reconnect(
            older_daemon,
            vec![frame(&wrapper_session, EventType::Thinking, 5)]
        )
        .as_deref(),
        Some(wrapper_session.as_str()),
        "without the daemon's generation the TUI keeps the one it built from events"
    );

    drop(controller);
}
