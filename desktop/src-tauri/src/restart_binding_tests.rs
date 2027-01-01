//! PRD #1666 part 2 (G-fix4): an action the app takes on an agent reaches the
//! daemon process that listed the agent, or nothing.
//!
//! Every pin drives a deck whose daemon restarts at its socket as the SAME
//! build: every compatibility check the app makes passes, and only the process
//! its `Hello` names changes. Both processes number their agent `1` in pane
//! `pane-1`, as two daemons counting from 1 would, so a request that reached
//! the restarted one would act on an unrelated agent. Each pin has a control
//! that acts on the restarted daemon's own listing and must be served.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use dot_agent_deck::daemon_client::{AGENT_GONE_AFTER_RESTART, Endpoint, LocalEndpoint};
use dot_agent_deck::daemon_protocol::{
    AttachResponse, InboxActionOutcome, InboxActionReply, KIND_REQ, KIND_RESP, PROTOCOL_VERSION,
    RunningAgentsSummary, read_frame, write_frame,
};

use crate::dto::DesktopAgent;
use crate::terminal::DesktopState;

#[derive(Default)]
struct Script {
    current: &'static str,
    /// `(op, next)`: once the current process serves `op`, connections
    /// accepted afterwards are served by `next`.
    restart_after: Option<(&'static str, &'static str)>,
    hellos: HashMap<&'static str, usize>,
    terminal_probe: bool,
    /// Issue #1958: whether the deck advertises `keep-worktree`, when set;
    /// unset advertises what this build does.
    keep_capability: Option<bool>,
    /// Every `stop-agent` request, as sent.
    stop_requests: Vec<serde_json::Value>,
    /// Issue #1958: a `Hello` is read and never answered, the connection held
    /// open — a deck that accepts and then goes quiet.
    silent_hello: bool,
    generate_capability: Option<bool>,
    generate_reply: Option<AttachResponse>,
    silent_generate: bool,
    generate_requests: Vec<serde_json::Value>,
    /// PRD #2662 M9a: every process names this id its agent ids belong to,
    /// and advertises that they outlive it, when set — a cluster deck.
    agent_ids: Option<&'static str>,
    /// PRD #2662 M9b: a `list-agents` is answered with these records, when
    /// set, in place of the two minimal ones.
    agent_records: Option<Vec<dot_agent_deck::agent_pty::AgentRecord>>,
}

