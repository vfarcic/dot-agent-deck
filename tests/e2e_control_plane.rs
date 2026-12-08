#![cfg(all(feature = "e2e", unix))]

//! Agent control-plane contract through real pane ancestry and both endpoints.
//! Every agent is a Python stand-in; no model, credential or API is used.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/work_journal.rs"]
mod journal;

use dot_agent_deck::daemon_protocol::{
    AttachRequest, KIND_REQ, KIND_RESP, KIND_SHUTDOWN, KIND_STREAM_IN, PROTOCOL_VERSION,
};
use serde_json::{Value, json};
use spec::spec;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

// Expected public words from the design, independent of production constants.
const REFUSED: &str = "Refused: this request came from an agent in a deck pane, and only the TUI, the desktop app or a terminal outside the deck can make it. Ask the person to do it there.";
const CLAIMLESS: &str = "refused: this close came from an agent's deck pane without that pane's identity, so it closes nothing. Run it with the pane's own environment, or ask the person to close it from the TUI, the desktop app or a terminal outside the deck.";

struct Plane {
    daemon: common::DaemonProc,
    root: tempfile::TempDir,
    command: String,
    gone: Vec<common::DaemonProc>,
    repo: PathBuf,
}

impl Plane {
    fn new() -> Self {
        let root = common::harness_tempdir().unwrap();
        let script = root.path().join("probe.py");
        std::fs::write(&script, include_str!("fixtures/control-plane.py")).unwrap();
        let command = format!(
            "exec python3 -u {} {} {}",
            quote(&script),
            quote(root.path()),
            quote(common::contained_deck_binary())
        );
        let config = root.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                "default_command = {}\n[[catalog.fields]]\nname = 'control-count'\ndescription = 'Synthetic count'\ntype = 'number'\n",
                toml::Value::String(command.clone())
            ),
        )
        .unwrap();
        let daemon = inbox::daemon(&[
            ("DOT_AGENT_DECK_CONFIG", config.to_str().unwrap()),
            ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
            (
                "DOT_AGENT_DECK_STATE_DIR",
                root.path().join("state").to_str().unwrap(),
            ),
        ]);
        // Keep versioned fixtures separate from HOME: hook refresh can
        // create/remove agent config files there while git stages the repo.
        let repo = root.path().join("repo");
        journal::init_repo(&repo);
        Self {
            daemon,
            root,
            command,
            gone: Vec::new(),
            repo,
        }
    }

    fn restart(&mut self) {
        // SAFETY: this fixture owns and holds the exact daemon child.
        assert_eq!(
            unsafe { libc::kill(self.daemon.pid() as libc::pid_t, libc::SIGTERM) },
            0
        );
        assert!(self.daemon.wait_for_exit(common::child_boot_budget()));
        let next = inbox::daemon(&[
            (
                "DOT_AGENT_DECK_CONFIG",
                self.root.path().join("config.toml").to_str().unwrap(),
            ),
            ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
            (
                "DOT_AGENT_DECK_STATE_DIR",
                self.root.path().join("state").to_str().unwrap(),
            ),
        ]);
        self.gone.push(std::mem::replace(&mut self.daemon, next));
    }

    fn start(&self, name: &str, replayed_socket: bool) -> Value {
        let mut env = vec![json!(["DOT_AGENT_DECK_PANE_ID", name])];
        if replayed_socket {
            env.push(json!([
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                self.daemon.attach_socket
            ]));
        }
        let reply = self.person(json!({"op":"start-agent", "command":self.command,
            "cwd": self.repo, "display_name":name, "agent_type":"claude_code", "env":env,
            "rows":50, "cols":220}));
        assert_eq!(reply["ok"], true, "start fixture: {reply}");
        self.ready(name)
    }

    fn ready(&self, pane: &str) -> Value {
        let path = self.root.path().join(format!("ready-{pane}.json"));
        assert!(
            common::wait_until(common::child_boot_budget(), || path.is_file()),
            "stand-in {pane} did not start"
        );
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn person(&self, request: Value) -> Value {
        inbox::attach(&self.daemon, request)
    }

    fn probe(&self, pane: &str, request: Value) -> Value {
        let reply = self.root.path().join(format!("reply-{pane}.json"));
        let _ = std::fs::remove_file(&reply);
        let path = self.root.path().join(format!("request-{pane}.json"));
        let tmp = path.with_extension("pending");
        std::fs::write(&tmp, serde_json::to_vec(&request).unwrap()).unwrap();
        std::fs::rename(tmp, path).unwrap();
        assert!(
            common::wait_until(common::child_boot_budget(), || reply.is_file()),
            "pane {pane} did not answer probe"
        );
        serde_json::from_slice(&std::fs::read(reply).unwrap()).unwrap()
    }

    fn raw(
        &self,
        pane: &str,
        endpoint: &Path,
        body: Value,
        input: Option<&str>,
        follow_on: bool,
    ) -> Value {
        let mut request = json!({"endpoint":endpoint, "body":body,
            "kind":KIND_REQ, "response_kind":KIND_RESP});
        if let Some(input) = input {
            request["input"] = json!(input);
            request["input_kind"] = json!(KIND_STREAM_IN);
        }
        if follow_on {
            request["hello"] =
                json!({"op":"hello", "client_version":PROTOCOL_VERSION, "follow_on":true});
        }
        self.probe(pane, request)
    }

    fn cli(&self, pane: &str, args: &[&str], agent_endpoint: bool, strip_identity: bool) -> Value {
        let mut request = json!({"args":args, "strip_identity":strip_identity});
        if agent_endpoint {
            request["endpoint"] = json!(agent_socket(&self.daemon.attach_socket));
        }
        self.probe(pane, request)
    }

    fn records(&self) -> Vec<Value> {
        self.person(json!({"op":"list-agents"}))["agent_records"]
            .as_array()
            .expect("agent records")
            .clone()
    }

    fn present(&self, agent: &Value) -> bool {
        self.records().iter().any(|r| r["id"] == agent["agent"])
    }

    fn pending_question(&self, agent: &Value) -> Value {
        let pending = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *pending.borrow_mut() = self
                    .records()
                    .into_iter()
                    .find(|r| r["id"] == agent["agent"])
                    .map(|r| r["live"]["pending_question"].clone())
                    .unwrap_or_default();
                pending.borrow().is_object()
            }),
            "synthetic permission question must be visible to the client"
        );
        pending.into_inner()
    }
}

fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn agent_socket(client: &Path) -> PathBuf {
    let stem = client.file_stem().unwrap().to_string_lossy();
    match client.extension() {
        Some(extension) => {
            client.with_file_name(format!("{stem}-agent.{}", extension.to_string_lossy()))
        }
        None => client.with_file_name(format!("{stem}-agent")),
    }
}

fn ok_cli(reply: &Value) {
    assert_eq!(
        reply["code"], 0,
        "CLI must work via agent endpoint: {reply}"
    );
}

fn refused(reply: &Value) -> bool {
    reply["kind"] == KIND_RESP
        && reply["body"]["ok"] == false
        && reply["body"]["error"] == REFUSED
        && reply["after_refusal_bytes"].as_u64().unwrap_or(0) == 0
}

fn refused_requests(plane: &Plane, target: &Value) -> Vec<Value> {
    let id = &target["agent"];
    let pane = &target["pane"];
    let dir = &plane.repo;
    vec![
        json!({"op":"start-agent", "command":format!("touch {}; exec cat", quote(&plane.root.path().join("forbidden-start"))), "cwd":dir}),
        json!({"op":"stop-agent", "id":id}),
        json!({"op":"list-outcomes"}),
        json!({"op":"attach-stream", "id":id}),
        json!({"op":"snapshot", "id":id}),
        json!({"op":"resize", "id":id,"rows":31,"cols":91}),
        json!({"op":"set-agent-label", "id":id,"display_name":"forbidden-label"}),
        json!({"op":"subscribe-events"}),
        json!({"op":"subscribe-events-with-snapshot"}),
        json!({"op":"subscribe-turn-replies", "id":id}),
        json!({"op":"run-now", "name":"control-plane-fire"}),
        json!({"op":"dispatch-worktree-close-preview", "pane_ids":[pane]}),
        json!({"op":"list-projects"}),
        json!({"op":"resolve-project", "path":dir}),
        json!({"op":"prepare-orchestration", "path":dir,"orchestration":"absent","task":"forbidden"}),
        json!({"op":"prepare-workflow", "path":dir,"orchestration":"absent","task":"forbidden"}),
        json!({"op":"start-prepared-agent", "prep_token":"absent"}),
        json!({"op":"focus-gained", "client_id":"control-plane-probe"}),
        json!({"op":"answer-question", "agent_id":id,"question_id":"control-plane-question","answers":[{"question_index":0,"option_indices":[1]}]}),
        json!({"op":"record-orchestrator-context", "pane_id":pane,"context_path":dir.join("absent-context")}),
        json!({"op":"list-directories", "path":dir}),
        json!({"op":"new-agent-options"}),
        json!({"op":"seed-last-command", "command":"forbidden-command"}),
        json!({"op":"project-trust-state", "path":dir,"orchestration":"absent"}),
        json!({"op":"approve-project-trust", "path":dir,"orchestration":"absent","digest":"absent"}),
        json!({"op":"set-project-role-commands", "path":dir,"orchestration":"absent","expected_revision":"absent","roles":[]}),
        json!({"op":"deny-trust-request", "id":987654,"digest":"absent"}),
        json!({"op":"post-message", "pane_id":pane,"subject":"task","body":"forbidden-body","origin":"seed"}),
        json!({"op":"generate-config", "pane_id":pane}),
        json!({"op":"inbox-retry", "pane_id":pane,"agent_id":id,"message_id":"absent","revision":1,"request_id":"refuse-retry"}),
        json!({"op":"inbox-cancel", "pane_id":pane,"agent_id":id,"message_id":"absent","revision":1,"request_id":"refuse-cancel"}),
        json!({"op":"list-inbox", "bodies":true}),
        json!({"op":"restart-daemon", "expected_version":"deliberately-not-installed"}),
        json!({"op":"host-metrics"}),
        json!({"op":"list-agent-cards"}),
        json!({"op":"invoke-card-action", "pane_id":pane,"agent_id":id,"action_id":"absent","action_token":"absent","instance_id":"absent","request_id":"refuse-action"}),
        json!({"op":"invoke-card-action-batch", "mode":"preview","action_id":"absent","request_id":"refuse-batch","entries":[]}),
        json!({"op":"card-catalog-edit"}),
        json!({"op":"agent-opened", "pane_id":pane,"agent_id":id}),
        json!({"op":"list-fleet-views"}),
        json!({"op":"request-fleet-view", "dispatcher_pane_id":pane}),
        json!({"op":"send-fleet-view-message", "dispatcher_pane_id":pane,"expected_agent_id":id,"text":"forbidden","request_id":"refuse-message"}),
        json!({"op":"typed-press", "request_id":"refuse-press","press":{"kind":"fleet_message","dispatcher_pane_id":pane,"expected_agent_id":id,"text":"forbidden"}}),
        json!({"op":"typed-card-action-batch", "mode":"preview","action_id":"absent","request_id":"refuse-typed-batch","entries":[]}),
        json!({"op":"cancel-typed-press", "delivery_id":"absent"}),
        json!({"op":"typed-press-status", "request_id":"absent"}),
        json!({"op":"fleet-control", "dispatcher_pane_id":pane,"revision":1,"source_component_id":"absent","text":"forbidden","request_id":"refuse-control"}),
        // Additive consent-answer wire; only its agent refusal is part A.
        json!({"op":"answer-agent-permission", "request_id":"absent-permission-request", "key":"stop-deck","allow":true}),
    ]
}

