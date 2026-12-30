// PRD #42 M8: this suite drives the attach protocol over a Unix-domain socket
// (tokio::net::UnixStream) and is Unix-only at the source level. `#![cfg(unix)]`
// makes the crate empty on Windows so the cross-platform test build compiles; on
// Unix every test still runs exactly as before. A named-pipe port of this
// harness for Windows is tracked by #164 (M10 — e2e on a Windows VM).
#![cfg(unix)]
//! Round-trip tests for the M1.2 streaming attach protocol. Each test spins
//! up an in-process attach server bound to a tempdir socket, drives it with
//! a UnixStream client, and verifies every message kind round-trips
//! correctly — including concurrent attach-stream subscribers.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// Issue #322. This crate is fast-tier and deliberately does NOT link
// `tests/common/lib.rs` — doing so would pull the whole PTY harness into
// another binary and duplicate its ~530 fast-tier executions. But it is also
// the one file in that group that binds Unix domain sockets, and
// `cargo test-e2e` runs it, so its scratch dirs were being created in the OS
// temp dir *during the e2e tier*. Measured on `5e8e0ed`: a live
// `/tmp/.tmpVtiW6e/attach.sock` held by this binary.
//
// The fix is to share the ~40-line crate-internal resolver by path rather than
// the harness. It is self-contained (no `crate::` references), so including it
// here costs one module and two extra test executions — not the harness.
#[path = "../src/test_temp.rs"]
mod test_temp;
// Issue #668: same shape, same reason — the wrapped-child lifetime bound this
// file's registry spawns need, in a file small enough to include on its own
// instead of pulling in the harness. `common::init_test_env` calls the same
// `arm()`.
#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

use dot_agent_deck::agent_pty::{AgentPtyError, AgentPtyRegistry, AgentRecord};
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, DAEMON_CAPABILITIES, KIND_DETACH, KIND_REQ, KIND_RESP,
    KIND_STREAM_END, KIND_STREAM_IN, KIND_STREAM_OUT, KIND_STREAM_REJECT, PROJECT_ERR_INVALID_PATH,
    PROJECT_ERR_NO_ORCHESTRATION, PROJECT_ERR_PREPARATION_MISMATCH, PROJECT_ERR_PUBLISH_FAILED,
    PROJECT_ERR_STALE_PREPARATION, PROJECT_ERR_STALE_REVISION, PROJECT_ERR_STALE_TOKEN,
    PROJECT_ERR_TASK_REJECTED, PROJECT_ERR_UNIMPLEMENTED, PROJECT_ERR_UNRESOLVED,
    PROJECT_ERR_WRONG_START_VERB, PROTOCOL_VERSION, RunningAgentsSummary, TabMembership,
    bind_attach_listener, serve_attach_with_counter, write_resp,
};
use dot_agent_deck::event::{AgentEvent, AgentType, EventType, LiveTarget, TargetKind, Writable};
use dot_agent_deck::state::{AppState, SharedState};
use spec::spec;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

struct Server {
    _dir: TempDir,
    path: PathBuf,
    registry: Arc<AgentPtyRegistry>,
    state: SharedState,
    handle: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Close `id`, a test's own agent, and confirm it is gone (issue #2772).
///
/// `close_agent` SIGKILLs a child that outlives its SIGTERM grace and then
/// gives its reap a bounded deadline (about a second), returning
/// `TerminationUnconfirmed` when the exit has not been reported by then. On a
/// heavily loaded machine a stand-in role's exit can arrive later than that.
/// The registry keeps such a child for a later close to retry, which is what
/// this does, a bounded number of times; any other error fails the test.
fn close_confirmed(registry: &AgentPtyRegistry, id: &str) {
    for _ in 0..10 {
        match registry.close_agent(id) {
            Err(AgentPtyError::TerminationUnconfirmed { .. }) => continue,
            other => return other.unwrap(),
        }
    }
    panic!("agent {id}'s exit was still unconfirmed after 10 closes");
}

// Serializes the tempdir-creation + bind sequence across parallel tests.
// `bind_attach_listener` -> `bind_socket` flips the process-global `umask` to
// 0o177 for the duration of `bind(2)`. If another test creates its tempdir
// inside that window, the new dir inherits 0o600 (no execute bit) and any
// later bind beneath it fails with EACCES. Holding this lock around both
// operations keeps the umask narrowing invisible to other tests' tempdir
// calls.
static HARNESS_BIND_LOCK: Mutex<()> = Mutex::new(());

async fn start_server() -> Server {
    // Issue #668: every test in this file reaches a registry through here, so
    // this is the file's single arming point for the wrapped-child lifetime
    // bound. Agents spawned by this harness are Codex-typed and therefore
    // launch via `dot-agent-deck wrap`, whose self-defence and #661 child-group
    // reaper are both gated on the cap this pins.
    child_lifetime_bound::arm();

    let registry = Arc::new(AgentPtyRegistry::new());
    let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));

    let (dir, path, listener) = {
        let _g = HARNESS_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = test_temp::tempdir().unwrap();
        let path = dir.path().join("attach.sock");
        let listener = bind_attach_listener(&path).expect("bind attach listener");
        (dir, path, listener)
    };

    // This harness serves the attach protocol in-process, so no `daemon serve`
    // is around to hand the registry a hook socket. Pin one inside the per-test
    // tempdir anyway: agents spawned here are Codex-typed, so they launch via
    // `dot-agent-deck wrap`, which posts `SessionStart`/`Idle` to whatever
    // endpoint it resolves at emit time. Left unset that resolves the
    // developer's own `XDG_RUNTIME_DIR` — the events land in their live deck as
    // cards for panes like `pane-live-transition` that vanish when selected.
    // Nothing listens on this path, and an unreachable socket is a no-op emit.
    registry.set_hook_socket(dir.path().join("hook.sock"));

    let registry_for_task = registry.clone();
    let state_for_task = state.clone();
    let (event_tx, _) = tokio::sync::broadcast::channel(16);
    let handle = tokio::spawn(async move {
        let _ = serve_attach_with_counter(
            listener,
            registry_for_task,
            event_tx,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            state_for_task,
            None,
            Arc::new(dot_agent_deck::scheduler::Scheduler::with_stderr_notifier()),
            dot_agent_deck::spawn::new_reuse_registry(),
            dot_agent_deck::worktree::new_worktree_registry(),
        )
        .await;
    });

    Server {
        _dir: dir,
        path,
        registry,
        state,
        handle,
    }
}

async fn write_frame(s: &mut UnixStream, kind: u8, payload: &[u8]) {
    let mut hdr = [0u8; 5];
    hdr[0] = kind;
    hdr[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    s.write_all(&hdr).await.unwrap();
    if !payload.is_empty() {
        s.write_all(payload).await.unwrap();
    }
}

async fn read_frame(s: &mut UnixStream) -> Option<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 5];
    s.read_exact(&mut hdr).await.ok()?;
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    let mut payload = vec![0u8; len];
    if len > 0 {
        s.read_exact(&mut payload).await.ok()?;
    }
    Some((hdr[0], payload))
}

async fn write_request(s: &mut UnixStream, req: &AttachRequest) {
    let payload = serde_json::to_vec(req).unwrap();
    write_frame(s, KIND_REQ, &payload).await;
}

async fn issue_json_request(server: &Server, request: serde_json::Value) -> AttachResponse {
    let mut stream = UnixStream::connect(&server.path).await.unwrap();
    let payload = serde_json::to_vec(&request).unwrap();
    write_frame(&mut stream, KIND_REQ, &payload).await;
    read_response(&mut stream).await
}

async fn read_response(s: &mut UnixStream) -> AttachResponse {
    let (kind, payload) = read_frame(s).await.expect("expected RESP frame");
    assert_eq!(kind, KIND_RESP, "expected RESP, got 0x{kind:02x}");
    serde_json::from_slice(&payload).expect("RESP payload must be valid JSON")
}

async fn start_agent(server: &Server, command: &str) -> String {
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StartAgent {
            repository: None,
            command: Some(command.into()),
            cwd: None,
            display_name: None,
            rows: 24,
            cols: 80,
            env: vec![],
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "start-agent failed: {:?}", resp.error);
    resp.id.expect("start-agent response missing id")
}

async fn start_agent_for_pane(server: &Server, command: &str, pane_id: &str) -> String {
    start_agent_for_pane_in(server, command, pane_id, None).await
}

/// [`start_agent_for_pane`], with the agent working in `cwd`.
async fn start_agent_for_pane_in(
    server: &Server,
    command: &str,
    pane_id: &str,
    cwd: Option<&str>,
) -> String {
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StartAgent {
            repository: None,
            command: Some(command.into()),
            cwd: cwd.map(str::to_string),
            display_name: None,
            rows: 24,
            cols: 80,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane_id.into())],
            tab_membership: None,
            agent_type: Some(AgentType::Codex),
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "start-agent failed: {:?}", resp.error);
    resp.id.expect("start-agent response missing id")
}

async fn connect_attach(server: &Server, id: &str) -> UnixStream {
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::AttachStream {
            id: id.into(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "attach-stream failed: {:?}", resp.error);
    s
}

/// Read STREAM_OUT frames from `s` until the accumulated bytes contain
/// `marker`, or the timeout fires. Returns the accumulated bytes (only
/// useful for diagnostics on failure).
async fn read_until_contains(s: &mut UnixStream, marker: &[u8]) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut acc: Vec<u8> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(s)).await {
            Ok(Some((KIND_STREAM_OUT, bytes))) => {
                acc.extend_from_slice(&bytes);
                if acc.windows(marker.len()).any(|w| w == marker) {
                    return acc;
                }
            }
            Ok(Some((KIND_STREAM_END, _))) => {
                panic!(
                    "stream ended before marker {:?} appeared; got {:?}",
                    String::from_utf8_lossy(marker),
                    String::from_utf8_lossy(&acc)
                );
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                panic!(
                    "connection closed before marker {:?}; got {:?}",
                    String::from_utf8_lossy(marker),
                    String::from_utf8_lossy(&acc)
                );
            }
            Err(_) => break,
        }
    }
    panic!(
        "timeout waiting for marker {:?}; got {:?}",
        String::from_utf8_lossy(marker),
        String::from_utf8_lossy(&acc)
    );
}

async fn stream_contains_within(s: &mut UnixStream, marker: &[u8], timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut acc = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(s)).await {
            Ok(Some((KIND_STREAM_OUT, bytes))) => {
                acc.extend_from_slice(&bytes);
                if acc.windows(marker.len()).any(|window| window == marker) {
                    return true;
                }
            }
            Ok(Some((KIND_STREAM_END, _))) | Ok(None) | Err(_) => return false,
            Ok(Some(_)) => {}
        }
    }
    false
}

async fn read_non_output_frame_within(
    stream: &mut UnixStream,
    timeout: Duration,
) -> Option<(u8, Vec<u8>)> {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(stream)).await {
            Ok(Some((KIND_STREAM_OUT, _))) => {}
            Ok(Some(frame)) => return Some(frame),
            Ok(None) | Err(_) => return None,
        }
    }
    None
}

async fn observe_stream_input_outcome(
    stream: &mut UnixStream,
    marker: &[u8],
    timeout: Duration,
) -> (bool, Option<(u8, Vec<u8>)>) {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut output = Vec::new();
    let mut non_output = None;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(stream)).await {
            Ok(Some((KIND_STREAM_OUT, bytes))) => output.extend_from_slice(&bytes),
            Ok(Some((KIND_STREAM_END, _))) | Ok(None) | Err(_) => break,
            Ok(Some(frame)) => non_output = Some(frame),
        }
        if output.windows(marker.len()).any(|window| window == marker) && non_output.is_some() {
            break;
        }
    }
    (
        output.windows(marker.len()).any(|window| window == marker),
        non_output,
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_agents_returns_empty_initially() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);
    assert_eq!(resp.agents.as_deref(), Some(&[][..] as &[String]));
}

// PRD #76 M2.12: `tab_membership` round-trips through the StartAgent →
// list_agents wire path so the TUI can rebuild orchestration tabs on
// reconnect instead of stranding every hydrated pane on the dashboard. Two
// end-to-end paths: the deprecated `TabMembership::Mode` variant (legacy
// records an older TUI still sends) and Orchestration.