/// A deck whose daemon restarts at its socket as the same build. Every request
/// that is not a `Hello` or a host sample is recorded as `(process, op)`.
pub(crate) struct RestartingDeck {
    dir: std::path::PathBuf,
    pub(crate) socket: std::path::PathBuf,
    recorded: Arc<Mutex<Vec<(&'static str, String)>>>,
    script: Arc<Mutex<Script>>,
    server: tokio::task::JoinHandle<()>,
}

fn hello_from(process: &'static str) -> AttachResponse {
    let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
        .with_capabilities()
        .with_running_agents(RunningAgentsSummary::default());
    reply.build_version = Some(dot_agent_deck::build_id::local_build_id());
    reply.instance_id = Some(process.to_string());
    reply
}

fn serve(op: &str) -> AttachResponse {
    match op {
        "list-agents" => AttachResponse::agent_records(vec![
            serde_json::from_value(serde_json::json!({
                "id": "1",
                "pane_id_env": "pane-1",
                "cwd": "/project",
                "rows": 24,
                "cols": 80,
            }))
            .expect("a minimal agent record"),
            serde_json::from_value(serde_json::json!({
                "id": "2",
                "pane_id_env": "pane-2",
                "cwd": "/project",
                "rows": 24,
                "cols": 80,
            }))
            .expect("the second role's record"),
        ]),
        "start-agent" | "start-prepared-agent" => AttachResponse::with_id("1".into()),
        "resolve-project" => serde_json::from_value(serde_json::json!({
            "ok": true, "project": {"path":"/project", "orchestrations":[]}
        }))
        .unwrap(),
        "prepare-orchestration" => AttachResponse::prepared(
            dot_agent_deck::event::PreparedOrchestration {
                path: "/project".into(),
                token: "prep-1".into(),
                context_path: "/project/.dot-agent-deck/context.md".into(),
                prompt: "Read the context and do the task".into(),
                roles: vec![dot_agent_deck::event::ProjectRole {
                    name: "orchestrator".into(),
                    start: true,
                }],
                on_demand: false,
            },
            dot_agent_deck::daemon_protocol::PrepareSpelling::Orchestration,
        ),
        "get-brief" => serde_json::from_value(serde_json::json!({
            "ok": true,
            "brief": {"dispatcher_pane_id":"pane-1", "agent_id":"1", "name":"Builder", "status":"idle", "view":null, "asked_at":null}
        })).unwrap(),
        "request-brief" => serde_json::from_value(serde_json::json!({
            "ok":true, "brief_request":{"asked":true, "asked_at":null}
        })).unwrap(),
        "attach-stream" | "resize" => {
            let mut reply = AttachResponse::ok();
            reply.viewer = Some("v1".into());
            reply.applied_rows = Some(24);
            reply.applied_cols = Some(80);
            reply
        }
        "inbox-retry" | "inbox-cancel" => {
            let mut reply = AttachResponse::ok();
            reply.inbox_action = Some(InboxActionReply {
                outcome: InboxActionOutcome::Applied,
                revision: Some(2),
            });
            reply
        }
        _ => AttachResponse::ok(),
    }
}

impl RestartingDeck {
    /// Serve as the process `first` until told to restart.
    pub(crate) fn start(tag: &str, first: &'static str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        // No tag in the path: macOS's temp folder is about 50 bytes long and a
        // socket's path must stay under its 104, which a long tag overran.
        let dir = std::env::temp_dir().join(format!("dad-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the scratch dir");
        let socket = dir.join("s");
        let listener = tokio::net::UnixListener::bind(&socket)
            .unwrap_or_else(|e| panic!("bind the deck {tag} at {}: {e}", socket.display()));
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("restate 0o600 on the socket inode");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(Script {
            current: first,
            ..Script::default()
        }));
        let server = {
            let recorded = Arc::clone(&recorded);
            let script = Arc::clone(&script);
            tokio::spawn(async move {
                while let Ok((stream, _peer)) = listener.accept().await {
                    let process = script.lock().unwrap().current;
                    let recorded = Arc::clone(&recorded);
                    let script = Arc::clone(&script);
                    tokio::spawn(async move {
                        let (mut reader, mut writer) = stream.into_split();
                        let mut follow_on = true;
                        while std::mem::take(&mut follow_on) {
                            let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await
                            else {
                                return;
                            };
                            let request: serde_json::Value =
                                serde_json::from_slice(&payload).unwrap_or_default();
                            let op = request["op"].as_str().unwrap_or_default().to_string();
                            if op == "generate-config" {
                                script
                                    .lock()
                                    .unwrap()
                                    .generate_requests
                                    .push(request.clone());
                                if script.lock().unwrap().silent_generate {
                                    std::future::pending::<()>().await;
                                }
                            }
                            if op == "stop-agent" {
                                script.lock().unwrap().stop_requests.push(request.clone());
                            }
                            if op == "hello" && script.lock().unwrap().silent_hello {
                                std::future::pending::<()>().await;
                            }
                            let reply = if op == "hello" {
                                *script.lock().unwrap().hellos.entry(process).or_default() += 1;
                                follow_on = request["follow_on"] == true;
                                let mut hello = hello_from(process);
                                // Issue #2620: this deck answers the inbox
                                // verbs it scripts, not the typed ones, so it
                                // does not advertise them: a press then falls
                                // back to the inbox verb these tests bind.
                                hello.capabilities.get_or_insert_default().retain(|cap| {
                                    cap != dot_agent_deck::daemon_protocol::CAP_TYPED_PRESSES
                                });
                                if let Some(advertise) = script.lock().unwrap().generate_capability
                                {
                                    let capabilities = hello.capabilities.get_or_insert_default();
                                    capabilities.retain(|cap| {
                                        cap != dot_agent_deck::daemon_protocol::CAP_GENERATE_CONFIG
                                    });
                                    if advertise {
                                        capabilities.push(
                                            dot_agent_deck::daemon_protocol::CAP_GENERATE_CONFIG
                                                .into(),
                                        );
                                    }
                                }
                                if let Some(advertise) = script.lock().unwrap().keep_capability {
                                    let capabilities = hello.capabilities.get_or_insert_default();
                                    capabilities.retain(|cap| {
                                        cap != dot_agent_deck::daemon_protocol::CAP_KEEP_WORKTREE
                                    });
                                    if advertise {
                                        capabilities.push(
                                            dot_agent_deck::daemon_protocol::CAP_KEEP_WORKTREE
                                                .into(),
                                        );
                                    }
                                }
                                if let Some(ids) = script.lock().unwrap().agent_ids {
                                    hello.agent_ids = Some(ids.to_string());
                                    let capabilities = hello.capabilities.get_or_insert_default();
                                    let outlive = dot_agent_deck::daemon_protocol::CAP_AGENT_IDS_OUTLIVE_PROCESS;
                                    if !capabilities.iter().any(|cap| cap == outlive) {
                                        capabilities.push(outlive.into());
                                    }
                                }
                                hello
                            } else {
                                // A snapshot's host sample is observation, not
                                // an action on an agent, and rides beside the
                                // listing concurrently: left out of the record.
                                if op != "host-metrics" {
                                    recorded.lock().unwrap().push((process, op.clone()));
                                }
                                let reply = if op == "generate-config" {
                                    script
                                        .lock()
                                        .unwrap()
                                        .generate_reply
                                        .clone()
                                        .unwrap_or_else(|| {
                                            AttachResponse::with_id("m-config".into())
                                        })
                                } else if let Some(records) = script
                                    .lock()
                                    .unwrap()
                                    .agent_records
                                    .clone()
                                    .filter(|_| op == "list-agents")
                                {
                                    AttachResponse::agent_records(records)
                                } else {
                                    serve(&op)
                                };
                                // The restart lands before the reply is
                                // written: no connection the client opens
                                // after reading it reaches `process`, and a
                                // `restart_after` set after the client read
                                // it never fires on this request.
                                let mut script = script.lock().unwrap();
                                if script.current == process
                                    && let Some((after, next)) = script.restart_after
                                    && after == op
                                {
                                    script.current = next;
                                    script.restart_after = None;
                                }
                                reply
                            };
                            let encoded = serde_json::to_vec(&reply).expect("serialize the reply");
                            let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                            if op != "hello" {
                                if op == "attach-stream" && script.lock().unwrap().terminal_probe {
                                    let _ = write_frame(
                                        &mut writer,
                                        dot_agent_deck::daemon_protocol::KIND_STREAM_OUT,
                                        b"SUCCESSOR-PTY-1666",
                                    )
                                    .await;
                                }
                                // Hold an attach or subscription open, as a
                                // daemon would, until the client leaves.
                                while let Ok(Some((kind, bytes))) = read_frame(&mut reader).await {
                                    if kind == dot_agent_deck::daemon_protocol::KIND_STREAM_IN {
                                        recorded.lock().unwrap().push((
                                            process,
                                            format!(
                                                "pty-input:{}",
                                                String::from_utf8_lossy(&bytes)
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                    });
                }
            })
        };
        Self {
            dir,
            socket,
            recorded,
            script,
            server,
        }
    }

    pub(crate) fn endpoint(&self) -> Endpoint {
        Endpoint::Local(LocalEndpoint::at(&self.socket))
    }

    pub(crate) fn config_generation(&self, advertised: bool, reply: Option<AttachResponse>) {
        let mut script = self.script.lock().unwrap();
        script.generate_capability = Some(advertised);
        script.generate_reply = reply;
        script.generate_requests.clear();
    }

    pub(crate) fn config_requests(&self) -> Vec<serde_json::Value> {
        self.script.lock().unwrap().generate_requests.clone()
    }

    pub(crate) fn silence_config_generation(&self) {
        self.script.lock().unwrap().silent_generate = true;
    }

    /// The daemon restarts now, as the process `next`.
    pub(crate) fn restart_as(&self, next: &'static str) {
        self.script.lock().unwrap().current = next;
    }

    pub(crate) fn enable_terminal_probe(&self) {
        self.script.lock().unwrap().terminal_probe = true;
    }

    /// PRD #2662 M9a: every process of this deck names `ids` as the id its
    /// agent ids belong to, as a cluster deck does.
    pub(crate) fn name_agent_ids(&self, ids: &'static str) {
        self.script.lock().unwrap().agent_ids = Some(ids);
    }

    /// PRD #2662 M9b: every `list-agents` from here on lists `records`.
    pub(crate) fn list(&self, records: Vec<dot_agent_deck::agent_pty::AgentRecord>) {
        self.script.lock().unwrap().agent_records = Some(records);
    }

    /// The daemon restarts as `next` right after the current process serves
    /// `op`.
    pub(crate) fn restart_after(&self, op: &'static str, next: &'static str) {
        self.script.lock().unwrap().restart_after = Some((op, next));
    }

    /// The ops `process` received, in order.
    pub(crate) fn received_by(&self, process: &str) -> Vec<String> {
        self.recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|(by, _)| *by == process)
            .map(|(_, op)| op.clone())
            .collect()
    }

    /// How many `Hello`s `process` answered.
    pub(crate) fn hellos(&self, process: &str) -> usize {
        self.script
            .lock()
            .unwrap()
            .hellos
            .get(process)
            .copied()
            .unwrap_or(0)
    }
}

impl Drop for RestartingDeck {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The deck's row for agent `1`, as the snapshot the webview renders lists it
/// — the incarnation it carries is what the webview sends back.
async fn listed_row(deck: &RestartingDeck, state: &DesktopState) -> DesktopAgent {
    crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents
        .into_iter()
        .find(|agent| agent.id == "1")
        .expect("the deck lists agent 1")
}

/// Point the selected deck at `deck`, as the production path resolves it.
fn select(deck: &RestartingDeck) -> crate::local_deck::test_override::LocalDeckOverride {
    let guard = crate::local_deck::test_override::point_local_deck_at(&deck.socket);
    crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
    guard
}

/// Scenario: the New Agent dialog launches a configured orchestration and its daemon restarts after preparing it. The dialog must report the gone sentence without starting or stopping anything on the successor.
#[tokio::test]
async fn handshake_013_configured_launch_never_starts_on_the_preparations_successor() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("g5-configured", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    deck.restart_after("prepare-orchestration", "b");
    let result = crate::start_orchestration_action(
        &state,
        &wire,
        crate::StartOrchestrationRequest {
            path: "/project".into(),
            orchestration: "review".into(),
            display_title: None,
            config_revision: None,
            rows: Some(24),
            cols: Some(80),
        },
    )
    .await;
    assert_eq!(
        deck.received_by("b"),
        Vec::<String>::new(),
        "configured launch must not start or roll back successor agents"
    );
    let failure = match result {
        Err(failure) => failure,
        Ok(_) => panic!("a restarted launch must fail"),
    };
    assert!(
        failure.message().contains(AGENT_GONE_AFTER_RESTART),
        "{}",
        failure.message()
    );
    assert!(
        deck.received_by("a")
            .contains(&"prepare-orchestration".to_string()),
        "precondition: real launch caller prepared on a"
    );
}

/// Scenario: the user opens the Stop confirmation on a card for agent `1`,
/// the deck restarts as the same build and starts an unrelated agent `1`, and
/// the user confirms. Nothing is stopped and the action fails as "that agent
/// is gone (the deck restarted)". Confirming a Stop on the restarted deck's own
/// card stops its agent (control).
#[tokio::test]
async fn handshake_013_a_stop_confirmed_after_a_restart_stops_nothing() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("g4-stop", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());

    let card = listed_row(&deck, &state).await;
    assert_eq!(
        card.incarnation.as_deref(),
        Some("a"),
        "the row carries the process that listed it"
    );
    deck.restart_as("b");
    let stopped = crate::stop_agent_action(&state, &wire, &card.id, &card.incarnation, false).await;
    assert_eq!(
        stopped.err().as_deref(),
        Some(AGENT_GONE_AFTER_RESTART),
        "the user sees why nothing was stopped"
    );
    assert!(deck.hellos("b") > 0, "precondition: the stop asked b");
    assert_eq!(
        deck.received_by("b"),
        Vec::<String>::new(),
        "the restarted daemon was sent a stop for the agent before it"
    );

    let card = listed_row(&deck, &state).await;
    crate::stop_agent_action(&state, &wire, &card.id, &card.incarnation, false)
        .await
        .expect("control: the restarted deck's own card stops its agent");
    assert_eq!(
        deck.received_by("b"),
        vec!["list-agents".to_string(), "stop-agent".to_string()]
    );
}

/// Scenario: an orchestration close is confirmed for two roles listed before
/// the deck restarted as the same build. Neither is stopped on the restarted
/// deck, and the close reports both as unconfirmed with the restart's
/// sentence; the restarted deck's own roles are stopped (control).
#[tokio::test]
async fn handshake_013_an_orchestration_close_after_a_restart_stops_nothing() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("g4-close", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let role = |card: &DesktopAgent| crate::dto::StopOrchestrationRole {
        agent_id: card.id.clone(),
        name: if card.id == "1" { "planner" } else { "builder" }.into(),
        incarnation: card.incarnation.clone(),
    };

    let cards = crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents;
    assert_eq!(cards.len(), 2, "precondition: two roles were listed");
    let roles: Vec<_> = cards.iter().map(role).collect();
    deck.restart_as("b");
    let (_, closed) = crate::stop_orchestration_action(&state, &wire, &roles, false).await;
    let failure = closed.expect_err("a stale role's stop is not confirmed");
    assert_eq!(
        failure.unconfirmed_stops,
        vec!["planner".to_string(), "builder".to_string()]
    );
    assert!(
        failure.message.contains(AGENT_GONE_AFTER_RESTART),
        "{}",
        failure.message
    );
    assert_eq!(deck.received_by("b"), Vec::<String>::new());

    let cards = crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents;
    let roles: Vec<_> = cards.iter().map(role).collect();
    let (_, closed) = crate::stop_orchestration_action(&state, &wire, &roles, false).await;
    closed.expect("control: the restarted deck's own role is stopped");
    assert_eq!(
        deck.received_by("b"),
        vec![
            "list-agents".to_string(),
            "stop-agent".to_string(),
            "stop-agent".to_string()
        ]
    );
}

/// Scenario (issue #1958): the user picks "Close agent, keep worktree" and then
/// "Close all 2 roles, keep worktree" on a deck that does not advertise the
/// keep. Both are refused with the client's sentence and the deck is sent no
/// stop at all — never a plain stop, which would remove the worktree the user
/// asked to keep. The same closes without the keep go out (control).
#[tokio::test]
async fn a_keep_close_on_a_deck_that_cannot_keep_stops_nothing() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("keep-refused", "a");
    deck.script.lock().unwrap().keep_capability = Some(false);
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let cards = crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents;
    assert_eq!(cards.len(), 2, "precondition: two roles were listed");
    let roles: Vec<_> = cards
        .iter()
        .map(|card| crate::dto::StopOrchestrationRole {
            agent_id: card.id.clone(),
            name: format!("role-{}", card.id),
            incarnation: card.incarnation.clone(),
        })
        .collect();

    let stopped =
        crate::stop_agent_action(&state, &wire, &cards[0].id, &cards[0].incarnation, true).await;
    assert_eq!(
        stopped.err().as_deref(),
        Some(dot_agent_deck::daemon_client::KEEP_WORKTREE_UNSUPPORTED)
    );
    let (_, closed) = crate::stop_orchestration_action(&state, &wire, &roles, true).await;
    let failure = closed.expect_err("an orchestration keep close is refused");
    assert_eq!(
        failure.message,
        dot_agent_deck::daemon_client::KEEP_WORKTREE_UNSUPPORTED
    );
    assert!(
        failure.unconfirmed_stops.is_empty(),
        "nothing was asked to stop"
    );
    assert!(
        !deck.received_by("a").contains(&"stop-agent".to_string()),
        "a keep close the deck cannot honour sends no stop: {:?}",
        deck.received_by("a")
    );

    crate::stop_agent_action(&state, &wire, &cards[0].id, &cards[0].incarnation, false)
        .await
        .expect("control: the same close without the keep stops the agent");
    let requests = deck.script.lock().unwrap().stop_requests.clone();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].get("keep_worktree").is_none(), "{requests:?}");
}

/// Scenario (issue #1958): on a deck that advertises the keep, "Close agent,
/// keep worktree" sends its stop with the keep, and "Close all 2 roles, keep
/// worktree" sends the keep on EVERY role's stop — the deck keeps the tree at
/// whichever of them it handles first.
#[tokio::test]
async fn a_keep_close_sends_the_keep_on_every_stop() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("keep-sent", "a");
    deck.script.lock().unwrap().keep_capability = Some(true);
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let cards = crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents;
    assert_eq!(cards.len(), 2, "precondition: two roles were listed");

    crate::stop_agent_action(&state, &wire, &cards[0].id, &cards[0].incarnation, true)
        .await
        .expect("the keep stop is served");
    let roles: Vec<_> = cards
        .iter()
        .map(|card| crate::dto::StopOrchestrationRole {
            agent_id: card.id.clone(),
            name: format!("role-{}", card.id),
            incarnation: card.incarnation.clone(),
        })
        .collect();
    let (_, closed) = crate::stop_orchestration_action(&state, &wire, &roles, true).await;
    closed.expect("the keep close is served");

    let requests = deck.script.lock().unwrap().stop_requests.clone();
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        assert_eq!(request["keep_worktree"], true, "{requests:?}");
    }
    let mut ids: Vec<_> = requests[1..]
        .iter()
        .map(|request| request["id"].as_str().unwrap_or_default().to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, ["1", "2"], "every role is stopped with the keep");
}

/// Scenario (issue #1958, PR #2268 review): the user picks "Close all 2 roles,
/// keep worktree" on a deck the app already trusts, but whose capabilities
/// have to be asked again and which never answers that `Hello`. The close is
/// refused once the role-stop bound runs out, saying the daemon did not answer
/// whether it can keep the worktree, and no role is sent a stop.
#[tokio::test]
async fn a_keep_close_on_a_deck_that_never_answers_hello_is_refused_in_bound() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("keep-silent", "a");
    deck.script.lock().unwrap().keep_capability = Some(true);
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let cards = crate::daemon_bridge::snapshot_of(&deck.endpoint(), &state.daemon)
        .await
        .agents;
    assert_eq!(cards.len(), 2, "precondition: two roles were listed");
    let roles: Vec<_> = cards
        .iter()
        .map(|card| crate::dto::StopOrchestrationRole {
            agent_id: card.id.clone(),
            name: format!("role-{}", card.id),
            incarnation: card.incarnation.clone(),
        })
        .collect();
    // A failed request elsewhere cleared the capability cache, so the close's
    // check is a fresh `Hello` — and the deck stops answering them.
    state
        .daemon
        .trusted(&deck.endpoint())
        .await
        .expect("precondition: the deck is trusted")
        .client
        .invalidate_capabilities();
    deck.script.lock().unwrap().silent_hello = true;