/// Scenario: A stand-in agent sends every client-only request to its own daemon's client socket, both directly and after Hello. Each request must show the shared refusal, while client reads still work and the target pane remains running without typed input, a screen disclosure, a new agent or a schedule fire.
#[spec("control-plane/refuse/001")]
#[test]
fn control_plane_refuse_001_client_only_requests_are_refused_from_real_agent_ancestry() {
    let plane = Plane::new();
    plane.start("sender", false);
    let target = plane.start("target", false);
    let question = plane.probe("target", json!({"question":true}));
    assert_eq!(question["question_started"], true);
    let pending = plane.pending_question(&target);
    let fire = plane.root.path().join("forbidden-fire");
    let scheduled_command = format!("touch {}; exec cat", quote(&fire));
    let scheduled = plane.daemon.run_schedule_cli(&[
        "add",
        "--name",
        "control-plane-fire",
        "--command",
        &scheduled_command,
        "--cron",
        "0 0 0 1 1 * 2099",
        "--working-dir",
        plane.repo.to_str().unwrap(),
        "--prompt",
        "synthetic schedule",
        "--enabled",
        "true",
    ]);
    assert!(
        scheduled.status.success(),
        "schedule setup: {}",
        String::from_utf8_lossy(&scheduled.stderr)
    );
    let mut requests = refused_requests(&plane, &target);
    for request in &mut requests {
        if request["op"] == "answer-question" {
            request["question_id"] = pending["id"].clone();
            request["revision"] = pending["revision"].clone();
        }
    }
    requests.sort_by_key(|r| r["op"] == "stop-agent");
    // Validate the existing wire shapes before probing. The design's additive
    // AnswerAgentPermission is sent raw until its enum variant is implemented.
    for request in &requests {
        if request["op"] != "answer-agent-permission" {
            serde_json::from_value::<AttachRequest>(request.clone())
                .unwrap_or_else(|e| panic!("invalid fixture {}: {e}", request["op"]));
        }
    }
    let mut failures = Vec::new();
    // Collect the whole table, including handlers the pre-gate build serves
    // or rejects for its own reasons; none may bypass the shared refusal.
    for (endpoint_name, endpoint) in [
        ("client", plane.daemon.attach_socket.clone()),
        ("agent", agent_socket(&plane.daemon.attach_socket)),
    ] {
        for follow_on in [false, true] {
            for request in &requests {
                let reply = plane.raw(
                    "sender",
                    &endpoint,
                    request.clone(),
                    (request["op"] == "attach-stream").then_some("FORBIDDEN-STREAM-1886\n"),
                    follow_on,
                );
                if !refused(&reply) {
                    failures.push(format!("{} endpoint={endpoint_name} follow_on={follow_on}: expected CLIENT_ONLY_REFUSED_FROM_AGENT, got kind={} ok={} error={} transport={}", request["op"], reply["kind"], reply["body"]["ok"], reply["body"]["error"], reply["transport_error"]));
                }
            }
        }
    }
    for op in [
        "list-outcomes",
        "list-agent-cards",
        "list-projects",
        "new-agent-options",
    ] {
        let reply = plane.person(json!({"op":op}));
        assert_eq!(reply["ok"], true, "client {op} stays served: {reply}");
    }
    assert!(
        failures.is_empty(),
        "client-only gate failures:\n{}",
        failures.join("\n")
    );
    assert!(
        plane.present(&target),
        "StopAgent must leave target running"
    );
    assert!(
        !plane.root.path().join("forbidden-start").exists(),
        "StartAgent must start nothing"
    );
    assert!(
        !plane.root.path().join("typed-target").exists(),
        "AttachStream must not type into the target"
    );
    assert!(
        !fire.exists(),
        "RunNow must not fire the registered schedule"
    );
    assert_eq!(
        plane.records().len(),
        2,
        "StartAgent must create no extra pane"
    );
    assert_eq!(
        plane.pending_question(&target)["id"],
        pending["id"],
        "AnswerQuestion must leave the permission unanswered"
    );
    assert_eq!(
        std::fs::metadata(plane.root.path().join("answer-target"))
            .unwrap()
            .len(),
        0,
        "AnswerQuestion must not release the held hook"
    );
    // Positive controls prove these are live operations rather than inert
    // names: the person can answer and fire the very same fixtures.
    let answer = requests
        .iter()
        .find(|r| r["op"] == "answer-question")
        .unwrap();
    assert_eq!(plane.person(answer.clone())["ok"], true);
    assert_eq!(
        plane.person(json!({"op":"run-now","name":"control-plane-fire"}))["ok"],
        true
    );
    assert!(
        common::wait_until(common::child_boot_budget(), || fire.is_file()),
        "client RunNow must fire the registered schedule"
    );
}