async fn start_agent_with_membership(server: &Server, membership: TabMembership) -> String {
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StartAgent {
            repository: None,
            command: Some("sh -c 'sleep 30'".into()),
            cwd: Some("/tmp".into()),
            display_name: Some("auditor".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            tab_membership: Some(membership),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "start-agent failed: {:?}", resp.error);
    resp.id.expect("start-agent response missing id")
}

#[tokio::test]
async fn start_agent_with_mode_membership_round_trip() {
    let server = start_server().await;

    let id = start_agent_with_membership(
        &server,
        TabMembership::Mode {
            name: "k8s-ops".into(),
        },
    )
    .await;

    let records = server.registry.agent_records();
    let rec = records
        .iter()
        .find(|r| r.id == id)
        .expect("agent missing from list_agents");
    assert_eq!(
        rec.tab_membership,
        Some(TabMembership::Mode {
            name: "k8s-ops".into()
        })
    );
    server.registry.shutdown_all();
}

/// Round-12 auditor #2: StartAgent must reject a TabMembership
/// whose `orchestration_cwd` carries hostile bytes — control chars,
/// NUL, oversized strings, relative paths. End-to-end guard at the
/// wire boundary; the agent_pty unit tests already pin
/// `validate_tab_membership`'s axes individually.
#[tokio::test]
async fn start_agent_rejects_orchestration_cwd_with_control_byte() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StartAgent {
            repository: None,
            command: Some("sh -c 'sleep 30'".into()),
            cwd: Some("/tmp".into()),
            display_name: Some("auditor".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            tab_membership: Some(TabMembership::Orchestration {
                name: "tdd-cycle".into(),
                role_index: 0,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd: Some("/proj/\x1b[31m".into()),
                display_title: None,
                orchestration_id: Some("orch-test-0".to_string()),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(
        !resp.ok,
        "start-agent must reject a tab_membership with a control-byte orchestration_cwd"
    );
    let err = resp.error.unwrap_or_default();
    assert!(
        err.to_lowercase().contains("tab_membership"),
        "expected the rejection to mention tab_membership; got: {err}"
    );
    // No agent should have been created.
    assert!(
        server.registry.agent_records().is_empty(),
        "rejected spawn must not leave a daemon-side agent behind"
    );
    server.registry.shutdown_all();
}

#[tokio::test]
async fn start_agent_with_orchestration_membership_round_trip() {
    let server = start_server().await;

    let id = start_agent_with_membership(
        &server,
        TabMembership::Orchestration {
            name: "tdd-cycle".into(),
            role_index: 2,
            role_name: "coder".into(),
            is_start_role: false,
            orchestration_cwd: None,
            display_title: None,
            orchestration_id: Some("orch-test-0".to_string()),
        },
    )
    .await;

    let records = server.registry.agent_records();
    let rec = records
        .iter()
        .find(|r| r.id == id)
        .expect("agent missing from list_agents");
    assert_eq!(
        rec.tab_membership,
        Some(TabMembership::Orchestration {
            name: "tdd-cycle".into(),
            role_index: 2,
            role_name: "coder".into(),
            is_start_role: false,
            orchestration_cwd: None,
            display_title: None,
            orchestration_id: Some("orch-test-0".to_string()),
        })
    );
    server.registry.shutdown_all();
}

// PRD #76 M2.15: spawn-time rows/cols are no longer the hardcoded 24/80
// VT100 default — the TUI computes the value from its real viewport.
// Pin the wire-format round-trip for explicit non-default values so a
// regression that re-hardcodes the field, or quietly substitutes the
// `default_rows`/`default_cols` defaults on the encode path, fails the
// build. The fields are old (M2.12 already used them implicitly via the
// 24/80 defaults), so the only thing changing in M2.15 is that callers
// finally pass real values — and those real values must survive
// `serde_json` round-trip on the daemon side.
#[tokio::test]
async fn start_agent_round_trips_explicit_rows_cols() {
    let server = start_server().await;

    let req = AttachRequest::StartAgent {
        repository: None,
        command: Some("sh -c 'sleep 30'".into()),
        cwd: None,
        display_name: None,
        // Pick values that are obviously NOT the 24/80 defaults so a regression
        // that silently substitutes defaults shows up immediately. Choosing
        // 50/200 also exercises a cols value > 127 (catches accidental
        // narrowing to `i8` / `u7` on the wire).
        rows: 50,
        cols: 200,
        env: vec![],
        tab_membership: None,
        agent_type: None,
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    };

    // Wire round-trip: encode + decode via the same serde path the daemon
    // uses, and verify the values come back identical. This is the spec's
    // primary assertion — the daemon's handler reads these fields off the
    // decoded value, so if the round-trip is lossy the daemon would see
    // 24/80 (the serde defaults) and open the PTY at the wrong size.
    let json = serde_json::to_string(&req).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["rows"], 50);
    assert_eq!(v["cols"], 200);
    let back: AttachRequest = serde_json::from_str(&json).unwrap();
    match back {
        AttachRequest::StartAgent { rows, cols, .. } => {
            assert_eq!(rows, 50);
            assert_eq!(cols, 200);
        }
        _ => panic!("wrong variant"),
    }

    // End-to-end sanity: the daemon accepts the non-default values
    // without error and the agent appears in `list_agents`. This catches
    // a regression where the server-side handler validates rows/cols
    // against a narrower range than the wire schema allows.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &req).await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "start-agent failed: {:?}", resp.error);
    let id = resp.id.expect("start-agent response missing id");
    assert!(server.registry.agent_ids().contains(&id));
    server.registry.shutdown_all();
}

// PRD #76 M2.15 fixup F4 — forward-compat coverage for the older-client
// wire shape. The fields `rows` / `cols` carry `#[serde(default = ...)]`
// so an older client that omits them deserializes to the 24/80 VT100
// defaults rather than failing the decode. Without this test, an
// accidental removal of those serde attributes (or a rename of the
// `default_rows` / `default_cols` functions) would silently break the
// older-client → newer-daemon path: every reconnect from a stale binary
// would crash with a `missing field` decode error, even though the
// daemon's intent is to gracefully accept the legacy shape.
#[test]
fn start_agent_deserializes_old_client_shape_without_rows_cols() {
    // Hand-crafted JSON literal that mirrors what an older client (one
    // built before M2.15 added the rows/cols TUI plumbing) would have
    // serialized: the type tag, the legacy fields, no rows / no cols.
    // The literal is deliberately not built from a Rust struct so a
    // regression that drops `#[serde(default = ...)]` from the type
    // shows up here even if the encoding side is updated in lockstep.
    let json = r#"{
        "op": "start-agent",
        "command": "sh -c 'sleep 30'",
        "cwd": null,
        "display_name": null,
        "env": []
    }"#;

    let decoded: AttachRequest = serde_json::from_str(json).expect(
        "older client shape must deserialize via #[serde(default)] on rows/cols/tab_membership",
    );
    match decoded {
        AttachRequest::StartAgent {
            rows,
            cols,
            tab_membership,
            agent_type,
            ..
        } => {
            assert_eq!(rows, 24, "missing `rows` must default to the VT100 24");
            assert_eq!(cols, 80, "missing `cols` must default to the VT100 80");
            assert!(
                tab_membership.is_none(),
                "missing `tab_membership` must default to None (dashboard pane)"
            );
            // PRD #76 M2.13: same forward-compat shape — an older client
            // that doesn't know about `agent_type` must still deserialize
            // and the field defaults to `None`. Without
            // `#[serde(default)]` on the variant field, an older client
            // pointing at a newer daemon would fail to encode requests
            // that omit `agent_type` — defeating the same backwards-compat
            // contract M2.11/M2.12 established for the earlier fields.
            assert!(
                agent_type.is_none(),
                "missing `agent_type` must default to None (unknown agent / not echoed back)"
            );
        }
        other => panic!("expected StartAgent variant, got {other:?}"),
    }
}

// PRD #76 M2.13: round-trip an explicit `agent_type` through the wire
// format. Mirrors `start_agent_round_trips_explicit_rows_cols` so a
// regression that drops the field from `AttachRequest::StartAgent` (or
// from the serde derive) lights up here, not silently at a stalled
// hydration on reconnect. The wire shape also has to be
// `"agent_type": "claude_code"` (snake_case via the enum's
// `rename_all = "snake_case"`), so this also pins the snake-case wire
// label that the daemon's apply_event already uses for AgentEvent JSON.
#[test]
fn start_agent_round_trips_explicit_agent_type() {
    let req = AttachRequest::StartAgent {
        repository: None,
        command: Some("claude".into()),
        cwd: None,
        display_name: None,
        rows: 24,
        cols: 80,
        env: vec![],
        tab_membership: None,
        agent_type: Some(AgentType::ClaudeCode),
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    };

    let json = serde_json::to_string(&req).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        v["agent_type"], "claude_code",
        "agent_type must serialize as snake_case to match the AgentEvent wire shape"
    );

    let back: AttachRequest = serde_json::from_str(&json).unwrap();
    match back {
        AttachRequest::StartAgent { agent_type, .. } => {
            assert_eq!(agent_type, Some(AgentType::ClaudeCode));
        }
        other => panic!("expected StartAgent variant, got {other:?}"),
    }

    // OpenCode round-trip too, so a regression that only added the
    // ClaudeCode variant to the serde mapping shows up.
    let req_oc = AttachRequest::StartAgent {
        repository: None,
        command: Some("opencode".into()),
        cwd: None,
        display_name: None,
        rows: 24,
        cols: 80,
        env: vec![],
        tab_membership: None,
        agent_type: Some(AgentType::OpenCode),
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    };
    let json_oc = serde_json::to_string(&req_oc).unwrap();
    let back_oc: AttachRequest = serde_json::from_str(&json_oc).unwrap();
    match back_oc {
        AttachRequest::StartAgent { agent_type, .. } => {
            assert_eq!(agent_type, Some(AgentType::OpenCode));
        }
        other => panic!("expected StartAgent variant, got {other:?}"),
    }
}

// PRD #76 M2.13: the daemon's echo via `list_agents` must round-trip
// `agent_type` so the TUI's hydration path can seed the placeholder
// session with the daemon-known type. Old clients that don't know about
// the field must still decode the record cleanly (forward compat),
// and a daemon-side `None` must be omitted from the wire payload so
// pre-M2.13 clients keep accepting the record.
#[test]
fn agent_record_round_trips_explicit_agent_type() {
    let rec = AgentRecord {
        placement: None,
        input_held: None,
        input_discarded: None,
        project_config_exists: None,
        restore_warning: None,
        id: "11".into(),
        pane_id_env: Some("pid-11".into()),
        display_name: Some("coder".into()),
        cwd: Some("/work".into()),
        tab_membership: None,
        agent_type: Some(AgentType::ClaudeCode),
        rows: 0,
        cols: 0,
        live: None,
        spawned_at_ms: None,
        cli_name: None,
        crashed: None,
        orchestrator_context_path: None,
        authoring_kind: None,
        inbox: None,
    };
    let json = serde_json::to_string(&rec).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["agent_type"], "claude_code");

    let back: AgentRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(back.agent_type, Some(AgentType::ClaudeCode));
}

#[test]
fn agent_record_omits_agent_type_when_none() {
    let rec = AgentRecord {
        placement: None,
        input_held: None,
        input_discarded: None,
        project_config_exists: None,
        restore_warning: None,
        id: "12".into(),
        pane_id_env: None,
        display_name: None,
        cwd: None,
        tab_membership: None,
        agent_type: None,
        rows: 0,
        cols: 0,
        live: None,
        spawned_at_ms: None,
        cli_name: None,
        crashed: None,
        orchestrator_context_path: None,
        authoring_kind: None,
        inbox: None,
    };
    let v: serde_json::Value = serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
    assert!(
        !v.as_object().unwrap().contains_key("agent_type"),
        "agent_type=None should be omitted from the wire payload so older clients keep decoding"
    );
    // Forward compat: a record without `agent_type` in the JSON must
    // still decode (the older daemon shape from before M2.13).
    let legacy_json = r#"{
        "id": "13",
        "pane_id_env": null,
        "display_name": null,
        "cwd": null
    }"#;
    let back: AgentRecord = serde_json::from_str(legacy_json)
        .expect("older daemon shape must decode via #[serde(default)] on agent_type");
    assert!(
        back.agent_type.is_none(),
        "missing `agent_type` in older daemon record must default to None"
    );
}

// PRD #161 M1.1: the handshake reply gains two additive, optional fields —
// a `running_agents` summary (count + display names) and a `daemon_version`
// string (the daemon's `DAD_VERSION` semver). Both must round-trip through the
// same serde path the daemon uses, and an older-shape payload that lacks them
// must still decode (with both as `None`) so the wire stays forward-compatible
// and no `PROTOCOL_VERSION` bump is needed.
#[test]
fn attach_response_round_trips_running_agents_and_daemon_version() {
    let mut resp = AttachResponse::ok();
    resp.running_agents = Some(RunningAgentsSummary {
        count: 2,
        names: vec!["alpha".into(), "beta".into()],
        forecast: Vec::new(),
        ids: Vec::new(),
    });
    resp.daemon_version = Some("0.31.1".into());

    let json = serde_json::to_string(&resp).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    // Wire shape: the summary is a nested object, the version a bare string.
    assert_eq!(v["running_agents"]["count"], 2);
    assert_eq!(v["running_agents"]["names"][0], "alpha");
    assert_eq!(v["running_agents"]["names"][1], "beta");
    assert_eq!(v["daemon_version"], "0.31.1");

    let back: AttachResponse = serde_json::from_str(&json).unwrap();
    let summary = back
        .running_agents
        .expect("running_agents must survive the round-trip");
    assert_eq!(summary.count, 2);
    assert_eq!(summary.names, vec!["alpha".to_string(), "beta".to_string()]);
    assert_eq!(back.daemon_version.as_deref(), Some("0.31.1"));
}

#[test]
fn attach_response_omits_running_agents_and_daemon_version_when_none() {
    // Forward compat (encode side): an unrelated response (e.g. list-agents)
    // must NOT carry either new field on the wire, so a pre-PRD-161 client
    // keeps decoding the payload untouched.
    let resp = AttachResponse::ok();
    let v: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
    let obj = v.as_object().unwrap();
    assert!(
        !obj.contains_key("running_agents"),
        "running_agents=None should be omitted from the wire payload"
    );
    assert!(
        !obj.contains_key("daemon_version"),
        "daemon_version=None should be omitted from the wire payload"
    );
}

#[test]
fn attach_response_deserializes_legacy_shape_without_running_agents_or_daemon_version() {
    // Forward compat (decode side): a pre-PRD-161 daemon emits a hello reply
    // with only `server_version` / `build_version`. The newer client must
    // accept that older shape and decode both new fields as `None`.
    let json = r#"{"ok":true,"server_version":3,"build_version":"0.31.0-gdeadbee"}"#;
    let resp: AttachResponse = serde_json::from_str(json).unwrap();
    assert!(resp.ok);
    assert_eq!(resp.server_version, Some(3));
    assert_eq!(resp.build_version.as_deref(), Some("0.31.0-gdeadbee"));
    assert!(
        resp.running_agents.is_none(),
        "missing `running_agents` in older daemon reply must default to None"
    );
    assert!(
        resp.daemon_version.is_none(),
        "missing `daemon_version` in older daemon reply must default to None"
    );
}

#[test]
fn running_agents_summary_count_only_payload_decodes_empty_names() {
    // Forward compat for the summary's own shape: a payload that carried only
    // a `count` (a future option B advertising a number without enumerating
    // names) must decode `names` as an empty Vec via `#[serde(default)]`.
    let json = r#"{"count":3}"#;
    let summary: RunningAgentsSummary = serde_json::from_str(json).unwrap();
    assert_eq!(summary.count, 3);
    assert!(summary.names.is_empty());
}

#[test]
fn running_agents_summary_from_records_uses_display_name_then_id() {
    // The summary's label for each agent is its `display_name` when set,
    // falling back to the id so the restart prompt always has something to
    // print. Order follows the records as given.
    let records = vec![
        AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: "7".into(),
            pane_id_env: None,
            display_name: Some("coder".into()),
            cwd: None,
            tab_membership: None,
            agent_type: None,
            rows: 0,
            cols: 0,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        },
        AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: "9".into(),
            pane_id_env: None,
            display_name: None,
            cwd: None,
            tab_membership: None,
            agent_type: None,
            rows: 0,
            cols: 0,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        },
    ];
    let summary = RunningAgentsSummary::from_records(&records);
    assert_eq!(summary.count, 2);
    assert_eq!(summary.names, vec!["coder".to_string(), "9".to_string()]);

    // An empty registry yields a zero-count, empty-names summary.
    let empty = RunningAgentsSummary::from_records(&[]);
    assert_eq!(empty.count, 0);
    assert!(empty.names.is_empty());
}

// PRD #161 M1.1: the live daemon's `Hello` handler must populate the
// running-agent summary from its registry, and `hello()` must advertise the
// daemon's `DAD_VERSION`. Drive the in-process attach server with a real
// agent running so the reply carries a non-empty summary.
#[tokio::test]
async fn hello_response_carries_running_agents_and_daemon_version() {
    let server = start_server().await;
    let id = start_agent(&server, "sleep 30").await;

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Hello {
            client_version: 3,
            client_build_version: None,
            follow_on: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;

    assert!(resp.ok);
    assert_eq!(
        resp.daemon_version.as_deref(),
        Some(env!("DAD_VERSION")),
        "hello reply must advertise the daemon's DAD_VERSION"
    );
    let summary = resp
        .running_agents
        .expect("hello reply must carry a running-agent summary");
    assert_eq!(summary.count, 1, "exactly one agent is running");
    assert_eq!(
        summary.names,
        vec![id],
        "the summary names the running agent (id fallback — no display_name set)"
    );
}

// PRD #1589 (review on PR #1681): a `Hello` with `follow_on` keeps the
// connection open for exactly one more request, which the daemon whose reply
// advertised `hello-follow-on` serves; a `Hello` without it closes after the
// reply, as it always did.
#[tokio::test]
async fn hello_follow_on_serves_one_more_request_on_the_same_connection() {
    let server = start_server().await;

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    let hello = AttachRequest::Hello {
        client_version: PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: true,
    };
    write_request(&mut s, &hello).await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);
    assert!(
        resp.capabilities
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|c| c == dot_agent_deck::daemon_protocol::CAP_HELLO_FOLLOW_ON),
        "the reply advertises the follow-on: {:?}",
        resp.capabilities
    );
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let listed = read_response(&mut s).await;
    assert!(listed.ok, "{:?}", listed.error);
    // One only: the follow-on's own connection closes after its reply, even
    // when that request is another `Hello` asking for a follow-on.
    let mut buf = [0u8; 1];
    assert_eq!(s.read(&mut buf).await.unwrap(), 0, "closed after one");

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &hello).await;
    read_response(&mut s).await;
    write_request(&mut s, &hello).await;
    assert!(read_response(&mut s).await.ok);
    assert_eq!(s.read(&mut buf).await.unwrap(), 0, "no second follow-on");

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        },
    )
    .await;
    read_response(&mut s).await;
    assert_eq!(s.read(&mut buf).await.unwrap(), 0, "no follow-on asked");
}

#[tokio::test]
async fn start_agent_with_invalid_membership_name_is_rejected() {
    // M2.12 fixup reviewer #2: an invalid `tab_membership.name` (empty,
    // over-128-byte, or any of the control bytes the dashboard render
    // path renders as a span) must *reject* the spawn rather than
    // silently dropping the membership to `None`. Silent drop hid bad
    // spawn metadata behind a pane that looked dashboard-resident on
    // reconnect. Covers all five edge cases from `is_valid_display_name`.
    let server = start_server().await;

    let cases: &[(&str, String)] = &[
        ("empty", String::new()),
        ("129-byte", "a".repeat(129)),
        ("embedded \\n", "ok\nname".into()),
        ("embedded \\r", "ok\rname".into()),
        ("embedded \\0", "ok\0name".into()),
    ];

    for (label, name) in cases {
        let mut s = UnixStream::connect(&server.path).await.unwrap();
        write_request(
            &mut s,
            &AttachRequest::StartAgent {
                repository: None,
                command: Some("sh -c 'sleep 30'".into()),
                cwd: Some("/tmp".into()),
                display_name: Some("auditor".into()),
                rows: 24,
                cols: 80,
                env: vec![],
                tab_membership: Some(TabMembership::Mode { name: name.clone() }),
                agent_type: None,
                seed: None,
                authoring_kind: None,
                client_seeded_kind: None,
                remember_command: false,
                from_snapshot: false,
            },
        )
        .await;
        let resp = read_response(&mut s).await;
        assert!(
            !resp.ok,
            "case {label}: spawn must fail for invalid tab_membership name, got ok response"
        );
        assert!(
            resp.id.is_none(),
            "case {label}: rejected spawn must not return an id"
        );
        assert!(
            resp.error
                .as_deref()
                .is_some_and(|e| e.contains("tab_membership")),
            "case {label}: error must mention tab_membership, got {:?}",
            resp.error
        );
    }

    // And the daemon must not have spawned anything across all five
    // cases — invalid metadata, no agent.
    assert!(
        server.registry.is_empty(),
        "no agents should be spawned when tab_membership validation rejects"
    );
    server.registry.shutdown_all();
}

#[tokio::test]
async fn start_list_stop_round_trip() {
    let server = start_server().await;

    let id = start_agent(&server, "/bin/sh").await;

    // list-agents sees the new id.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let resp = read_response(&mut s).await;
    assert_eq!(resp.agents, Some(vec![id.clone()]));

    // stop-agent succeeds and the registry is empty afterwards.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StopAgent {
            id: id.clone(),
            keep_worktree: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);

    // Verify via the in-process registry handle.
    assert!(server.registry.is_empty());
}

#[tokio::test]
async fn stop_unknown_agent_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StopAgent {
            id: "does-not-exist".into(),
            keep_worktree: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
    assert!(resp.error.is_some());
}

#[tokio::test]
async fn malformed_request_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    // Send a REQ frame with non-JSON payload.
    write_frame(&mut s, KIND_REQ, b"not json").await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.contains("malformed request"))
    );
}