    // Paused, so the bound elapses as soon as nothing but the silent `Hello`
    // is left to wait on.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let (_, closed) = crate::stop_orchestration_action(&state, &wire, &roles, true).await;
    let waited = started.elapsed();
    tokio::time::resume();

    let failure = closed.expect_err("a keep close the deck never confirms is refused");
    assert_eq!(failure.message, crate::keep_capability_unanswered_message());
    assert!(
        failure.unconfirmed_stops.is_empty(),
        "nothing was asked to stop: {:?}",
        failure.unconfirmed_stops
    );
    assert!(
        waited >= crate::ORCHESTRATION_ROLE_STOP_TIMEOUT
            && waited < crate::ORCHESTRATION_ROLE_STOP_TIMEOUT * 2,
        "the refusal comes from the role-stop bound: {waited:?}"
    );
    assert!(
        deck.script.lock().unwrap().stop_requests.is_empty(),
        "a keep close whose capability check went unanswered sends no stop"
    );
}

/// Scenario: an orchestration launch binds its run and starts a role, the deck
/// restarts as the same build and numbers an unrelated agent the same, and
/// the launch then rolls back. The restarted daemon is sent no stop, and the
/// rollback reports the role as unconfirmed with the restart's sentence; a
/// launch bound after the restart rolls its own role back there (control).
#[tokio::test]
async fn handshake_013_a_rollback_after_a_restart_stops_nothing() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("g4-rollback", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let daemon = state
        .daemon
        .trusted(&deck.endpoint())
        .await
        .expect("the deck is trusted");
    let options = || dot_agent_deck::daemon_client::StartAgentOptions {
        command: Some("cat".into()),
        ..Default::default()
    };

    let launch = crate::bind_launch(&daemon.client)
        .await
        .expect("bind the run");
    let started = launch.start_agent(options()).await.expect("a role on a");
    deck.restart_as("b");
    let rollback = crate::rollback_orchestration_agents(
        &launch,
        &[crate::StartedRole {
            agent_id: started,
            role: "planner".into(),
        }],
    )
    .await;
    assert_eq!(
        rollback.unconfirmed.len(),
        1,
        "the stale role is unconfirmed"
    );
    assert!(
        rollback.unconfirmed[0]
            .reason
            .contains(AGENT_GONE_AFTER_RESTART),
        "{}",
        rollback.unconfirmed[0].reason
    );
    assert!(deck.hellos("b") > 0, "precondition: the rollback asked b");
    assert_eq!(deck.received_by("b"), Vec::<String>::new());

    let launch = crate::bind_launch(&daemon.client)
        .await
        .expect("bind again");
    let started = launch.start_agent(options()).await.expect("a role on b");
    let rollback = crate::rollback_orchestration_agents(
        &launch,
        &[crate::StartedRole {
            agent_id: started,
            role: "planner".into(),
        }],
    )
    .await;
    assert!(rollback.unconfirmed.is_empty(), "control");
    assert_eq!(
        deck.received_by("b"),
        vec!["start-agent".to_string(), "stop-agent".to_string()]
    );
}

/// Scenario: the New agent dialog starts a plain agent on deck process `a`, and the deck restarts as the same build right after answering the start. The start's result names `a` — the process that minted the id the dialog then waits for and opens — not the restarted deck answering now; with no restart it names `a` too (control). An orchestration launch's result names the process its run's handle is bound to.
#[tokio::test]
async fn handshake_013_a_start_result_names_the_process_that_answered_it() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    for restarted in [false, true] {
        let deck = RestartingDeck::start("g7-start", "a");
        let _local = select(&deck);
        let state = DesktopState::default();
        let wire = crate::dto::deck_wire_id(&deck.endpoint());
        if restarted {
            deck.restart_after("start-agent", "b");
        }
        let started = crate::start_agent_action(
            &state,
            &wire,
            crate::StartAgentRequest {
                repository: None,
                command: Some("cat".into()),
                cwd: Some("/project".into()),
                display_name: None,
                rows: Some(24),
                cols: Some(80),
                authoring_kind: None,
                whats_new_seed: None,
            },
        )
        .await
        .expect("the start is accepted");
        assert_eq!(started.agent_id, "1");
        assert_eq!(
            started.incarnation.as_deref(),
            Some("a"),
            "restarted={restarted}: the start's result does not name the process that answered it"
        );
    }