/// Scenario: Start an agent with a replayed client socket in its environment, and open a person's ordinary shell pane. The agent must receive the agent socket, an unplaced outside caller must get refused there, and a client command typed in the shell must still use the client socket and succeed.
#[spec("control-plane/endpoint/001")]
#[test]
fn control_plane_endpoint_001_agent_socket_overwrites_replayed_env_and_shell_stays_client() {
    let plane = Plane::new();
    let agent = plane.start("endpoint-agent", true);
    let fresh = plane.start("fresh-endpoint-agent", false);
    let shell = plane.person(json!({"op":"start-agent", "command":"exec /bin/sh -i", "cwd":plane.repo,"rows":50,"cols":1000,
        "env":[["DOT_AGENT_DECK_PANE_ID","person-shell"]]}));
    assert_eq!(shell["ok"], true, "{shell}");
    let output = plane.root.path().join("shell-output");
    let env = plane.root.path().join("shell-endpoint");
    let typed = format!(
        "printf '%s' \"$DOT_AGENT_DECK_ATTACH_SOCKET\" > {}; {} card list > {} 2>&1",
        quote(&env),
        quote(common::contained_deck_binary()),
        quote(&output)
    );
    assert!(
        plane
            .daemon
            .send_pane_input(shell["id"].as_str().unwrap(), &typed)
    );
    assert!(
        plane
            .daemon
            .send_pane_input(shell["id"].as_str().unwrap(), "\r")
    );
    assert!(
        common::wait_until(common::child_boot_budget(), || std::fs::read_to_string(
            &output
        )
        .is_ok_and(|s| serde_json::from_str::<Value>(&s).is_ok())),
        "shell client command must succeed"
    );
    assert_eq!(
        std::fs::read_to_string(env).unwrap(),
        plane.daemon.attach_socket.to_str().unwrap()
    );
    let expected = agent_socket(&plane.daemon.attach_socket);
    assert_eq!(
        agent["attach"],
        json!(expected),
        "agent spawn must overwrite a replayed client endpoint with the agent endpoint"
    );
    assert_eq!(
        fresh["attach"],
        json!(expected),
        "a fresh agent also receives the agent endpoint"
    );
    let reply = common::attach_request_on(&expected, &AttachRequest::ListOutcomes)
        .expect("agent endpoint must listen");
    assert!(!reply.ok);
    assert_eq!(
        reply.error.as_deref(),
        Some(REFUSED),
        "agent endpoint restricts even callers outside its panes"
    );
}