/// PRD #819 M2 (recon §5c): a syntactically valid request naming an `op` this
/// daemon does not know gets a clean structured `ok:false` — not a panic, not
/// silence, not an abrupt close.
///
/// `malformed_request_returns_err` above covers **non-JSON** input, which is a
/// different failure: it never reaches serde's enum dispatch. This is the case
/// the whole cross-version degradation story rests on — an older daemon meeting
/// a verb from a newer client — and it was untested.
///
/// The assertion deliberately does NOT pin serde's `unknown variant …` wording.
/// That text is not a stability contract, and nothing may branch on it; the
/// contract being pinned here is the SHAPE of the reply, which is why the
/// `capabilities` field exists.
#[tokio::test]
async fn unknown_op_returns_structured_error_not_a_panic() {
    let server = start_server().await;
    let resp = issue_json_request(
        &server,
        serde_json::json!({ "op": "no-such-verb-from-a-later-build", "path": "/tmp" }),
    )
    .await;
    assert!(!resp.ok, "an unknown op must be refused, not accepted");
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.contains("malformed request")),
        "unknown op must reply with the structured malformed-request error, got {:?}",
        resp.error
    );

    // The daemon is still serving: an unknown op ends that request cycle, not
    // the process. This is the half a panic would fail.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let follow_up = read_response(&mut s).await;
    assert!(
        follow_up.ok,
        "daemon must keep serving after an unknown op: {:?}",
        follow_up.error
    );
}

/// PRD #819 M2: every project verb is REACHABLE — it parses and dispatches
/// rather than failing the decode. That is what makes the behaviour tests fail
/// on behaviour instead of on an `unknown variant` error indistinguishable from
/// a typo.
///
/// M3 landed the behaviour behind two of the three and **M4 landed the third**,
/// so this test now pins the same claim for all of them: every verb answers for
/// real, and none may report `unimplemented` any more — which is what would
/// otherwise let an implementation be quietly reverted and read as a stub.
///
/// `/tmp` exists and is a directory but holds no `.dot-agent-deck.toml`, so both
/// `resolve-project` and `prepare-workflow` reach the resolver proper and refuse
/// with the bounded `unresolved` code rather than at a boundary check. That is
/// the interesting refusal: it proves the verb did filesystem work.
#[tokio::test]
async fn project_verbs_are_reachable_and_none_report_unimplemented() {
    let server = start_server().await;

    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": "/tmp",
            "orchestration": "dispatch",
            "task": "do the thing",
        }),
    )
    .await;
    assert!(
        !resp.ok,
        "prepare-workflow must not report a hollow success"
    );
    assert!(
        resp.workflow_prepared.is_none(),
        "a refusal carries no PreparedOrchestration"
    );
    let error = resp.error.unwrap_or_default();
    assert!(
        !error.starts_with(PROJECT_ERR_UNIMPLEMENTED),
        "M4 landed the safe publish, so prepare-workflow must never answer \
         `{PROJECT_ERR_UNIMPLEMENTED}` again: {error:?}"
    );
    assert!(
        error.starts_with(PROJECT_ERR_UNRESOLVED),
        "/tmp is not a project, so prepare-workflow must refuse it with the bounded \
         `{PROJECT_ERR_UNRESOLVED}` code, got {error:?}"
    );
    assert!(
        !error.contains("/tmp"),
        "an arbitrary path must not be echoed back: {error:?}"
    );
    assert!(
        !error.contains("malformed request"),
        "prepare-workflow must PARSE — a decode failure means the variant is not wired: {error:?}"
    );

    // `list-projects` derives its answer from state this server holds, and this
    // one holds nothing — so the honest answer is an EMPTY listing with
    // `ok: true`, not a refusal. "This daemon knows nothing live" is a state the
    // client renders, not a failure it reports.
    let resp = issue_json_request(&server, serde_json::json!({ "op": "list-projects" })).await;
    assert!(
        resp.ok,
        "list-projects must answer from what the daemon holds, got {:?}",
        resp.error
    );
    let listing = resp
        .projects
        .expect("a successful list-projects must carry a ProjectListing");
    assert!(
        listing.projects.is_empty() && listing.primary.is_none(),
        "a server holding nothing live must offer nothing: {listing:?}"
    );

    // `/tmp` exists and is a directory, so this exercises the resolve path
    // proper rather than a boundary refusal: no `.dot-agent-deck.toml` there
    // means a bounded `unresolved`, and never `unimplemented`.
    let resp = issue_json_request(
        &server,
        serde_json::json!({ "op": "resolve-project", "path": "/tmp" }),
    )
    .await;
    assert!(!resp.ok, "/tmp is not a project, so resolve must refuse it");
    assert!(
        resp.project.is_none(),
        "a refusal carries no ResolvedProject"
    );
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_UNRESOLVED),
        "expected the bounded `{PROJECT_ERR_UNRESOLVED}` code, got {error:?}"
    );
    assert!(
        !error.contains("/tmp"),
        "an arbitrary path must not be echoed back: {error:?}"
    );
}

/// PRD #819 A5: the boundary validation is real now, ahead of the behaviour.
/// A rejected path never reaches a filesystem, and the refusal names no path —
/// see the disclosure split in the PRD.
#[tokio::test]
async fn project_verbs_reject_a_bad_path_at_the_boundary() {
    let server = start_server().await;

    let oversized = format!("/{}", "a".repeat(4096));
    for bad in [
        "",
        "relative/path",
        "/has/a\u{7f}delete",
        "/has/a\u{1}control",
        oversized.as_str(),
    ] {
        let resp = issue_json_request(
            &server,
            serde_json::json!({ "op": "resolve-project", "path": bad }),
        )
        .await;
        assert!(!resp.ok, "resolve-project must refuse {bad:?}");
        let error = resp.error.unwrap_or_default();
        assert!(
            error.starts_with(PROJECT_ERR_INVALID_PATH),
            "expected `{PROJECT_ERR_INVALID_PATH}` for {bad:?}, got {error:?}"
        );
        assert!(
            !error.contains(bad) || bad.is_empty(),
            "the refusal must not echo the caller-supplied path: {error:?}"
        );
    }
}

/// PRD #819 A5: `PrepareWorkflow.task` is bounded SERVER-side, at the wire
/// boundary and before any filesystem work. The desktop's own 64 KiB check is a
/// UI affordance, not a bound this daemon may rely on.
#[tokio::test]
async fn prepare_workflow_bounds_the_task_at_the_boundary() {
    let server = start_server().await;

    let over = "x".repeat(dot_agent_deck::bounded_read::MAX_TASK_BYTES as usize + 1);
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": "/tmp",
            "orchestration": "dispatch",
            "task": over,
        }),
    )
    .await;
    assert!(!resp.ok);
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_TASK_REJECTED),
        "expected `{PROJECT_ERR_TASK_REJECTED}`, got {error:?}"
    );

    // Exactly at the limit is accepted by the bound, so it falls through to the
    // resolver and refuses on `/tmp` not being a project — which is how we know
    // the bound is a bound and not an off-by-one that rejects legitimate input.
    // (Before M4 the fall-through landed on `unimplemented`; the claim being
    // pinned is unchanged — the task got PAST the length check.)
    let at_limit = "x".repeat(dot_agent_deck::bounded_read::MAX_TASK_BYTES as usize);
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": "/tmp",
            "orchestration": "dispatch",
            "task": at_limit,
        }),
    )
    .await;
    assert!(!resp.ok);
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.starts_with(PROJECT_ERR_UNRESOLVED)),
        "a task exactly at the limit must pass the bound and reach the resolver, got {:?}",
        resp.error
    );
}

/// PRD #819 A5: the path is validated BEFORE the task, so a request that is
/// wrong in both ways names the path — and, more importantly, an invalid path
/// is refused whatever the task carries.
#[tokio::test]
async fn prepare_workflow_validates_the_path_before_the_task() {
    let server = start_server().await;
    let over = "x".repeat(dot_agent_deck::bounded_read::MAX_TASK_BYTES as usize + 1);
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": "not-absolute",
            "orchestration": "dispatch",
            "task": over,
        }),
    )
    .await;
    assert!(!resp.ok);
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.starts_with(PROJECT_ERR_INVALID_PATH)),
        "path validation runs first, got {:?}",
        resp.error
    );
}

/// A minimal real project, minted inside the per-test scratch root.
///
/// Returns the CANONICAL directory: the harness temp base can itself sit behind
/// a symlink, and PRD #819's whole point is that one canonical spelling carries
/// end to end — so a test that compared against the raw spelling would fail for
/// a reason that has nothing to do with the verb.
fn mint_project(toml: &str) -> (TempDir, PathBuf) {
    let dir = test_temp::tempdir().expect("mint the project sandbox");
    std::fs::write(dir.path().join(".dot-agent-deck.toml"), toml).expect("seed the project config");
    let canonical = std::fs::canonicalize(dir.path()).expect("canonicalize the project sandbox");
    approve(&canonical);
    (dir, canonical)
}

/// PRD #1885: approve every orchestration of the config in `dir`, through the
/// real store API, in a store private to this test process — preparing and a
/// prepared start run only an approved orchestration, and these tests are about
/// the verbs. Best effort: a config that does not parse has nothing to approve.
fn approve(dir: &std::path::Path) {
    use dot_agent_deck::project_trust::{TrustStore, approve_all};
    static STORE: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    let store = STORE.get_or_init(|| test_temp::tempdir().expect("mint the trust store dir"));
    let _ = TrustStore::use_state_dir_for_this_process(store.path().to_path_buf());
    let _ = approve_all(&TrustStore::default_location(), dir);
}

const LAUNCHABLE_PROJECT: &str = r#"
[[orchestrations]]
name = "loop"

[[orchestrations.roles]]
name = "planner"
command = "cat"
start = true
prompt_template = "Coordinate through the configured team."

[[orchestrations.roles]]
name = "builder"
command = "cat"
description = "Implements the requested change"
"#;

fn published_context_files(project: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(project.join(".dot-agent-deck"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("orchestrator-context"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Scenario: Resolve a project, change its config, and confirm stale preparation
/// publishes no context; an omitted revision still permits a fresh launch.
///
/// PRD #819 M4: `ResolveProject` hands back a revision derived from the config
/// bytes, `PrepareWorkflow` echoes it, and a revision that no longer matches the
/// file on disk is refused — **before** anything is published.
///
/// The ordering is the assertion that matters. A stale revision that were
/// checked after the write would still report an error while having already
/// replaced the coordinator context, which is the TOCTOU this field exists to
/// close rather than to describe.
#[tokio::test]
async fn prepare_workflow_refuses_a_stale_config_revision_before_publishing() {
    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);

    let resp = issue_json_request(
        &server,
        serde_json::json!({ "op": "resolve-project", "path": project.to_str().unwrap() }),
    )
    .await;
    assert!(resp.ok, "resolve must succeed: {:?}", resp.error);
    let resolved = resp.project.expect("a ResolvedProject");
    let revision = resolved
        .config_revision
        .expect("PRD #819 M4: a resolve carries the revision the launch echoes back");

    // The config changes underneath the client. Nothing tells it; that is the
    // window.
    std::fs::write(
        project.join(".dot-agent-deck.toml"),
        LAUNCHABLE_PROJECT.replace("Implements the requested change", "Something else entirely"),
    )
    .expect("rewrite the project config");
    // PRD #1885: the new text is approved, as a user would approve it, so the
    // refusal below is about the stale revision (checked first) and the launch
    // with no expectation is about the revision field, not the gate.
    approve(&project);

    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": project.to_str().unwrap(),
            "orchestration": "loop",
            "task": "Launch against a snapshot that no longer exists.",
            "config_revision": revision,
        }),
    )
    .await;
    assert!(!resp.ok, "a stale revision must be refused");
    assert!(
        resp.workflow_prepared.is_none(),
        "a refused preparation carries no PreparedOrchestration"
    );
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_STALE_REVISION),
        "expected the stable `{PROJECT_ERR_STALE_REVISION}` code, got {error:?}"
    );
    assert!(
        published_context_files(&project).is_empty(),
        "the revision check must run BEFORE any context publish"
    );

    // An ABSENT revision means "I have no expectation", not "any revision" — the
    // client that has not resolved yet must still be able to launch, which is
    // what keeps the field additive rather than a new requirement.
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": project.to_str().unwrap(),
            "orchestration": "loop",
            "task": "Launch with no revision expectation.",
        }),
    )
    .await;
    assert!(
        resp.ok,
        "a preparation that names no revision must still succeed: {:?}",
        resp.error
    );
    assert!(
        !published_context_files(&project).is_empty(),
        "and it must publish a context"
    );
}

/// Scenario: Ask the daemon to prepare an unknown orchestration and confirm it
/// publishes no context file and starts no role.
///
/// PRD #819 M4: a preparation that fails publishes nothing and starts nothing.
///
/// The e2e (`project/launch/001`) pins the same claim through a real
/// `daemon serve`; this is the fast-tier half, and it is here because "starts no
/// roles" is a property of the ORDERING — every step that can fail runs before
/// the publish, and the verb spawns nothing at all — which is cheapest to
/// regress and cheapest to catch.
#[tokio::test]
async fn a_failed_preparation_publishes_nothing_and_starts_no_roles() {
    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);

    assert!(
        server.registry.agent_records().is_empty(),
        "precondition: no panes before the preparation"
    );

    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": project.to_str().unwrap(),
            "orchestration": "no-such-orchestration",
            "task": "This preparation must fail.",
        }),
    )
    .await;
    assert!(!resp.ok, "an unknown orchestration must be refused");
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_NO_ORCHESTRATION),
        "expected `{PROJECT_ERR_NO_ORCHESTRATION}`, got {error:?}"
    );
    assert!(
        !error.contains("loop"),
        "the refusal must not enumerate the orchestrations the config declares: {error:?}"
    );
    assert!(
        published_context_files(&project).is_empty(),
        "a failed preparation must publish no context"
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a failed preparation must start no roles"
    );
}

/// Scenario: Symlink the project's context directory elsewhere and confirm the
/// daemon refuses preparation without publishing through the link.
///
/// PRD #819 M4: the publish's symlink refusal is reachable **through the verb**,
/// not only through a direct call to the publish function.
///
/// `tests/context_publish.rs` pins the publish primitive's six hardening cases
/// in isolation. This one pins that the daemon actually routes through it: a
/// project whose `.dot-agent-deck` is a symlink refuses the launch with the
/// stable `publish-failed` code, writes nothing through the link, and starts
/// nothing.
#[tokio::test]
async fn prepare_workflow_refuses_a_symlinked_context_directory() {
    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);

    // The link target sits outside the project, which is the shape that matters:
    // a publish that followed it would write the coordinator context — task,
    // prompt template, role descriptions — somewhere the operator never named.
    let elsewhere = test_temp::tempdir().expect("mint the link target");
    let elsewhere = std::fs::canonicalize(elsewhere.path()).expect("canonicalize the link target");
    std::os::unix::fs::symlink(&elsewhere, project.join(".dot-agent-deck"))
        .expect("symlink .dot-agent-deck out of the project");

    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": project.to_str().unwrap(),
            "orchestration": "loop",
            "task": "This must not be written through a symlink.",
        }),
    )
    .await;
    assert!(!resp.ok, "a symlinked .dot-agent-deck must be refused");
    assert!(resp.workflow_prepared.is_none());
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_PUBLISH_FAILED),
        "expected `{PROJECT_ERR_PUBLISH_FAILED}`, got {error:?}"
    );
    assert!(
        std::fs::read_dir(&elsewhere)
            .expect("list the symlink target")
            .filter_map(Result::ok)
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with("orchestrator-context")),
        "nothing matching orchestrator-context* may be written through the link at {}",
        elsewhere.display()
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a failed preparation must start no roles"
    );
}

/// The wire as a daemon that PREDATES `start-prepared-agent` sees it:
/// [`AttachRequest`] without that variant.
///
/// Deserializing a request into this enum is what such a daemon's
/// `handle_connection` literally does with the frame, so its verdict is the
/// older daemon's answer rather than a description of one. Only the two ops the
/// tests below need are declared — serde's `unknown variant` verdict does not
/// depend on how many siblings an enum has, and every other variant would be
/// dead weight that drifts.
#[derive(Debug, serde::Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
#[allow(dead_code)]
enum PreVerbAttachRequest {
    ListAgents,
    /// Serde ignores unknown keys, which is the whole point: an older daemon
    /// decoded a `start-agent` carrying a `prep_token` and dropped the token on
    /// the floor. Two fields are enough to show that happening.
    StartAgent {
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
    },
}

/// The orchestration membership a prepared start submits: the workflow name, the
/// role, and whether that role is the orchestration's start role.
///
/// A real launch always sends one (`desktop/src-tauri/src/lib.rs`'s
/// `orchestration_start_options`), and since PRD #819's Greptile P1(a) fix the daemon
/// compares it against the token's binding — so a payload carrying `None` here
/// can no longer produce a spawn. The cases below that pass `None` are the ones
/// refused before the identity check is reached: an unknown token, and a payload
/// whose `op` is rewritten so it never decodes as a prepared start at all.
type PreparedMembership<'a> = (&'a str, &'a str, bool);

/// The membership `LAUNCHABLE_PROJECT`'s start role has.
const LAUNCHABLE_START_ROLE: PreparedMembership<'static> = ("loop", "planner", true);

/// A prepared start, as a JSON object, ready to have its `op` rewritten.
fn prepared_start_payload(
    token: &str,
    cwd: Option<&str>,
    membership: Option<PreparedMembership<'_>>,
) -> serde_json::Map<String, serde_json::Value> {
    let request = AttachRequest::StartPreparedAgent {
        prep_token: token.to_string(),
        command: Some("/bin/sh".into()),
        cwd: cwd.map(str::to_string),
        rows: 24,
        cols: 80,
        env: vec![],
        display_name: None,
        tab_membership: membership.map(|(name, role_name, is_start_role)| {
            TabMembership::Orchestration {
                name: name.to_string(),
                role_index: 0,
                role_name: role_name.to_string(),
                is_start_role,
                orchestration_cwd: cwd.map(str::to_string),
                display_title: None,
                orchestration_id: Some("orch-test-0".to_string()),
            }
        }),
        agent_type: None,
        seed: None,
        use_configured_command: false,
    };
    match serde_json::to_value(&request).expect("a prepared start serializes") {
        serde_json::Value::Object(fields) => fields,
        other => panic!("a prepared start must serialize to a JSON object, got {other}"),
    }
}