    // An orchestration launch's result takes the process its run's handle is
    // bound to, which minted every role id it learned.
    use crate::OrchestrationDaemon;
    let deck = RestartingDeck::start("g7-launch", "a");
    let client = dot_agent_deck::daemon_client::DaemonClient::new(deck.socket.clone());
    let bound = client.bound_to(Some("a".to_string()).into());
    assert_eq!(bound.launch_incarnation().as_deref(), Some("a"));
    assert!(client.launch_incarnation().is_unnamed());
}

/// Scenario: process A lists agent 1 in pane-1, then process B takes the same endpoint and reuses both ids. Reading and asking with A's captured incarnation are refused and B receives nothing; the same operations using B's own snapshot succeed.
#[tokio::test]
async fn brief_binding_001_native_reads_and_requests_never_reach_a_same_id_successor() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("brief-bound", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let old = listed_row(&deck, &state).await;
    assert_eq!(old.id, "1");
    assert_eq!(old.pane_id.as_deref(), Some("pane-1"));
    assert_eq!(old.incarnation.as_deref(), Some("a"));
    deck.restart_as("b");
    let read = crate::get_brief_action(&state, &wire, "pane-1", "1", &old.incarnation).await;
    assert!(read.unwrap_err().contains(AGENT_GONE_AFTER_RESTART));
    for force in [false, true] {
        let asked =
            crate::request_brief_action(&state, &wire, "pane-1", "1", force, &old.incarnation)
                .await;
        assert!(asked.unwrap_err().contains(AGENT_GONE_AFTER_RESTART));
    }
    assert!(
        deck.hellos("b") > 0,
        "B really answered the carrying handshake"
    );
    assert_eq!(
        deck.received_by("b"),
        Vec::<String>::new(),
        "no get-brief or request-brief reached B"
    );
    let current = listed_row(&deck, &state).await;
    assert_eq!(current.id, old.id);
    assert_eq!(current.pane_id, old.pane_id);
    assert_eq!(current.incarnation.as_deref(), Some("b"));
    let before = deck.received_by("b").len();
    let read = crate::get_brief_action(&state, &wire, "pane-1", "1", &current.incarnation)
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(read).unwrap()["incarnation"], "b");
    let asked =
        crate::request_brief_action(&state, &wire, "pane-1", "1", true, &current.incarnation)
            .await
            .unwrap();
    assert!(asked.asked);
    assert_eq!(
        &deck.received_by("b")[before..],
        ["get-brief", "request-brief"]
    );
}

/// Scenario: a card has no recorded daemon process. Both native Brief actions refuse it with the existing unidentified-agent sentence, and no agent-directed verb is sent to the endpoint.
#[tokio::test]
async fn brief_binding_001_native_actions_refuse_an_unknown_incarnation() {
    let _selection = crate::dto::SELECTION_LOCK.lock().await;
    let deck = RestartingDeck::start("brief-unknown", "a");
    let _local = select(&deck);
    let state = DesktopState::default();
    let wire = crate::dto::deck_wire_id(&deck.endpoint());
    let unknown = dot_agent_deck::daemon_client::Incarnation::default();
    assert!(
        crate::get_brief_action(&state, &wire, "pane-1", "1", &unknown)
            .await
            .unwrap_err()
            .contains(dot_agent_deck::daemon_client::AGENT_IDENTITY_UNKNOWN)
    );
    assert!(
        crate::request_brief_action(&state, &wire, "pane-1", "1", false, &unknown)
            .await
            .unwrap_err()
            .contains(dot_agent_deck::daemon_client::AGENT_IDENTITY_UNKNOWN)
    );
    assert_eq!(deck.received_by("a"), Vec::<String>::new());
}