/// Scenario: An agent sends StopDaemon with force while the person has never answered the one-time question. It must return a failed response and a fresh client Hello must still succeed, with the original pane running.
#[spec("control-plane/refuse/002")]
#[test]
fn control_plane_refuse_002_unanswered_agent_stop_never_stops_the_deck() {
    assert_unanswered_stop(false);
}

/// Scenario: An agent sends the binary shutdown frame before the person has answered the stop permission. It must receive a failed response rather than a shutdown acknowledgement, and its pane and daemon must keep running.
#[spec("control-plane/refuse/002")]
#[test]
fn control_plane_refuse_002_unanswered_binary_shutdown_never_stops_the_deck() {
    assert_unanswered_stop(true);
}

fn assert_unanswered_stop(binary_frame: bool) {
    for endpoint_name in ["client", "agent"] {
        let plane = Plane::new();
        let agent = plane.start("stopper", false);
        let endpoint = if endpoint_name == "agent" {
            agent_socket(&plane.daemon.attach_socket)
        } else {
            plane.daemon.attach_socket.clone()
        };
        let reply = if binary_frame {
            plane.probe(
                "stopper",
                json!({"endpoint":endpoint,"kind":KIND_SHUTDOWN,"response_kind":KIND_RESP}),
            )
        } else {
            plane.raw(
                "stopper",
                &endpoint,
                json!({"op":"stop-daemon","force":true}),
                None,
                false,
            )
        };
        assert_eq!(
            reply["kind"], KIND_RESP,
            "unanswered agent stop must reply with refusal: {reply}"
        );
        assert_eq!(
            reply["body"]["ok"], false,
            "unanswered agent stop must not succeed: {reply}"
        );
        let hello = plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}));
        assert_eq!(
            hello["ok"], true,
            "daemon remains available after refused stop"
        );
        assert!(plane.present(&agent));
    }
}