/// PRD #819 audit follow-up: the preparation token rides on a **distinct op**,
/// and a daemon that does not know that op refuses the whole request without
/// spawning.
///
/// This is the claim the verb exists for, so it is asserted in the three parts
/// it decomposes into rather than gestured at:
///
/// 1. the request really is a new `op` with the token as a top-level field, and
///    a daemon predating it fails the decode — modelled by
///    [`PreVerbAttachRequest`], which is that daemon's `AttachRequest`;
/// 2. the shape it REPLACED does not fail there. The same token on the stable
///    `start-agent` op decodes cleanly against the older enum, which is the
///    fail-open in one line: the request was accepted, the unknown key dropped,
///    and the role started with no preparation enforcement at all. **This build
///    refuses that shape** rather than serving it;
/// 3. an op this build cannot decode takes `handle_connection`'s structured
///    malformed-request path — `ok: false`, nothing spawned, daemon still
///    serving — which is the path an older daemon takes for the real verb.
///
/// Without the fix, part 1 is unwritable (there is no variant) and part 2 is the
/// SHIPPING behaviour rather than a refusal.
#[tokio::test]
async fn a_prepared_start_is_a_distinct_op_an_older_daemon_refuses_closed() {
    let server = start_server().await;
    let token = "prep-0000000000000000000000000000000";
    let payload = prepared_start_payload(token, None, None);

    // ---- 1. A new op, carrying the token as a required top-level field.
    assert_eq!(
        payload.get("op").and_then(serde_json::Value::as_str),
        Some("start-prepared-agent"),
        "the prepared start must be its own op, not a decorated `start-agent`"
    );
    assert_eq!(
        payload
            .get("prep_token")
            .and_then(serde_json::Value::as_str),
        Some(token),
        "the token must be a field of the variant, not an extra key a peer can drop"
    );
    let older =
        serde_json::from_value::<PreVerbAttachRequest>(serde_json::Value::Object(payload.clone()))
            .expect_err("a daemon predating the verb must fail the decode, not accept it");
    assert!(
        older.to_string().contains("unknown variant"),
        "the older daemon's refusal is serde's unknown-variant error, got {older}"
    );

    // The token is REQUIRED, so a caller that omits it is refused by this build
    // too — an optional field here would be the same silent downgrade one hop in.
    let mut tokenless = payload.clone();
    tokenless.remove("prep_token");
    let resp = issue_json_request(&server, serde_json::Value::Object(tokenless)).await;
    assert!(
        !resp.ok,
        "a prepared start with no token must not be served: {resp:?}"
    );
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.contains("malformed request")),
        "a missing required token fails the decode, got {:?}",
        resp.error
    );

    // ---- 2. The shape this replaced, and why it had to be replaced.
    let mut on_start_agent = payload.clone();
    on_start_agent.insert("op".into(), "start-agent".into());
    serde_json::from_value::<PreVerbAttachRequest>(serde_json::Value::Object(
        on_start_agent.clone(),
    ))
    .expect(
        "an older daemon ACCEPTS a token spelled on `start-agent` and drops the key — that is \
         the fail-open the verb removes, and it must be shown rather than asserted",
    );
    let resp = issue_json_request(&server, serde_json::Value::Object(on_start_agent)).await;
    assert!(
        !resp.ok,
        "this build must refuse a token on `start-agent` rather than spawn unenforced"
    );
    assert!(resp.id.is_none(), "a refused start-agent starts nothing");
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_WRONG_START_VERB),
        "expected `{PROJECT_ERR_WRONG_START_VERB}`, got {error:?}"
    );

    // ---- 3. The path an older daemon takes for the real verb.
    let mut later_build = payload;
    later_build.insert(
        "op".into(),
        "start-prepared-agent-from-a-later-build".into(),
    );
    let resp = issue_json_request(&server, serde_json::Value::Object(later_build)).await;
    assert!(!resp.ok, "an unknown op must be refused, not accepted");
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.contains("malformed request")),
        "an unknown op replies with the structured malformed-request error, got {:?}",
        resp.error
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "not one of the refusals above may have spawned anything"
    );

    // The daemon is still serving all of them, which is the half a panic fails.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    assert!(
        read_response(&mut s).await.ok,
        "the daemon must keep serving after refusing a prepared start"
    );
}

/// PRD #819 audit follow-up: plain `start-agent` is byte-for-byte unchanged for
/// every caller that has one — and refuses the one thing it must not silently
/// accept.
///
/// The unchanged half is the one that would break the world quietly: the TUI,
/// the desktop, dispatch and every existing test call `start-agent` without a
/// token, and a verb that started failing on them would take all of them down.
///
/// The refusing half exists because removing the token FIELD is not the same as
/// removing the token PATH. Serde drops unknown keys on the base variant, so a
/// caller aiming at the wrong verb would otherwise be served an unenforced spawn
/// and told it succeeded — which is the fail-open the new verb removes,
/// reintroduced by silence.
#[tokio::test]
async fn start_agent_is_unchanged_without_a_token_and_refuses_one_spelled_on_it() {
    let server = start_server().await;

    // The request shape every existing caller sends.
    let resp = issue_json_request(
        &server,
        serde_json::json!({ "op": "start-agent", "command": "/bin/sh", "rows": 24, "cols": 80 }),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "start-agent with no token must behave exactly as before: {:?}",
        resp.error
    );
    let spawned = server.registry.agent_records().len();

    // A JSON `null` is the same as absent and must stay on the unchanged path:
    // it names no preparation, so there is no wrong verb to send anyone to.
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "start-agent",
            "command": "/bin/sh",
            "rows": 24,
            "cols": 80,
            "prep_token": serde_json::Value::Null,
        }),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "a null prep_token is an absent one: {:?}",
        resp.error
    );

    // Present, in any shape at all: refused. The wrongly typed case is here
    // because presence is the question — a caller that malformed its token still
    // meant to present one, and must not be downgraded into the token-less path.
    for token in [
        serde_json::json!("prep-0000000000000000000000000000000"),
        serde_json::json!(7),
    ] {
        let spawned_before = server.registry.agent_records().len();
        let resp = issue_json_request(
            &server,
            serde_json::json!({
                "op": "start-agent",
                "command": "/bin/sh",
                "rows": 24,
                "cols": 80,
                "prep_token": token,
            }),
        )
        .await;
        assert!(
            !resp.ok,
            "a token on `start-agent` must be refused: {token}"
        );
        assert!(resp.id.is_none(), "a refused start-agent starts nothing");
        let error = resp.error.unwrap_or_default();
        assert!(
            error.starts_with(PROJECT_ERR_WRONG_START_VERB),
            "expected `{PROJECT_ERR_WRONG_START_VERB}` for {token}, got {error:?}"
        );
        assert!(
            error.contains("start-prepared-agent"),
            "the refusal must name the verb that DOES enforce a token: {error:?}"
        );
        assert_eq!(
            server.registry.agent_records().len(),
            spawned_before,
            "a refused start-agent must not have spawned a pane"
        );
    }
    assert_eq!(
        server.registry.agent_records().len(),
        spawned + 1,
        "only the two token-less starts may have spawned"
    );
}

/// PRD #819 audit follow-up: the prepared verb still runs every check the token
/// carried — an unknown or aged-out token is `stale-token`, and a live one
/// spawns.
///
/// The accepting half is what stops the refusing half from passing against a
/// daemon that simply refuses every prepared start, which is the shape a
/// mis-wired new verb would have.
#[tokio::test]
async fn a_prepared_start_refuses_an_unknown_token_and_spawns_on_a_live_one() {
    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);

    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            "prep-0000000000000000000000000000000",
            None,
            None,
        )),
    )
    .await;
    assert!(!resp.ok, "an unknown prep token must be refused");
    assert!(resp.id.is_none(), "a refused prepared start starts nothing");
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_STALE_TOKEN),
        "expected `{PROJECT_ERR_STALE_TOKEN}`, got {error:?}"
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a refused prepared start must not have spawned a pane"
    );

    // Issue #1045: deliberately the LEGACY spelling — a desktop built before
    // the rename still sends `prepare-workflow` and reads `workflow_prepared`,
    // and the token it gets back must spawn exactly as the new op's does.
    let resp = issue_json_request(
        &server,
        serde_json::json!({
            "op": "prepare-workflow",
            "path": project.to_str().unwrap(),
            "orchestration": "loop",
            "task": "Mint a token to spawn with.",
        }),
    )
    .await;
    assert!(resp.ok, "the preparation must succeed: {:?}", resp.error);
    assert!(
        resp.orchestration_prepared.is_none(),
        "a legacy request is answered on the legacy field only"
    );
    let prepared = resp
        .workflow_prepared
        .expect("the legacy field carries the PreparedOrchestration");

    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &prepared.token,
            Some(&prepared.path),
            Some(LAUNCHABLE_START_ROLE),
        )),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "a freshly issued prep token must spawn through the prepared verb: {:?}",
        resp.error
    );
}

/// PRD #819's audit fix, now through the prepared verb: two preparations in one
/// project, and the **first** token's spawn is refused while the second's is
/// accepted.
///
/// `tests/prep_binding.rs` proves the checker across all five staleness causes
/// and this proves the **wiring** — that the prepared-start arm resolves a
/// presented token to its binding, runs `revalidate_preparation`, and answers
/// `stale-preparation` without spawning anything. The two together are the
/// finding: before the binding existed, a spawn validated only that the token
/// was young, so this request succeeded and launched a coordinator pointed at a
/// file holding the *other* preparation's brief. One wiring test rather than
/// five, because the arm calls the one checker those five cases exercise; a
/// second copy of them here would pin the test author's idea of the checker.
///
/// The distinction from `stale-token` is asserted, not assumed: this token is one
/// this daemon issued and is seconds old, so a refusal carrying the wrong code
/// would say the token was unknown — which would send an operator looking for a
/// client bug instead of a replaced artifact.
///
/// Scenario: Prepare two launches in one project, replace the first launch's
/// own context file, and start with its still-live token. The daemon refuses
/// that token as stale while the second launch's token still starts roles.
#[tokio::test]
async fn a_prepared_start_refuses_a_token_whose_prepared_context_was_replaced() {
    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);

    let first = prepare_loop(&server, &project, "Task A: the first client's brief.").await;
    let second = prepare_loop(&server, &project, "Task B: the second client's brief.").await;
    assert_ne!(first.token, second.token);
    assert_ne!(
        first.context_path, second.context_path,
        "each preparation must keep its own context path"
    );
    let replacement = std::path::Path::new(&first.context_path).with_extension("replacement");
    std::fs::write(&replacement, "This is no longer Task A.")
        .expect("write a replacement context file");
    std::fs::rename(&replacement, &first.context_path)
        .expect("replace the first preparation's context file");

    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &first.token,
            Some(&first.path),
            Some(LAUNCHABLE_START_ROLE),
        )),
    )
    .await;
    assert!(
        !resp.ok,
        "a token whose artifact was replaced must be refused"
    );
    assert!(resp.id.is_none(), "a refused prepared start starts nothing");
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_STALE_PREPARATION),
        "expected `{PROJECT_ERR_STALE_PREPARATION}`, got {error:?}"
    );
    assert!(
        !error.starts_with(PROJECT_ERR_STALE_TOKEN),
        "the token IS live; reporting it as unknown would misdirect the diagnosis"
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a refused prepared start must not have spawned a pane"
    );

    // The untouched second preparation's token still spawns, which stops the
    // assertions above from passing against a daemon that refuses every token.
    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &second.token,
            Some(&second.path),
            Some(LAUNCHABLE_START_ROLE),
        )),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "the preparation whose artifact is on disk must still spawn: {:?}",
        resp.error
    );

    // And again with the same token, because a real launch presents it once per
    // ROLE: a re-validation that consumed the record, or that a spawn's own side
    // effects invalidated, would refuse every role after the first and take the
    // whole feature down rather than fail visibly here.
    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &second.token,
            Some(&second.path),
            Some(LAUNCHABLE_START_ROLE),
        )),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "the same token must spawn a second role: {:?}",
        resp.error
    );
}

/// PRD #819, Greptile P1(a) over the wire: a token prepared for project X,
/// presented with spawn fields naming project Y, is refused with **nothing
/// spawned** — and it is refused as a MISMATCH rather than as staleness.
///
/// `tests/prep_binding.rs` proves the comparison across all six of its causes
/// and this proves the **wiring** — that the `start-prepared-agent` arm lifts the
/// submitted `cwd` and `tab_membership` out of the request it is about to spawn
/// and hands them to `verify_prepared_start` before the registry is touched. One
/// wiring test rather than six, for the reason the sibling
/// `a_prepared_start_refuses_a_token_whose_prepared_context_was_replaced` gives.
///
/// **Both preparations are live and untouched, which is the point.** The two
/// projects are separate directories, so X's published context is still exactly
/// what X approved: every staleness check passes and the only thing wrong is
/// that this request is not the one X's token approved. Before this fix that is
/// not a refusal at all — the daemon re-validated X and spawned in Y — so the
/// test cannot pass against the previous code by any route.
///
/// The code is asserted, not just the refusal: `stale-preparation` would say the
/// artifact moved and send an operator hunting a race with another launch, when
/// what actually happened is a client sending back something other than what it
/// was handed.
///
/// The positive control at the end is what stops all of this from passing
/// against a daemon that has simply started refusing every prepared start.
#[tokio::test]
async fn a_prepared_start_refuses_spawn_fields_from_another_project() {
    let server = start_server().await;
    let (_dir_x, project_x) = mint_project(LAUNCHABLE_PROJECT);
    let (_dir_y, project_y) = mint_project(LAUNCHABLE_PROJECT);

    let x = prepare_loop(&server, &project_x, "Project X's brief.").await;
    let y = prepare_loop(&server, &project_y, "Project Y's brief.").await;
    assert_ne!(
        x.context_path, y.context_path,
        "two projects must publish to two paths, or this would be the staleness case"
    );

    // X's token, Y's spawn fields.
    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &x.token,
            Some(&y.path),
            Some(LAUNCHABLE_START_ROLE),
        )),
    )
    .await;
    assert!(
        !resp.ok,
        "a token prepared for one project must not start another"
    );
    assert!(resp.id.is_none(), "a refused prepared start starts nothing");
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(PROJECT_ERR_PREPARATION_MISMATCH),
        "expected `{PROJECT_ERR_PREPARATION_MISMATCH}`, got {error:?}"
    );
    assert!(
        !error.starts_with(PROJECT_ERR_STALE_PREPARATION)
            && !error.starts_with(PROJECT_ERR_STALE_TOKEN),
        "nothing went stale — reporting it as staleness sends an operator after a race \
         that did not happen: {error:?}"
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a refused prepared start must not have spawned a pane"
    );

    // Same token, right project, wrong workflow — the path check alone would let
    // this through.
    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &x.token,
            Some(&x.path),
            Some(("some-other-loop", "planner", true)),
        )),
    )
    .await;
    assert!(!resp.ok, "a token must not start another orchestration");
    assert!(
        resp.error
            .unwrap_or_default()
            .starts_with(PROJECT_ERR_PREPARATION_MISMATCH)
    );
    assert!(server.registry.agent_records().is_empty());

    // Same token, right project and workflow, a role the orchestration does not
    // declare.
    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(prepared_start_payload(
            &x.token,
            Some(&x.path),
            Some(("loop", "not-a-declared-role", true)),
        )),
    )
    .await;
    assert!(!resp.ok, "a token must not start an undeclared role");
    assert!(
        resp.error
            .unwrap_or_default()
            .starts_with(PROJECT_ERR_PREPARATION_MISMATCH)
    );
    assert!(server.registry.agent_records().is_empty());

    // The positive control: each token still starts its OWN launch, every
    // declared role of it, so "refuses" above is not trivially true.
    for (prepared, role) in [
        (&x, LAUNCHABLE_START_ROLE),
        (&x, ("loop", "builder", false)),
        (&y, LAUNCHABLE_START_ROLE),
    ] {
        let resp = issue_json_request(
            &server,
            serde_json::Value::Object(prepared_start_payload(
                &prepared.token,
                Some(&prepared.path),
                Some(role),
            )),
        )
        .await;
        assert!(
            resp.ok && resp.id.is_some(),
            "the launch a preparation approved must still spawn ({role:?}): {:?}",
            resp.error
        );
    }
}

/// PRD #819 audit follow-up: the CLIENT routes a presented token onto the
/// prepared verb, so the daemon-side refusal above is the one a real launch
/// meets rather than a property only a hand-built payload can reach.
///
/// **The op is asserted through the answer, not by reading the frame**, and that
/// works because the two arms now give different codes for the same input. A
/// token this daemon never issued is `stale-token` on `start-prepared-agent` and
/// `wrong-start-verb` on `start-agent`, so the refusal names which op the client
/// chose. That is a stronger check than inspecting the request would be: it
/// reads what the daemon actually dispatched.
///
/// Verified by reverting `start_agent_with_prep_token` to the shape it replaced
/// — serializing `StartAgent` and inserting a `prep_token` key — which turns the
/// first refusal into `wrong-start-verb` and fails this test.
#[tokio::test]
async fn the_client_routes_a_presented_token_onto_the_prepared_verb() {
    use dot_agent_deck::daemon_client::{DaemonClient, StartAgentOptions};

    let server = start_server().await;
    let (_dir, project) = mint_project(LAUNCHABLE_PROJECT);
    let client = DaemonClient::new(server.path.clone());

    let refusal = client
        .start_agent_with_prep_token(
            StartAgentOptions {
                command: Some("/bin/sh".into()),
                ..StartAgentOptions::default()
            },
            Some("prep-0000000000000000000000000000000"),
        )
        .await
        .expect_err("a token this daemon never issued must not spawn")
        .to_string();
    assert!(
        refusal.contains(PROJECT_ERR_STALE_TOKEN),
        "expected the prepared verb's own refusal `{PROJECT_ERR_STALE_TOKEN}`, got {refusal:?}"
    );
    assert!(
        !refusal.contains(PROJECT_ERR_WRONG_START_VERB),
        "the client sent `start-agent` with the token as an extra key — the fail-open shape the \
         verb replaced: {refusal:?}"
    );
    assert!(
        server.registry.agent_records().is_empty(),
        "a refused prepared start must not have spawned a pane"
    );

    // The positive half, so the assertions above cannot pass against a client
    // that refuses to send anything at all: a real preparation's token spawns
    // through the same method, capability gate included.
    let prepared = client
        .prepare_orchestration(
            project.to_str().expect("utf-8 project path"),
            "loop",
            "Mint a token to spawn with.",
            None,
        )
        .await
        .expect("the preparation must succeed");
    let id = client
        .start_agent_with_prep_token(
            StartAgentOptions {
                command: Some("/bin/sh".into()),
                cwd: Some(prepared.path.clone()),
                // Since PRD #819's Greptile P1(a) fix a prepared start also has
                // to submit the identity its token approved, which is what a
                // real launch sends.
                tab_membership: Some(TabMembership::Orchestration {
                    name: "loop".into(),
                    role_index: 0,
                    role_name: "planner".into(),
                    is_start_role: true,
                    orchestration_cwd: Some(prepared.path.clone()),
                    display_title: None,
                    orchestration_id: Some("orch-test-0".to_string()),
                }),
                ..StartAgentOptions::default()
            },
            Some(&prepared.token),
        )
        .await
        .expect("a live preparation's token must spawn through the prepared verb");
    assert!(!id.is_empty(), "a spawn reports the registry id it created");

    // And `None` stays on plain `start-agent`, which is the path the TUI, the
    // desktop and dispatch all take: it must neither gain a capability gate nor
    // meet the wrong-verb refusal.
    let id = client
        .start_agent_with_prep_token(
            StartAgentOptions {
                command: Some("/bin/sh".into()),
                ..StartAgentOptions::default()
            },
            None,
        )
        .await
        .expect("a token-less start is byte-for-byte the ordinary `start-agent`");
    assert!(!id.is_empty());
}

/// PRD #1223 M6: a project whose roles are long-lived `sh` stand-ins with
/// DECLARED agents, so the configured-command path's seed rule can be observed
/// without a real agent. `pi_start` decides whether the start role is Pi.
fn configured_role_project(pi_start: bool) -> String {
    format!(
        r#"
[[orchestrations]]
name = "loop"

[[orchestrations.roles]]
name = "planner"
command = "sh -c 'sleep 600'"
agent = "{}"
start = true

[[orchestrations.roles]]
name = "builder"
command = "sh -c 'sleep 600'"
agent = "pi"
"#,
        if pi_start { "pi" } else { "opencode" }
    )
}

/// An opted-in prepared start for `role` of `configured_role_project`: no
/// `command`, a pane id to key the seed by, and the flag.
fn configured_role_payload(
    token: &str,
    project: &str,
    role: &str,
    is_start_role: bool,
    pane_id: &str,
) -> serde_json::Map<String, serde_json::Value> {
    let mut payload =
        prepared_start_payload(token, Some(project), Some(("loop", role, is_start_role)));
    payload.remove("command");
    payload.insert(
        "env".into(),
        serde_json::json!([["DOT_AGENT_DECK_PANE_ID", pane_id]]),
    );
    payload.insert("use_configured_command".into(), serde_json::json!(true));
    payload
}

async fn prepare_loop(
    server: &Server,
    project: &Path,
    task: &str,
) -> dot_agent_deck::event::PreparedOrchestration {
    let resp = issue_json_request(
        server,
        serde_json::json!({
            "op": "prepare-orchestration",
            "path": project.to_str().unwrap(),
            "orchestration": "loop",
            "task": task,
        }),
    )
    .await;
    assert!(resp.ok, "the preparation must succeed: {:?}", resp.error);
    resp.orchestration_prepared
        .expect("a PreparedOrchestration")
}

/// PRD #2662: a role's `image` and `size` are for a deck in a cluster. A deck
/// on a machine starts the role all the same, as it does one without them.
#[tokio::test]
async fn a_machine_deck_starts_a_role_that_names_an_image_and_a_size() {
    let server = start_server().await;
    let named = format!(
        "{}image = \"registry.example.com/tools@sha256:{}\"\nsize = {{ cpu = 4 }}\n",
        configured_role_project(false),
        "1a2b3c4d".repeat(8)
    );
    let (_dir, project) = mint_project(&named);
    let prepared = prepare_loop(&server, &project, "").await;
    let start =
        configured_role_payload(&prepared.token, &prepared.path, "builder", false, "imaged");
    let resp = issue_json_request(&server, serde_json::Value::Object(start)).await;
    assert!(resp.ok, "{:?}", resp.error);
    let id = resp.id.expect("the role started");
    let records = server.registry.agent_records();
    let record = records.iter().find(|record| record.id == id).unwrap();
    assert!(record.placement.is_none(), "{:?}", record.placement);
    close_confirmed(&server.registry, &id);
}

/// PRD #1223 M6: an opted-in prepared start takes its command, agent type and
/// seed from the role's config, so a request that ALSO supplies any one of them
/// is refused in the ordinary shape and starts nothing — rather than being
/// resolved by a precedence rule the caller would have to know. Each field is
/// probed on its own, and the same request without it then starts, so the
/// refusal is the conflict and not the preparation.
#[tokio::test]
async fn a_configured_prepared_start_refuses_a_supplied_command_agent_type_or_seed() {
    let server = start_server().await;
    let (_dir, project) = mint_project(&configured_role_project(false));
    let prepared = prepare_loop(&server, &project, "").await;

    for (field, value) in [
        ("command", serde_json::json!("/bin/sh")),
        ("agent_type", serde_json::json!("claude_code")),
        (
            "seed",
            serde_json::json!("a seed the config did not choose"),
        ),
    ] {
        let mut payload = configured_role_payload(
            &prepared.token,
            &prepared.path,
            "builder",
            false,
            "configured-conflict",
        );
        payload.insert(field.into(), value);
        let resp = issue_json_request(&server, serde_json::Value::Object(payload)).await;
        assert!(!resp.ok, "{field} alongside the flag must be refused");
        assert!(resp.id.is_none(), "{field}: a refused start reports no id");
        assert!(
            resp.error
                .as_deref()
                .is_some_and(|e| e.contains("use_configured_command")),
            "{field}: the refusal is the flag's, in the ordinary shape: {:?}",
            resp.error
        );
        assert!(
            resp.error.as_deref().is_some_and(|e| !e.contains("  ")),
            "{field}: the refusal reads with single spaces, not source indentation: {:?}",
            resp.error
        );
        assert!(
            server.registry.agent_records().is_empty(),
            "{field}: a refused configured start must not have spawned a pane"
        );
    }

    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(configured_role_payload(
            &prepared.token,
            &prepared.path,
            "builder",
            false,
            "configured-control",
        )),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "the same start without the conflicting field is served: {:?}",
        resp.error
    );
    let record = server
        .registry
        .agent_records()
        .into_iter()
        .find(|record| Some(&record.id) == resp.id.as_ref())
        .expect("the served start is listed");
    assert_eq!(
        record.display_name.as_deref(),
        Some("builder"),
        "an unnamed role pane takes the role's name"
    );
    assert_eq!(
        record.agent_type,
        Some(AgentType::Pi),
        "the role's declared agent wins"
    );
    close_confirmed(&server.registry, &record.id);
}

/// PRD #1223 audit F7: an opted-in prepared start registers its role and seeds a
/// Pi start role by the pane id, so one that carries no `DOT_AGENT_DECK_PANE_ID`,
/// an invalid one, or two of them is refused in the ordinary shape and starts
/// nothing — rather than spawning the configured command as an agent no
/// orchestration knows and no prompt reaches. Each shape is probed on its own
/// against the Pi START role (the one whose seed depends on the id), and the
/// same start with exactly one valid id then starts, so the refusal is the pane
/// id and not the preparation.
#[tokio::test]
async fn a_configured_prepared_start_refuses_a_missing_invalid_or_duplicated_pane_id() {
    let server = start_server().await;
    let (_dir, project) = mint_project(&configured_role_project(true));
    let prepared = prepare_loop(&server, &project, "").await;

    for (shape, env) in [
        ("missing", serde_json::json!([])),
        (
            "invalid",
            serde_json::json!([["DOT_AGENT_DECK_PANE_ID", "not a pane id!"]]),
        ),
        ("empty", serde_json::json!([["DOT_AGENT_DECK_PANE_ID", ""]])),
        (
            "duplicated",
            serde_json::json!([
                ["DOT_AGENT_DECK_PANE_ID", "configured-first"],
                ["DOT_AGENT_DECK_PANE_ID", "configured-second"]
            ]),
        ),
    ] {
        let mut payload = configured_role_payload(
            &prepared.token,
            &prepared.path,
            "planner",
            true,
            "configured-unused",
        );
        payload.insert("env".into(), env);
        let resp = issue_json_request(&server, serde_json::Value::Object(payload)).await;
        assert!(
            !resp.ok,
            "a {shape} pane id alongside the flag must be refused"
        );
        assert!(resp.id.is_none(), "{shape}: a refused start reports no id");
        assert!(
            resp.error.as_deref().is_some_and(|e| {
                e.contains("use_configured_command")
                    && e.contains("DOT_AGENT_DECK_PANE_ID")
                    && e.ends_with("nothing was started")
            }),
            "{shape}: the refusal names the flag and the pane id, in the ordinary shape: {:?}",
            resp.error
        );
        assert!(
            server.registry.agent_records().is_empty(),
            "{shape}: a refused configured start must not have spawned a pane"
        );
    }

    let resp = issue_json_request(
        &server,
        serde_json::Value::Object(configured_role_payload(
            &prepared.token,
            &prepared.path,
            "planner",
            true,
            "configured-sole",
        )),
    )
    .await;
    assert!(
        resp.ok && resp.id.is_some(),
        "the same start with exactly one valid pane id is served: {:?}",
        resp.error
    );
    let id = resp.id.expect("the served start's id");
    close_confirmed(&server.registry, &id);
}

/// PRD #1223 M6: the TUI's PRD #201 rule, on the daemon — an opted-in start of
/// the configured START role whose resolved type is Pi is seeded natively with
/// the preparation's coordinator prompt (exactly the line the reply carried),
/// while a Pi WORKER role and a non-Pi start role are not: the non-Pi start
/// role's prompt stays the client's to deliver, as on the unflagged verb.
#[tokio::test]
async fn a_configured_prepared_start_seeds_only_a_pi_start_role_with_the_coordinator_prompt() {
    let server = start_server().await;

    for pi_start in [true, false] {
        let (_dir, project) = mint_project(&configured_role_project(pi_start));
        let prepared = prepare_loop(&server, &project, "").await;
        assert!(!prepared.prompt.trim().is_empty());

        let start_pane = format!("configured-start-{pi_start}");
        let worker_pane = format!("configured-worker-{pi_start}");
        let mut ids = Vec::new();
        for (role, is_start, pane) in [
            ("planner", true, start_pane.as_str()),
            ("builder", false, worker_pane.as_str()),
        ] {
            let resp = issue_json_request(
                &server,
                serde_json::Value::Object(configured_role_payload(
                    &prepared.token,
                    &prepared.path,
                    role,
                    is_start,
                    pane,
                )),
            )
            .await;
            assert!(resp.ok, "pi_start={pi_start} {role}: {:?}", resp.error);
            ids.push(resp.id.expect("a served start reports its id"));
        }

        let expected_start_type = if pi_start {
            AgentType::Pi
        } else {
            AgentType::OpenCode
        };
        assert_eq!(
            server.registry.spawn_agent_type(&ids[0]),
            Some(expected_start_type),
            "pi_start={pi_start}: the start role runs as its declared agent"
        );
        // PRD #1666 S5: the seed is the pane's first inbox message.
        let start_seed = server
            .registry
            .inbox()
            .rendered(&start_pane)
            .into_iter()
            .map(|delivery| delivery.text)
            .find(|text| text.contains(prepared.prompt.as_str()));
        assert_eq!(
            start_seed.is_some(),
            pi_start,
            "pi_start={pi_start}: only a Pi start role is seeded by the deck, with the \
             preparation's own coordinator prompt"
        );
        assert!(
            server.registry.inbox().list(&worker_pane).is_empty(),
            "pi_start={pi_start}: a Pi worker role is never seeded — it is not the coordinator"
        );
        for id in ids {
            close_confirmed(&server.registry, &id);
        }
    }
}

/// PRD #819 M2/M5: the `Hello` reply advertises each project verb explicitly,
/// and leaves `guarded_send` exactly where PRD #20 put it.
#[tokio::test]
async fn hello_advertises_the_project_capabilities() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);

    let advertised = resp
        .capabilities
        .expect("Hello must advertise capabilities");
    for expected in DAEMON_CAPABILITIES {
        assert!(
            advertised.iter().any(|c| c == expected),
            "Hello must advertise `{expected}`, got {advertised:?}"
        );
    }

    // PRD #1666 removed the guarded send, so nothing advertises it.
    assert!(
        !advertised
            .iter()
            .any(|c| c == "guarded_send" || c == "guarded-send"),
        "nothing advertises the removed guarded send: {advertised:?}"
    );

    // PRD #2875 removed the deck's answer to a question and the finished-turn
    // replies stream, so nothing advertises them.
    for removed in REMOVED_ANSWER_AND_REPLY_CAPABILITIES {
        assert!(
            !advertised.iter().any(|c| c == removed),
            "nothing advertises the removed `{removed}`: {advertised:?}"
        );
    }
}

/// The capability strings PRD #2875 removed with the deck's answer and the
/// finished-turn replies stream, spelled out: their constants go with them.
const REMOVED_ANSWER_AND_REPLY_CAPABILITIES: [&str; 3] =
    ["turn-replies", "answer-question", "answer-settlement"];

/// Scenario: Read the daemon's capability list from the source: there is one,
/// for every platform. It does not name the removed deck answer, its
/// settlements or the finished-turn replies stream, by constant or by string,
/// so no build of the daemon offers them (PRD #2875).
#[test]
fn no_build_advertises_the_removed_answer_or_reply_capabilities() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/daemon_protocol.rs"),
    )
    .expect("read src/daemon_protocol.rs");
    let marker = "pub const DAEMON_CAPABILITIES: &[&str] = &[";
    let lists: Vec<&str> = source
        .match_indices(marker)
        .map(|(at, _)| {
            let body = &source[at + marker.len()..];
            &body[..body.find("];").expect("the list closes")]
        })
        .collect();
    assert_eq!(
        lists.len(),
        1,
        "expected one capability list, for every platform"
    );
    for list in lists {
        for name in [
            "CAP_TURN_REPLIES",
            "CAP_ANSWER_QUESTION",
            "CAP_ANSWER_SETTLEMENT",
        ]
        .iter()
        .chain(REMOVED_ANSWER_AND_REPLY_CAPABILITIES.iter())
        {
            assert!(
                !list
                    .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
                    .any(|word| word == *name),
                "the DAEMON_CAPABILITIES list still names `{name}`"
            );
        }
    }
}

/// Scenario: Ask the daemon for its supported operations through Hello. It advertises config generation alongside inbox delivery while retaining protocol version 12 so older clients can still attach.
#[spec("daemon/config-gen/001")]
#[tokio::test]
async fn config_gen_001_hello_advertises_generation_without_version_bump() {
    let server = start_server().await;
    let response = issue_json_request(
        &server,
        serde_json::json!({"op":"hello", "client_version":PROTOCOL_VERSION}),
    )
    .await;
    assert!(response.ok, "Hello failed: {:?}", response.error);
    assert_eq!(
        PROTOCOL_VERSION, 12,
        "config generation is additive and capability-gated"
    );
    let capabilities = response.capabilities.expect("Hello capabilities");
    assert!(capabilities.iter().any(|cap| cap == "inbox"));
    assert!(
        capabilities.iter().any(|cap| cap == "generate-config"),
        "Hello must advertise generate-config: {capabilities:?}"
    );
}

fn config_generation_request(pane: &str, agent: &str) -> AttachRequest {
    serde_json::from_value(serde_json::json!({
        "op":"generate-config", "pane_id":pane, "expected_agent_id":agent
    }))
    .expect("the capability-gated generate-config request must decode")
}