/// Scenario: A pane runs roles using only the agent attach endpoint, then asks for the agent directory on the client endpoint with its real ancestry. Its rows still name both agents but carry no live prompts or tools; the person's directory still includes the live session.
#[spec("orchestration/roles/001")]
#[test]
fn orchestration_roles_001_agent_directory_has_no_live_session_join() {
    let plane = Plane::new();
    plane.start("roles-agent", false);
    plane.start("private-agent", false);
    let client = RefCell::new(Vec::new());
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *client.borrow_mut() = plane.records();
            client
                .borrow()
                .iter()
                .any(|r| r["live"]["last_user_prompt"] == "CONTROL-PLANE-PRIVATE-PROMPT-1886")
        }),
        "control client must receive the live prompt"
    );
    for endpoint in [
        plane.daemon.attach_socket.clone(),
        agent_socket(&plane.daemon.attach_socket),
    ] {
        let reply = plane.raw(
            "roles-agent",
            &endpoint,
            json!({"op":"list-agents"}),
            None,
            false,
        );
        assert_eq!(
            reply["body"]["ok"], true,
            "agent directory remains available: {reply}"
        );
        let rows = reply["body"]["agent_records"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(|r| r["live"].is_null()),
            "ListAgents from an agent pane must omit the live-session join: {reply}"
        );
    }
    let cli = plane.cli("roles-agent", &["roles", "--json"], true, false);
    ok_cli(&cli);
    let rows: Vec<Value> = serde_json::from_str(cli["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(rows.len(), 2);
}

/// Scenario: A pane sends a message to another standalone pane through the agent endpoint. The recipient's inbox must show that message after the real CLI reports success.
#[spec("orchestration/address/006")]
#[test]
fn orchestration_address_006_agent_endpoint_inbox_send_keeps_working() {
    let plane = Plane::new();
    plane.start("verb-sender", false);
    plane.start("verb-recipient", false);
    for via_agent in [false, true] {
        let reply = plane.cli(
            "verb-sender",
            &[
                "inbox",
                "send",
                "--pane",
                "verb-recipient",
                "--text",
                "CONTROL-PLANE-MESSAGE-1886",
            ],
            via_agent,
            false,
        );
        ok_cli(&reply);
        let messages =
            plane.person(json!({"op":"list-inbox","pane_id":"verb-recipient","bodies":true}));
        assert!(
            messages.to_string().contains("CONTROL-PLANE-MESSAGE-1886"),
            "{messages}"
        );
    }
}

/// Scenario: A pane publishes a numeric catalog field through the agent endpoint. The card must contain a numeric value, which requires the real CLI's catalog lookup to succeed before it publishes through the hook socket.
#[spec("agent-report/cli/001")]
#[test]
fn agent_report_cli_001_agent_endpoint_catalog_lookup_keeps_working() {
    let plane = Plane::new();
    plane.start("verb-sender", false);
    for via_agent in [false, true] {
        let reply = plane.cli(
            "verb-sender",
            &[
                "card",
                "publish",
                "--status",
                "working",
                "--summary",
                "endpoint-catalog",
                "--field",
                "control-count=1886",
                "--json",
            ],
            via_agent,
            false,
        );
        ok_cli(&reply);
        let cards = plane.person(json!({"op":"list-agent-cards"}));
        let entries = cards["agent_cards"]["entries"]
            .as_array()
            .expect("card entries");
        assert!(
            entries
                .iter()
                .any(|e| e["fields"].as_array().is_some_and(|fields| fields
                    .iter()
                    .any(|f| f["name"] == "control-count" && f["value"].as_f64() == Some(1886.0)))),
            "catalog lookup must publish a number, not fallback text: {cards}"
        );
    }
}

/// Scenario: After a daemon restart leaves one interrupted agent, a new pane uses the agent endpoint for Hello, card catalog, interrupted list and show, schedule reload and an addressed message. Every allowed request succeeds, and the recipient receives the message under the real sender's identity.
#[spec("control-plane/endpoint/002")]
#[test]
fn control_plane_endpoint_002_allowed_requests_work_through_agent_endpoint() {
    let mut plane = Plane::new();
    plane.start("interrupted-original", false);
    plane.restart();
    plane.start("allowed-sender", false);
    plane.start("allowed-recipient", false);
    let items = plane.person(json!({"op":"list-interrupted-work","git":false}));
    let id = items["interrupted_work"]["items"][0]["id"]
        .as_str()
        .expect("one interrupted item");
    for endpoint in [
        plane.daemon.attach_socket.clone(),
        agent_socket(&plane.daemon.attach_socket),
    ] {
        for request in [
            json!({"op":"hello","client_version":PROTOCOL_VERSION}),
            json!({"op":"agent-card-catalog"}),
            json!({"op":"list-interrupted-work","git":false}),
            json!({"op":"show-interrupted","id":id}),
            json!({"op":"reload-schedules"}),
        ] {
            let reply = plane.raw("allowed-sender", &endpoint, request.clone(), None, false);
            assert_eq!(
                reply["body"]["ok"], true,
                "Allowed {} must succeed through agent endpoint: {reply}",
                request["op"]
            );
        }
        let message = plane.probe("allowed-sender", json!({"endpoint":endpoint,"kind":KIND_REQ,"response_kind":KIND_RESP,"own_claim":true,
        "body":{"op":"addressed-message","address":{"pane":"allowed-recipient"},"body":"ALLOWED-MESSAGE-1886"}}));
        assert_eq!(
            message["body"]["ok"], true,
            "Allowed AddressedMessage: {message}"
        );
        let inbox =
            plane.person(json!({"op":"list-inbox","pane_id":"allowed-recipient","bodies":true}));
        assert!(
            inbox.to_string().contains("ALLOWED-MESSAGE-1886"),
            "{inbox}"
        );
    }
}

/// Scenario: Two stand-in dispatchers each start a unit in a fixture directory. Through the agent endpoint one dispatcher cannot close the other's unit, then closes its own completed unit; the other unit remains live.
#[spec("dispatch/close-verb/001")]
#[test]
fn dispatch_close_verb_001_agent_endpoint_keeps_close_scoped_to_own_units() {
    for via_agent in [false, true] {
        assert_scoped_close(via_agent);
    }
}

fn assert_scoped_close(via_agent: bool) {
    let plane = Plane::new();
    plane.start("dispatcher-a", false);
    plane.start("dispatcher-b", false);
    let mut units = Vec::new();
    for (dispatcher, name) in [("dispatcher-a", "own-unit"), ("dispatcher-b", "other-unit")] {
        let dir = plane.root.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        let reply = plane.cli(
            dispatcher,
            &[
                "dispatch",
                name,
                "--single",
                "--dir",
                dir.to_str().unwrap(),
                "--command",
                &plane.command,
                "--agent",
                "claude",
                "--task",
                "Wait for the synthetic completion.",
            ],
            via_agent,
            false,
        );
        ok_cli(&reply);
        let records = RefCell::new(Vec::new());
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *records.borrow_mut() = plane.records();
                records.borrow().iter().any(|r| r["cwd"] == json!(dir))
            }),
            "dispatched unit {name} must appear"
        );
        let record = records
            .into_inner()
            .into_iter()
            .find(|r| r["cwd"] == json!(dir))
            .unwrap();
        units.push(plane.ready(record["pane_id_env"].as_str().unwrap()));
    }
    let refused = plane.cli(
        "dispatcher-a",
        &["close", "other-unit", "--yes", "--json"],
        via_agent,
        false,
    );
    assert_ne!(
        refused["code"], 0,
        "another dispatcher's unit must be refused: {refused}"
    );
    assert!(
        refused["stdout"]
            .as_str()
            .is_some_and(|text| text.contains("not-your-unit")),
        "close must refuse the other dispatcher's unit as not-your-unit: {refused}"
    );
    assert!(plane.present(&units[1]));
    let done = plane.cli(
        units[0]["pane"].as_str().unwrap(),
        &["work-done", "--done", "--task", "SYNTHETIC-COMPLETED-1886"],
        via_agent,
        false,
    );
    ok_cli(&done);
    let terminal = units[0]["pane"].as_str().unwrap();
    assert_eq!(plane.probe(terminal, json!({"idle":true}))["idle"], true);
    assert!(
        common::wait_until(common::child_boot_budget(), || plane
            .records()
            .iter()
            .any(|r| r["pane_id_env"] == terminal && r["live"]["status"] == "Idle")),
        "completed unit must become visibly Idle before its normal close"
    );
    let closed = plane.cli(
        "dispatcher-a",
        &["close", "own-unit", "--yes", "--json"],
        via_agent,
        false,
    );
    ok_cli(&closed);
    assert!(
        !plane.present(&units[0]),
        "close must remove the completed own unit"
    );
    assert!(
        plane.present(&units[1]),
        "close must preserve another dispatcher's unit"
    );
}