/// Scenario: Ask the daemon to generate configuration for one of two live panes with different project directories, then create a config before asking again. Only that pane receives the bound requests, and the second request names the existing file and asks to preserve and update it after approval.
#[spec("daemon/config-gen/002")]
#[tokio::test]
async fn config_gen_002_daemon_posts_exact_prompt_for_target_cwd() {
    let request = config_generation_request("config-target", "pending");
    drop(request);
    let server = start_server().await;
    // The prompt is long enough that the deck also saves it to a file for the
    // agent, in the agent's folder or else the deck's state directory. A test
    // process has no usable state directory (issue #2531: before that, this
    // body landed in the developer's real one), so the target works in a
    // folder of its own, as a real agent does.
    let target_home = server._dir.path().join("target-home");
    std::fs::create_dir(&target_home).unwrap();
    let target = start_agent_for_pane_in(
        &server,
        "cat",
        "config-target",
        Some(target_home.to_str().unwrap()),
    )
    .await;
    let control = start_agent_for_pane(&server, "cat", "config-control").await;
    let project = server._dir.path().join("target-project");
    std::fs::create_dir(&project).unwrap();
    let cwd = project.to_str().unwrap();
    {
        let mut state = server.state.write().await;
        state
            .pane_cwd_map
            .insert("config-target".into(), cwd.into());
        state
            .pane_cwd_map
            .insert("config-control".into(), "/another/project".into());
    }
    let mut stream = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut stream,
        &config_generation_request("config-target", &target),
    )
    .await;
    let response = read_response(&mut stream).await;
    assert!(response.ok, "generate config: {:?}", response.error);
    let messages = server.registry.inbox().list("config-target");
    assert_eq!(messages.len(), 1, "one configuration request");
    assert_eq!(messages[0].bind_agent.as_deref(), Some(target.as_str()));
    assert_eq!(messages[0].id.as_str(), response.id.as_deref().unwrap());
    assert!(server.registry.inbox().list("config-control").is_empty());
    let rendered = server.registry.inbox().rendered("config-target");
    let text = &rendered[0].text;
    let head = text.splitn(3, '\n').take(2).collect::<Vec<_>>().join("\n");
    let prompt = dot_agent_deck::config_gen::config_gen_prompt(cwd);
    let separator = if prompt.ends_with('\n') { "" } else { "\n" };
    assert_eq!(
        text,
        &format!(
            "{head}\n{prompt}{separator}[end of dot-agent-deck message {}]",
            messages[0].id
        ),
        "the delivered body must equal the daemon-cwd prompt byte for byte"
    );
    assert!(text.contains("dot-agent-deck (configuration request)"));
    let config = project.join(".dot-agent-deck.toml");
    std::fs::write(&config, "# keep my custom settings\n").unwrap();
    let mut stream = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut stream,
        &config_generation_request("config-target", &target),
    )
    .await;
    assert!(read_response(&mut stream).await.ok);
    let rendered = server.registry.inbox().rendered("config-target");
    let update = &rendered.last().unwrap().text;
    assert!(
        update.contains(config.to_str().unwrap()),
        "the request must name the existing config file"
    );
    let words = update.to_lowercase();
    for required in ["already exists", "read", "update", "preserve", "approval"] {
        assert!(
            words.contains(required),
            "the update request must contain {required:?}"
        );
    }
    assert!(server.registry.inbox().list("config-control").is_empty());
    close_confirmed(&server.registry, &target);
    close_confirmed(&server.registry, &control);
}

/// Scenario: List an agent while its project has no config, a config directory, and then a regular config file, with a parent config present throughout. The per-agent wire flag reflects only the exact cwd's regular file, and older records without the field remain readable with the field omitted.
#[spec("daemon/config-gen/002")]
#[tokio::test]
async fn config_gen_002_records_report_exact_cwd_config_file() {
    let server = start_server().await;
    let project = server._dir.path().join("record-project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        server._dir.path().join(".dot-agent-deck.toml"),
        "# parent only\n",
    )
    .unwrap();
    let mut request = serde_json::to_value(AttachRequest::StartAgent {
        repository: None,
        command: Some("cat".into()),
        cwd: Some(project.to_str().unwrap().into()),
        display_name: None,
        rows: 24,
        cols: 80,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "config-record".into())],
        tab_membership: None,
        agent_type: Some(AgentType::Codex),
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    })
    .unwrap();
    let id = issue_json_request(&server, request.take())
        .await
        .id
        .unwrap();
    let config = project.join(".dot-agent-deck.toml");
    for (kind, expected) in [
        ("missing", false),
        ("directory", false),
        ("file", true),
        ("removed", false),
    ] {
        match kind {
            "directory" => std::fs::create_dir(&config).unwrap(),
            "file" => {
                std::fs::remove_dir(&config).unwrap();
                std::fs::write(&config, "# user config\n").unwrap();
            }
            "removed" => std::fs::remove_file(&config).unwrap(),
            _ => {}
        }
        let response = issue_json_request(&server, serde_json::json!({"op":"list-agents"})).await;
        let record = response
            .agent_records
            .unwrap()
            .into_iter()
            .find(|record| record.id == id)
            .unwrap();
        let wire = serde_json::to_value(record).unwrap();
        assert_eq!(
            wire["project_config_exists"], expected,
            "{kind}: daemon must report the exact cwd's config file"
        );
    }
    let legacy: dot_agent_deck::agent_pty::AgentRecord =
        serde_json::from_value(serde_json::json!({"id":"old"})).unwrap();
    assert!(
        serde_json::to_value(legacy)
            .unwrap()
            .get("project_config_exists")
            .is_none()
    );
    close_confirmed(&server.registry, &id);
}

/// Scenario: Request config generation for an unknown pane and for a pane whose agent was replaced after selection. Both requests are refused and the replacement's inbox stays empty.
#[spec("daemon/config-gen/003")]
#[tokio::test]
async fn config_gen_003_missing_or_replaced_target_receives_nothing() {
    let request = config_generation_request("missing-config-pane", "old-agent");
    drop(request);
    let server = start_server().await;
    let old = start_agent_for_pane(&server, "cat", "reused-config-pane").await;
    close_confirmed(&server.registry, &old);
    let replacement = start_agent_for_pane(&server, "cat", "reused-config-pane").await;
    server.state.write().await.pane_cwd_map.insert(
        "reused-config-pane".into(),
        server._dir.path().to_str().unwrap().into(),
    );
    for pane in ["missing-config-pane", "reused-config-pane"] {
        let mut stream = UnixStream::connect(&server.path).await.unwrap();
        write_request(&mut stream, &config_generation_request(pane, &old)).await;
        let response = read_response(&mut stream).await;
        assert!(
            !response.ok,
            "stale or missing target must be refused: {response:?}"
        );
        assert!(
            response.id.is_none(),
            "a refusal must not claim a posted message"
        );
    }
    assert!(
        server.registry.inbox().list_all().is_empty(),
        "a refused config request posts nothing"
    );
    close_confirmed(&server.registry, &replacement);
}

/// PRD #1487: the live `Hello` reply names the daemon process, the same on
/// every connection to it — an upgrade tells the old daemon from its
/// successor by it.
#[tokio::test]
async fn hello_names_the_daemon_process() {
    let server = start_server().await;
    let mut seen = Vec::new();
    for _ in 0..2 {
        let mut s = UnixStream::connect(&server.path).await.unwrap();
        write_request(
            &mut s,
            &AttachRequest::Hello {
                client_version: PROTOCOL_VERSION,
                client_build_version: None,
                follow_on: false,
            },
        )
        .await;
        let resp = read_response(&mut s).await;
        assert!(resp.ok);
        seen.push(
            resp.instance_id
                .expect("Hello must name the daemon process"),
        );
    }
    assert_eq!(seen[0], seen[1], "one process, one identity");
    assert!(!seen[0].is_empty());
    assert_eq!(
        seen[0].as_str(),
        dot_agent_deck::daemon_protocol::daemon_instance_id()
    );
}

#[tokio::test]
async fn wrong_first_frame_kind_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    // Server expects KIND_REQ as the first frame; sending STREAM_IN should
    // produce an error response.
    write_frame(&mut s, KIND_STREAM_IN, b"oops").await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
}

#[tokio::test]
async fn attach_stream_forwards_keystrokes_and_output() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut a = connect_attach(&server, &id).await;

    // Send a command and verify its output flows back as STREAM_OUT.
    write_frame(&mut a, KIND_STREAM_IN, b"echo HELLO-MARKER\n").await;
    read_until_contains(&mut a, b"HELLO-MARKER").await;

    // Cleanup: kill the agent.
    close_confirmed(&server.registry, &id);
}

/// Scenario: Attach to a focused live Codex pane, prove a baseline key reaches
/// its PTY, then transition that same session to history-only while the stream
/// stays open. Subsequent key and bracketed-paste frames must be rejected by the
/// daemon and must not appear in the child output.
#[spec("prompt/pane-input/005")]
#[test]
fn pane_input_005_stream_rejects_key_and_paste_after_live_transition() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build pane-input runtime");
    runtime.block_on(pane_input_005_stream_rejects_key_and_paste_after_live_transition_inner());
}

/// Scenario: Attach to a history-only agent that has no pane environment identity, then send stream input. The daemon must return a typed rejection and must not write the submitted marker to the agent PTY.
#[spec("prompt/pane-input/018")]
#[test]
fn pane_input_018_paneless_history_target_rejects_stream_input() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build pane-less stream runtime");
    runtime.block_on(async {
        let server = start_server().await;
        let agent_id = start_agent(&server, "/bin/sh").await;
        server.state.write().await.apply_event(AgentEvent {
            session_id: "paneless-history-session".to_string(),
            agent_type: AgentType::Codex,
            event_type: EventType::SessionStart,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: Default::default(),
            pane_id: None,
            agent_id: Some(agent_id.clone()),
            agent_version: None,
            schema_version: None,
            live_target: Some(LiveTarget {
                kind: TargetKind::Process,
                writable: Writable::HistoryOnly,
            }),
            background: None,
            background_revision: None,
        });
        let mut attached = connect_attach(&server, &agent_id).await;
        let marker = b"PANELESS-HISTORY-INPUT-LEAKED";

        write_frame(
            &mut attached,
            KIND_STREAM_IN,
            b"printf 'PANELESS-HISTORY-INPUT-LEAKED\\n'\n",
        )
        .await;
        let (leaked, rejection) =
            observe_stream_input_outcome(&mut attached, marker, Duration::from_millis(750)).await;

        assert!(
            !leaked
                && rejection
                    .as_ref()
                    .is_some_and(|(kind, reason)| *kind == KIND_STREAM_REJECT && !reason.is_empty()),
            "a pane-less history-only target must reject stream input without writing it; leaked={leaked}, rejection={rejection:?}"
        );
        close_confirmed(&server.registry, &agent_id);
    });
}

/// PRD #20 R20-006/R20-007 (finding #7 + #10, coder-authored): the SHARED
/// attach-stream write path must RE-VALIDATE liveness AFTER acquiring the PTY
/// writer — not only in the pre-lock snapshot. Hold the writer externally so a
/// `KIND_STREAM_IN` frame passes its pre-lock (Live) checks and then blocks; flip
/// the pane to history-only WHILE it waits; release. The frame must be refused
/// after the writer lock (no bytes reach the PTY) and produce a typed, non-empty
/// `KIND_STREAM_REJECT` frame while the stream stays open — the post-lock TOCTOU
/// window pane_input_005 (pre-lock transition only) can't cover.
#[test]
fn stream_write_revalidates_liveness_after_writer_lock() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build stream post-lock barrier runtime");
    runtime.block_on(async {
        let server = start_server().await;
        let pane_id = "pane-stream-postlock";
        let id = start_agent_for_pane(&server, "/bin/sh", pane_id).await;
        let now = chrono::Utc::now();
        let event = |event_type, writable| AgentEvent {
            session_id: "stream-postlock-session".to_string(),
            agent_type: AgentType::Codex,
            event_type,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: now,
            user_prompt: None,
            metadata: Default::default(),
            pane_id: Some(pane_id.to_string()),
            agent_id: Some(id.clone()),
            agent_version: None,
            schema_version: None,
            live_target: Some(LiveTarget {
                kind: TargetKind::Pty,
                writable,
            }),
            background: None,
            background_revision: None,
        };
        {
            let mut state = server.state.write().await;
            state.register_pane(pane_id.to_string());
            state.apply_event(event(EventType::SessionStart, Writable::Live));
        }

        let mut attached = connect_attach(&server, &id).await;
        // Acquire the SAME writer the input loop contends for, and hold it so the
        // STREAM_IN frame parks AFTER its pre-lock (Live) checks.
        let writer = server.registry.subscribe(&id).unwrap().writer;
        let writer_guard = writer.lock().await;

        write_frame(
            &mut attached,
            KIND_STREAM_IN,
            b"printf 'STREAM-POSTLOCK-MARKER\\n'\n",
        )
        .await;
        // Give the input loop time to pass the pre-lock (Live) checks and block on
        // the held writer.
        tokio::time::sleep(Duration::from_millis(250)).await;
        // Now the frame is parked on the writer — flip liveness so ONLY the
        // post-writer-lock re-validation can catch it.
        {
            let mut state = server.state.write().await;
            state.apply_event(event(EventType::Thinking, Writable::HistoryOnly));
        }
        drop(writer_guard);

        let reached = stream_contains_within(
            &mut attached,
            b"STREAM-POSTLOCK-MARKER",
            Duration::from_millis(750),
        )
        .await;
        assert!(
            !reached,
            "a frame that became history-only while waiting for the writer must not reach the PTY"
        );

        close_confirmed(&server.registry, &id);
    });
}

async fn pane_input_005_stream_rejects_key_and_paste_after_live_transition_inner() {
    let server = start_server().await;
    let pane_id = "pane-live-transition";
    let id = start_agent_for_pane(&server, "/bin/sh", pane_id).await;
    let now = chrono::Utc::now();
    let event = |event_type, live_target| AgentEvent {
        session_id: "stream-live-session".to_string(),
        agent_type: AgentType::Codex,
        event_type,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: now,
        user_prompt: None,
        metadata: Default::default(),
        pane_id: Some(pane_id.to_string()),
        agent_id: Some(id.clone()),
        agent_version: None,
        schema_version: None,
        live_target: Some(live_target),
        background: None,
        background_revision: None,
    };
    {
        let mut state = server.state.write().await;
        state.register_pane(pane_id.to_string());
        state.apply_event(event(
            EventType::SessionStart,
            LiveTarget {
                kind: TargetKind::Pty,
                writable: Writable::Live,
            },
        ));
    }

    let mut attached = connect_attach(&server, &id).await;
    write_frame(
        &mut attached,
        KIND_STREAM_IN,
        b"printf 'LIVE-KEY-ACCEPTED\\n'\n",
    )
    .await;
    read_until_contains(&mut attached, b"LIVE-KEY-ACCEPTED").await;

    {
        let mut state = server.state.write().await;
        state.apply_event(event(
            EventType::Thinking,
            LiveTarget {
                kind: TargetKind::Process,
                writable: Writable::HistoryOnly,
            },
        ));
    }

    write_frame(
        &mut attached,
        KIND_STREAM_IN,
        b"printf 'REJECTED-KEY-MARKER\\n'\n",
    )
    .await;
    write_frame(
        &mut attached,
        KIND_STREAM_IN,
        b"\x1b[200~printf 'REJECTED-PASTE-MARKER\\n'\x1b[201~\n",
    )
    .await;

    assert!(
        !stream_contains_within(
            &mut attached,
            b"REJECTED-KEY-MARKER",
            Duration::from_millis(500),
        )
        .await,
        "the daemon forwarded a key frame after the focused session became history-only"
    );
    assert!(
        !stream_contains_within(
            &mut attached,
            b"REJECTED-PASTE-MARKER",
            Duration::from_millis(500),
        )
        .await,
        "the daemon forwarded a paste frame after the focused session became history-only"
    );

    close_confirmed(&server.registry, &id);
}

/// Scenario: Let a client observe a live pane, change daemon liveness before its
/// key or paste reaches `KIND_STREAM_IN`, and keep the attach stream open. Each
/// refused frame must return a typed, non-empty rejection instead of disappearing.
#[spec("prompt/pane-input/014")]
#[test]
fn pane_input_014_stream_liveness_race_returns_typed_rejection() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build typed stream-rejection runtime");
    runtime.block_on(async {
        let mut observations = Vec::new();
        for (input_kind, input) in [
            ("key", b"rejected-key".as_slice()),
            ("paste", b"\x1b[200~rejected-paste\x1b[201~".as_slice()),
        ] {
            let server = start_server().await;
            let pane_id = format!("pane-typed-stream-rejection-{input_kind}");
            let id = start_agent_for_pane(&server, "/bin/sh", &pane_id).await;
            let event = |writable| AgentEvent {
                session_id: format!("typed-stream-rejection-{input_kind}"),
                agent_type: AgentType::Codex,
                event_type: EventType::Thinking,
                tool_name: None,
                tool_detail: None,
                cwd: None,
                timestamp: chrono::Utc::now(),
                user_prompt: None,
                metadata: Default::default(),
                pane_id: Some(pane_id.clone()),
                agent_id: Some(id.clone()),
                agent_version: None,
                schema_version: None,
                live_target: Some(LiveTarget {
                    kind: TargetKind::Pty,
                    writable,
                }),
                background: None,
                background_revision: None,
            };
            {
                let mut state = server.state.write().await;
                state.register_pane(pane_id.clone());
                state.apply_event(event(Writable::Live));
            }
            let mut attached = connect_attach(&server, &id).await;

            let client_snapshot = server.state.read().await.pane_writable(&pane_id);
            {
                let mut state = server.state.write().await;
                state.apply_event(event(Writable::HistoryOnly));
            }
            write_frame(&mut attached, KIND_STREAM_IN, input).await;
            let rejection =
                read_non_output_frame_within(&mut attached, Duration::from_millis(750)).await;
            observations.push((input_kind, client_snapshot, rejection));
            close_confirmed(&server.registry, &id);
        }

        assert!(
            observations.iter().all(|(_, snapshot, rejection)| {
                *snapshot == Writable::Live
                    && rejection
                        .as_ref()
                        .is_some_and(|(_, payload)| !payload.is_empty())
            }),
            "a post-snapshot liveness rejection must return a typed frame with a reason for key and paste input; observations={observations:?}"
        );
    });
}

#[tokio::test]
async fn two_attach_clients_both_receive_output() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut a = connect_attach(&server, &id).await;
    let mut b = connect_attach(&server, &id).await;

    // Client A drives the keystroke; both A and B must see the resulting
    // PTY output. This is the concurrent-attach property from PRD line 199.
    write_frame(&mut a, KIND_STREAM_IN, b"echo SHARED-MARKER\n").await;

    let (got_a, got_b) = tokio::join!(
        read_until_contains(&mut a, b"SHARED-MARKER"),
        read_until_contains(&mut b, b"SHARED-MARKER"),
    );
    assert!(!got_a.is_empty());
    assert!(!got_b.is_empty());

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn snapshot_returns_scrollback() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    // Drive some output into scrollback via an attach session, then close
    // that session.
    {
        let mut a = connect_attach(&server, &id).await;
        write_frame(&mut a, KIND_STREAM_IN, b"echo SCROLL-MARKER\n").await;
        read_until_contains(&mut a, b"SCROLL-MARKER").await;
        write_frame(&mut a, KIND_DETACH, &[]).await;
    }

    // Give the daemon a moment to process the detach.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Snapshot should still contain the marker.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::Snapshot { id: id.clone() }).await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);

    let mut snap: Vec<u8> = Vec::new();
    loop {
        match read_frame(&mut s).await {
            Some((KIND_STREAM_OUT, b)) => snap.extend_from_slice(&b),
            Some((KIND_STREAM_END, _)) => break,
            Some(_) => continue,
            None => break,
        }
    }
    assert!(
        String::from_utf8_lossy(&snap).contains("SCROLL-MARKER"),
        "snapshot should contain SCROLL-MARKER; got: {:?}",
        String::from_utf8_lossy(&snap)
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn snapshot_unknown_agent_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::Snapshot { id: "nope".into() }).await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
}

#[tokio::test]
async fn detach_does_not_kill_agent() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut a = connect_attach(&server, &id).await;
    write_frame(&mut a, KIND_DETACH, &[]).await;
    drop(a);

    // The agent must still be in the registry.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let resp = read_response(&mut s).await;
    assert_eq!(resp.agents, Some(vec![id.clone()]));

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn killing_agent_emits_stream_end_to_attached_clients() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut a = connect_attach(&server, &id).await;

    // Stop the agent via the protocol from a separate connection.
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StopAgent {
            id: id.clone(),
            keep_worktree: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);

    // The attached client must see STREAM_END (possibly preceded by some
    // residual STREAM_OUT bytes) within a reasonable timeout.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_end = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(&mut a)).await {
            Ok(Some((KIND_STREAM_END, _))) => {
                saw_end = true;
                break;
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(_) => break,
        }
    }
    assert!(
        saw_end,
        "attached client should observe STREAM_END after agent stop"
    );
}