/// Scenario: An agent tries a close without its identity, naming another live pane. The close must be refused as not attested with the shared sentence and leave that pane running, on both attach endpoints.
#[spec("dispatch/close-verb/004")]
#[test]
fn dispatch_close_verb_004_claimless_close_from_agent_is_not_the_person() {
    let plane = Plane::new();
    plane.start("claimless-sender", false);
    let victim = plane.start("claimless-victim", false);
    for endpoint in [
        plane.daemon.attach_socket.clone(),
        agent_socket(&plane.daemon.attach_socket),
    ] {
        let reply = plane.raw("claimless-sender", &endpoint, json!({"op":"close-agents", "selector":{"kind":"pane","pane_id":"claimless-victim"},"force":true}), None, false);
        assert!(
            reply.to_string().contains(CLAIMLESS),
            "claimless agent close must use CLOSE_REFUSED_NO_CLAIM_FROM_AGENT: {reply}"
        );
        assert!(reply.to_string().contains("not-attested"), "{reply}");
        assert!(
            plane.present(&victim),
            "a claimless close must close nothing"
        );
    }
}

/// Scenario: An attached TUI shows a stand-in agent running a client-only schedule command. The pane must visibly print the exact refusal while the TUI and its daemon continue running.
#[spec("control-plane/pty/001")]
#[test]
fn control_plane_pty_001_agent_pane_visibly_reports_client_only_refusal() {
    let plane = Plane::new();
    plane.start("visible-agent", false);
    let tui = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            plane.daemon.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            plane.daemon.hook_socket.to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    tui.wait_for_string("visible-agent");
    let (col, row) = tui.wait_for_in_grid("visible-agent");
    tui.click(col, row);
    tui.send_keys(b"\r");
    tui.wait_for_string("CONTROL-PLANE-READY");
    let reply = plane.cli(
        "visible-agent",
        &["schedule", "run-now", "--name", "control-plane-fire"],
        false,
        false,
    );
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect::<String>()
    };
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            common::role_pane_left_edge(grid, "visible-agent").is_some_and(|edge| {
                let terminal: String = grid
                    .lines()
                    .flat_map(|line| line.chars().skip(edge + 1))
                    .collect();
                compact(&terminal).contains(&compact(REFUSED))
            })
        }),
        "agent pane must visibly show CLIENT_ONLY_REFUSED_FROM_AGENT; CLI={reply}\n{}",
        tui.snapshot_grid()
    );
    assert_ne!(reply["code"], 0);
    assert_eq!(
        plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
        true
    );
}