#[tokio::test]
async fn attach_unknown_agent_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::AttachStream {
            id: "missing".into(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
}

#[tokio::test]
async fn start_agent_rejects_blank_command() {
    // Whitespace-only `command` is treated as a client bug, not an attack
    // — see the trust-boundary doc on AttachRequest::StartAgent. The server
    // returns an error response without spawning anything.
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::StartAgent {
            repository: None,
            command: Some("   ".into()),
            cwd: None,
            display_name: None,
            rows: 24,
            cols: 80,
            env: vec![],
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
    assert!(
        resp.error
            .as_deref()
            .is_some_and(|e| e.contains("empty") || e.contains("whitespace"))
    );
    assert!(server.registry.is_empty());
}

#[tokio::test]
async fn unknown_kind_during_stream_closes_connection() {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;
    let mut a = connect_attach(&server, &id).await;

    // Send a frame with an unknown kind. The server logs and closes the
    // connection — the output task is aborted as part of teardown, so the
    // client should observe EOF (read_frame returns None) within a bounded
    // time. We don't assert on STREAM_END here because the server's choice
    // is "close the connection", not "send STREAM_END" for protocol
    // violations.
    write_frame(&mut a, 0xEE, b"junk").await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut closed = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(&mut a)).await {
            Ok(None) => {
                closed = true;
                break;
            }
            Ok(Some(_)) => continue,
            Err(_) => break,
        }
    }
    assert!(
        closed,
        "connection should close after unknown frame kind on stream"
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn concurrent_stream_in_writers_both_reach_pty() {
    // Two clients send STREAM_IN keystrokes concurrently. The shared PTY
    // writer is under a tokio Mutex, so individual `write_all` calls don't
    // interleave at sub-call granularity. Both inputs must reach the PTY
    // — verified by writing two distinct markers and observing both in the
    // PTY's echoed output (a third reader client receives the broadcast).
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut writer_a = connect_attach(&server, &id).await;
    let mut writer_b = connect_attach(&server, &id).await;
    let mut reader = connect_attach(&server, &id).await;

    // Drive both writers in parallel. Each sends an `echo` followed by a
    // newline so the shell evaluates and echoes the marker back.
    let send_a = async {
        write_frame(&mut writer_a, KIND_STREAM_IN, b"echo MARKER-AAA\n").await;
    };
    let send_b = async {
        write_frame(&mut writer_b, KIND_STREAM_IN, b"echo MARKER-BBB\n").await;
    };
    tokio::join!(send_a, send_b);

    // Both markers must appear in the reader's STREAM_OUT within a
    // reasonable timeout. read_until_contains polls until each marker
    // shows up; ordering between the two is not guaranteed.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut acc: Vec<u8> = Vec::new();
    let mut saw_a = false;
    let mut saw_b = false;
    while tokio::time::Instant::now() < deadline && !(saw_a && saw_b) {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(&mut reader)).await {
            Ok(Some((KIND_STREAM_OUT, bytes))) => {
                acc.extend_from_slice(&bytes);
                if acc.windows(b"MARKER-AAA".len()).any(|w| w == b"MARKER-AAA") {
                    saw_a = true;
                }
                if acc.windows(b"MARKER-BBB".len()).any(|w| w == b"MARKER-BBB") {
                    saw_b = true;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(_) => break,
        }
    }
    assert!(
        saw_a && saw_b,
        "both concurrent STREAM_IN writers must reach the PTY; saw_a={saw_a} saw_b={saw_b}, output: {:?}",
        String::from_utf8_lossy(&acc)
    );

    close_confirmed(&server.registry, &id);
}

/// Poll until the agent's broadcast subscriber count falls back to
/// `target` (typically 0), or panic after `budget`.
///
/// Used by the slow-client bounded-disconnect tests in place of reading
/// frames off the wedged socket. Reading would drain the kernel recv
/// buffer and let the server-side write make progress — which means the
/// test could pass via the broadcast-lag fallback path even when the
/// per-write timeout is missing. Observing receiver-count from the
/// server side instead pins the assertion strictly to "the wedged
/// client's attach handler dropped its `Receiver` within bounded time",
/// which only happens when the per-write timeout actually fires
/// (snapshot path) or the output-task per-write timeout fires
/// (live-output path).
async fn assert_receiver_count_reaches(
    registry: &AgentPtyRegistry,
    id: &str,
    target: usize,
    budget: Duration,
    what: &str,
) {
    let deadline = tokio::time::Instant::now() + budget;
    while tokio::time::Instant::now() < deadline {
        match registry.receiver_count(id) {
            Some(c) if c <= target => return,
            // Agent has been removed from the registry — there is no bus
            // anymore, so by definition no subscriber can be holding a
            // receiver. Treat as success.
            None => return,
            Some(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    let final_count = registry.receiver_count(id);
    panic!(
        "{what}: receiver_count did not drop to {target} within {budget:?} (final: {final_count:?})"
    );
}

#[tokio::test]
async fn slow_client_dropped_within_bounded_time() {
    // A wedged client (one that stops draining its socket) must be
    // disconnected by the daemon within bounded time, otherwise the
    // output task would pin forever on `write_all` and lag detection
    // could never fire. Two stages are exercised back-to-back in the
    // same test:
    //
    // 1. Live-output stage. Attach early; the live STREAM_OUT writes
    //    eventually back-pressure on the wedged client's recv buffer
    //    and hit `CLIENT_WRITE_TIMEOUT` in the output task.
    //
    // 2. Initial-snapshot stage. Attach after scrollback has filled to
    //    its cap, so the *first* STREAM_OUT carrying the snapshot is
    //    already large enough to overflow the kernel send buffer and
    //    must hit `CLIENT_WRITE_TIMEOUT` in the snapshot path itself.
    //
    // Both stages assert via the server-side broadcast receiver count
    // rather than by reading from the wedged client. Reading would
    // drain the kernel buffer and unblock the server's write, allowing
    // the test to pass via the broadcast-lag close path even if the
    // per-write timeout had been removed. Receiver-count observation
    // is strictly tied to the attach handler's `Receiver` being
    // dropped, which only happens when the bounded write actually
    // times out and the handler returns / the output task breaks.
    let server = start_server().await;
    let id = start_agent(&server, "yes AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").await;

    // Stage 1: live-output. The slow client never reads after the
    // attach OK response — the kernel recv buffer fills as live
    // STREAM_OUT frames arrive, eventually wedging the output task's
    // bounded write.
    let _slow = connect_attach(&server, &id).await;
    assert_eq!(
        server.registry.receiver_count(&id),
        Some(1),
        "live-stage attach should register a subscriber"
    );
    // Budget is large enough to absorb CLIENT_WRITE_TIMEOUT (5s) plus
    // the time to fill the kernel send buffer at PTY-output rate.
    assert_receiver_count_reaches(
        &server.registry,
        &id,
        0,
        Duration::from_secs(20),
        "wedged live-stream slow client",
    )
    .await;

    // Stage 2: initial-snapshot. By now `yes` has filled scrollback to
    // its 1 MiB cap (well above any Unix-socket send buffer), so the
    // snapshot write itself is large enough to back-pressure on a
    // non-reading client. Open the connection raw so we can read the
    // attach OK response without then draining STREAM_OUT.
    let mut slow2 = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut slow2,
        &AttachRequest::AttachStream {
            id: id.clone(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        },
    )
    .await;
    let resp = read_response(&mut slow2).await;
    assert!(resp.ok, "attach-stream failed: {:?}", resp.error);
    assert_eq!(
        server.registry.receiver_count(&id),
        Some(1),
        "snapshot-stage attach should register a subscriber"
    );
    assert_receiver_count_reaches(
        &server.registry,
        &id,
        0,
        Duration::from_secs(20),
        "wedged snapshot-stage slow client",
    )
    .await;

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn snapshot_drops_wedged_client_within_bounded_time() {
    // CodeRabbit Fix C (PRD #76): the dispatcher's `AttachRequest::Snapshot`
    // arm must bound its body + STREAM_END writes with `CLIENT_WRITE_TIMEOUT`,
    // mirroring `attach-stream` and `subscribe-events`. A client that opened
    // a Snapshot connection and stopped reading after the OK response used to
    // park the dispatcher task forever on `write_all` (kernel send buffer
    // fills, the write never completes). The Snapshot path doesn't subscribe
    // to the bus so the `receiver_count` observation used by
    // `slow_client_dropped_within_bounded_time` doesn't apply here; the
    // discriminator we use instead is *bytes drained on the client side*. With
    // the timeout, the daemon writes at most one kernel-send-buffer worth of
    // bytes before giving up and closing the socket; without it, the daemon
    // resumes once we drain and emits the full scrollback plus STREAM_END.

    let server = start_server().await;
    let id = start_agent(&server, "yes AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").await;

    // Wait until scrollback fills to the 1 MiB cap. This is well above the
    // largest plausible Unix-socket send buffer (~208 KiB on Linux default,
    // smaller on macOS) so the dispatcher's body write definitely
    // back-pressures rather than fitting entirely in the kernel buffer.
    let fill_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let snapshot_size = loop {
        let size = server.registry.snapshot(&id).map(|b| b.len()).unwrap_or(0);
        if size >= 1024 * 1024 {
            break size;
        }
        if tokio::time::Instant::now() >= fill_deadline {
            panic!("scrollback never reached 1 MiB cap; got {size}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    // Open a `Snapshot` connection, read the OK response, then stop reading.
    let mut wedged = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut wedged, &AttachRequest::Snapshot { id: id.clone() }).await;
    let resp = read_response(&mut wedged).await;
    assert!(resp.ok, "snapshot request failed: {:?}", resp.error);

    // Wait past `CLIENT_WRITE_TIMEOUT` (5s) + slack. After this, the
    // dispatcher must have given up on the wedged body write and dropped its
    // writer, leaving at most `SO_SNDBUF` body bytes plus the frame header in
    // the kernel buffer.
    tokio::time::sleep(Duration::from_secs(8)).await;

    // Drain everything that's still queued. With the fix, we read at most one
    // kernel-send-buffer worth of bytes before EOF. Without the fix, the
    // daemon would have resumed writing once we started draining and we'd
    // pull the full ~1 MiB plus a STREAM_END frame.
    let mut total: usize = 0;
    let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let remaining = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!(
                "drain did not hit EOF within 5s after CLIENT_WRITE_TIMEOUT; \
                 read {total} bytes — daemon must close socket within bounded time"
            );
        }
        match tokio::time::timeout(remaining, wedged.read(&mut buf)).await {
            Ok(Ok(0)) => break, // EOF — daemon closed its end.
            Ok(Ok(n)) => total += n,
            Ok(Err(e)) => panic!("unexpected drain error: {e}"),
            Err(_) => {
                panic!(
                    "drain did not hit EOF within 5s after CLIENT_WRITE_TIMEOUT; \
                     read {total} bytes — daemon must close socket within bounded time"
                );
            }
        }
    }

    // With the fix in place, `total` is bounded by `SO_SNDBUF`. Picking a
    // threshold well above the largest plausible default (~208 KiB on Linux)
    // but well below the scrollback size keeps the assertion both portable
    // and a sharp discriminator: without the fix, `total` would be roughly
    // `snapshot_size` plus framing overhead.
    assert!(
        total < snapshot_size / 2,
        "snapshot body should have been truncated by CLIENT_WRITE_TIMEOUT; \
         drained {total} bytes (snapshot size {snapshot_size}) — \
         implies dispatcher resumed writing instead of giving up"
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn write_resp_times_out_on_wedged_client() {
    // CodeRabbit Fix C fixup (PRD #76): the *initial* OK/Err response write at
    // the head of every dispatch arm goes through `write_resp` → `write_frame`.
    // Before this fix `write_resp` had no bound, so a same-UID client that
    // connected and then stopped reading could pin the dispatcher task on the
    // RESP write (kernel send buffer fills, `write_all` never completes). All
    // dispatch arms share `write_resp`, so the regression assertion targets the
    // helper directly via `UnixStream::pair()` rather than threading a wedged
    // client through every variant. With the fix, `write_resp` returns
    // `io::ErrorKind::TimedOut` within `CLIENT_WRITE_TIMEOUT (5s)` + slack.
    use std::io;

    let (mut server_side, _client_side) = UnixStream::pair().unwrap();

    // Pre-fill the kernel send buffer in `server_side → _client_side` direction
    // so that any subsequent write — even the tiny RESP frame — back-pressures.
    // Strategy: `writable().await` blocks once the kernel buffer is full (no
    // FD readiness signal until the peer drains, and the peer never reads), so
    // a `tokio::time::timeout` around it detects buffer-full. `try_write` on
    // each readiness ping commits another chunk. This is more reliable than a
    // tight `try_write` spin: tokio's readiness cache can return `WouldBlock`
    // before the kernel buffer is actually full, especially on a freshly
    // created `UnixStream::pair()` where mio hasn't observed write readiness.
    let fill_chunk = vec![0u8; 64 * 1024];
    let fill_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if tokio::time::Instant::now() >= fill_deadline {
            panic!("failed to fill UnixStream send buffer within 10s");
        }
        match tokio::time::timeout(Duration::from_millis(200), server_side.writable()).await {
            Ok(Ok(())) => match server_side.try_write(&fill_chunk) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Spurious readiness notification — loop and re-arm.
                }
                Err(e) => panic!("unexpected fill-phase write error: {e}"),
            },
            Ok(Err(e)) => panic!("writable() failed during fill: {e}"),
            // `writable()` did not resolve within 200ms — kernel buffer is full
            // and the peer (held in `_client_side`) is not draining.
            Err(_) => break,
        }
    }

    // Now `write_resp` must time out — the kernel buffer is full and the peer
    // is parked (we never read `_client_side`). Drive it through a wall-clock
    // bound a bit larger than `CLIENT_WRITE_TIMEOUT (5s)` so an actual hang
    // surfaces as a test failure rather than blocking the suite.
    let start = tokio::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(8),
        write_resp(&mut server_side, &AttachResponse::err("agent not found")),
    )
    .await
    .expect("write_resp must return within CLIENT_WRITE_TIMEOUT + slack (8s)");
    let elapsed = start.elapsed();

    let err = result.expect_err("write_resp must report an error on a wedged client");
    assert_eq!(
        err.kind(),
        io::ErrorKind::TimedOut,
        "expected TimedOut, got {err:?}"
    );

    // The bound is `CLIENT_WRITE_TIMEOUT (5s)`. Allow generous slack on both
    // sides so the assertion stays sharp without flaking on slow CI: it must
    // not give up too early (< 3s would point at a missing timeout), and must
    // not exceed the wall-clock bound we already enforce above.
    assert!(
        elapsed >= Duration::from_secs(3),
        "write_resp returned too early ({elapsed:?}); CLIENT_WRITE_TIMEOUT not honored"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "write_resp ran past CLIENT_WRITE_TIMEOUT + slack: {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// M4.1 — disconnect/reconnect and partial-frame reassembly
// ---------------------------------------------------------------------------

#[tokio::test]
async fn abrupt_disconnect_keeps_agent_alive() {
    // Laptop-sleep / link-loss case: the client's socket dies without
    // sending KIND_DETACH. The daemon must distinguish EOF from explicit
    // detach, keep the agent alive, and serve scrollback to a fresh
    // connection.
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    {
        let mut a = connect_attach(&server, &id).await;
        write_frame(&mut a, KIND_STREAM_IN, b"echo PRE-DROP\n").await;
        read_until_contains(&mut a, b"PRE-DROP").await;
        // Drop without DETACH — simulates abrupt socket loss.
    }

    tokio::time::sleep(Duration::from_millis(100)).await;

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::ListAgents).await;
    let resp = read_response(&mut s).await;
    assert_eq!(
        resp.agents,
        Some(vec![id.clone()]),
        "agent must survive abrupt disconnect"
    );

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut s, &AttachRequest::Snapshot { id: id.clone() }).await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok);

    let mut snap: Vec<u8> = Vec::new();
    loop {
        match read_frame(&mut s).await {
            Some((KIND_STREAM_OUT, b)) => snap.extend_from_slice(&b),
            Some((KIND_STREAM_END, _)) => break,
            Some(_) => continue,
            None => break,
        }
    }
    assert!(
        String::from_utf8_lossy(&snap).contains("PRE-DROP"),
        "snapshot after abrupt disconnect must contain PRE-DROP; got: {:?}",
        String::from_utf8_lossy(&snap)
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn reattach_after_detach_sees_scrollback() {
    // Orchestrator-reconnect proof: scrollback survives an explicit
    // DETACH and is replayed as the initial-snapshot prelude on a
    // subsequent AttachStream.
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    {
        let mut a = connect_attach(&server, &id).await;
        write_frame(&mut a, KIND_STREAM_IN, b"echo SCROLL-A\n").await;
        read_until_contains(&mut a, b"SCROLL-A").await;
        write_frame(&mut a, KIND_DETACH, &[]).await;
    }

    tokio::time::sleep(Duration::from_millis(100)).await;

    let mut a = connect_attach(&server, &id).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut acc: Vec<u8> = Vec::new();
    let mut saw = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, read_frame(&mut a)).await {
            Ok(Some((KIND_STREAM_OUT, bytes))) => {
                acc.extend_from_slice(&bytes);
                if acc.windows(b"SCROLL-A".len()).any(|w| w == b"SCROLL-A") {
                    saw = true;
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(_) => break,
        }
    }
    assert!(
        saw,
        "reattach must replay SCROLL-A as snapshot prelude; got: {:?}",
        String::from_utf8_lossy(&acc)
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn partial_frame_writes_reassemble() {
    // The wire format is `1-byte kind + 4-byte BE len + payload`. The
    // server must reassemble a frame whose bytes arrive split across
    // multiple writes (read_exact, not a single read). Fragment the
    // STREAM_IN frame into header / length / payload chunks with sleeps
    // between, and verify the PTY still receives the input.
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;
    let mut a = connect_attach(&server, &id).await;

    let payload = b"echo PARTIAL-FRAME\n";
    let len_be = (payload.len() as u32).to_be_bytes();

    a.write_all(&[KIND_STREAM_IN]).await.unwrap();
    a.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    a.write_all(&len_be).await.unwrap();
    a.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    a.write_all(payload).await.unwrap();
    a.flush().await.unwrap();

    read_until_contains(&mut a, b"PARTIAL-FRAME").await;

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn resize_propagates_to_pty() {
    // Spawn at 24x80 (the harness default), resize to 50x200, then ask the
    // shell for its terminal size via `stty size`. The kernel sets that via
    // TIOCGWINSZ on the slave side, which is exactly what `MasterPty::resize`
    // updates on the master side — so a passing assertion proves the
    // protocol op reached the daemon's PTY.
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Resize {
            id: id.clone(),
            rows: 50,
            cols: 200,
            viewer: None,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(resp.ok, "resize failed: {:?}", resp.error);

    // Use a command-substitution marker so the value `50 200` only appears
    // in the shell's *output*, not in the line echoed back from the input
    // (which contains the literal `$(stty size)` text). Reading until we
    // see `DIM=50 200` therefore proves the resize ioctl actually
    // propagated to the slave side of the PTY.
    let mut a = connect_attach(&server, &id).await;
    write_frame(&mut a, KIND_STREAM_IN, b"echo \"DIM=$(stty size)\"\n").await;
    let acc = read_until_contains(&mut a, b"DIM=50 200").await;
    let out = String::from_utf8_lossy(&acc);
    assert!(
        out.contains("DIM=50 200"),
        "expected 'DIM=50 200' from `stty size` after resize; got: {out:?}"
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn resize_unknown_agent_returns_err() {
    let server = start_server().await;
    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Resize {
            id: "does-not-exist".into(),
            rows: 50,
            cols: 200,
            viewer: None,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(!resp.ok);
    assert!(resp.error.is_some());
}

#[tokio::test]
async fn resize_zero_rows_or_cols_returns_err() {
    // Guard against a buggy caller producing a 0x0 PTY: the daemon must
    // refuse zero rows/cols up front rather than silently passing them to
    // TIOCSWINSZ.
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    for (rows, cols) in [(0u16, 80u16), (24u16, 0u16), (0u16, 0u16)] {
        let mut s = UnixStream::connect(&server.path).await.unwrap();
        write_request(
            &mut s,
            &AttachRequest::Resize {
                id: id.clone(),
                rows,
                cols,
                viewer: None,
            },
        )
        .await;
        let resp = read_response(&mut s).await;
        assert!(
            !resp.ok,
            "resize {rows}x{cols} should be rejected; got ok response"
        );
    }

    close_confirmed(&server.registry, &id);
}

/// Send an oversized resize and assert the kernel-visible size is clamped to
/// `PTY_RESIZE_DIM_MAX` rather than the requested value. Mirrors the
/// `resize_propagates_to_pty` shell-output proof — `stty size` reports the
/// slave-side TIOCGWINSZ, which is what `MasterPty::resize` updates.
async fn assert_resize_clamps(rows: u16, cols: u16, expected_rows: u16, expected_cols: u16) {
    let server = start_server().await;
    let id = start_agent(&server, "/bin/sh").await;

    let mut s = UnixStream::connect(&server.path).await.unwrap();
    write_request(
        &mut s,
        &AttachRequest::Resize {
            id: id.clone(),
            rows,
            cols,
            viewer: None,
        },
    )
    .await;
    let resp = read_response(&mut s).await;
    assert!(
        resp.ok,
        "oversized resize {rows}x{cols} must succeed (clamped); got error: {:?}",
        resp.error
    );

    let mut a = connect_attach(&server, &id).await;
    write_frame(&mut a, KIND_STREAM_IN, b"echo \"DIM=$(stty size)\"\n").await;
    let marker = format!("DIM={expected_rows} {expected_cols}");
    let acc = read_until_contains(&mut a, marker.as_bytes()).await;
    let out = String::from_utf8_lossy(&acc);
    assert!(
        out.contains(&marker),
        "expected clamp '{marker}' from `stty size` after resize {rows}x{cols}; got: {out:?}"
    );

    close_confirmed(&server.registry, &id);
}

#[tokio::test]
async fn registry_resize_clamps_oversized_rows() {
    assert_resize_clamps(10_000, 80, 4096, 80).await;
}

#[tokio::test]
async fn registry_resize_clamps_oversized_cols() {
    assert_resize_clamps(80, 10_000, 80, 4096).await;
}

#[tokio::test]
async fn registry_resize_clamps_both() {
    assert_resize_clamps(u16::MAX, u16::MAX, 4096, 4096).await;
}

/// Issue #1396 item 2: a plain `start-agent` whose `cwd` is not a directory —
/// a regular file, or a path that does not exist — is refused, and nothing is
/// spawned. portable-pty's `as_command` replaces such a cwd with `$HOME`
/// without a word, so before this the agent was started in the home directory
/// and the deck recorded the path the caller asked for. `HOME` is pinned to a
/// sandbox directory through the request's own env, which is the value that
/// fallback reads, so a regression shows up as a marker there instead of in
/// the developer's real home.
#[tokio::test]
async fn start_agent_refuses_a_cwd_that_is_not_a_directory() {
    let server = start_server().await;
    let sandbox = test_temp::tempdir().unwrap();
    let home = sandbox.path().join("home");
    let project = sandbox.path().join("project");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&project).unwrap();
    let file = sandbox.path().join("a-file");
    std::fs::write(&file, b"not a directory").unwrap();
    let missing = sandbox.path().join("missing");

    let start = |cwd: &Path| AttachRequest::StartAgent {
        repository: None,
        command: Some("echo x > marker".into()),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        display_name: None,
        rows: 24,
        cols: 80,
        env: vec![
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("SHELL".into(), "/bin/sh".into()),
        ],
        tab_membership: None,
        agent_type: None,
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    };

    for (what, cwd) in [("a regular file", &file), ("a missing path", &missing)] {
        let spawned_before = server.registry.agent_records().len();
        let mut stream = UnixStream::connect(&server.path).await.unwrap();
        write_request(&mut stream, &start(cwd)).await;
        let resp = read_response(&mut stream).await;
        // A served start runs its command asynchronously; give `echo` the time
        // it needs before looking for where it ran.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !home.join("marker").exists(),
            "{what}: the agent was started in $HOME instead of being refused; response = {resp:?}"
        );
        assert!(
            !resp.ok && resp.id.is_none(),
            "{what}: a start-agent whose cwd is not a directory must be refused; response = {resp:?}"
        );
        let error = resp.error.unwrap_or_default();
        assert!(
            error.contains("not a directory"),
            "{what}: the refusal must say why: {error:?}"
        );
        assert_eq!(
            server.registry.agent_records().len(),
            spawned_before,
            "{what}: a refused start-agent must not have spawned a pane"
        );
    }

    // Control: the same request with a real directory is served, and runs there.
    let mut stream = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut stream, &start(&project)).await;
    let resp = read_response(&mut stream).await;
    assert!(
        resp.ok,
        "control: a directory cwd must be served: {:?}",
        resp.error
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !project.join("marker").exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        project.join("marker").exists(),
        "control: the agent must have run in the requested directory"
    );
    assert!(!home.join("marker").exists());

    // A pane a prepared start created, re-created by a plain `start-agent`
    // after its project directory was deleted (agent review, PR #1557): the same
    // not-a-directory refusal, not the stale-preparation one. "Prepare again" is
    // the remedy for a directory that was REPLACED; for one that is gone it
    // would only send the user round the loop.
    const PANE: &str = "prepared-deleted-1396";
    let prepared = sandbox.path().join("prepared");
    std::fs::create_dir(&prepared).unwrap();
    let verified = dot_agent_deck::project_resolve::VerifiedProjectDir::open(&prepared).unwrap();
    let prepared_id = server
        .registry
        .spawn_agent_in(
            dot_agent_deck::agent_pty::SpawnOptions {
                command: Some("cat"),
                cwd: Some(prepared.to_str().unwrap()),
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), PANE.into())],
                ..Default::default()
            },
            &verified,
        )
        .unwrap();
    drop(verified);
    close_confirmed(&server.registry, &prepared_id);
    std::fs::remove_dir(&prepared).unwrap();

    let mut request = start(&prepared);
    if let AttachRequest::StartAgent { env, .. } = &mut request {
        env.push(("DOT_AGENT_DECK_PANE_ID".into(), PANE.into()));
    }
    let spawned_before = server.registry.agent_records().len();
    let mut stream = UnixStream::connect(&server.path).await.unwrap();
    write_request(&mut stream, &request).await;
    let resp = read_response(&mut stream).await;
    assert!(
        !resp.ok && resp.id.is_none(),
        "a prepared pane whose directory was deleted must be refused; response = {resp:?}"
    );
    let error = resp.error.unwrap_or_default();
    assert!(
        error.starts_with(&format!(
            "{}:",
            dot_agent_deck::daemon_protocol::START_ERR_CWD_NOT_A_DIRECTORY
        )),
        "a deleted prepared directory gets the not-a-directory refusal, not a stale-preparation \
         one: {error:?}"
    );
    assert_eq!(server.registry.agent_records().len(), spawned_before);
    server.registry.shutdown_all();
}

/// Scenario: Two clients subscribe to one daemon, one asking for label changes (`agent_labels`) and one with the plain subscription an older client sends. A third client renames an agent through the daemon and then clears its name. The client that asked receives each label change, the one that did not receives none, and the request and message keep the wire shape older peers read.
#[spec("dashboard/rename/004")]
#[tokio::test]
async fn rename_004_a_rename_reaches_only_the_subscriptions_that_asked() {
    use dot_agent_deck::daemon_protocol::{CAP_AGENT_LABEL_EVENTS, KIND_EVENT};
    use dot_agent_deck::event::{AgentLabelUpdate, BroadcastMsg};

    // The wire shape: the flag is left out when false, so the request is the
    // one a client sent before it existed, and that request still decodes.
    let plain = AttachRequest::SubscribeEventsWithSnapshot {
        agent_labels: false,
    };
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        serde_json::json!({"op": "subscribe-events-with-snapshot"})
    );
    let decoded: AttachRequest =
        serde_json::from_value(serde_json::json!({"op": "subscribe-events-with-snapshot"}))
            .unwrap();
    assert!(matches!(
        decoded,
        AttachRequest::SubscribeEventsWithSnapshot {
            agent_labels: false
        }
    ));
    let asked =
        serde_json::to_value(AttachRequest::SubscribeEventsWithSnapshot { agent_labels: true })
            .unwrap();
    assert_eq!(
        asked,
        serde_json::json!({"op": "subscribe-events-with-snapshot", "agent_labels": true})
    );
    assert!(matches!(
        serde_json::from_value::<AttachRequest>(asked).unwrap(),
        AttachRequest::SubscribeEventsWithSnapshot { agent_labels: true }
    ));
    assert!(DAEMON_CAPABILITIES.contains(&CAP_AGENT_LABEL_EVENTS));
    // The message, with a cleared name left out.
    let cleared = BroadcastMsg::AgentLabel(AgentLabelUpdate {
        agent_id: "7".into(),
        pane_id: Some("p7".into()),
        display_name: None,
    });
    let wire = serde_json::to_value(&cleared).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"kind": "agent_label", "agent_id": "7", "pane_id": "p7"})
    );
    assert!(matches!(
        serde_json::from_value::<BroadcastMsg>(wire).unwrap(),
        BroadcastMsg::AgentLabel(AgentLabelUpdate {
            display_name: None,
            ..
        })
    ));

    let server = start_server().await;
    let id = start_agent_for_pane(&server, "cat", "label-pane").await;
    let subscribe = |agent_labels: bool| {
        let path = server.path.clone();
        async move {
            let mut stream = UnixStream::connect(&path).await.unwrap();
            write_request(
                &mut stream,
                &AttachRequest::SubscribeEventsWithSnapshot { agent_labels },
            )
            .await;
            let resp = read_response(&mut stream).await;
            assert!(resp.ok, "subscribe failed: {:?}", resp.error);
            stream
        }
    };
    let mut labels = subscribe(true).await;
    let mut older = subscribe(false).await;

    let set_label = |display_name: Option<&str>| {
        let path = server.path.clone();
        let id = id.clone();
        let display_name = display_name.map(str::to_owned);
        async move {
            let mut stream = UnixStream::connect(&path).await.unwrap();
            write_request(
                &mut stream,
                &AttachRequest::SetAgentLabel {
                    id,
                    display_name,
                    cwd: None,
                },
            )
            .await;
            assert!(read_response(&mut stream).await.ok);
        }
    };
    // The next label change on `stream`, skipping other broadcasts.
    async fn next_label(stream: &mut UnixStream, within: Duration) -> Option<AgentLabelUpdate> {
        tokio::time::timeout(within, async {
            loop {
                let (kind, payload) = read_frame(stream).await?;
                if kind != KIND_EVENT {
                    continue;
                }
                if let Ok(BroadcastMsg::AgentLabel(label)) = serde_json::from_slice(&payload) {
                    return Some(label);
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    set_label(Some("renamed elsewhere")).await;
    assert_eq!(
        next_label(&mut labels, Duration::from_secs(5)).await,
        Some(AgentLabelUpdate {
            agent_id: id.clone(),
            pane_id: Some("label-pane".into()),
            display_name: Some("renamed elsewhere".into()),
        })
    );
    set_label(None).await;
    assert_eq!(
        next_label(&mut labels, Duration::from_secs(5)).await,
        Some(AgentLabelUpdate {
            agent_id: id.clone(),
            pane_id: Some("label-pane".into()),
            display_name: None,
        })
    );
    assert_eq!(
        next_label(&mut older, Duration::from_millis(500)).await,
        None,
        "a subscription that did not ask for labels is sent none"
    );
    close_confirmed(&server.registry, &id);
}
