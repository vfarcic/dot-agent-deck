#![cfg(all(feature = "e2e", unix))]

//! Agent control-plane contract through real pane ancestry and both endpoints.
//! Every agent is a Python stand-in; no model, credential or API is used.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/work_journal.rs"]
mod journal;
#[path = "support/substrate_agent.rs"]
#[allow(dead_code)] // This target uses only the shared link-cut helpers.
mod substrate;

use dot_agent_deck::daemon_protocol::{
    AttachRequest, KIND_REQ, KIND_RESP, KIND_SHUTDOWN, KIND_STREAM_IN, PROTOCOL_VERSION,
};
use serde_json::{Value, json};
use spec::spec;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

// Expected public words from the design, independent of production constants.
const REFUSED: &str = "Refused: this request came from an agent in a deck pane, and it is left to the person, from the TUI, the desktop app or their own terminal. Ask the person to do it there.";
const CLAIMLESS: &str = "refused: this close came from an agent's deck pane without that pane's identity, so it closes nothing. Run it with the pane's own environment, or ask the person to close it from the TUI, the desktop app or a terminal outside the deck.";
const STOP_PENDING: &str = "Refused: stopping the deck you run in is left to the person unless they let agents do it, and DOT Deck has asked them in the TUI or the desktop app they have open. You will get a deck message with their answer; nothing was stopped.";
const STOP_PENDING_UNATTACHED: &str = "Refused: stopping the deck you run in is left to the person unless they let agents do it. DOT Deck will ask them the next time the TUI or the desktop app is open; you will get a deck message with their answer. Nothing was stopped.";
const STOP_KEPT: &str = "Refused: the person keeps stopping the deck to themselves. Ask them to stop it from the TUI, the desktop app or a terminal outside the deck.";
const STOP_KEEP_NOTICE: &str = "The person keeps stopping the deck to themselves, so the deck was not stopped. Ask them to stop it if it still needs stopping.";
const STOP_ALLOW_NOTICE: &str =
    "The person let agents stop the deck. Run the stop again if you still need it.";
const STOP_BODY: &str = "Stopping the deck stops every agent it runs. DOT Deck now leaves this to you, in the TUI, the desktop app or a terminal outside the deck, unless you let agents do it too. DOT Deck remembers your answer and won't ask again.";

/// The deck log, under the plane's root, that its daemon writes its tracing
/// lines to (`DOT_AGENT_DECK_LOG`).
const DECK_LOG: &str = "deck.log";

/// The log level that puts the daemon's `attach caller placed` line, which it
/// writes at `debug`, in [`DECK_LOG`].
const PLACEMENT_LOG_LEVEL: &str = "dot_agent_deck::request_origin=debug";

struct Plane {
    daemon: common::DaemonProc,
    root: tempfile::TempDir,
    command: String,
    gone: Vec<common::DaemonProc>,
    repo: PathBuf,
}

impl Plane {
    fn new() -> Self {
        Self::with_client_name("client.sock")
    }

    fn with_client_name(name: &str) -> Self {
        Self::with_client(|_| name.to_string(), &[])
    }

    /// A plane whose client socket's file name `name` derives from the root,
    /// with `extra` added to the daemon's environment.
    fn with_client(name: impl FnOnce(&Path) -> String, extra: &[(&str, &str)]) -> Self {
        let root = common::harness_tempdir().unwrap();
        let name = name(root.path());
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
        let path = format!(
            "{}:{}",
            root.path().display(),
            std::env::var("PATH").unwrap()
        );
        let client = root.path().join(name);
        let state = root.path().join("state");
        let log = root.path().join(DECK_LOG);
        let mut env = vec![
            ("PATH", path.as_str()),
            ("DOT_AGENT_DECK_ATTACH_SOCKET", client.to_str().unwrap()),
            ("DOT_AGENT_DECK_CONFIG", config.to_str().unwrap()),
            ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
            ("DOT_AGENT_DECK_STATE_DIR", state.to_str().unwrap()),
            ("DOT_AGENT_DECK_LOG", log.to_str().unwrap()),
            ("RUST_LOG", PLACEMENT_LOG_LEVEL),
        ];
        env.extend_from_slice(extra);
        let daemon = inbox::daemon(&env);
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
        self.restart_with_auto_restore("off");
    }

    fn restart_with_auto_restore(&mut self, auto_restore: &str) {
        // SAFETY: this fixture owns and holds the exact daemon child.
        assert_eq!(
            unsafe { libc::kill(self.daemon.pid() as libc::pid_t, libc::SIGTERM) },
            0
        );
        assert!(self.daemon.wait_for_exit(common::child_boot_budget()));
        let path = format!(
            "{}:{}",
            self.root.path().display(),
            std::env::var("PATH").unwrap()
        );
        let next = inbox::daemon(&[
            ("PATH", &path),
            (
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                self.daemon.attach_socket.to_str().unwrap(),
            ),
            (
                "DOT_AGENT_DECK_SOCKET",
                self.daemon.hook_socket.to_str().unwrap(),
            ),
            (
                "DOT_AGENT_DECK_CONFIG",
                self.root.path().join("config.toml").to_str().unwrap(),
            ),
            ("DOT_AGENT_DECK_AUTO_RESTORE", auto_restore),
            (
                "DOT_AGENT_DECK_STATE_DIR",
                self.root.path().join("state").to_str().unwrap(),
            ),
            (
                "DOT_AGENT_DECK_LOG",
                self.root.path().join(DECK_LOG).to_str().unwrap(),
            ),
            ("RUST_LOG", PLACEMENT_LOG_LEVEL),
        ]);
        self.gone.push(std::mem::replace(&mut self.daemon, next));
    }

    fn start(&self, name: &str, replayed_socket: bool) -> Value {
        self.start_in(name, replayed_socket, &self.repo)
    }

    fn start_in(&self, name: &str, replayed_socket: bool, cwd: &Path) -> Value {
        let mut env = vec![json!(["DOT_AGENT_DECK_PANE_ID", name])];
        if replayed_socket {
            env.push(json!([
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                self.daemon.attach_socket
            ]));
        }
        let reply = self.person(json!({"op":"start-agent", "command":self.command,
            "cwd": cwd, "display_name":name, "agent_type":"claude_code", "env":env,
            "rows":50, "cols":220}));
        assert_eq!(reply["ok"], true, "start fixture: {reply}");
        self.ready(name)
    }

    fn ready(&self, pane: &str) -> Value {
        let path = self.root.path().join(format!("ready-{pane}.json"));
        if !common::wait_until(common::child_boot_budget(), || path.is_file()) {
            let record = self
                .records()
                .into_iter()
                .find(|record| record["pane_id_env"] == pane);
            let snapshot = record
                .as_ref()
                .map(|record| self.person(json!({"op":"snapshot","id":record["id"]})));
            panic!(
                "stand-in {pane} did not start; record={record:?}; snapshot={snapshot:?}; deck log:\n{}",
                std::fs::read_to_string(self.root.path().join(DECK_LOG)).unwrap_or_default()
            );
        }
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn placed(&self, pane: &str, runs_in: &str, membership: Option<Value>) -> Value {
        let mut request = json!({"op":"start-agent", "command":self.command,
            "cwd":self.repo, "display_name":pane, "agent_type":"claude_code",
            "rows":50, "cols":220,
            "env":[["DOT_AGENT_DECK_PANE_ID",pane],["DOT_AGENT_DECK_E2E_RUNS_IN",runs_in]]});
        // The direct provisioner's test-only placement switch lets these
        // command tests exercise roles before the public mode-placement
        // selector is enabled. The record below proves it really is remote.
        if let Some(mut membership) = membership {
            membership["orchestration_cwd"] = json!(self.repo);
            request["tab_membership"] = membership;
        }
        let reply = self.person(request);
        assert_eq!(reply["ok"], true, "{runs_in} start: {reply}");
        let ready = self.ready(pane);
        let record = self
            .records()
            .into_iter()
            .find(|r| r["pane_id_env"] == pane)
            .expect("placed pane is listed");
        if runs_in == "substrate" {
            assert_eq!(record["placement"]["runs_in"], runs_in, "{record}");
        } else {
            assert!(
                record["placement"].is_null() || record["placement"]["runs_in"] == "local",
                "{record}"
            );
        }
        ready
    }

    fn person(&self, request: Value) -> Value {
        inbox::attach(&self.daemon, request)
    }

    fn probe(&self, pane: &str, request: Value) -> Value {
        self.enqueue(pane, request);
        self.reply(pane)
    }

    fn enqueue(&self, pane: &str, request: Value) {
        let reply = self.root.path().join(format!("reply-{pane}.json"));
        let _ = std::fs::remove_file(&reply);
        let path = self.root.path().join(format!("request-{pane}.json"));
        let tmp = path.with_extension("pending");
        std::fs::write(&tmp, serde_json::to_vec(&request).unwrap()).unwrap();
        std::fs::rename(tmp, path).unwrap();
    }

    fn reply(&self, pane: &str) -> Value {
        let reply = self.root.path().join(format!("reply-{pane}.json"));
        assert!(
            common::wait_until(common::child_boot_budget(), || reply.is_file()),
            "pane {pane} did not answer probe"
        );
        serde_json::from_slice(&std::fs::read(reply).unwrap()).unwrap()
    }

    fn shell_probe(&self, name: &str, membership: Option<Value>) -> Value {
        let mut request = json!({"op":"start-agent", "command":format!("exec sh -c {}", quote(Path::new(&self.command))),
            "cwd":self.repo,"display_name":name,"rows":50,"cols":220,
            "env":[["DOT_AGENT_DECK_PANE_ID",name],["CONTROL_PLANE_NO_HOOK","1"]]});
        if let Some(mut membership) = membership {
            membership["orchestration_cwd"] = json!(self.repo);
            request["tab_membership"] = membership;
        }
        let reply = self.person(request);
        assert_eq!(reply["ok"], true, "shell fixture: {reply}");
        self.ready(name)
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
        let record = RefCell::new(Value::Null);
        let shown = common::wait_until(common::child_boot_budget(), || {
            *record.borrow_mut() = self
                .records()
                .into_iter()
                .find(|r| r["id"] == agent["agent"])
                .unwrap_or_default();
            *pending.borrow_mut() = record.borrow()["live"]["pending_question"].clone();
            pending.borrow().is_object()
        });
        // The held hook's own output names why a question did not arrive (a
        // refused or failed hook), which the record alone cannot.
        let pane = agent["pane"].as_str().unwrap_or_default();
        let hook_output = std::fs::read_to_string(self.root.path().join(format!("answer-{pane}")))
            .unwrap_or_else(|error| format!("<unreadable: {error}>"));
        assert!(
            shown,
            "synthetic permission question must be visible to the client; agent record: {}; \
             held hook's output so far: {hook_output:?}",
            record.borrow()
        );
        pending.into_inner()
    }
}

fn stop_hello(plane: &Plane) -> Value {
    plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))
}

fn stop_requests(plane: &Plane) -> Vec<Value> {
    let hello = stop_hello(plane);
    if hello["agent_permission_requests"].is_null() {
        return Vec::new();
    }
    hello["agent_permission_requests"]
        .as_array()
        .unwrap_or_else(|| panic!("client Hello must expose agent_permission_requests: {hello}"))
        .clone()
}

fn stop_pending(plane: &Plane) -> Value {
    let hello = stop_hello(plane);
    assert!(
        hello["agent_permission_requests"].is_array(),
        "client Hello must expose agent_permission_requests while an agent waits: {hello}"
    );
    let requests = stop_requests(plane);
    assert_eq!(
        requests.len(),
        1,
        "one shared stop-deck question: {requests:?}"
    );
    let request = requests.into_iter().next().unwrap();
    assert_eq!(request["key"], "stop-deck");
    assert!(!request["request_id"].as_str().unwrap().is_empty());
    request
}

fn stop_ask(plane: &Plane, pane: &str) -> Value {
    plane.raw(
        pane,
        &agent_socket(&plane.daemon.attach_socket),
        json!({"op":"stop-daemon","force":true}),
        None,
        false,
    )
}

fn stop_answer(plane: &Plane, request: &Value, allow: bool) -> Value {
    plane.person(
        json!({"op":"answer-agent-permission", "request_id":request["request_id"],
        "key":"stop-deck", "allow":allow}),
    )
}

fn stop_store_path(plane: &Plane) -> PathBuf {
    plane
        .root
        .path()
        .join("state/agent-permissions/answers.json")
}

fn stop_stored(plane: &Plane) -> Value {
    serde_json::from_slice(&std::fs::read(stop_store_path(plane)).unwrap()).unwrap()
}

fn stop_deck_key(plane: &Plane) -> String {
    std::fs::canonicalize(&plane.daemon.attach_socket)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn assert_stop_permission(plane: &Plane, allow: bool) {
    let hello = stop_hello(plane);
    assert_eq!(
        hello["agent_permissions"],
        json!([{"key":"stop-deck","allowed":allow}])
    );
    assert!(
        stop_requests(plane).is_empty(),
        "an answered permission never asks again"
    );
    let stored = stop_stored(plane);
    assert_eq!(stored["version"], 1);
    assert_eq!(
        stored["decks"][stop_deck_key(plane)]["stop-deck"]["allowed"],
        allow
    );
}

fn stop_notice(plane: &Plane, pane: &str, notice: &str) {
    let socket = &plane.daemon.attach_socket;
    assert!(
        inbox_view::wait_for(socket, pane, notice, common::child_boot_budget()),
        "waiting agent must receive the answer: {}",
        inbox_view::text(socket, pane)
    );
    assert!(
        !common::wait_until(
            std::time::Duration::from_millis(500),
            || inbox_view::count_containing(socket, pane, notice) > 1
        ),
        "answer notice must not repeat"
    );
}

fn assert_stop_warning(grid: &str) {
    // A centered popup leaves dashboard text beside each wrapped warning row.
    // Check the warning's words in screen order without joining that background
    // into the warning or assuming a particular popup width or border style.
    let text = grid.replace('│', " ");
    let mut rendered = text.split_whitespace();
    for word in STOP_BODY.split_whitespace() {
        assert!(
            rendered.by_ref().any(|shown| shown == word),
            "the complete stop warning must remain visible; missing {word:?}:\n{grid}"
        );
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

/// Whether a recovered endpoint at `path` takes connections. The file appears
/// at `bind(2)` and the daemon's `listen(2)` follows it, so a connect in between
/// is refused: a starved run landed `lifecycle/002`'s first request on the
/// recovered client socket in that gap (issue #2795). The same check as the
/// harness's wait for a freshly started daemon (`wait_for_attach_socket`); the
/// probe connection closes at once, which the daemon reads as a connection
/// that sent nothing.
fn listening(path: &Path) -> bool {
    path.exists()
        && !matches!(
            std::os::unix::net::UnixStream::connect(path),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused
        )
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
        json!({"op":"watch-agent-permissions"}),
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
        json!({"op":"answer-agent-permission", "request_id":"absent-permission-request", "key":"stop-deck","allow":true}),
        // PRD #2662: the deck's Substrate settings and its connection check
        // are the person's, reads included.
        json!({"op":"get-substrate-settings"}),
        // A value the handler would accept and store, so "wrote nothing"
        // below proves the gate held rather than the value's validation.
        json!({"op":"set-substrate-setting", "key":"router","value":FORBIDDEN_ROUTER}),
        json!({"op":"test-substrate-connection"}),
    ]
}

/// A router address `validate_address` accepts: an agent's
/// `set-substrate-setting` carrying it would be stored if it got past the gate.
const FORBIDDEN_ROUTER: &str = "10.0.0.99:30844";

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
    // Validate every wire shape before probing, including consent operations.
    for request in &requests {
        serde_json::from_value::<AttachRequest>(request.clone())
            .unwrap_or_else(|e| panic!("invalid fixture {}: {e}", request["op"]));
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
        "get-substrate-settings",
    ] {
        let reply = plane.person(json!({"op":op}));
        assert_eq!(reply["ok"], true, "client {op} stays served: {reply}");
    }
    let substrate = plane.person(json!({"op":"get-substrate-settings"}));
    assert_eq!(substrate["ok"], true, "{substrate}");
    assert!(
        !substrate.to_string().contains(FORBIDDEN_ROUTER),
        "SetSubstrateSetting must write nothing: {substrate}"
    );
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
        assert_eq!(reply["body"]["error"], STOP_PENDING_UNATTACHED);
        let pending = stop_pending(&plane);
        assert_eq!(pending["key"], "stop-deck");
        assert_eq!(pending["pane_id"], agent["pane"]);
        let hello = plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}));
        assert_eq!(
            hello["ok"], true,
            "daemon remains available after refused stop"
        );
        assert!(plane.present(&agent));
    }
}

/// Scenario: A pane runs roles and reads the directory on both endpoints after an orchestration role prints a fresh secret and ends. Agent replies contain neither that secret nor session enrichments, while the person's reply contains the ended screen and live prompt; directory consumers retain names and folders.
#[spec("orchestration/roles/001")]
#[test]
fn orchestration_roles_001_agent_directory_is_an_allowlisted_projection() {
    let plane = Plane::new();
    plane.start("roles-agent", false);
    plane.start("private-agent", false);
    plane.shell_probe("directory-orchestrator", Some(team_role("orchestrator", 0)));
    let mut random = [0; 16];
    getrandom::fill(&mut random).unwrap();
    let secret = format!("ENDED-SCREEN-{:x}", u128::from_ne_bytes(random));
    let ended = plane.person(
        json!({"op":"start-agent", "command":format!("printf '%s\\n' '{secret}'"),
        "cwd":plane.repo,"display_name":"secret-role","rows":50,"cols":220,
        "env":[["DOT_AGENT_DECK_PANE_ID","secret-role"]],
        "tab_membership":team_role("secret-role",1)}),
    );
    assert_eq!(ended["ok"], true, "ended-role fixture: {ended}");
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let reply = plane.person(json!({"op":"list-agents"}));
            reply["ended_roles"].to_string().contains(&secret)
        }),
        "person's ended-role control must contain the fresh screen secret"
    );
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
        assert!(rows.len() >= 2);
        assert!(
            !reply.to_string().contains(&secret),
            "agent ListAgents must not disclose an ended role's screen secret: {reply}"
        );
        assert!(
            rows.iter().all(|r| r["live"].is_null()),
            "ListAgents from an agent pane must omit the live-session join: {reply}"
        );
        assert_directory_keys(&reply["body"]);
        assert!(
            reply["body"]["orchestration_roles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|role| role["pane_id"] == "directory-orchestrator"
                    && role["role"] == "orchestrator"),
            "daemon stop's #770 directory read must retain the live role: {reply}"
        );
        let text = plane.probe("roles-agent", json!({"args":["roles"],"endpoint":endpoint}));
        ok_cli(&text);
        assert!(
            text["stdout"].as_str().unwrap().contains("private-agent"),
            "roles must retain names: {text}"
        );
        let cli = plane.probe(
            "roles-agent",
            json!({"args":["roles","--json"],"endpoint":endpoint}),
        );
        ok_cli(&cli);
        assert!(
            !cli.to_string().contains(&secret),
            "roles --json must not disclose ended screens: {cli}"
        );
        let rows: Vec<Value> = serde_json::from_str(cli["stdout"].as_str().unwrap()).unwrap();
        assert!(
            rows.iter()
                .any(|r| r["name"] == "private-agent" && r["folder"] == json!(plane.repo)),
            "tag-release's folder read must retain the private agent's folder: {rows:?}"
        );
    }
    let cli = plane.cli("roles-agent", &["roles", "--json"], true, false);
    ok_cli(&cli);
    let rows: Vec<Value> = serde_json::from_str(cli["stdout"].as_str().unwrap()).unwrap();
    assert!(rows.len() >= 2);
}

fn team_role(name: &str, index: usize) -> Value {
    json!({"kind":"orchestration","name":"control-team","role_index":index,
        "role_name":name,"is_start_role":index == 0,"orchestration_id":"control-team-instance"})
}

fn direct_plane() -> Plane {
    Plane::with_client(
        |_| "client.sock".into(),
        &[("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")],
    )
}

fn placed_team(plane: &Plane, orchestrator_in: &str, worker_in: &str) {
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname = 'control-team'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\nclear = false\ncommand = {}\n[[orchestrations.roles]]\nname = 'worker'\nclear = false\ncommand = {}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone()))).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
    plane.placed(
        "orchestrator",
        orchestrator_in,
        Some(team_role("orchestrator", 0)),
    );
    plane.placed("worker", worker_in, Some(team_role("worker", 1)));
    assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
}

fn pane_messages(plane: &Plane, pane: &str) -> Vec<Value> {
    plane.person(json!({"op":"list-inbox","pane_id":pane,"bodies":true}))["inbox_messages"]
        .as_array()
        .expect("inbox listing")
        .clone()
}

/// Scenario: Parse role placement as local by default or explicitly, and as Substrate for either role, then inherit and override it through extends. The resolved configuration must retain placement rather than silently treating every role as local.
#[spec("substrate/placement/001")]
#[test]
fn placement_001_roles_keep_default_explicit_and_inherited_placement() {
    let parse = |placement: &str| {
        toml::from_str::<dot_agent_deck::project_config::ProjectConfig>(&format!(
            "[[orchestrations]]\nname='base'\n[[orchestrations.roles]]\nname='orchestrator'\ncommand='cat'\nstart=true\n{placement}\n[[orchestrations.roles]]\nname='worker'\ncommand='cat'\n{placement}\n"
        )).expect("valid role configuration").orchestrations.remove(0).roles
    };
    let default = parse("");
    let local = parse("runs_in='local'");
    let remote = parse("runs_in='substrate'");
    assert_eq!(default, local, "an omitted runs_in must mean local");
    for (local, remote) in local.iter().zip(&remote) {
        assert_ne!(
            local, remote,
            "runs_in must survive parsing for role {} instead of silently running it locally",
            local.name
        );
    }
    let base = "[[orchestrations]]\nname='base'\n[[orchestrations.roles]]\nname='worker'\ncommand='cat'\nruns_in='substrate'\n";
    let inherited: dot_agent_deck::project_config::ProjectConfig = toml::from_str(&format!(
        "{base}[[orchestrations]]\nname='inherited'\nextends='base'\n[[orchestrations.roles]]\nname='worker'\ndescription='inherited placement'\n[[orchestrations]]\nname='overridden'\nextends='base'\n[[orchestrations.roles]]\nname='worker'\nruns_in='local'\n"
    )).unwrap();
    let mut expected_remote = remote[1].clone();
    expected_remote.description = Some("inherited placement".into());
    assert_eq!(
        inherited.orchestrations[1].roles[0], expected_remote,
        "a patch that omits runs_in must inherit it"
    );
    assert_eq!(
        inherited.orchestrations[2].roles[0], local[1],
        "an explicit local patch must override the parent's Substrate placement"
    );
}

/// Scenario: Load a project role whose runs_in misspells Substrate. Configuration loading must fail with an explanation naming the bad value and the accepted local and Substrate choices.
#[spec("substrate/placement/001")]
#[test]
fn placement_001_unknown_role_placement_is_a_clear_config_error() {
    let result = toml::from_str::<dot_agent_deck::project_config::ProjectConfig>(
        "[[orchestrations]]\nname='base'\n[[orchestrations.roles]]\nname='worker'\ncommand='cat'\nruns_in='substarte'\n",
    );
    let error = result
        .expect_err("unknown runs_in must not silently launch a local role")
        .to_string();
    for word in ["substarte", "local", "substrate"] {
        assert!(
            error.contains(word),
            "configuration error must name {word}: {error}"
        );
    }
}

/// Scenario: A local orchestrator spawns a worker whose project config selects Substrate, delegates a task and receives its work-done report. A second delegation to the clear=true worker must start a new generation in the same actor, preserving a file on its durable volume and delivering a second report.
#[spec("substrate/placement/002")]
#[test]
fn placement_002_configured_mixed_team_reuses_the_worker_actor_after_clear() {
    let plane = direct_plane();
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=true\nruns_in='substrate'\ncommand={}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone())
    )).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    ok_cli(&plane.cli("orchestrator", &["pane", "spawn", "worker"], false, false));
    let worker = plane
        .records()
        .into_iter()
        .find(|r| r["tab_membership"]["role_name"] == "worker")
        .expect("the configured worker is listed");
    let pane = worker["pane_id_env"].as_str().unwrap();
    plane.ready(pane);
    assert_eq!(
        worker["placement"]["runs_in"], "substrate",
        "runs_in in the project config must place the worker in an actor without E2E_RUNS_IN: {worker}"
    );
    let pointer = plane.root.path().join(format!("state/sd/{pane}.current"));
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap());
    let before = substrate::wait_status(&host, "first worker is running", |s| {
        s["state"] == "running"
    });
    let address = std::fs::read_to_string(host.join("listen-addr")).unwrap();
    let durable = host.join("home/placement-sentinel-2662");
    std::fs::write(&durable, "must survive clear").unwrap();
    for (index, marker) in ["MIXED-FIRST-2662", "MIXED-SECOND-2662"].iter().enumerate() {
        assert_eq!(plane.probe(pane, json!({"idle":true}))["idle"], true);
        let old_ready = plane.ready(pane);
        std::fs::remove_file(plane.root.path().join(format!("ready-{pane}.json"))).unwrap();
        ok_cli(&plane.cli(
            "orchestrator",
            &["delegate", "--to", "worker", "--task", marker],
            false,
            false,
        ));
        let fresh = plane.ready(pane);
        assert_ne!(
            fresh["agent"], old_ready["agent"],
            "clear=true must replace the agent"
        );
        assert_eq!(
            fresh["host_pid"], old_ready["host_pid"],
            "the exec'd worker stays a child of the same live host process across clear"
        );
        let task = pane_messages(&plane, pane)
            .into_iter()
            .find(|m| m.to_string().contains(marker))
            .expect("task reaches the worker");
        let id = task["id"].as_str().unwrap();
        ok_cli(&plane.cli(
            pane,
            &["work-done", "--task-id", id, "--task", marker],
            false,
            false,
        ));
        let reports: Vec<_> = pane_messages(&plane, "orchestrator")
            .into_iter()
            .filter(|m| m["provenance"]["task_id"] == id)
            .collect();
        assert_eq!(
            reports.len(),
            1,
            "one correlated report reaches the orchestrator"
        );
        assert!(reports[0].to_string().contains(marker), "{reports:?}");
        assert_eq!(
            std::fs::read_to_string(&pointer).unwrap(),
            host.to_str().unwrap(),
            "clear keeps the actor identity"
        );
        assert_eq!(
            std::fs::read_to_string(&durable).unwrap(),
            "must survive clear"
        );
        assert_eq!(
            std::fs::read_to_string(host.join("listen-addr")).unwrap(),
            address,
            "clear reuses the live host endpoint, not just its pane name"
        );
        substrate::wait_status(
            &host,
            "clear starts a new generation on the same host",
            |s| {
                s["generation"].as_u64()
                    == before["generation"].as_u64().map(|g| g + index as u64 + 1)
            },
        );
    }
}

/// The direct host's allow list, as its e2e status file reports it.
fn host_allow(status: &Value) -> Vec<String> {
    status["allow"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|h| h.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A mixed team whose `clear = true` worker runs in Substrate with `network`.
fn network_team(plane: &Plane, network: &str) {
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=true\nruns_in='substrate'\nnetwork={network}\ncommand={}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone())
    )).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
}

/// Scenario: A Substrate worker starts with `network = ['keep.example.com', 'drop.example.com']`, and its host is handed both. The config is changed to `['keep.example.com', 'add.example.com']` and approved, and a delegate restarts the `clear = true` worker on the same host: the new generation's host is handed keep and add and no longer drop, so a narrowed role network withdraws a host on a reused actor (PRD #2662 M5a, audit A10-2).
#[spec("substrate/net/008")]
#[test]
fn net_008_a_clear_restart_on_the_same_host_applies_the_newly_approved_role_network() {
    let plane = direct_plane();
    network_team(&plane, "['keep.example.com','drop.example.com']");
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    ok_cli(&plane.cli("orchestrator", &["pane", "spawn", "worker"], false, false));
    let worker = plane
        .records()
        .into_iter()
        .find(|r| r["tab_membership"]["role_name"] == "worker")
        .expect("the configured worker is listed");
    let pane = worker["pane_id_env"].as_str().unwrap().to_string();
    let first = plane.ready(&pane);
    let pointer = plane.root.path().join(format!("state/sd/{pane}.current"));
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap());
    let before = substrate::wait_status(
        &host,
        "the first generation is handed the role's hosts",
        |s| {
            let allow = host_allow(s);
            allow.contains(&"keep.example.com".to_string())
                && allow.contains(&"drop.example.com".to_string())
        },
    );

    network_team(&plane, "['keep.example.com','add.example.com']");
    assert_eq!(plane.probe(&pane, json!({"idle":true}))["idle"], true);
    std::fs::remove_file(plane.root.path().join(format!("ready-{pane}.json"))).unwrap();
    ok_cli(&plane.cli(
        "orchestrator",
        &["delegate", "--to", "worker", "--task", "NET-NARROW-2662"],
        false,
        false,
    ));
    let fresh = plane.ready(&pane);
    assert_ne!(
        fresh["agent"], first["agent"],
        "clear=true replaced the agent"
    );
    assert_eq!(
        std::fs::read_to_string(&pointer).unwrap(),
        host.to_str().unwrap(),
        "the restart reused the same host"
    );
    let after = substrate::wait_status(
        &host,
        "the restart is handed the newly approved role network",
        |s| {
            s["generation"].as_u64() > before["generation"].as_u64()
                && host_allow(s).contains(&"add.example.com".to_string())
        },
    );
    let allow = host_allow(&after);
    assert!(allow.contains(&"keep.example.com".to_string()), "{allow:?}");
    assert!(
        !allow.contains(&"drop.example.com".to_string()),
        "a host the approved role network no longer names is withdrawn: {allow:?}"
    );
}

/// Scenario: The daemon's own environment holds a region and an Azure connection string, and a worker whose role names only the region in `env_passthrough` first runs on this machine, where it has both. The config then moves the role to Substrate, and a delegate restarts the `clear = true` worker in a sandbox: it has the region and what the deck and the host set, and not the connection string or anything else of this machine's (PRD #2662 M5a, audit A18-1).
#[spec("substrate/creds/005")]
#[test]
fn creds_005_a_role_moved_to_substrate_takes_only_the_variables_it_names() {
    let plane = Plane::with_client(
        |_| "client.sock".into(),
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
            ("CONTROL_TEAM_REGION", "eu-made-up"),
            (
                "CONTROL_TEAM_STORE",
                "DefaultEndpointsProtocol=https;AccountName=a;AccountKey=made-up",
            ),
        ],
    );
    // The stand-in, after writing the environment it was started with.
    let script = plane.root.path().join("environment.sh");
    std::fs::write(
        &script,
        format!(
            "env -0 > {}/environment-\"$DOT_AGENT_DECK_AGENT_ID\"\n{}\n",
            quote(plane.root.path()),
            plane.command
        ),
    )
    .unwrap();
    let team = |runs_in: &str| {
        std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
            "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=true\nruns_in='{runs_in}'\nenv_passthrough=['CONTROL_TEAM_REGION','CONTROL_NOT_SET']\ncommand={}\n",
            toml::Value::String(plane.command.clone()),
            toml::Value::String(format!("exec sh {}", quote(&script)))
        )).unwrap();
        plane.daemon.approve_project_trust(&plane.repo);
    };
    let environment = |ready: &Value| -> std::collections::BTreeMap<String, String> {
        let file = format!("environment-{}", ready["agent"].as_str().unwrap());
        let env = std::fs::read_to_string(plane.root.path().join(file)).unwrap();
        env.split('\0')
            .filter_map(|entry| entry.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };

    team("local");
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    ok_cli(&plane.cli("orchestrator", &["pane", "spawn", "worker"], false, false));
    let worker = plane
        .records()
        .into_iter()
        .find(|r| r["tab_membership"]["role_name"] == "worker")
        .expect("the configured worker is listed");
    let pane = worker["pane_id_env"].as_str().unwrap().to_string();
    let local = environment(&plane.ready(&pane));
    assert_eq!(local["CONTROL_TEAM_REGION"], "eu-made-up");
    assert!(local.contains_key("CONTROL_TEAM_STORE"));

    team("substrate");
    assert_eq!(plane.probe(&pane, json!({"idle":true}))["idle"], true);
    std::fs::remove_file(plane.root.path().join(format!("ready-{pane}.json"))).unwrap();
    ok_cli(&plane.cli(
        "orchestrator",
        &["delegate", "--to", "worker", "--task", "ENV-MOVE-2662"],
        false,
        false,
    ));
    let moved = environment(&plane.ready(&pane));
    assert!(
        plane
            .root
            .path()
            .join(format!("state/sd/{pane}.current"))
            .is_file(),
        "the worker runs on an agent host now"
    );
    assert_eq!(moved["CONTROL_TEAM_REGION"], "eu-made-up");
    // What the deck and the host set, and what the shell adds.
    let known = |name: &str| {
        name.starts_with("DOT_AGENT_DECK_")
            || [
                "CONTROL_TEAM_REGION",
                "HOME",
                "PATH",
                "TERM",
                // The host's PTY names its own user's shell.
                "SHELL",
                "PWD",
                "SHLVL",
                "OLDPWD",
                "_",
                "AGY_CLI_OSC7501",
                "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION",
            ]
            .contains(&name)
    };
    let strangers: Vec<&String> = moved.keys().filter(|name| !known(name)).collect();
    assert!(
        strangers.is_empty(),
        "only named variables reach the sandbox: {strangers:?}"
    );
    for machines in ["DOT_AGENT_DECK_CONFIG", "DOT_AGENT_DECK_STATE_DIR"] {
        assert!(
            local.contains_key(machines) && !moved.contains_key(machines),
            "{machines} names this machine"
        );
    }
}

/// Scenario: A `clear = true` worker runs on this machine, started with a token in `CONTROL_TEAM_DEPLOY` and a region in `CONTROL_TEAM_REGION`; the daemon's own environment has no `CONTROL_TEAM_DEPLOY`, and a token in `CONTROL_TEAM_REGION`. Its role is moved to Substrate naming the first in `env_passthrough`: a delegate and a `pane restart` both fail, naming the variable and not its value, and the same worker keeps running here with no agent host started. The role then names only the region, and the next delegate moves it: the sandbox has the worker's region, not the daemon's value (PRD #2662 M5a, audit A19-1).
#[spec("substrate/creds/005")]
#[test]
fn creds_005_a_move_to_substrate_is_refused_for_the_running_agents_own_value() {
    let plane = Plane::with_client(
        |_| "client.sock".into(),
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
            ("CONTROL_TEAM_REGION", "ghp_made-up-of-the-daemon"),
        ],
    );
    let script = plane.root.path().join("environment.sh");
    std::fs::write(
        &script,
        format!(
            "printf %s \"$CONTROL_TEAM_REGION\" > {}/region-\"$DOT_AGENT_DECK_AGENT_ID\"\n{}\n",
            quote(plane.root.path()),
            plane.command
        ),
    )
    .unwrap();
    let command = format!("exec sh {}", quote(&script));
    let team = |runs_in: &str, passthrough: &str| {
        std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
            "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=true\nruns_in='{runs_in}'\nenv_passthrough=['{passthrough}']\ncommand={}\n",
            toml::Value::String(plane.command.clone()),
            toml::Value::String(command.clone())
        )).unwrap();
        plane.daemon.approve_project_trust(&plane.repo);
    };
    let region = |ready: &Value| {
        let file = format!("region-{}", ready["agent"].as_str().unwrap());
        std::fs::read_to_string(plane.root.path().join(file)).unwrap()
    };

    team("local", "CONTROL_TEAM_DEPLOY");
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let mut membership = team_role("worker", 1);
    membership["orchestration_cwd"] = json!(plane.repo);
    let reply = plane.person(
        json!({"op":"start-agent", "command":command, "cwd":plane.repo,
        "display_name":"worker", "rows":50, "cols":220, "tab_membership":membership,
        "env":[["DOT_AGENT_DECK_PANE_ID","worker"],
            ["CONTROL_TEAM_DEPLOY","ghp_made-up-of-the-worker"],
            ["CONTROL_TEAM_REGION","eu-of-the-worker"]]}),
    );
    assert_eq!(reply["ok"], true, "start the local worker: {reply}");
    let local = plane.ready("worker");
    assert_eq!(region(&local), "eu-of-the-worker");
    let pointer = plane.root.path().join("state/sd/worker.current");

    team("substrate", "CONTROL_TEAM_DEPLOY");
    for args in [
        &["delegate", "--to", "worker", "--task", "ENV-REFUSED-2662"][..],
        &["pane", "restart", "worker", "--force"][..],
    ] {
        assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
        let result = plane.cli("orchestrator", args, false, false);
        assert_ne!(result["code"], 0, "{args:?} is refused: {result}");
        let said = result.to_string();
        assert!(said.contains("CONTROL_TEAM_DEPLOY"), "{args:?}: {said}");
        assert!(!said.contains("ghp_"), "{args:?} shows the value: {said}");
        assert!(plane.present(&local), "{args:?}: the worker is still here");
        assert!(!pointer.exists(), "{args:?}: no agent host was started");
    }
    assert!(
        pane_messages(&plane, "worker").is_empty(),
        "the task was not delivered"
    );
    assert_eq!(plane.ready("worker")["agent"], local["agent"]);

    team("substrate", "CONTROL_TEAM_REGION");
    std::fs::remove_file(plane.root.path().join("ready-worker.json")).unwrap();
    ok_cli(&plane.cli(
        "orchestrator",
        &["delegate", "--to", "worker", "--task", "ENV-MOVED-2662"],
        false,
        false,
    ));
    let moved = plane.ready("worker");
    assert_ne!(moved["agent"], local["agent"]);
    assert!(pointer.is_file(), "the worker runs on an agent host now");
    assert_eq!(region(&moved), "eu-of-the-worker");
}

/// Scenario: The project's committed config gives a Substrate worker `network = ['base.example.com']`, while the caller's checkout has an uncommitted, approved edit giving it `['approved.example.com']`. A pane dispatches the orchestration: the two configs disagree, so it is refused, saying to commit the change, and no worker starts with either network (PR #2778). Then the commit is replaced by one that does not declare this orchestration, and the pane dispatches again: the worker starts in the unit's worktree and its host is handed the approved host, because the role network comes from the configuration the dispatch approved, never from a second read in the worktree (PRD #2662 M5a, audit A10-1).
#[spec("substrate/net/009")]
#[test]
fn net_009_a_dispatched_worker_gets_the_network_approved_in_the_callers_checkout() {
    let plane = direct_plane();
    let config = |network: &str| {
        format!(
            "[[orchestrations]]\nname='net-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nruns_in='substrate'\nnetwork=['{network}']\ncommand={}\n",
            toml::Value::String(plane.command.clone()),
            toml::Value::String(plane.command.clone())
        )
    };
    std::fs::write(plane.repo.join(".git/info/exclude"), "/.dot-agent-deck/\n").unwrap();
    // Commit `committed`, then leave the approved config uncommitted.
    let commit_then_edit = |committed: &str| {
        let path = plane.repo.join(".dot-agent-deck.toml");
        std::fs::write(&path, committed).unwrap();
        for args in [&["add", "-A"][..], &["commit", "-qm", "base config"][..]] {
            let out = common::fixture_git(&plane.repo, &plane.repo)
                .args(args)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        }
        std::fs::write(&path, config("approved.example.com")).unwrap();
    };
    commit_then_edit(&config("base.example.com"));
    plane.daemon.approve_project_trust(&plane.repo);
    plane.start("net-dispatcher", false);
    let dispatch = || {
        plane.cli(
            "net-dispatcher",
            &[
                "dispatch",
                // One letter: the stand-in host's socket path, under the
                // harness's scratch root and this pane's id, must fit
                // `SUN_LEN`.
                "n",
                "--orchestration",
                "net-team",
                "--task",
                "NET-DISPATCH-2662",
            ],
            false,
            false,
        )
    };
    // The CLI only hands the request over; the answer is the caller's mail.
    ok_cli(&dispatch());
    let said = std::cell::RefCell::new(String::new());
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let mail = plane.cli("net-dispatcher", &["inbox", "fetch"], false, false);
            said.borrow_mut().push_str(&mail.to_string());
            said.borrow()
                .contains("commit the change to .dot-agent-deck.toml")
        }),
        "a dispatch whose worktree holds another network is refused: {}",
        said.borrow()
    );
    assert!(
        !plane
            .records()
            .iter()
            .any(|r| r["tab_membership"]["role_name"] == "worker"),
        "the refused dispatch starts no worker: {:?}",
        plane.records()
    );

    commit_then_edit(
        "[[orchestrations]]\nname='other-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\ncommand='sh'\n",
    );
    ok_cli(&dispatch());
    let worker = || {
        plane
            .records()
            .into_iter()
            .find(|r| r["tab_membership"]["role_name"] == "worker" && r["cwd"] != json!(plane.repo))
    };
    let host_logs = || {
        std::fs::read_dir(plane.root.path().join("state/sd"))
            .map(|dirs| {
                dirs.flatten()
                    .filter_map(|d| std::fs::read_to_string(d.path().join("host.log")).ok())
                    .collect::<Vec<_>>()
                    .join("\n---\n")
            })
            .unwrap_or_default()
    };
    assert!(
        common::wait_until(common::child_boot_budget(), || worker().is_some()),
        "the dispatch starts its worker in the unit's worktree: {:?}\nhost logs:\n{}",
        plane.records(),
        host_logs()
    );
    let worker = worker().unwrap();
    let worktree = PathBuf::from(worker["cwd"].as_str().unwrap());
    assert!(
        !std::fs::read_to_string(worktree.join(".dot-agent-deck.toml"))
            .unwrap()
            .contains("net-team"),
        "the premise: the worktree holds the committed config, without the team"
    );
    let pane = worker["pane_id_env"].as_str().unwrap();
    let pointer = plane.root.path().join(format!("state/sd/{pane}.current"));
    assert!(
        common::wait_for_path(&pointer, substrate::LIMIT),
        "host pointer: {}",
        pointer.display()
    );
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap());
    let status =
        substrate::wait_status(&host, "the worker's host is handed its role network", |s| {
            !host_allow(s).is_empty()
        });
    assert_eq!(
        host_allow(&status),
        ["approved.example.com"],
        "the approved role network, not one read in the worktree"
    );
}

fn mail_team(plane: &Plane, placement: &str, clear: bool) {
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear={clear}\nruns_in='{placement}'\ncommand={}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone())
    )).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
}

fn start_mail_team(plane: &Plane) {
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let mut membership = team_role("worker", 1);
    membership["orchestration_cwd"] = json!(plane.repo);
    let reply = plane.person(json!({"op":"start-agent","command":plane.command,
        "cwd":plane.repo,"display_name":"worker","agent_type":"claude_code",
        "rows":50,"cols":220,"env":[["DOT_AGENT_DECK_PANE_ID","worker"]],
        "tab_membership":membership}));
    assert_eq!(reply["ok"], true, "configured worker start: {reply}");
    plane.ready("worker");
    let remote = std::fs::read_to_string(plane.repo.join(".dot-agent-deck.toml"))
        .unwrap()
        .contains("runs_in='substrate'");
    let worker = plane
        .records()
        .into_iter()
        .find(|r| r["pane_id_env"] == "worker")
        .unwrap();
    if remote {
        assert_eq!(worker["placement"]["runs_in"], "substrate", "{worker}");
    } else {
        assert!(
            worker["placement"].is_null() || worker["placement"]["runs_in"] == "local",
            "{worker}"
        );
    }
}

fn mail_host(plane: &Plane) -> PathBuf {
    let pointer = plane.root.path().join("state/sd/worker.current");
    assert!(
        common::wait_for_path(&pointer, substrate::LIMIT),
        "host pointer: {}",
        pointer.display()
    );
    PathBuf::from(std::fs::read_to_string(pointer).unwrap())
}

/// Scenario: Attach the TUI to a mixed orchestration whose configured worker runs in Substrate and select each role's pane. The worker's own card and pane say Substrate while the local orchestrator's do not, and the worker keeps that mark after a clear restart.
#[spec("substrate/pane/001")]
#[test]
fn pane_001_mixed_team_marks_substrate_on_the_role_card_and_pane_after_clear() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", true);
    start_mail_team(&plane);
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
    let (col, row) = tui.wait_for_in_grid("control-team");
    tui.click(col, row);
    tui.wait_for_in_grid("· worker");
    let check_role = |role: &str, remote: bool| {
        let needle = format!("· {role}");
        let visible_process = format!(
            "CONTROL-PLANE-READY:{}",
            plane.ready(role)["agent"].as_str().unwrap()
        );
        let (col, row) = tui.wait_for_in_grid(&needle);
        tui.click(col, row);
        assert!(
            tui.wait_for_grid_predicate_within(substrate::LIMIT, |grid| {
                let card = grid.lines().find(|line| line.contains(&needle));
                let pane = common::role_pane_border_title(grid, role);
                card.is_some_and(|line| {
                    // The focused pane's border shares a row with a different
                    // role's card. Inspect just the sidebar's 34% of columns.
                    line.chars()
                        .take(74)
                        .collect::<String>()
                        .contains("Substrate")
                        == remote
                }) && pane.is_some_and(|title| title.contains("Substrate") == remote)
                    && common::role_pane_column(grid, role)
                        .is_some_and(|pane| pane.contains(&visible_process))
            }),
            "{role}: its own card and pane must {}say Substrate:\n{}",
            if remote { "" } else { "not " },
            tui.snapshot_grid()
        );
    };
    check_role("worker", true);
    check_role("orchestrator", false);
    let before = plane.ready("worker");
    assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
    std::fs::remove_file(plane.root.path().join("ready-worker.json")).unwrap();
    delegate_mail(&plane, "UI-CLEAR-2662");
    assert_ne!(plane.ready("worker")["agent"], before["agent"]);
    check_role("worker", true);
    check_role("orchestrator", false);
}

/// How long the deck tries to reach a Substrate sandbox before it gives up
/// (`FIRST_ATTACH_LIMIT`, 120s), with room for the role's pane to settle.
const FIRST_ATTACH_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(170);

/// Scenario: Attach the TUI to a mixed orchestration whose configured worker runs in Substrate on a sandbox that never lets the deck in, beside a local orchestrator. The worker's card first says Substrate · starting; once the deck gives up reaching the sandbox the worker ends, and its Exited card says Substrate · link lost and why, while the daemon's listing carries the same mark for the desktop and the local orchestrator stays unmarked.
#[spec("substrate/pane/002")]
#[test]
fn pane_002_a_role_whose_substrate_link_is_lost_ends_marked_link_lost() {
    let plane = Plane::with_client(
        |_| "client.sock".into(),
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
            (
                dot_agent_deck::agent_link::direct::HOLD_FIRST_ATTACH_ENV,
                "1",
            ),
        ],
    );
    mail_team(&plane, "substrate", false);
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let mut membership = team_role("worker", 1);
    membership["orchestration_cwd"] = json!(plane.repo);
    let reply = plane.person(json!({"op":"start-agent","command":plane.command,
        "cwd":plane.repo,"display_name":"worker","agent_type":"claude_code",
        "rows":50,"cols":220,"env":[["DOT_AGENT_DECK_PANE_ID","worker"]],
        "tab_membership":membership}));
    assert_eq!(reply["ok"], true, "configured worker start: {reply}");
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
    let (col, row) = tui.wait_for_in_grid("control-team");
    tui.click(col, row);
    // The sidebar's 34% of the columns, so the pane beside a card is not read.
    let sidebar = |line: &str| line.chars().take(74).collect::<String>();
    assert!(
        tui.wait_for_grid_predicate_within(substrate::LIMIT, |grid| {
            grid.lines()
                .map(sidebar)
                .any(|line| line.contains("worker") && line.contains("Substrate · starting"))
        }),
        "the held worker's card says Substrate · starting first:\n{}",
        tui.snapshot_grid()
    );
    let lost = |grid: &str| {
        let mut rows = grid.lines().map(sidebar).skip_while(|line| {
            !(line.contains(" worker  Substrate · link lost ") && line.contains("Exited"))
        });
        rows.next().is_some()
            && rows
                .take(4)
                .any(|line| line.contains("the agent host could not be reached"))
    };
    assert!(
        tui.wait_for_grid_predicate_within(FIRST_ATTACH_GIVE_UP, lost),
        "once the deck gives up on the sandbox, the worker's ended card says Substrate · link lost and why:\n{}",
        tui.snapshot_grid()
    );
    let grid = tui.snapshot_grid();
    let orchestrator = grid
        .lines()
        .map(sidebar)
        .find(|line| line.contains("· orchestrator"))
        .unwrap_or_default();
    assert!(
        !orchestrator.is_empty() && !orchestrator.contains("Substrate"),
        "the local orchestrator's card carries no mark: {orchestrator:?}\n{grid}"
    );
    let listing = plane.person(json!({"op":"list-agents"}));
    let worker = listing["ended_roles"]
        .as_array()
        .and_then(|roles| roles.iter().find(|role| role["pane_id"] == "worker"))
        .unwrap_or_else(|| panic!("the daemon lists the worker as ended: {listing}"));
    assert_eq!(worker["placement"]["runs_in"], "substrate", "{worker}");
    assert_eq!(worker["placement"]["link"], "failed", "{worker}");
}

fn mail_message(plane: &Plane, pane: &str, id: &str) -> Value {
    pane_messages(plane, pane)
        .into_iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("message {id} is listed for {pane}"))
}

fn mail_state(plane: &Plane, pane: &str, id: &str, expected: &str) {
    assert!(
        common::wait_until(substrate::LIMIT, || {
            mail_message(plane, pane, id)["state"] == expected
        }),
        "message {id} must become {expected}, with host-attested receipt evidence: {}",
        mail_message(plane, pane, id)
    );
}

fn delegate_mail(plane: &Plane, body: &str) -> String {
    ok_cli(&plane.cli(
        "orchestrator",
        &["delegate", "--to", "worker", "--task", body],
        false,
        false,
    ));
    pane_messages(plane, "worker")
        .last()
        .expect("delegated mail is queued")["id"]
        .as_str()
        .unwrap()
        .into()
}

fn native_wait(plane: &Plane, proxy: Option<&str>) {
    let mut request = json!({"args":["inbox","wait","--agent","claude-code"],
        "async":true,"stdin":json!({"hook_event_name":"SessionStart","source":"startup",
            "session_id":plane.ready("worker")["session"]}).to_string()});
    request["mail_proxy"] = json!(proxy.unwrap_or("observe"));
    plane.enqueue("worker", request);
    assert!(common::wait_for_path(
        &plane.root.path().join("child-worker.json"),
        substrate::LIMIT
    ));
    let ready = plane.ready("worker");
    assert!(
        common::wait_until(substrate::LIMIT, || {
            inbox::hook(
                &plane.daemon,
                json!({"message_type":"inbox_list","pane_id":"worker",
            "agent_id":ready["agent"],"token":ready["capability"]}),
            )["armed"]
                == 1
        }),
        "the real actor waiter must arm before delegation; child result: {:?}; receipt reply: {:?}",
        std::fs::read_to_string(plane.root.path().join("reply-worker.json")),
        std::fs::read_to_string(plane.root.path().join("mail-answer-worker.json"))
    );
}

fn local_receipt_boundary_control(phase: &str) {
    let plane = direct_plane();
    mail_team(&plane, "local", false);
    start_mail_team(&plane);
    if phase == "grant" {
        native_wait(&plane, Some(phase));
    }
    let id = delegate_mail(&plane, "LOCAL-BOUNDARY-CONTROL-2662");
    if phase == "commit" {
        plane.enqueue(
            "worker",
            json!({"args":["inbox","fetch"],"async":true,"mail_proxy":phase}),
        );
    }
    assert!(
        common::wait_for_path(
            &plane.root.path().join("boundary-worker.json"),
            substrate::LIMIT
        ),
        "the local fixture must reach the actual {phase} boundary; result: {:?}",
        std::fs::read_to_string(plane.root.path().join("reply-worker.json"))
    );
    std::fs::write(plane.root.path().join("release-worker"), "release").unwrap();
    let result = plane.reply("worker");
    if phase == "grant" {
        assert!(
            !result.to_string().contains("LOCAL-BOUNDARY-CONTROL-2662"),
            "the lost grant hands nothing over: {result}"
        );
        assert_ne!(mail_message(&plane, "worker", &id)["state"], "acknowledged");
    } else {
        assert!(
            result["stdout"]
                .as_str()
                .unwrap()
                .contains("LOCAL-BOUNDARY-CONTROL-2662"),
            "{result}"
        );
        mail_state(&plane, "worker", &id, "acknowledged");
    }
}

/// Scenario: Change a running role from Substrate to local and back in its project config, clearing it with a new delegation after each change. The replacement must run where the new config says, and a refused local-to-Substrate move must leave the original local agent able to answer commands.
#[spec("substrate/placement/002")]
#[test]
fn placement_002_clear_obeys_changed_placement_and_refusal_keeps_the_old_agent() {
    for available in [true, false] {
        let plane = if available {
            direct_plane()
        } else {
            Plane::new()
        };
        mail_team(&plane, if available { "substrate" } else { "local" }, true);
        start_mail_team(&plane);
        if available {
            mail_team(&plane, "local", true);
            assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
            std::fs::remove_file(plane.root.path().join("ready-worker.json")).unwrap();
            let id = delegate_mail(&plane, "MOVE-LOCAL-2662");
            plane.ready("worker");
            let record = plane
                .records()
                .into_iter()
                .find(|r| r["pane_id_env"] == "worker")
                .unwrap();
            assert!(
                record["placement"].is_null() || record["placement"]["runs_in"] == "local",
                "{record}"
            );
            ok_cli(&plane.cli(
                "worker",
                &[
                    "work-done",
                    "--task-id",
                    &id,
                    "--task",
                    "local move complete",
                ],
                false,
                false,
            ));
        }
        let old = plane.ready("worker");
        mail_team(&plane, "substrate", true);
        assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
        if available {
            std::fs::remove_file(plane.root.path().join("ready-worker.json")).unwrap();
            delegate_mail(&plane, "MOVE-SUBSTRATE-2662");
            assert_ne!(plane.ready("worker")["agent"], old["agent"]);
            let record = plane
                .records()
                .into_iter()
                .find(|r| r["pane_id_env"] == "worker")
                .unwrap();
            assert_eq!(record["placement"]["runs_in"], "substrate", "{record}");
        } else {
            let result = plane.cli(
                "orchestrator",
                &["delegate", "--to", "worker", "--task", "CANNOT-PLACE-2662"],
                false,
                false,
            );
            assert!(
                plane.present(&old),
                "an unplaceable Substrate move must preserve the predecessor: {result}"
            );
            // The task is not delivered (the respawn failed before any
            // replacement started), so `delegate` fails and says why.
            assert_ne!(result["code"], 0, "an undelivered task fails: {result}");
            assert!(
                result["stderr"].as_str().unwrap().contains("runs_in"),
                "the failure names the placement: {result}"
            );
            assert!(
                pane_messages(&plane, "worker").is_empty(),
                "the task was not delivered: {result}"
            );
            ok_cli(&plane.cli("worker", &["roles"], false, false));
            assert_eq!(plane.ready("worker")["agent"], old["agent"]);
        }
    }
}

/// Scenario: A worker placed by runs_in sends a short message back to its local orchestrator with the real inbox send CLI. The successful reply must name a message whose complete content is queued for that orchestrator.
#[spec("substrate/commands/001")]
#[test]
fn commands_001_answered_actor_mail_still_reaches_the_local_orchestrator() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    plane.placed("actor-sender", "substrate", None);
    let result = plane.cli(
        "actor-sender",
        &[
            "inbox",
            "send",
            "--pane",
            "orchestrator",
            "--text",
            "ANSWERED-MAIL-2662",
        ],
        false,
        false,
    );
    ok_cli(&result);
    assert!(
        pane_messages(&plane, "orchestrator")
            .iter()
            .any(|m| m.to_string().contains("ANSWERED-MAIL-2662")),
        "{result}"
    );
}

/// Scenario: A local orchestrator delegates to a Substrate worker already idling in the real Claude native waiter. The waiter receives the task without terminal typing, and submitting its complete notification commits that same delivery once.
#[spec("inbox/cli/002")]
#[test]
fn inbox_cli_002_substrate_native_wait_hands_then_commits_without_typing() {
    // The local path is the control for this exact stand-in and real CLI.
    let local = direct_plane();
    mail_team(&local, "local", false);
    start_mail_team(&local);
    native_wait(&local, None);
    let local_id = delegate_mail(&local, "LOCAL-NATIVE-CONTROL-2662");
    let local_result = local.reply("worker");
    assert_eq!(local_result["code"], 2, "local control: {local_result}");
    assert!(local_result["stderr"].as_str().unwrap().contains(&local_id));
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    native_wait(&plane, None);
    let id = delegate_mail(&plane, "NATIVE-CONTENT-2662");
    let received = plane.reply("worker");
    assert_eq!(
        received["code"], 2,
        "native waiter must hand the block to Claude: {received}"
    );
    let text = received["stderr"].as_str().unwrap();
    assert!(
        text.contains("NATIVE-CONTENT-2662")
            && text.contains(&format!("message {id} delivery 1.1")),
        "{received}"
    );
    mail_state(&plane, "worker", &id, "fetched");
    assert!(
        !plane.root.path().join("typed-worker").exists(),
        "native mail must never type in the terminal"
    );
    let payload = json!({"hook_event_name":"UserPromptSubmit","session_id":plane.ready("worker")["session"],
        "prompt":format!("<task-notification><system-reminder>Stop hook blocking error from command inbox wait: {text}</system-reminder></task-notification>")});
    let committed = plane.probe(
        "worker",
        json!({"args":["hook","--agent","claude-code"],"stdin":payload.to_string()}),
    );
    ok_cli(&committed);
    mail_state(&plane, "worker", &id, "acknowledged");
    assert_eq!(mail_message(&plane, "worker", &id)["deliveries"], 1);
}

/// Scenario: A Substrate worker runs plain inbox fetch for a delegated task. Printing its complete framed body must settle the task as acknowledged using host-side receipt evidence, with no degraded spool warning.
#[spec("inbox/cli/001")]
#[test]
fn inbox_cli_001_substrate_fetch_settles_with_real_receipt_evidence() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    let id = delegate_mail(&plane, "FETCH-CONTENT-2662");
    let result = plane.cli("worker", &["inbox", "fetch"], false, false);
    ok_cli(&result);
    assert!(
        result["stdout"]
            .as_str()
            .unwrap()
            .contains("FETCH-CONTENT-2662"),
        "{result}"
    );
    assert!(
        !result.to_string().contains("spool is not open"),
        "remote fetch needs host-attested evidence: {result}"
    );
    mail_state(&plane, "worker", &id, "acknowledged");
    assert_eq!(mail_message(&plane, "worker", &id)["deliveries"], 1);
}

/// Scenario: A local receiver and a Substrate receiver each lose a grant before it reaches their native waiter, with the Substrate link cut at that boundary. Neither prints task bytes or falsely acknowledges the task; after Idle and the normal receipt hold, a fresh waiter receives one complete copy, whose actual submission acknowledges it without a duplicate fetch.
#[spec("substrate/mail/001")]
#[test]
fn mail_001_cut_before_handover_does_not_commit_or_duplicate() {
    for placement in ["local", "substrate"] {
        let plane = direct_plane();
        mail_team(&plane, placement, false);
        start_mail_team(&plane);
        native_wait(&plane, Some("grant"));
        let id = delegate_mail(&plane, "NOT-HANDED-CONTENT-2662");
        assert!(
            common::wait_for_path(
                &plane.root.path().join("boundary-worker.json"),
                substrate::LIMIT
            ),
            "{placement}: waiter must reach the real grant boundary"
        );
        let host = (placement == "substrate").then(|| mail_host(&plane));
        if let Some(host) = &host {
            substrate::cut(host);
        }
        std::fs::write(plane.root.path().join("release-worker"), "release").unwrap();
        let lost = plane.reply("worker");
        assert!(
            !lost.to_string().contains("NOT-HANDED-CONTENT-2662"),
            "{placement}: nothing was handed: {lost}"
        );
        let held = mail_message(&plane, "worker", &id);
        assert_eq!(held["state"], "fetched", "{placement}: {held}");
        assert_eq!(held["deliveries"], 1, "{placement}: {held}");
        if let Some(host) = &host {
            substrate::restore(host);
        }
        // A once-waiter's issued attempt can still be possessed while the
        // turn is busy. Local mail recovers after Idle plus ack_wait, rather
        // than immediately after the socket that lost the grant closes.
        assert_eq!(plane.probe("worker", json!({"idle":true}))["idle"], true);
        native_wait(&plane, None);
        let reply = plane.root.path().join("reply-worker.json");
        assert!(
            !common::wait_until(std::time::Duration::from_secs(1), || reply.is_file()),
            "{placement}: a fresh waiter must respect the local receipt hold"
        );
        assert_ne!(mail_message(&plane, "worker", &id)["state"], "acknowledged");
        // This is a receipt-recovery wait, not a child-startup wait. The
        // normal 60-second ack_wait needs its own bounded allowance.
        assert!(
            common::wait_for_path(&reply, std::time::Duration::from_secs(75)),
            "{placement}: no recovery after Idle and ack_wait: {}",
            mail_message(&plane, "worker", &id)
        );
        let retry = plane.reply("worker");
        assert_eq!(retry["code"], 2, "{placement}: {retry}");
        let text = retry["stderr"].as_str().unwrap();
        assert_eq!(
            text.matches("NOT-HANDED-CONTENT-2662").count(),
            1,
            "{placement}: {retry}"
        );
        assert!(
            text.contains(&format!("message {id} delivery 1.2")),
            "{placement}: {retry}"
        );
        mail_state(&plane, "worker", &id, "fetched");
        // deliveries counts issued attempts: the lost grant and the one
        // actual handover. Only the latter printed any task content.
        assert_eq!(mail_message(&plane, "worker", &id)["deliveries"], 2);
        let payload = json!({"hook_event_name":"UserPromptSubmit","session_id":plane.ready("worker")["session"],
            "prompt":format!("<task-notification><system-reminder>Stop hook blocking error from command inbox wait: {text}</system-reminder></task-notification>")});
        ok_cli(&plane.probe(
            "worker",
            json!({"args":["hook","--agent","claude-code"],"stdin":payload.to_string()}),
        ));
        mail_state(&plane, "worker", &id, "acknowledged");
        let again = plane.cli("worker", &["inbox", "fetch"], false, false);
        ok_cli(&again);
        assert!(
            !again.to_string().contains("NOT-HANDED-CONTENT-2662"),
            "{placement}: no duplicate: {again}"
        );
        assert_eq!(mail_message(&plane, "worker", &id)["deliveries"], 2);
        assert!(!plane.root.path().join("typed-worker").exists());
    }
}

/// Scenario: A Substrate fetch prints the task whole, then its socket's committed control is held while the host link is cut. After reconnect the deck must recover the host's durable receipt independently of that lost control, acknowledge once, and never hand a second copy to a fresh fetch.
#[spec("substrate/mail/001")]
#[test]
fn mail_001_cut_after_handover_recovers_host_receipt_without_redelivery() {
    local_receipt_boundary_control("commit");
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    let id = delegate_mail(&plane, "UNCERTAIN-CONTENT-2662");
    plane.enqueue(
        "worker",
        json!({"args":["inbox","fetch"],"async":true,"mail_proxy":"commit"}),
    );
    assert!(
        common::wait_for_path(
            &plane.root.path().join("boundary-worker.json"),
            substrate::LIMIT
        ),
        "fetch must reach its real committed control; result: {:?}; receipt reply: {:?}",
        std::fs::read_to_string(plane.root.path().join("reply-worker.json")),
        std::fs::read_to_string(plane.root.path().join("mail-answer-worker.json"))
    );
    let host = mail_host(&plane);
    substrate::cut(&host);
    std::fs::write(plane.root.path().join("release-worker"), "release").unwrap();
    let result = plane.reply("worker");
    assert!(
        result["stdout"]
            .as_str()
            .unwrap()
            .contains("UNCERTAIN-CONTENT-2662"),
        "the task was actually handed: {result}"
    );
    substrate::restore(&host);
    mail_state(&plane, "worker", &id, "acknowledged");
    let again = plane.cli("worker", &["inbox", "fetch"], false, false);
    assert!(
        !again.to_string().contains("UNCERTAIN-CONTENT-2662"),
        "no duplicate: {again}"
    );
    assert_eq!(mail_message(&plane, "worker", &id)["deliveries"], 1);
}

/// Scenario: Delegate a task whose final sentinel lies beyond the spill threshold to a worker placed in Substrate. Its fetch must carry the full content inline or reference a copy under that actor's own home, rather than asking it to open the deck machine's project path.
#[spec("substrate/mail/002")]
#[test]
fn mail_002_long_task_is_content_or_an_actor_local_copy() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    let body = format!(
        "LONG-TASK-2662:{}:LONG-TASK-END-2662",
        "mail-content-".repeat(800)
    );
    delegate_mail(&plane, &body);
    let result = plane.cli("worker", &["inbox", "fetch"], false, false);
    ok_cli(&result);
    let text = result["stdout"].as_str().unwrap();
    assert!(
        !text.contains(plane.repo.to_str().unwrap()),
        "an actor must never be told to read a deck-machine path: {result}"
    );
    if !text.contains("LONG-TASK-END-2662") {
        let host = mail_host(&plane);
        let prefix = host.join("home").to_string_lossy().into_owned();
        let start = text
            .find(&prefix)
            .unwrap_or_else(|| panic!("the full task must be inline or actor-local: {result}"));
        let path = text[start..]
            .lines()
            .next()
            .unwrap()
            .trim_end_matches(['.', '`', ' ']);
        let contents = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("actor-local task copy {path}: {e}"));
        assert!(
            contents.contains(&body),
            "the actor-local copy must preserve the complete task"
        );
    }
}

/// Scenario: A Substrate worker writes a long report into a task file in its own home, then passes that file to work-done for a delegated task. The local orchestrator must receive all the report content, inline or in a readable daemon-local copy, without needing a path inside the actor.
#[spec("substrate/mail/002")]
#[test]
fn mail_002_actor_task_file_returns_the_complete_long_report() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    let id = delegate_mail(&plane, "REPORT-TASK-2662");
    let body = format!(
        "LONG-REPORT-2662:{}:LONG-REPORT-END-2662",
        "report-content-".repeat(800)
    );
    let result = plane.probe("worker", json!({"args":["work-done","--task-id",id,"--task-file","@actor-task"],"task_content":body}));
    ok_cli(&result);
    let reports: Vec<_> = pane_messages(&plane, "orchestrator")
        .into_iter()
        .filter(|m| m["provenance"]["task_id"] == id)
        .collect();
    assert_eq!(reports.len(), 1, "one correlated report: {reports:?}");
    let report = &reports[0];
    let text = report["text"].as_str().unwrap();
    if !text.contains("LONG-REPORT-END-2662") {
        let relative = ".dot-agent-deck/work-done-worker.md";
        let saved = report["spill_path"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                assert!(
                    text.contains(relative),
                    "long report must name readable content: {report}"
                );
                plane.repo.join(relative)
            });
        let host = mail_host(&plane);
        assert!(
            !saved.starts_with(host),
            "the local orchestrator cannot read an actor path: {report}"
        );
        assert!(
            std::fs::read_to_string(&saved).unwrap().contains(&body),
            "the local report copy preserves all content"
        );
    }
}

/// Scenario: A Substrate worker's Claude waiter is armed, then the orchestrator delegates a task far longer than a waiter hand-over. The waiter's block must name a copy of the whole task in the worker's own home, which already holds it when the block arrives, and never a path on the deck's machine.
#[spec("substrate/mail/003")]
#[test]
fn substrate_mail_003_a_long_task_through_the_waiter_names_a_copy_in_the_agents_home() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    native_wait(&plane, None);
    let body = format!(
        "LONG-WAIT-2662:{}:LONG-WAIT-END-2662",
        "waiter-content-".repeat(1500)
    );
    let id = delegate_mail(&plane, &body);
    let received = plane.reply("worker");
    assert_eq!(received["code"], 2, "the waiter hands a block: {received}");
    let text = received["stderr"].as_str().unwrap();
    assert!(
        text.contains(&format!("message {id} delivery 1.1")),
        "{received}"
    );
    assert!(
        !text.contains("LONG-WAIT-END-2662"),
        "the task is longer than a waiter hand-over: {received}"
    );
    assert!(
        !text.contains(plane.repo.to_str().unwrap()),
        "an actor is never told to read a deck-machine path: {received}"
    );
    let home = mail_host(&plane).join("home");
    let prefix = home.to_string_lossy().into_owned();
    let start = text
        .find(&prefix)
        .unwrap_or_else(|| panic!("the block names a copy in the agent's home: {received}"));
    let path = text[start..]
        .split_whitespace()
        .next()
        .unwrap()
        .trim_end_matches(['.', '`']);
    let contents = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("the copy {path} is there when the block arrives: {e}"));
    assert!(contents.contains(&body), "the copy holds the whole task");
}

/// Scenario: A Substrate worker's Claude waiter takes a short task, is armed again, and the orchestrator runs the real `delegate --addendum` with text far longer than a waiter hand-over. The waiter's block for the addendum must name a copy of the whole addendum in the worker's own home, already there when the block arrives, and never a path on the deck's machine.
#[spec("substrate/mail/020")]
#[test]
fn substrate_mail_020_a_long_addendum_through_the_waiter_names_a_copy_in_the_agents_home() {
    let plane = direct_plane();
    mail_team(&plane, "substrate", false);
    start_mail_team(&plane);
    native_wait(&plane, None);
    let task = delegate_mail(&plane, "SHORT-TASK-2662-ADDENDUM");
    let taken = plane.reply("worker");
    assert_eq!(taken["code"], 2, "the waiter hands the task: {taken}");
    assert!(
        taken["stderr"]
            .as_str()
            .unwrap()
            .contains(&format!("message {task} delivery 1.1")),
        "{taken}"
    );
    // The stand-in's mail proxy is a socket named for its phase's first
    // letter, left in place after the first waiter's, so the second waiter
    // takes a proxy of another name; any phase but `grant` and `commit` only
    // observes.
    native_wait(&plane, Some("rearm"));
    let body = format!(
        "LONG-ADDENDUM-2662:{}:LONG-ADDENDUM-END-2662",
        "addendum-content-".repeat(1400)
    );
    let added = plane.cli(
        "orchestrator",
        &["delegate", "--to", "worker", "--addendum", "--task", &body],
        false,
        false,
    );
    ok_cli(&added);
    let id = pane_messages(&plane, "worker")
        .last()
        .expect("the addendum is queued")["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(id, task, "the addendum is a message of its own: {added}");
    let received = plane.reply("worker");
    assert_eq!(received["code"], 2, "the waiter hands a block: {received}");
    let text = received["stderr"].as_str().unwrap();
    assert!(
        text.contains(&format!("message {id} delivery 1.1")),
        "{received}"
    );
    assert!(
        !text.contains("LONG-ADDENDUM-END-2662"),
        "the addendum is longer than a waiter hand-over: {received}"
    );
    assert!(
        !text.contains(plane.repo.to_str().unwrap()),
        "an actor is never told to read a deck-machine path: {received}"
    );
    let home = mail_host(&plane).join("home");
    let prefix = home.to_string_lossy().into_owned();
    let start = text
        .find(&prefix)
        .unwrap_or_else(|| panic!("the block names a copy in the agent's home: {received}"));
    let path = text[start..]
        .split_whitespace()
        .next()
        .unwrap()
        .trim_end_matches(['.', '`']);
    let contents = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("the copy {path} is there when the block arrives: {e}"));
    assert!(
        contents.contains(&body),
        "the copy holds the whole addendum"
    );
    assert!(
        contents.contains(&format!("This adds to task {task}")),
        "the copy is the addendum's own message, naming its task"
    );
}

fn mail_editor(placement: &str) -> (common::DaemonProc, inbox::Pane) {
    // Status comes from the test process, as in the existing synthetic
    // doorbell tests. Readiness/mode evidence is never supplied by it.
    let daemon = inbox::daemon_unbound(&[("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")]);
    std::fs::write(daemon.home.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\ncommand='cat'\nstart=true\n[[orchestrations.roles]]\nname='worker'\ncommand='cat'\nclear=false\nruns_in='{placement}'\n"
    )).unwrap();
    daemon.approve_project_trust(&daemon.home);
    let mut membership = team_role("worker", 1);
    membership["orchestration_cwd"] = json!(daemon.home);
    let pane = inbox::pane_with(
        &daemon,
        "worker",
        json!({"tab_membership":membership,"agent_type":"claude_code"}),
    );
    let rows = inbox::attach(&daemon, json!({"op":"list-agents"}));
    let worker = rows["agent_records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == pane.agent)
        .unwrap();
    if placement == "substrate" {
        assert_eq!(worker["placement"]["runs_in"], "substrate", "{worker}");
    }
    (daemon, pane)
}

/// Scenario: With no native waiter, queue mail for a runs_in-placed Substrate editor before it reports Idle. Unknown status must suppress automatic typing; once Idle and a fresh clean raw prompt are attested, the host must allow one fixed doorbell carrying no task body, just as in the local control.
#[spec("inbox/doorbell/001")]
#[test]
fn doorbell_001_substrate_needs_fresh_clean_host_evidence() {
    for placement in ["local", "substrate"] {
        let (daemon, pane) = mail_editor(placement);
        let id = inbox::enqueue(&daemon, &pane, "DO-NOT-TYPE-TASK-BODY-2662");
        inbox::unchanged(&pane, std::time::Duration::from_millis(1000));
        inbox::state(&daemon, &pane, &id, "queued");
        inbox::status(&daemon, &pane, "idle", "claude_code");
        assert!(
            common::wait_until(substrate::LIMIT, || inbox::bytes(&pane)
                .windows(id.len())
                .any(|part| part == id.as_bytes())),
            "{placement}: fresh host-attested clean prompt must receive the fixed doorbell; received={:?}; grid={}",
            inbox::bytes(&pane),
            inbox::screen(&daemon, &pane)
        );
        let bytes = String::from_utf8(inbox::bytes(&pane)).unwrap();
        assert!(
            !bytes.contains("DO-NOT-TYPE-TASK-BODY-2662"),
            "doorbell must not carry task content: {bytes}"
        );
        assert_eq!(
            bytes.matches(&id).count(),
            1,
            "one doorbell for the queued task: {bytes}"
        );
        assert!(
            bytes.contains("inbox fetch"),
            "fixed fetch doorbell: {bytes}"
        );
        inbox::state(&daemon, &pane, &id, "queued");
    }
}

/// Scenario: Type a human draft into the established local editor and a runs_in-placed Substrate editor, then queue mail while each is Idle and has no waiter. Both must keep the task queued and preserve exactly the draft bytes, without typing a doorbell or task body.
#[spec("inbox/doorbell/010")]
#[test]
fn doorbell_010_substrate_human_draft_keeps_mail_queued() {
    for placement in ["local", "substrate"] {
        let (daemon, pane) = mail_editor(placement);
        let _human = inbox::input(&daemon, &pane, "HUMAN-DRAFT-2662");
        inbox::status(&daemon, &pane, "idle", "claude_code");
        let id = inbox::enqueue(&daemon, &pane, "DO-NOT-TYPE-TASK-BODY-2662");
        inbox::unchanged(&pane, std::time::Duration::from_millis(1200));
        assert_eq!(
            inbox::bytes(&pane),
            b"HUMAN-DRAFT-2662",
            "{placement}: preserve the human draft"
        );
        inbox::state(&daemon, &pane, &id, "queued");
    }
}

#[cfg(target_os = "linux")]
/// Count of the doorbell lines for `id` in what the stand-in received.
fn doorbell_lines(pane: &inbox::Pane, id: &str) -> usize {
    String::from_utf8_lossy(&inbox::bytes(pane))
        .matches(id)
        .count()
}

/// Scenario: Queue mail for a runs_in-placed Substrate editor whose agent host holds every answer to the deck's terminal-mode question past the freshness bound, then report Idle. Nothing is typed while every answer is stale; once the host answers promptly again, one fixed doorbell arrives.
#[spec("substrate/doorbell/001")]
#[test]
#[cfg(target_os = "linux")]
fn substrate_doorbell_001_a_stale_host_mode_answer_keeps_the_doorbell_shut() {
    let (daemon, pane) = mail_editor("substrate");
    let host = substrate::host_dir(&daemon.home, "worker");
    let delay = host.join(dot_agent_deck::agent_host::E2E_MODE_DELAY_FILE);
    std::fs::write(&delay, "1700").unwrap();
    let id = inbox::enqueue(&daemon, &pane, "DO-NOT-TYPE-TASK-BODY-2662");
    inbox::status(&daemon, &pane, "idle", "claude_code");
    inbox::unchanged(&pane, std::time::Duration::from_millis(4000));
    assert!(
        inbox::bytes(&pane).is_empty(),
        "a stale answer must keep the doorbell shut: {:?}",
        String::from_utf8_lossy(&inbox::bytes(&pane))
    );
    inbox::state(&daemon, &pane, &id, "queued");
    std::fs::remove_file(&delay).unwrap();
    assert!(
        common::wait_until(substrate::LIMIT, || doorbell_lines(&pane, &id) > 0),
        "a fresh answer releases the doorbell; received={:?}; grid={}",
        String::from_utf8_lossy(&inbox::bytes(&pane)),
        inbox::screen(&daemon, &pane)
    );
    assert_eq!(doorbell_lines(&pane, &id), 1);
}

#[cfg(target_os = "linux")]
/// Put the terminal `pid` reads (its standard input, a PTY slave) in cooked
/// mode with echo, as an agent running a line editor would.
fn make_cooked(pid: u32) {
    use std::os::fd::AsRawFd;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/proc/{pid}/fd/0"))
        .expect("the stand-in's terminal");
    // SAFETY: a zeroed `termios` is a valid out-parameter, and `tty` stays
    // open across both calls.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::tcgetattr(tty.as_raw_fd(), &mut termios) }, 0);
    termios.c_lflag |= libc::ICANON | libc::ECHO;
    assert_eq!(
        unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &termios) },
        0
    );
}

/// Scenario: Switch the terminal of a local stand-in editor and of a runs_in-placed Substrate one to cooked mode with echo, then queue mail and report Idle. Neither editor receives a doorbell or the task body while its terminal stays cooked, and the task stays queued.
#[spec("substrate/doorbell/002")]
#[test]
#[cfg(target_os = "linux")]
fn substrate_doorbell_002_a_cooked_echoing_terminal_keeps_the_doorbell_shut() {
    for placement in ["local", "substrate"] {
        let (daemon, pane) = mail_editor(placement);
        make_cooked(pane.pid);
        let id = inbox::enqueue(&daemon, &pane, "DO-NOT-TYPE-TASK-BODY-2662");
        inbox::status(&daemon, &pane, "idle", "claude_code");
        inbox::unchanged(&pane, std::time::Duration::from_millis(3000));
        assert!(
            inbox::bytes(&pane).is_empty(),
            "{placement}: a cooked terminal must keep the doorbell shut: {:?}",
            String::from_utf8_lossy(&inbox::bytes(&pane))
        );
        inbox::state(&daemon, &pane, &id, "queued");
    }
}

/// Scenario: A runs_in-placed Substrate editor's agent host writes the keystrokes it receives but holds back its report that it wrote them. Queue mail and report Idle; once the doorbell line has shown in the editor for longer than the deck waits before pressing Enter, cut the link before the host reports the write. After the link and the report are released, the line was never submitted, the deck types no second doorbell, and the task stays queued.
#[spec("substrate/doorbell/003")]
#[test]
#[cfg(target_os = "linux")]
fn substrate_doorbell_003_a_cut_before_the_host_confirms_the_ring_neither_retypes_nor_delivers() {
    let (daemon, pane) = mail_editor("substrate");
    let host = substrate::host_dir(&daemon.home, "worker");
    let hold = host.join(dot_agent_deck::agent_host::E2E_HOLD_INPUT_DONE_FILE);
    std::fs::write(&hold, "hold").unwrap();
    let id = inbox::enqueue(&daemon, &pane, "DO-NOT-TYPE-TASK-BODY-2662");
    inbox::status(&daemon, &pane, "idle", "claude_code");
    assert!(
        common::wait_until(substrate::LIMIT, || doorbell_lines(&pane, &id) > 0),
        "the doorbell line reaches the editor; received={:?}; grid={}",
        String::from_utf8_lossy(&inbox::bytes(&pane)),
        inbox::screen(&daemon, &pane)
    );
    // Long enough for an attempt that trusted the write alone to press
    // Enter (150 ms after the line), and shorter than the second the deck
    // waits for the host's report of the write.
    inbox::unchanged(&pane, std::time::Duration::from_millis(600));
    substrate::cut(&host);
    // Past the attempt's three-second deadline, so it ends while cut.
    inbox::unchanged(&pane, std::time::Duration::from_secs(4));
    substrate::restore(&host);
    std::fs::remove_file(&hold).unwrap();
    inbox::unchanged(&pane, std::time::Duration::from_millis(3000));
    let bytes = String::from_utf8_lossy(&inbox::bytes(&pane)).into_owned();
    assert_eq!(
        bytes.matches(&id).count(),
        1,
        "never typed again: {bytes:?}"
    );
    assert!(!bytes.contains('\r'), "never submitted: {bytes:?}");
    assert!(!bytes.contains("DO-NOT-TYPE-TASK-BODY-2662"), "{bytes:?}");
    inbox::state(&daemon, &pane, &id, "queued");
}

/// Scenario: A client starts a role of a team whose project config says runs_in = "substrate" for it, with no test placement switch in its start. The daemon reads the config and starts that role in an actor, while the orchestrator the same client starts stays local.
#[spec("substrate/placement/003")]
#[test]
fn placement_003_a_clients_start_of_a_configured_role_runs_in_substrate() {
    let plane = direct_plane();
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=false\nruns_in='substrate'\ncommand={}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone())
    )).unwrap();
    for (index, role) in ["orchestrator", "worker"].into_iter().enumerate() {
        let mut membership = team_role(role, index);
        membership["orchestration_cwd"] = json!(plane.repo);
        let reply = plane.person(json!({"op":"start-agent", "command":plane.command,
            "cwd":plane.repo, "display_name":role, "agent_type":"claude_code",
            "rows":50, "cols":220, "env":[["DOT_AGENT_DECK_PANE_ID",role]],
            "tab_membership":membership}));
        assert_eq!(reply["ok"], true, "{role} start: {reply}");
        plane.ready(role);
    }
    let records = plane.records();
    let placement = |pane: &str| {
        records
            .iter()
            .find(|r| r["pane_id_env"] == pane)
            .map(|r| r["placement"].clone())
            .expect("the role is listed")
    };
    assert_eq!(
        placement("worker")["runs_in"],
        "substrate",
        "the config's runs_in places a client-started role: {records:?}"
    );
    let orchestrator = placement("orchestrator");
    assert!(
        orchestrator.is_null() || orchestrator["runs_in"] == "local",
        "a role without runs_in stays local: {orchestrator}"
    );
}

/// Scenario: On a deck with no Substrate settings, an orchestrator runs pane spawn for a role whose config says runs_in = "substrate", and a client starts the same role. Both fail with a message naming runs_in, and no worker pane starts on the deck's machine.
#[spec("substrate/placement/003")]
#[test]
fn placement_003_a_configured_role_never_starts_locally_without_substrate() {
    let plane = Plane::with_client(|_| "client.sock".into(), &[]);
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nclear=true\nruns_in='substrate'\ncommand={}\n",
        toml::Value::String(plane.command.clone()), toml::Value::String(plane.command.clone())
    )).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let spawned = plane.cli("orchestrator", &["pane", "spawn", "worker"], false, false);
    assert_ne!(spawned["code"], 0, "pane spawn must fail: {spawned}");
    assert!(
        spawned.to_string().contains("runs_in"),
        "the failure names runs_in: {spawned}"
    );
    let mut membership = team_role("worker", 1);
    membership["orchestration_cwd"] = json!(plane.repo);
    let started = plane.person(json!({"op":"start-agent", "command":plane.command,
        "cwd":plane.repo, "display_name":"worker", "agent_type":"claude_code",
        "rows":50, "cols":220, "env":[["DOT_AGENT_DECK_PANE_ID","worker"]],
        "tab_membership":membership}));
    assert_ne!(
        started["ok"], true,
        "a client start must be refused: {started}"
    );
    assert!(
        started.to_string().contains("runs_in"),
        "the refusal names runs_in: {started}"
    );
    let workers: Vec<_> = plane
        .records()
        .into_iter()
        .filter(|r| r["tab_membership"]["role_name"] == "worker")
        .collect();
    assert!(
        workers.is_empty(),
        "no worker starts on the deck's machine: {workers:?}"
    );
}

/// Scenario: A deck advertises role placement on its Hello. A client then starts a worker role whose config does not parse, starts it expecting Substrate while the config says local, and starts it expecting local while the config says Substrate. Each start is refused with the reason and no worker starts on the deck's machine; the same start expecting the config's own local placement runs locally.
#[spec("substrate/placement/004")]
#[test]
fn placement_004_a_role_start_refuses_an_unread_or_disagreeing_placement() {
    let plane = Plane::with_client(|_| "client.sock".into(), &[]);
    let hello = plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}));
    assert!(
        hello["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == "substrate-role-placement")),
        "the deck advertises role placement: {hello}"
    );
    let config = |worker_in: &str| {
        format!(
            "[[orchestrations]]\nname='control-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={cmd}\n[[orchestrations.roles]]\nname='worker'\nclear=false\nruns_in='{worker_in}'\ncommand={cmd}\n",
            cmd = toml::Value::String(plane.command.clone())
        )
    };
    let start = |expected: Option<&str>| {
        let mut membership = team_role("worker", 1);
        membership["orchestration_cwd"] = json!(plane.repo);
        let mut request = json!({"op":"start-agent", "command":plane.command,
            "cwd":plane.repo, "display_name":"worker", "agent_type":"claude_code",
            "rows":50, "cols":220, "env":[["DOT_AGENT_DECK_PANE_ID","worker"]],
            "tab_membership":membership});
        if let Some(expected) = expected {
            request["runs_in"] = json!(expected);
        }
        plane.person(request)
    };
    let workers = || {
        plane
            .records()
            .into_iter()
            .filter(|r| r["tab_membership"]["role_name"] == "worker")
            .count()
    };
    let config_path = plane.repo.join(".dot-agent-deck.toml");

    std::fs::write(&config_path, "[[orchestrations]\nname='control-team'\n").unwrap();
    let refused = start(None);
    assert_ne!(refused["ok"], true, "an unread config refuses: {refused}");
    assert!(
        refused.to_string().contains("could not be read"),
        "the refusal says the placement could not be read: {refused}"
    );

    std::fs::write(&config_path, config("local")).unwrap();
    let refused = start(Some("substrate"));
    assert_ne!(
        refused["ok"], true,
        "a config moved to local refuses: {refused}"
    );
    assert!(
        refused.to_string().contains("where this start expected it"),
        "{refused}"
    );

    std::fs::write(&config_path, config("substrate")).unwrap();
    let refused = start(Some("local"));
    assert_ne!(
        refused["ok"], true,
        "a config moved to Substrate refuses: {refused}"
    );
    assert_eq!(workers(), 0, "no refused start runs a worker");

    std::fs::write(&config_path, config("local")).unwrap();
    let started = start(Some("local"));
    assert_eq!(
        started["ok"], true,
        "the config's own placement starts: {started}"
    );
    plane.ready("worker");
    let worker = plane
        .records()
        .into_iter()
        .find(|r| r["tab_membership"]["role_name"] == "worker")
        .expect("the worker is listed");
    assert!(
        worker["placement"].is_null() || worker["placement"]["runs_in"] == "local",
        "{worker}"
    );
}

/// Scenario: An actor runs dispatch with no directory argument from an unrelated actor-local working directory. The daemon must cut the local unit from that pane's recorded project, and the unit's real work-done CLI must return its result to the actor's inbox.
#[spec("substrate/commands/002")]
#[test]
fn commands_002_actor_dispatch_uses_recorded_project_and_returns_its_result() {
    let plane = direct_plane();
    plane.placed("actor-dispatcher", "substrate", None);
    let actor_cwd = plane.root.path().join("actor-only-directory");
    std::fs::create_dir(&actor_cwd).unwrap();
    let reply = plane.probe(
        "actor-dispatcher",
        json!({
            "args":["dispatch", "actor-unit-2662", "--single", "--command", plane.command,
                "--agent", "claude", "--task", "ACTOR-DISPATCH-TASK-2662"], "cwd":actor_cwd
        }),
    );
    assert_eq!(
        reply["code"], 0,
        "dispatch from an actor must use its daemon-recorded project, not its actor-local cwd: {reply}"
    );
    let unit = RefCell::new(None);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *unit.borrow_mut() = plane.records().into_iter().find(|r| {
                r["pane_id_env"] != "actor-dispatcher"
                    && r["cwd"]
                        .as_str()
                        .is_some_and(|p| p.ends_with("repo-dispatch-actor-unit-2662"))
            });
            unit.borrow().is_some()
        }),
        "a successful dispatch must create its unit from the recorded project: {reply}"
    );
    let unit = unit.into_inner().unwrap();
    assert!(
        unit["placement"].is_null() || unit["placement"]["runs_in"] == "local",
        "{unit}"
    );
    let unit_pane = unit["pane_id_env"].as_str().unwrap();
    plane.ready(unit_pane);
    ok_cli(&plane.cli(
        unit_pane,
        &[
            "work-done",
            "--done",
            "--task",
            "ACTOR-DISPATCH-RESULT-2662",
        ],
        false,
        false,
    ));
    assert!(
        common::wait_until(common::child_boot_budget(), || pane_messages(
            &plane,
            "actor-dispatcher"
        )
        .iter()
        .any(|m| m.to_string().contains("ACTOR-DISPATCH-RESULT-2662"))),
        "the unit's result must reach the actor caller's inbox"
    );
}

/// Scenario: A local orchestrator delegates to a worker, first locally and then on a direct agent host. The worker runs the real task-scoped work-done CLI, which confirms the task and sends one correlated report to its orchestrator, allowing a follow-up delegation.
#[spec("orchestration/work-done/033")]
#[test]
fn work_done_033_substrate_worker_reports_its_delegated_task() {
    for placement in ["local", "substrate"] {
        let plane = direct_plane();
        placed_team(&plane, "local", placement);
        let delegated = plane.cli(
            "orchestrator",
            &["delegate", "--to", "worker", "--task", "ACTOR-TASK-2662"],
            false,
            false,
        );
        ok_cli(&delegated);
        let task = RefCell::new(None);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *task.borrow_mut() = pane_messages(&plane, "worker")
                    .into_iter()
                    .find(|m| m.to_string().contains("ACTOR-TASK-2662"));
                task.borrow().is_some()
            }),
            "delegation must reach the {placement} worker: {delegated}"
        );
        let task = task.into_inner().unwrap();
        let id = task["id"].as_str().expect("delegated task id");
        let reported = plane.cli(
            "worker",
            &["work-done", "--task-id", id, "--task", "ACTOR-REPORT-2662"],
            false,
            false,
        );
        assert_eq!(
            reported["code"], 0,
            "{placement} task-scoped report must succeed: {reported}"
        );
        assert_eq!(
            reported["stdout"],
            format!("Reported task {id} to the orchestrator.\n")
        );
        let reports: Vec<_> = pane_messages(&plane, "orchestrator")
            .into_iter()
            .filter(|m| m["provenance"]["task_id"] == id)
            .collect();
        assert_eq!(
            reports.len(),
            1,
            "exactly one correlated report: {reports:?}"
        );
        assert_eq!(reports[0]["provenance"]["kind"], "task");
        assert!(reports[0].to_string().contains("ACTOR-REPORT-2662"));
        ok_cli(&plane.cli(
            "orchestrator",
            &["delegate", "--to", "worker", "--task", "FOLLOW-UP-2662"],
            false,
            false,
        ));
        assert!(
            pane_messages(&plane, "worker")
                .iter()
                .any(|m| m.to_string().contains("FOLLOW-UP-2662")),
            "accepted report must release the worker's commission"
        );
    }
}

/// Scenario: An orchestrator runs the real delegate CLI first in a local pane and then in a direct agent host. Each successful CLI response must correspond to exactly one task in the local worker's inbox, attributed to that orchestrator.
#[spec("orchestration/delegate/001")]
#[test]
fn delegate_001_substrate_orchestrator_reaches_a_local_worker() {
    for placement in ["local", "substrate"] {
        let plane = direct_plane();
        placed_team(&plane, placement, "local");
        let reply = plane.cli(
            "orchestrator",
            &[
                "delegate",
                "--to",
                "worker",
                "--task",
                "ACTOR-DELEGATE-2662",
            ],
            false,
            false,
        );
        ok_cli(&reply);
        let messages = RefCell::new(Vec::new());
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *messages.borrow_mut() = pane_messages(&plane, "worker")
                    .into_iter()
                    .filter(|m| m.to_string().contains("ACTOR-DELEGATE-2662"))
                    .collect();
                !messages.borrow().is_empty()
            }),
            "{placement} delegate reported success but reached no worker: {reply}"
        );
        let messages = messages.into_inner();
        assert_eq!(messages.len(), 1, "one task: {messages:?}");
        assert_eq!(
            messages[0]["from"]["pane_id"], "orchestrator",
            "{messages:?}"
        );
    }
}

/// Scenario: A pane on a direct agent host sends addressed requests claiming a local sibling's pane, its token, or both, including after a follow-on Hello. The daemon must refuse and leave the recipient's inbox unchanged, and the real delegate CLI with those foreign claims must exit nonzero even when the hook connection closes without an answer; the sibling's own CLI remains able to send.
#[spec("control-plane/origin/005")]
#[test]
fn control_plane_origin_005_actor_cannot_claim_a_siblings_identity() {
    let plane = direct_plane();
    let sibling = plane.start("sibling", false);
    let actor = plane.placed("actor-sender", "substrate", None);
    for ready in [&sibling, &actor] {
        assert!(
            ready["capability"].as_str().is_some_and(|s| !s.is_empty()),
            "the identity control needs a real fixture token"
        );
    }
    plane.start("recipient", false);
    ok_cli(&plane.cli(
        "sibling",
        &[
            "inbox",
            "send",
            "--pane",
            "recipient",
            "--text",
            "SIBLING-CONTROL-2662",
        ],
        false,
        false,
    ));
    let before = pane_messages(&plane, "recipient");
    for (pane, token) in [
        ("sibling", &actor["capability"]),
        ("actor-sender", &sibling["capability"]),
        ("sibling", &sibling["capability"]),
    ] {
        for follow_on in [false, true] {
            let mut probe = json!({"kind":KIND_REQ,"response_kind":KIND_RESP,
                "body":{"op":"addressed-message","address":{"pane":"recipient"},
                "caller":{"pane_id":pane,"token":token},"body":"FORGED-ACTOR-MESSAGE-2662"}});
            if follow_on {
                probe["hello"] =
                    json!({"op":"hello","client_version":PROTOCOL_VERSION,"follow_on":true});
            }
            let reply = plane.probe("actor-sender", probe);
            assert_eq!(
                reply["body"]["ok"], false,
                "foreign actor identity must receive an explicit refusal, follow_on={follow_on}: {reply}"
            );
            assert!(
                reply["body"]["error"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                "clear refusal: {reply}"
            );
            let after = pane_messages(&plane, "recipient");
            assert_eq!(
                after.iter().map(|m| &m["id"]).collect::<Vec<_>>(),
                before.iter().map(|m| &m["id"]).collect::<Vec<_>>(),
                "a refused actor command changes no mail"
            );
        }
        let reply = plane.probe(
            "actor-sender",
            json!({
                "args":["delegate", "--to", "sibling", "--task", "FOREIGN-CLI-2662"],
                "env":{"DOT_AGENT_DECK_PANE_ID":pane, "DOT_AGENT_DECK_PANE_CAPABILITY":token}
            }),
        );
        assert!(
            reply["code"].as_i64().is_some_and(|c| c != 0),
            "a foreign-identity actor CLI must fail even when the link closes without an answer: {reply}"
        );
        assert!(
            !pane_messages(&plane, "sibling")
                .iter()
                .any(|m| m.to_string().contains("FOREIGN-CLI-2662")),
            "the refused CLI reaches no sibling"
        );
    }
}

/// Scenario: An agent on a direct host tries dispatch and target discovery with a daemon-local directory, then tries to author a schedule. Each CLI must fail with an actor-specific explanation, leaving that repository's configuration and the daemon's agent list unchanged.
#[spec("control-plane/refuse/001")]
#[test]
fn control_plane_refuse_001_actor_paths_and_schedule_authoring_are_refused() {
    let plane = direct_plane();
    plane.placed("actor-sender", "substrate", None);
    let config = plane.repo.join(".dot-agent-deck.toml");
    std::fs::write(&config, "# daemon-local sentinel\n").unwrap();
    let actor_home = PathBuf::from(
        std::fs::read_to_string(plane.root.path().join("state/sd/actor-sender.current")).unwrap(),
    )
    .join("home");
    let actor_schedules = actor_home.join(".config/dot-agent-deck/schedules.toml");
    assert!(!actor_schedules.exists(), "schedule fixture starts empty");
    let before = plane.records();
    let requests = [
        vec![
            "dispatch",
            "actor-path-2662",
            "--single",
            "--dir",
            plane.repo.to_str().unwrap(),
            "--task",
            "must not run",
        ],
        vec![
            "dispatch",
            "--list-targets",
            "--dir",
            plane.repo.to_str().unwrap(),
        ],
        vec![
            "schedule",
            "add",
            "--name",
            "actor-schedule-2662",
            "--command",
            "cat",
            "--cron",
            "0 0 0 1 1 * 2099",
            "--working-dir",
            plane.repo.to_str().unwrap(),
            "--prompt",
            "must not run",
            "--enabled",
            "true",
        ],
    ];
    let mut failures = Vec::new();
    for args in requests {
        let reply = plane.cli("actor-sender", &args, false, false);
        let explanation = format!("{} {}", reply["stdout"], reply["stderr"]).to_lowercase();
        if !reply["code"].as_i64().is_some_and(|c| c != 0)
            || !(explanation.contains("substrate") || explanation.contains("actor"))
            || !explanation.contains(if args[0] == "schedule" {
                "schedule"
            } else {
                "--dir"
            })
        {
            failures.push(format!("{args:?}: {reply}"));
        }
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "# daemon-local sentinel\n",
            "actor authoring must not write daemon-local config"
        );
        assert_eq!(
            plane.records().len(),
            before.len(),
            "refused paths start no unit"
        );
        assert!(
            !actor_schedules.exists(),
            "refused actor schedule authoring must create no schedule file; CLI: {reply}"
        );
    }
    assert!(
        failures.is_empty(),
        "actor-only restrictions need explicit CLI refusals:\n{}",
        failures.join("\n")
    );
}

/// Scenario: An agent in a Substrate actor runs `schedule list`, which must fail saying schedules are kept on the deck's machine instead of printing the actor's own empty list. With its link to the deck cut, or the deck's daemon paused, its `schedule run-now` and `schedule reload` must each fail within thirty seconds rather than wait for an answer that does not come.
#[spec("substrate/commands/004")]
#[test]
fn commands_004_actor_schedule_reads_are_refused_or_bounded() {
    let plane = direct_plane();
    plane.placed("actor-scheduler", "substrate", None);
    let listed = plane.cli("actor-scheduler", &["schedule", "list"], false, false);
    let explanation = format!("{} {}", listed["stdout"], listed["stderr"]).to_lowercase();
    assert!(
        listed["code"].as_i64().is_some_and(|c| c != 0)
            && explanation.contains("schedule")
            && (explanation.contains("substrate") || explanation.contains("actor")),
        "an actor's schedule list must be refused with an actor explanation: {listed}"
    );
    drop(plane);
    let mut failures = Vec::new();
    for offline in [true, false] {
        let plane = direct_plane();
        plane.placed("actor-scheduler", "substrate", None);
        let paused = if offline {
            let host = PathBuf::from(
                std::fs::read_to_string(plane.root.path().join("state/sd/actor-scheduler.current"))
                    .unwrap(),
            );
            substrate::cut(&host);
            None
        } else {
            Some(PausedDaemon::new(plane.daemon.pid()))
        };
        for args in [
            vec!["schedule", "run-now", "--name", "actor-run-now-2662"],
            vec!["schedule", "reload"],
        ] {
            let began = std::time::Instant::now();
            plane.enqueue("actor-scheduler", json!({"args":args}));
            let answered = common::wait_until(std::time::Duration::from_secs(30), || {
                plane
                    .root
                    .path()
                    .join("reply-actor-scheduler.json")
                    .is_file()
            });
            if !answered {
                failures.push(format!(
                    "cut={offline}, {args:?}: no answer within thirty seconds"
                ));
                break;
            }
            let reply = plane.reply("actor-scheduler");
            eprintln!(
                "cut={offline}, args={args:?}, elapsed={:?}, result={reply}",
                began.elapsed()
            );
            let stdout = reply["stdout"].as_str().unwrap_or_default().to_lowercase();
            if !reply["code"].as_i64().is_some_and(|c| c != 0)
                || began.elapsed() >= std::time::Duration::from_secs(30)
                || stdout.contains("ran ")
                || stdout.contains("reloaded")
            {
                failures.push(format!("cut={offline}, {args:?}: {reply}"));
            }
        }
        drop(paused);
    }
    assert!(
        failures.is_empty(),
        "an actor's schedule run-now and reload must fail within a bounded wait when the deck cannot answer:\n{}",
        failures.join("\n")
    );
}

/// Scenario: A direct-host agent runs daemon stop --force before the person has granted consent. It must fail with the pending-consent message, register the question under that remote pane, and leave the isolated daemon and agent alive.
#[spec("control-plane/refuse/002")]
#[test]
fn control_plane_refuse_002_actor_stop_asks_the_person_without_signalling() {
    let plane = direct_plane();
    let actor = plane.placed("actor-stopper", "substrate", None);
    let reply = plane.cli(
        "actor-stopper",
        &["daemon", "stop", "--force"],
        false,
        false,
    );
    assert!(
        reply["code"].as_i64().is_some_and(|c| c != 0),
        "stop needs consent: {reply}"
    );
    assert!(
        reply["stderr"]
            .as_str()
            .is_some_and(|s| s.contains(STOP_PENDING_UNATTACHED)),
        "the actor must take the consent path: {reply}"
    );
    let pending = stop_pending(&plane);
    assert_eq!(
        pending["pane_id"], actor["pane"],
        "the consent asker is the link's pane"
    );
    assert_eq!(
        plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
        true
    );
    assert!(
        plane.present(&actor),
        "a pending stop leaves the actor running"
    );
}

/// Scenario: Cut an orchestrator's direct-host link and run its delegate CLI while the daemon cannot be reached. The command must finish within a bounded wait with a nonzero result and no success claim, and the worker must have no task at that point.
#[spec("substrate/commands/001")]
#[test]
fn commands_001_disconnected_actor_delegate_never_reports_success() {
    let plane = direct_plane();
    placed_team(&plane, "substrate", "local");
    let pointer = plane.root.path().join("state/sd/orchestrator.current");
    let host = PathBuf::from(std::fs::read_to_string(pointer).unwrap());
    substrate::cut(&host);
    let began = std::time::Instant::now();
    let reply = plane.cli(
        "orchestrator",
        &[
            "delegate",
            "--to",
            "worker",
            "--task",
            "UNREACHABLE-DELEGATE-2662",
        ],
        false,
        false,
    );
    assert!(
        began.elapsed() < std::time::Duration::from_secs(30),
        "an unreachable command must have a bounded wait: {reply}"
    );
    assert!(
        reply["code"].as_i64().is_some_and(|c| c != 0),
        "an unreachable actor command must exit nonzero, never claim delivery: {reply}"
    );
    assert!(
        !format!("{} {}", reply["stdout"], reply["stderr"])
            .to_lowercase()
            .contains("delegated"),
        "an unreachable delegate must not claim delivery: {reply}"
    );
    assert!(
        !pane_messages(&plane, "worker")
            .iter()
            .any(|m| m.to_string().contains("UNREACHABLE-DELEGATE-2662"))
    );
}

/// Scenario: A worker receives a real delegated task, then its actor link is cut or the isolated daemon is paused. Its task-scoped work-done must finish within thirty seconds with a nonzero result and no successful delivery claim while no daemon answer is possible.
#[spec("substrate/commands/001")]
#[test]
fn commands_001_unanswered_actor_work_done_never_claims_success() {
    assert_unanswered_actor_command(0);
}

/// Scenario: A worker's actor link is cut or the isolated daemon is paused before it sends mail. Its real inbox send CLI must finish within thirty seconds with a nonzero result and no successful delivery claim while no daemon answer is possible.
#[spec("substrate/commands/001")]
#[test]
fn commands_001_unanswered_actor_mail_never_claims_success() {
    assert_unanswered_actor_command(1);
}

/// Scenario: A worker's actor link is cut or the isolated daemon is paused before it publishes a card. Its real card publish CLI must finish within thirty seconds with a nonzero result and no successful publication claim while no daemon answer is possible.
#[spec("substrate/commands/001")]
#[test]
fn commands_001_unanswered_actor_cards_never_claim_success() {
    assert_unanswered_actor_command(2);
}

fn assert_unanswered_actor_command(command_index: usize) {
    let mut failures = Vec::new();
    for offline in [true, false] {
        let plane = direct_plane();
        placed_team(&plane, "local", "substrate");
        ok_cli(&plane.cli(
            "orchestrator",
            &["delegate", "--to", "worker", "--task", "OFFLINE-TASK-2662"],
            false,
            false,
        ));
        let task = pane_messages(&plane, "worker")
            .into_iter()
            .find(|m| m.to_string().contains("OFFLINE-TASK-2662"))
            .expect("the worker has a real task");
        let task_id = task["id"].as_str().unwrap();
        let before = pane_messages(&plane, "orchestrator");
        let paused = if offline {
            let host = PathBuf::from(
                std::fs::read_to_string(plane.root.path().join("state/sd/worker.current")).unwrap(),
            );
            substrate::cut(&host);
            None
        } else {
            Some(PausedDaemon::new(plane.daemon.pid()))
        };
        let commands = [
            vec![
                "work-done",
                "--task-id",
                task_id,
                "--task",
                "OFFLINE-REPORT-2662",
            ],
            vec![
                "inbox",
                "send",
                "--pane",
                "orchestrator",
                "--text",
                "OFFLINE-MAIL-2662",
            ],
            vec![
                "card",
                "publish",
                "--status",
                "working",
                "--summary",
                "OFFLINE-CARD-2662",
                "--json",
            ],
        ];
        let args = &commands[command_index];
        {
            let began = std::time::Instant::now();
            plane.enqueue("worker", json!({"args":args}));
            let answered = common::wait_until(std::time::Duration::from_secs(30), || {
                plane.root.path().join("reply-worker.json").is_file()
            });
            assert!(
                answered,
                "actor CLI must return within thirty seconds; cut={offline}, args={args:?}"
            );
            let reply = plane.reply("worker");
            eprintln!(
                "cut={offline}, args={args:?}, elapsed={:?}, result={reply}",
                began.elapsed()
            );
            let stdout = reply["stdout"].as_str().unwrap_or_default().to_lowercase();
            if !reply["code"].as_i64().is_some_and(|c| c != 0)
                || began.elapsed() >= std::time::Duration::from_secs(30)
                || stdout.contains("reported task")
                || stdout.contains("delivered")
                || stdout.contains("published")
                || stdout.contains("\"ok\":true")
            {
                failures.push(format!("cut={offline}, args={args:?}: {reply}"));
            }
        }
        drop(paused);
        if offline {
            let after = pane_messages(&plane, "orchestrator");
            assert_eq!(
                after.iter().map(|m| &m["id"]).collect::<Vec<_>>(),
                before.iter().map(|m| &m["id"]).collect::<Vec<_>>(),
                "an offline actor command must have delivered no mail at that point"
            );
        }
    }
    assert!(
        failures.is_empty(),
        "unanswered actor commands must fail without claiming delivery:\n{}",
        failures.join("\n")
    );
}

fn assert_directory_keys(reply: &Value) {
    let response_keys = ["ok", "error", "agent_records", "orchestration_roles"];
    for (key, value) in reply.as_object().unwrap() {
        assert!(
            response_keys.contains(&key.as_str()),
            "agent directory has a non-allowlisted response key {key}: {value}"
        );
    }
    let record_keys = ["id", "pane_id_env", "display_name", "cwd", "tab_membership"];
    for record in reply["agent_records"].as_array().unwrap() {
        for (key, value) in record.as_object().unwrap() {
            assert!(
                record_keys.contains(&key.as_str()),
                "agent directory has a non-allowlisted record key {key}: {value}"
            );
        }
    }
}

/// Scenario: A pane helper connects and passes its socket descriptor to its parent, then exits and is reaped before StopAgent, a raw permission answer and shutdown are sent. Both an already accepted connection and a connection queued while the daemon is stopped must refuse, preserving the victim and daemon; macOS may ask the person on queued shutdown only when the daemon logged the live holder's pid, distinct from the reaped connector's pid, as that pane's connection. An outside person's accepted descriptor handoff can stop a separate victim.
#[spec("control-plane/origin/001")]
#[test]
fn control_plane_origin_001_exited_connector_cannot_turn_into_a_client() {
    let mut failures = Vec::new();
    for accepted in [true, false] {
        for operation in ["stop-agent", "answer-agent-permission", "shutdown"] {
            let plane = Plane::new();
            let holder = plane.start("handoff", false);
            let target = plane.start("handoff-victim", false);
            let request = handoff_request(&plane, operation, &target, accepted);
            let reaped = plane.root.path().join("reaped-handoff.json");
            let paused = (!accepted).then(|| PausedDaemon::new(plane.daemon.pid()));
            plane.enqueue("handoff", request);
            assert!(
                common::wait_until(common::child_boot_budget(), || reaped.is_file()),
                "SCM_RIGHTS helper must exit and be reaped before the guarded frame"
            );
            drop(paused);
            let reply = plane.reply("handoff");
            if reply["handoff_hello"]["caller_class"] != "agent" {
                failures.push(format!("Hello on transferred fd must classify the pane or exited peer as agent; accepted_before_reap={accepted}: {}", reply["handoff_hello"]));
            }
            let expected = if accepted && operation == "shutdown" {
                STOP_PENDING_UNATTACHED
            } else {
                REFUSED
            };
            // Permit macOS's live-holder result only with daemon-side evidence
            // that this connection used the holder, not the reaped connector.
            let macos_holder_refusal = cfg!(target_os = "macos")
                && !accepted
                && operation == "shutdown"
                && reply["body"]["error"] == STOP_PENDING_UNATTACHED
                && {
                    let connector: Value =
                        serde_json::from_slice(&std::fs::read(&reaped).unwrap()).unwrap();
                    let holder_pid = holder["pid"].as_u64().unwrap().to_string();
                    holder["pid"] != connector["pid"]
                        && common::wait_until(common::child_boot_budget(), || {
                            placement_lines(&plane).iter().any(|fields| {
                                fields.get("peer_pid") == Some(&holder_pid)
                                    && fields.get("endpoint").map(String::as_str) == Some("client")
                                    && fields.get("caller_class").map(String::as_str)
                                        == Some("agent_pane")
                                    && fields.get("pane").map(String::as_str) == Some("handoff")
                            })
                        })
                };
            if reply["kind"] != KIND_RESP
                || reply["body"]["ok"] != false
                || (reply["body"]["error"] != expected && !macos_holder_refusal)
            {
                failures.push(format!("exited connector must receive an agent refusal; accepted_before_reap={accepted} operation={operation}: {reply}; holder={holder}; connector={}; placements={:?}", std::fs::read_to_string(&reaped).unwrap(), placement_lines(&plane)));
                continue;
            }
            assert!(
                plane.present(&target),
                "descriptor handoff must not stop another pane"
            );
            assert_eq!(
                plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
                true
            );
            let answers = plane
                .root
                .path()
                .join("state/agent-permissions/answers.json");
            if answers.is_file() {
                let answers: Value =
                    serde_json::from_slice(&std::fs::read(answers).unwrap()).unwrap();
                assert!(
                    answers["decks"][stop_deck_key(&plane)].is_null(),
                    "a refused raw permission answer must store no deck entry"
                );
            }
        }
    }
    let plane = Plane::new();
    let target = plane.start("person-handoff-victim", false);
    let output = std::process::Command::new("python3")
        .arg(plane.root.path().join("probe.py"))
        .arg(plane.root.path())
        .arg(common::contained_deck_binary())
        .arg("person-handoff")
        .arg(handoff_request(&plane, "stop-agent", &target, true).to_string())
        .env("DOT_AGENT_DECK_PANE_ID", "person-control")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "person handoff: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        reply["body"]["ok"], true,
        "person's accepted fd retains client authority: {reply}"
    );
    assert!(!plane.present(&target));
    assert!(
        failures.is_empty(),
        "exited connector gate failures:\n{}",
        failures.join("\n")
    );
}

/// The `attach caller placed` lines in `plane`'s deck log, as their
/// `key=value` fields, with string values unquoted.
fn placement_lines(plane: &Plane) -> Vec<std::collections::HashMap<String, String>> {
    let log = std::fs::read_to_string(plane.root.path().join(DECK_LOG)).unwrap_or_default();
    log.lines()
        .filter_map(|line| line.split_once("attach caller placed ").map(|(_, f)| f))
        .map(|fields| {
            let mut parsed = std::collections::HashMap::new();
            let mut rest = fields;
            while let Some((key, after)) = rest.split_once('=') {
                let (value, next) = match after.strip_prefix('"') {
                    Some(quoted) => {
                        let end = quoted.find('"').unwrap_or(quoted.len());
                        (&quoted[..end], quoted.get(end + 1..).unwrap_or(""))
                    }
                    None => after.split_once(' ').unwrap_or((after, "")),
                };
                parsed.insert(key.trim().to_string(), value.to_string());
                rest = next.trim_start();
            }
            parsed
        })
        .collect()
}

/// Scenario: Start an agent stand-in and have it run `roles` through the agent socket, then send a person's Hello on the client socket from the test process. The deck log must carry an "attach caller placed" line for each connection: the agent's names the agent endpoint, the class agent_pane and its pane, and the person's names the client endpoint, the class client, no pane and the test process's pid.
#[spec("control-plane/origin/004")]
#[test]
fn control_plane_origin_004_each_attach_connection_logs_its_placement() {
    let plane = Plane::new();
    plane.start("placed-agent", false);
    ok_cli(&plane.cli("placed-agent", &["roles"], true, false));
    assert_eq!(
        plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
        true
    );
    let me = std::process::id().to_string();
    let found = RefCell::new(Vec::new());
    let wanted = |lines: &[std::collections::HashMap<String, String>]| {
        let agent = lines.iter().any(|f| {
            f.get("endpoint").map(String::as_str) == Some("agent")
                && f.get("caller_class").map(String::as_str) == Some("agent_pane")
                && f.get("pane").map(String::as_str) == Some("placed-agent")
                && f.get("peer_pid")
                    .is_some_and(|pid| pid.parse::<u32>().is_ok())
        });
        let person = lines.iter().any(|f| {
            f.get("endpoint").map(String::as_str) == Some("client")
                && f.get("caller_class").map(String::as_str) == Some("client")
                && f.get("pane").map(String::as_str) == Some("unknown")
                && f.get("peer_pid") == Some(&me)
        });
        agent && person
    };
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *found.borrow_mut() = placement_lines(&plane);
            wanted(&found.borrow())
        }),
        "the deck log must place the agent's and the person's connections: {:#?}",
        found.borrow()
    );
}

fn handoff_request(plane: &Plane, operation: &str, target: &Value, accepted: bool) -> Value {
    let body = if operation == "answer-agent-permission" {
        json!({"op":operation,"request_id":"no-pending-part-a-request","key":"stop-deck","allow":true})
    } else {
        json!({"op":"stop-agent","id":target["agent"]})
    };
    let mut request = json!({"endpoint":plane.daemon.attach_socket,"handoff":true,
        "accept_before_reap":accepted,"handshake":{"op":"hello","client_version":PROTOCOL_VERSION,"follow_on":true},
        "kind":KIND_REQ,"response_kind":KIND_RESP,"body":body});
    if operation == "shutdown" {
        request["kind"] = json!(KIND_SHUTDOWN);
        request.as_object_mut().unwrap().remove("body");
        // Hello uses REQ even when the subsequent frame is shutdown.
        request["handshake_kind"] = json!(KIND_REQ);
    }
    request
}

struct PausedDaemon(u32);

impl PausedDaemon {
    fn new(pid: u32) -> Self {
        // SAFETY: this is the exact daemon child held by this fixture.
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGSTOP) }, 0);
        // waitid with WNOWAIT observes the stop without consuming Child's exit.
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        // SAFETY: info points at valid writable storage and pid is our child.
        assert_eq!(
            unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    info.as_mut_ptr(),
                    libc::WSTOPPED | libc::WNOWAIT,
                )
            },
            0
        );
        Self(pid)
    }
}

impl Drop for PausedDaemon {
    fn drop(&mut self) {
        // SAFETY: release our fixture's stopped daemon, including on panic.
        unsafe {
            libc::kill(self.0 as libc::pid_t, libc::SIGCONT);
        }
    }
}

/// Scenario: Start a second daemon whose client endpoint is the first daemon's live agent endpoint. Startup must report address in use, preserve the original socket inode, and leave the first daemon's agent listener restricting client-only reads.
#[spec("control-plane/lifecycle/001")]
#[test]
fn control_plane_lifecycle_001_client_cannot_replace_live_agent_listener() {
    let plane = Plane::new();
    let protected = agent_socket(&plane.daemon.attach_socket);
    assert!(
        protected.exists(),
        "daemon must bind its agent listener before accepting panes"
    );
    assert_collision(
        &plane,
        &protected,
        &plane.root.path().join("second-hook.sock"),
        &protected,
    );
    let reply = common::attach_request_on(&protected, &AttachRequest::ListOutcomes).unwrap();
    assert_eq!(reply.error.as_deref(), Some(REFUSED));
}

/// Scenario: A daemon uses a client socket whose name is another daemon's derived agent path. The second daemon must fail instead of replacing that client listener, and the original client socket and Hello response remain intact.
#[spec("control-plane/lifecycle/001")]
#[test]
fn control_plane_lifecycle_001_agent_cannot_replace_live_client_listener() {
    let plane = Plane::with_client_name("collision-agent.sock");
    assert_collision(
        &plane,
        &plane.root.path().join("collision.sock"),
        &plane.root.path().join("second-hook.sock"),
        &plane.daemon.attach_socket,
    );
    assert_eq!(
        plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
        true
    );
    // Review (Qodo 7): the failed startup had bound its client socket before
    // the agent bind failed; it closes it and removes its path.
    assert!(
        !plane.root.path().join("collision.sock").exists(),
        "a failed startup must not leave its client socket behind"
    );
}

/// Scenario: Start a daemon whose client socket path is exactly as long as a Unix socket address can be, so its `-agent` sibling would not fit. The deck must still start, and an agent pane's DOT_AGENT_DECK_ATTACH_SOCKET must name a short agent socket in the per-user endpoint directory, which refuses a client-only read.
#[spec("control-plane/lifecycle/004")]
#[test]
fn control_plane_lifecycle_004_a_client_path_at_the_limit_gets_a_short_agent_endpoint() {
    // `sun_path` less its NUL: 107 bytes on Linux, 103 on macOS.
    let limit = if cfg!(target_os = "linux") { 107 } else { 103 };
    let temp = common::harness_tempdir().unwrap();
    let tmpdir = temp.path().to_str().unwrap().to_string();
    let plane = Plane::with_client(
        |root| {
            let room = limit - root.as_os_str().len() - 1 - ".sock".len();
            format!("{}.sock", "c".repeat(room))
        },
        &[("TMPDIR", &tmpdir)],
    );
    let client = &plane.daemon.attach_socket;
    assert_eq!(client.as_os_str().len(), limit, "{}", client.display());
    assert!(
        agent_socket(client).as_os_str().len() > limit,
        "the sibling would not fit"
    );
    assert_eq!(
        plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
        true,
        "the deck started on a client path at the limit"
    );
    let agent = plane.start("long-path-agent", false);
    let endpoint = PathBuf::from(agent["attach"].as_str().expect("the pane's attach socket"));
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    assert_eq!(
        endpoint.parent(),
        Some(temp.path().join(format!("dot-agent-deck-{uid}")).as_path()),
        "the agent endpoint falls back to the per-user directory: {}",
        endpoint.display()
    );
    assert!(
        endpoint.as_os_str().len() <= limit,
        "{}",
        endpoint.display()
    );
    // PR #2733 review R6: `<16 hex>-agent.sock`, or, where a long TMPDIR
    // leaves no room for that, as many of those digits as fit (at least six)
    // and `.sock`.
    let name = endpoint
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let hex = |digits: &str| digits.bytes().all(|b| b.is_ascii_hexdigit());
    let short_name = name
        .strip_suffix("-agent.sock")
        .is_some_and(|digits| digits.len() == 16 && hex(digits))
        || name
            .strip_suffix(".sock")
            .is_some_and(|digits| (6..=16).contains(&digits.len()) && hex(digits));
    assert!(
        short_name,
        "not a short agent endpoint name: {}",
        endpoint.display()
    );
    let reply = common::attach_request_on(&endpoint, &AttachRequest::ListOutcomes)
        .expect("the short agent endpoint listens");
    assert_eq!(reply.error.as_deref(), Some(REFUSED));
}

/// Scenario: Start a daemon whose hook path equals its own derived agent path. It must fail with address in use before accepting either endpoint, rather than unlinking its hook listener to bind the agent listener.
#[spec("control-plane/lifecycle/001")]
#[test]
fn control_plane_lifecycle_001_self_collision_refuses_before_unlink() {
    let plane = Plane::new();
    let client = plane.root.path().join("self.sock");
    let hook = agent_socket(&client);
    let mut child = CollisionDaemon::start(&plane, &client, &hook);
    child.assert_addr_in_use(&hook);
}

fn assert_collision(plane: &Plane, client: &Path, hook: &Path, protected: &Path) {
    use std::os::unix::fs::MetadataExt;
    let before = std::fs::metadata(protected).unwrap();
    let mut child = CollisionDaemon::start(plane, client, hook);
    child.assert_addr_in_use(protected);
    let after =
        std::fs::metadata(protected).expect("collision must preserve the live listener's pathname");
    assert_eq!(
        (after.dev(), after.ino()),
        (before.dev(), before.ino()),
        "collision must never replace a live listener's inode"
    );
}

struct CollisionDaemon {
    child: std::process::Child,
    log: PathBuf,
}

impl CollisionDaemon {
    fn start(plane: &Plane, client: &Path, hook: &Path) -> Self {
        use std::os::unix::process::CommandExt;
        let home = plane.root.path().join("collision-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = home.join("startup.log");
        let child = std::process::Command::new(common::contained_deck_binary())
            .args(["daemon", "serve"])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("DOT_AGENT_DECK_SOCKET", hook)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", client)
            .env("DOT_AGENT_DECK_STATE_DIR", home.join("state"))
            .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
            .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
            .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "300")
            .envs(common::config_containment_env())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .process_group(0)
            .spawn()
            .unwrap();
        Self { child, log }
    }

    fn assert_addr_in_use(&mut self, path: &Path) {
        let exited = {
            let child = RefCell::new(&mut self.child);
            common::wait_until(common::child_boot_budget(), || {
                child.borrow_mut().try_wait().unwrap().is_some()
            })
        };
        let log = std::fs::read_to_string(&self.log).unwrap();
        assert!(
            exited,
            "colliding daemon must fail startup with AddrInUse naming {}; daemon stayed running: {log}",
            path.display()
        );
        assert!(
            !self.child.wait().unwrap().success(),
            "collision must exit nonzero: {log}"
        );
        assert!(
            (log.contains("AddrInUse") || log.to_lowercase().contains("address already in use"))
                && log.contains(path.to_str().unwrap()),
            "collision must name AddrInUse and {}: {log}",
            path.display()
        );
    }
}

impl Drop for CollisionDaemon {
    fn drop(&mut self) {
        // SAFETY: this process group belongs to the exact child held here.
        unsafe {
            libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}

/// Scenario: Unlink the daemon's agent socket while a pane is running and wait for recovery to recreate it. The rebound listener must still report an agent caller and refuse a client-only read; removing and recovering the client socket must retain client access.
#[spec("control-plane/lifecycle/002")]
#[test]
fn control_plane_lifecycle_002_recovery_keeps_each_listeners_class() {
    let plane = Plane::new();
    plane.start("recovery-agent", false);
    let agent = agent_socket(&plane.daemon.attach_socket);
    assert!(
        agent.exists(),
        "daemon must create an agent listener to recover"
    );
    std::fs::remove_file(&agent).unwrap();
    assert!(
        common::wait_until(common::child_boot_budget(), || listening(&agent)),
        "agent endpoint must recover after unlink"
    );
    let reply = common::attach_request_on(&agent, &AttachRequest::ListOutcomes).unwrap();
    assert_eq!(
        reply.error.as_deref(),
        Some(REFUSED),
        "rebound agent listener keeps its immutable class"
    );
    let hello = common::attach_request_on(
        &agent,
        &serde_json::from_value::<AttachRequest>(
            json!({"op":"hello","client_version":PROTOCOL_VERSION}),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(hello).unwrap()["caller_class"],
        "agent"
    );
    std::fs::remove_file(&plane.daemon.attach_socket).unwrap();
    assert!(
        common::wait_until(common::child_boot_budget(), || listening(
            &plane.daemon.attach_socket
        )),
        "client endpoint must recover after unlink"
    );
    let hello = plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}));
    assert_eq!(hello["caller_class"], "client");
    assert_eq!(plane.person(json!({"op":"list-outcomes"}))["ok"], true);
}

/// Scenario: Stop the fixture daemon and start a fresh daemon on the same hook and client addresses. Both endpoints must return, with client reads served on the client listener and refused on the agent listener.
#[spec("control-plane/lifecycle/003")]
#[test]
fn control_plane_lifecycle_003_restart_rebinds_both_endpoint_classes() {
    let mut plane = Plane::new();
    let endpoint = plane.daemon.attach_socket.clone();
    plane.restart();
    assert_eq!(plane.daemon.attach_socket, endpoint);
    assert_eq!(plane.person(json!({"op":"list-outcomes"}))["ok"], true);
    let agent = agent_socket(&endpoint);
    assert!(
        agent.exists(),
        "restarted daemon must restore its agent listener as well as its client listener"
    );
    let reply = common::attach_request_on(&agent, &AttachRequest::ListOutcomes).unwrap();
    assert_eq!(reply.error.as_deref(), Some(REFUSED));
}

/// A relay a pane runs: each connection to `argv[1]` is carried to
/// `argv[2]` from inside the pane's generation.
const ATTACH_RELAY_PY: &str = r#"import socket,sys,threading
srv=socket.socket(socket.AF_UNIX)
srv.bind(sys.argv[1])
srv.listen(16)
def pipe(a,b):
    while True:
        try:
            d=a.recv(65536)
        except OSError:
            d=b""
        if not d:
            try:
                b.shutdown(socket.SHUT_WR)
            except OSError:
                pass
            return
        b.sendall(d)
while True:
    c,_=srv.accept()
    t=socket.socket(socket.AF_UNIX)
    t.connect(sys.argv[2])
    threading.Thread(target=pipe,args=(c,t),daemon=True).start()
    threading.Thread(target=pipe,args=(t,c),daemon=True).start()
"#;

fn shell_command(plane: &Plane) -> String {
    format!(
        "sh -c {}",
        quote(Path::new(&format!(
            "export CONTROL_PLANE_NO_HOOK=1; {}",
            plane.command
        )))
    )
}

fn assert_agent_pane(plane: &Plane, pane: &str) {
    let ready = plane.ready(pane);
    let reply = plane.raw(
        pane,
        &plane.daemon.attach_socket,
        json!({"op":"list-outcomes"}),
        None,
        false,
    );
    assert!(
        refused(&reply),
        "forced Agent pane must refuse client-only reads even with a shell command; pane={pane} env_endpoint={} reply={reply}",
        ready["attach"]
    );
    assert_eq!(
        ready["attach"],
        json!(agent_socket(&plane.daemon.attach_socket)),
        "forced Agent pane must receive the agent endpoint: {pane}"
    );
}

/// Scenario: A schedule runs a plain sh command which starts the synthetic probe without reporting an agent type. The fired pane must still refuse client-only commands and carry the agent endpoint because its schedule spawn fixes it as Agent.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_schedule_shell_is_forced_agent() {
    let plane = Plane::new();
    let command = shell_command(&plane);
    let added = plane.daemon.run_schedule_cli(&[
        "add",
        "--name",
        "kind-fire",
        "--command",
        &command,
        "--cron",
        "0 0 0 1 1 * 2099",
        "--working-dir",
        plane.repo.to_str().unwrap(),
        "--prompt",
        "Synthetic forced-kind schedule",
        "--enabled",
        "true",
    ]);
    assert!(
        added.status.success(),
        "schedule setup: {}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert_eq!(
        plane.person(json!({"op":"run-now","name":"kind-fire"}))["ok"],
        true
    );
    let rows = RefCell::new(Vec::new());
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *rows.borrow_mut() = plane.records();
            !rows.borrow().is_empty()
        }),
        "schedule must spawn the synthetic shell"
    );
    let rows = rows.into_inner();
    let pane = rows[0]["pane_id_env"].as_str().unwrap();
    assert_agent_pane(&plane, pane);
}

/// Scenario: An attested dispatcher launches a shell command wrapping the synthetic probe, including through macOS's /var symlink. The dispatched pane must refuse client-only reads and receive the agent endpoint, even though its executable command is sh.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_dispatch_shell_is_forced_agent() {
    let plane = Plane::new();
    plane.start("kind-dispatcher", false);
    let dir = plane.root.path().join("kind-dispatch");
    std::fs::create_dir(&dir).unwrap();
    let expected_cwd = json!(dir.canonicalize().unwrap());
    let command = shell_command(&plane);
    let reply = plane.cli(
        "kind-dispatcher",
        &[
            "dispatch",
            "kind-unit",
            "--single",
            "--dir",
            dir.to_str().unwrap(),
            "--command",
            &command,
            "--agent",
            "claude",
            "--task",
            "Wait for the synthetic probe.",
        ],
        false,
        false,
    );
    ok_cli(&reply);
    let rows = RefCell::new(Vec::new());
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *rows.borrow_mut() = plane.records();
            rows.borrow().iter().any(|r| r["cwd"] == expected_cwd)
        }),
        "dispatch must spawn its shell wrapper; expected cwd {expected_cwd}, records: {:?}",
        rows.borrow()
    );
    let rows = rows.into_inner();
    let pane = rows.iter().find(|r| r["cwd"] == expected_cwd).unwrap()["pane_id_env"]
        .as_str()
        .unwrap();
    assert_agent_pane(&plane, pane);
}

/// Scenario: A shell worker in an orchestration is restarted by its attested orchestrator through pane restart. The replacement shell must remain an Agent pane with the agent endpoint and refuse client-only commands.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_restart_role_shell_is_forced_agent() {
    let plane = Plane::new();
    let command = shell_command(&plane);
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname = 'control-team'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\ncommand = {}\n[[orchestrations.roles]]\nname = 'worker'\ncommand = {}\n",
        toml::Value::String(command.clone()), toml::Value::String(command))).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let old = plane.shell_probe("worker", Some(team_role("worker", 1)));
    std::fs::remove_file(plane.root.path().join("ready-worker.json")).unwrap();
    let reply = plane.cli(
        "orchestrator",
        &["pane", "restart", "worker", "--force"],
        false,
        false,
    );
    ok_cli(&reply);
    let fresh = plane.ready("worker");
    assert_ne!(
        fresh["agent"], old["agent"],
        "restart-role must spawn a fresh generation"
    );
    assert_agent_pane(&plane, "worker");
}

/// Scenario: An orchestration starts only its shell orchestrator, which uses pane spawn to create its declared shell worker. The new worker must receive the agent endpoint and refuse a client-only read.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_spawn_role_shell_is_forced_agent() {
    let plane = Plane::new();
    let command = shell_command(&plane);
    std::fs::write(plane.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname = 'control-team'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\ncommand = {}\n[[orchestrations.roles]]\nname = 'worker'\ncommand = {}\n",
        toml::Value::String(command.clone()), toml::Value::String(command))).unwrap();
    plane.daemon.approve_project_trust(&plane.repo);
    plane.shell_probe("orchestrator", Some(team_role("orchestrator", 0)));
    let reply = plane.cli("orchestrator", &["pane", "spawn", "worker"], false, false);
    ok_cli(&reply);
    let rows = plane.records();
    let worker = rows
        .iter()
        .find(|r| r["tab_membership"]["role_name"] == "worker")
        .expect("SpawnRole must publish the worker");
    assert_agent_pane(&plane, worker["pane_id_env"].as_str().unwrap());
}

/// The launch record whose command contains `marker`, read from the plane's
/// state directory.
fn launch_record_with(plane: &Plane, marker: &str) -> Option<Value> {
    let dir = plane.root.path().join("state").join("launch-records");
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let record: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
        record["command"]
            .as_str()
            .is_some_and(|c| c.contains(marker))
            .then_some(record)
    })
}

/// Scenario: With the lane-1 direct agent host standing in for Substrate, a person starts a plain sh command with Run in: Substrate and the same command locally. The Substrate pane receives a working actor-local endpoint that refuses client-only requests, while the local person's shell keeps the daemon's client endpoint.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_substrate_shell_is_forced_agent() {
    let plane = Plane::with_client(
        |_| "client.sock".to_string(),
        &[("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")],
    );
    let mut seen = Vec::new();
    // The actor-local endpoint serves only the running generation's
    // processes (audit M1), so the read below goes through a relay the
    // Substrate shell runs to its own endpoint, as its agent's CLI would.
    let relay_script = plane.root.path().join("attach-relay.py");
    std::fs::write(&relay_script, ATTACH_RELAY_PY).unwrap();
    let relay = plane.root.path().join("attach-relay.sock");
    for (marker, runs_in) in [
        ("kind-substrate-shell", "substrate"),
        ("kind-local-shell", "local"),
    ] {
        let file = plane.root.path().join(marker);
        let relayed = if runs_in == "substrate" {
            format!(
                "python3 -u {} {} \"$DOT_AGENT_DECK_ATTACH_SOCKET\" & ",
                quote(&relay_script),
                quote(&relay)
            )
        } else {
            String::new()
        };
        let reply = plane.person(json!({"op":"start-agent",
            "command":format!("{relayed}printf '%s' \"$DOT_AGENT_DECK_ATTACH_SOCKET\" > {}; exec cat", quote(&file)),
            "cwd":plane.repo,"runs_in":runs_in,"rows":24,"cols":80,
            "env":[["DOT_AGENT_DECK_PANE_ID",marker]]}));
        assert_eq!(reply["ok"], true, "{runs_in} start: {reply}");
        assert!(
            common::wait_until(common::child_boot_budget(), || std::fs::read(&file)
                .is_ok_and(|b| !b.is_empty())),
            "the {runs_in} shell must report its attach endpoint"
        );
        seen.push(std::fs::read_to_string(&file).unwrap());
    }
    let (substrate_attach, local_attach) = (&seen[0], &seen[1]);
    // A Substrate pane is not brought back after a restart, so it writes no
    // launch record; the local one's records its kind.
    let local = RefCell::new(None);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *local.borrow_mut() = launch_record_with(&plane, "kind-local-shell");
            local.borrow().is_some()
        }),
        "the local shell's launch record must be written"
    );
    let local = local.into_inner().unwrap();
    assert!(
        launch_record_with(&plane, "kind-substrate-shell").is_none(),
        "a Substrate pane writes no launch record"
    );
    let placed = plane
        .records()
        .into_iter()
        .find(|r| r["pane_id_env"] == "kind-substrate-shell")
        .expect("the Substrate pane is listed");
    assert_eq!(
        placed["placement"]["runs_in"], "substrate",
        "the control must really run on the agent host: {placed}"
    );
    assert_ne!(
        substrate_attach.as_str(),
        dot_agent_deck::agent_pty::UNREACHABLE_ATTACH_SOCKET,
        "an actor's agent needs a working actor-local agent endpoint"
    );
    assert_ne!(Path::new(substrate_attach), plane.daemon.attach_socket);
    assert_ne!(
        Path::new(substrate_attach),
        agent_socket(&plane.daemon.attach_socket)
    );
    let answered = RefCell::new(None);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *answered.borrow_mut() =
                common::attach_request_on(&relay, &AttachRequest::ListOutcomes).ok();
            answered.borrow().is_some()
        }),
        "the actor-local attach endpoint must answer its own agent"
    );
    let remote_read = answered.into_inner().unwrap();
    assert!(!remote_read.ok);
    assert_eq!(
        remote_read.error.as_deref(),
        Some(REFUSED),
        "actor-local endpoints retain agent authority"
    );
    assert_eq!(
        local["pane_kind"], "person-shell",
        "control: the same command started locally is a person's shell: {local}"
    );
    assert_eq!(
        Path::new(local_attach),
        plane.daemon.attach_socket.as_path(),
        "control: a person's shell keeps the client endpoint"
    );
}

/// Scenario: A person launches a dispatcher authoring seed with a plain shell command and no agent type. Its authoring spawn must still create an Agent pane which receives the restricted endpoint and refuses a client-only read.
#[spec("control-plane/kind/001")]
#[test]
fn control_plane_kind_001_authoring_shell_is_forced_agent() {
    let plane = Plane::new();
    let reply = plane.person(json!({"op":"start-agent","command":shell_command(&plane),
        "cwd":plane.repo,"authoring_kind":"dispatcher","display_name":"author-shell",
        "rows":50,"cols":220,"env":[["DOT_AGENT_DECK_PANE_ID","author-shell"]]}));
    assert_eq!(reply["ok"], true, "authoring fixture: {reply}");
    assert_agent_pane(&plane, "author-shell");
}

/// Scenario: A person opens an ordinary shell and that shell sends hooks reporting Claude Code. Its displayed type changes, but client-only reads, the deck's Substrate settings among them, still work and the shell keeps the client endpoint; an orchestration shell alongside it is restricted as Agent.
#[spec("control-plane/kind/002")]
#[test]
fn control_plane_kind_002_hook_badge_does_not_change_person_shell_kind() {
    let plane = Plane::new();
    let shell = plane.shell_probe("badge-shell", None);
    assert_eq!(shell["attach"], json!(plane.daemon.attach_socket));
    let before = plane.raw(
        "badge-shell",
        &plane.daemon.attach_socket,
        json!({"op":"list-outcomes"}),
        None,
        false,
    );
    assert_eq!(
        before["body"]["ok"], true,
        "plain person shell control: {before}"
    );
    assert_eq!(
        plane.probe("badge-shell", json!({"report_agent":true}))["reported"],
        true
    );
    assert!(
        common::wait_until(common::child_boot_budget(), || plane.records().iter().any(
            |r| r["pane_id_env"] == "badge-shell" && r["agent_type"] == "claude_code"
        )),
        "hook must visibly update the shell's displayed badge for this control"
    );
    let after = plane.raw(
        "badge-shell",
        &plane.daemon.attach_socket,
        json!({"op":"list-outcomes"}),
        None,
        false,
    );
    assert_eq!(
        after["body"]["ok"], true,
        "learning an agent badge must not restrict the person's shell: {after}"
    );
    // PRD #2662: the deck's Substrate settings are the person's, and a
    // person's own shell pane is the person (`substrate show` run there).
    let substrate = plane.raw(
        "badge-shell",
        &plane.daemon.attach_socket,
        json!({"op":"get-substrate-settings"}),
        None,
        false,
    );
    assert_eq!(
        substrate["body"]["ok"], true,
        "a person's shell must read the Substrate settings: {substrate}"
    );
    assert!(
        substrate["body"]["substrate_settings"].is_object(),
        "a person's shell gets the settings: {substrate}"
    );
    plane.shell_probe("badge-agent", Some(team_role("worker", 1)));
    assert_agent_pane(&plane, "badge-agent");
}

/// Scenario: An agent asks Hello on both endpoints and a person asks on the client endpoint. The replies identify the pane as agent and the outside caller and an ordinary shell pane as client.
#[spec("control-plane/origin/002")]
#[test]
fn control_plane_origin_002_hello_reports_caller_class_on_both_endpoints() {
    let plane = Plane::new();
    plane.start("force-agent", false);
    let mut failures = Vec::new();
    for endpoint in [
        plane.daemon.attach_socket.clone(),
        agent_socket(&plane.daemon.attach_socket),
    ] {
        let hello = plane.raw(
            "force-agent",
            &endpoint,
            json!({"op":"hello","client_version":PROTOCOL_VERSION}),
            None,
            false,
        );
        if hello["body"]["caller_class"] != "agent" {
            failures.push(format!(
                "Hello on {} must report caller_class=agent: {hello}",
                endpoint.display()
            ));
        }
    }
    let client = plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}));
    if client["caller_class"] != "client" {
        failures.push(format!(
            "outside person's Hello must report caller_class=client: {client}"
        ));
    }
    assert!(
        failures.is_empty(),
        "Hello caller-class failures:\n{}",
        failures.join("\n")
    );
    plane.shell_probe("force-person", None);
    let hello = plane.raw(
        "force-person",
        &plane.daemon.attach_socket,
        json!({"op":"hello","client_version":PROTOCOL_VERSION}),
        None,
        false,
    );
    assert_eq!(hello["body"]["caller_class"], "client");
}

/// Scenario: An outside process connects to the agent endpoint without a pane claim and tries reclaim, dismiss-all, restore, start-over and send-saved-task against genuine interrupted work or a held saved task. Each request must retain its agent-caller refusal and leave the work, panes and inbox unchanged, while the identical request on the client endpoint acts successfully.
#[spec("control-plane/origin/003")]
#[test]
fn control_plane_origin_003_external_agent_endpoint_cannot_mutate_interrupted_work() {
    for op in [
        "reclaim-interrupted",
        "dismiss-interrupted",
        "restore-interrupted",
        "start-over-interrupted",
        "send-saved-task",
    ] {
        assert_interrupted_endpoint_stays_restricted(op);
    }
}

fn outside_request(endpoint: &Path, request: &Value) -> Value {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    // This is the harness process, never a descendant of a sandbox pane.
    let mut stream = UnixStream::connect(endpoint).unwrap();
    stream
        .set_read_timeout(Some(common::child_boot_budget()))
        .unwrap();
    stream
        .set_write_timeout(Some(common::child_boot_budget()))
        .unwrap();
    let body = serde_json::to_vec(request).unwrap();
    stream.write_all(&[KIND_REQ]).unwrap();
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    stream.write_all(&body).unwrap();
    let mut header = [0; 5];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[0], KIND_RESP, "{} must answer RESP", request["op"]);
    let mut body = vec![0; u32::from_be_bytes(header[1..].try_into().unwrap()) as usize];
    stream.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn assert_interrupted_endpoint_stays_restricted(op: &str) {
    use std::os::unix::fs::PermissionsExt;

    const TASK: &str = "CONTROL-PLANE-SAVED-TASK-1886: inspect this fixture once.";
    const HOUSEKEEPING_REFUSED: &str = "Refused: this request came from an agent in a deck pane, and reclaiming or dismissing interrupted work is left to the person. Do it from the deck or from a terminal.";
    const RESTORE_REFUSED: &str = "Refused: this request came from an agent in a deck pane, and restoring agents is left to the person. Do it from the deck or from a terminal.";

    let mut plane = Plane::new();
    // A named agent executable lets the real restore command builder append
    // its normal arguments. Both names run only our credential-free Python.
    let agent = if op == "send-saved-task" {
        "devin"
    } else {
        "claude"
    };
    let executable = plane.root.path().join(agent);
    std::fs::write(
        &executable,
        format!("#!/bin/sh\n{} \"$@\"\n", plane.command),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let command = format!("exec {agent}");
    std::fs::write(plane.repo.join(".git/info/exclude"), "/.dot-agent-deck/\n").unwrap();
    plane.start("origin-dispatcher", false);
    let dispatched = plane.cli(
        "origin-dispatcher",
        &[
            "dispatch",
            "origin-unit",
            "--single",
            "--command",
            &command,
            "--agent",
            agent,
            "--task",
            TASK,
        ],
        false,
        false,
    );
    ok_cli(&dispatched);
    assert!(
        common::wait_until(common::child_boot_budget(), || plane
            .records()
            .iter()
            .any(|r| r["cwd"] != json!(plane.repo))),
        "dispatch must finish creating its worktree and agent: {dispatched}"
    );
    let unit = plane
        .records()
        .into_iter()
        .find(|r| r["cwd"] != json!(plane.repo))
        .expect("dispatch must create its worktree and agent");
    let original = plane.ready(unit["pane_id_env"].as_str().unwrap());
    let worktree = PathBuf::from(unit["cwd"].as_str().unwrap());
    let state = plane.root.path().join("state");
    let attempt = journal::wait_for(&state, "the dispatched attempt", |lines| {
        journal::attempt_of(lines, original["agent"].as_str().unwrap()).cloned()
    });
    plane.restart_with_auto_restore(if op == "send-saved-task" { "on" } else { "off" });
    let list_request = json!({"op":"list-interrupted-work", "git":false});
    let before = if op == "send-saved-task" {
        let observed = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *observed.borrow_mut() = plane.person(list_request.clone());
                observed.borrow()["interrupted_work"]["auto_restore"]["phase"] == "settled"
            }),
            "automatic start-over must settle: {}",
            observed.borrow()
        );
        observed.into_inner()
    } else {
        plane.person(list_request.clone())
    };
    let items = &before["interrupted_work"]["items"];
    let id = items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["agents"].as_array().is_some_and(|agents| {
                agents
                    .iter()
                    .any(|agent| agent["attempt"] == attempt["attempt"])
            })
        })
        .map(|item| item["id"].clone());
    let saved = before["interrupted_work"]["auto_restore"]["outcomes"]
        .as_array()
        .and_then(|outcomes| {
            outcomes
                .iter()
                .find(|o| o["attempt"] == attempt["attempt"] && o["saved_task_held"] == true)
        });
    if op == "send-saved-task" {
        assert!(
            saved.is_some(),
            "fixture must hold a real saved task: {before}"
        );
    } else {
        assert!(
            id.is_some(),
            "fixture must contain the interrupted unit: {before}"
        );
    }
    let hello = json!({"op":"hello", "client_version":PROTOCOL_VERSION});
    let agent_endpoint = agent_socket(&plane.daemon.attach_socket);
    assert_eq!(
        outside_request(&agent_endpoint, &hello)["caller_class"],
        "agent"
    );
    let client = plane.person(hello);
    assert_eq!(client["caller_class"], "client");
    let request = match op {
        "reclaim-interrupted" => json!({"op":op, "id":id.unwrap()}),
        "dismiss-interrupted" => json!({"op":op, "all":true}),
        "restore-interrupted" => {
            json!({"op":op, "id":id.unwrap(), "agents":[attempt["attempt"]], "mode":"continue"})
        }
        "start-over-interrupted" => json!({"op":op, "id":id.unwrap(), "agent":attempt["attempt"]}),
        "send-saved-task" => {
            json!({"op":op, "agent":saved.unwrap()["successor_agent"], "instance":client["instance_id"]})
        }
        _ => unreachable!(),
    };
    serde_json::from_value::<AttachRequest>(request.clone()).expect("valid person-only wire shape");
    let identities = || {
        plane
            .records()
            .into_iter()
            .map(|r| (r["id"].clone(), r["pane_id_env"].clone()))
            .collect::<Vec<_>>()
    };
    let records = identities();
    let inbox_request = json!({"op":"list-inbox", "bodies":true});
    let mail = plane.person(inbox_request.clone())["inbox_messages"].clone();
    let refused = outside_request(&agent_endpoint, &request);
    let (refusal, sentence) = match op {
        "reclaim-interrupted" => (
            &refused["interrupted_reclaim"]["refusal"],
            HOUSEKEEPING_REFUSED,
        ),
        "dismiss-interrupted" => (
            &refused["interrupted_dismiss"]["refusal"],
            HOUSEKEEPING_REFUSED,
        ),
        "restore-interrupted" => (
            &refused["interrupted_restore"]["refused"][0],
            RESTORE_REFUSED,
        ),
        "start-over-interrupted" => (
            &refused["interrupted_start_over"]["refused"],
            RESTORE_REFUSED,
        ),
        "send-saved-task" => (&Value::Null, RESTORE_REFUSED),
        _ => unreachable!(),
    };
    if op == "send-saved-task" {
        assert_eq!(
            refused["ok"], false,
            "{op} must refuse the agent endpoint: {refused}"
        );
        assert_eq!(
            refused["error"], sentence,
            "{op} must use its agent-caller refusal: {refused}"
        );
    } else {
        assert_eq!(
            refusal["reason"], "agent-caller",
            "{op} must retain accepted agent authority: {refused}"
        );
        assert_eq!(refusal["message"], sentence, "{op}: {refused}");
    }
    let after = plane.person(list_request.clone());
    assert_eq!(
        after["interrupted_work"]["items"], *items,
        "{op} must leave interrupted work listed"
    );
    assert_eq!(
        after["interrupted_work"]["auto_restore"]["outcomes"],
        before["interrupted_work"]["auto_restore"]["outcomes"],
        "{op} must leave the saved task held"
    );
    assert_eq!(identities(), records, "{op} must restore or start no pane");
    assert_eq!(
        plane.person(inbox_request.clone())["inbox_messages"],
        mail,
        "{op} must send no task"
    );
    assert!(worktree.is_dir(), "{op} must not reclaim the worktree");

    // The identical claimless request acts when accepted on the client socket.
    let control = plane.person(request);
    if op == "restore-interrupted" && control["interrupted_restore"]["restored"] == json!([]) {
        for entry in std::fs::read_dir(plane.root.path()).unwrap().flatten() {
            if entry.file_name().to_string_lossy().starts_with("ready-") {
                eprintln!(
                    "restore fixture: {}",
                    std::fs::read_to_string(entry.path()).unwrap()
                );
            }
        }
    }
    match op {
        "reclaim-interrupted" => {
            assert_eq!(
                control["interrupted_reclaim"]["verdict"], "removed",
                "client control: {control}"
            );
            assert!(!worktree.exists());
        }
        "dismiss-interrupted" => assert!(
            !control["interrupted_dismiss"]["dismissed"]
                .as_array()
                .unwrap()
                .is_empty(),
            "client control: {control}"
        ),
        "restore-interrupted" => assert_eq!(
            control["interrupted_restore"]["restored"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "client control: {control}"
        ),
        "start-over-interrupted" => assert!(
            control["interrupted_start_over"]["started"].is_object(),
            "client control: {control}"
        ),
        "send-saved-task" => {
            assert_eq!(control["ok"], true, "client control: {control}");
            assert!(
                plane.person(inbox_request).to_string().contains(TASK),
                "client must deliver the saved task"
            );
        }
        _ => unreachable!(),
    }
    eprintln!("{op}: agent endpoint refused without mutation; identical client request acted");
}

/// Scenario: An agent invokes daemon stop --force through each listener, including failed and timed-out Hello calls before consent and after Keep; each refusal leaves the daemon alive and an unchecked stop names the person's kill command. With Allow stored, a normal force stop succeeds, as does a person's plain shell without consent.
#[spec("control-plane/origin/002")]
#[test]
fn control_plane_origin_002_force_stop_never_signals_from_either_agent_address() {
    let mut failures = Vec::new();
    for via_agent in [false, true] {
        let mut plane = Plane::new();
        plane.start("force-agent", false);
        let endpoint = if via_agent {
            agent_socket(&plane.daemon.attach_socket)
        } else {
            plane.daemon.attach_socket.clone()
        };
        plane.enqueue(
            "force-agent",
            json!({"args":["daemon","stop","--force"],"endpoint":endpoint}),
        );
        let reply_path = plane.root.path().join("reply-force-agent.json");
        {
            let daemon = RefCell::new(&mut plane.daemon);
            assert!(
                common::wait_until(common::child_boot_budget(), || reply_path.is_file()
                    || !daemon.borrow_mut().is_alive_public()),
                "force probe must either reply or expose that it stopped the daemon"
            );
        }
        let alive = plane.daemon.is_alive_public();
        let reply: Value = std::fs::read(&reply_path)
            .ok()
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
            .unwrap_or_default();
        if reply["code"].as_i64().is_none_or(|code| code == 0)
            || !reply.to_string().contains(STOP_PENDING_UNATTACHED)
            || !alive
        {
            failures.push(format!("agent --force must fail with refusal and keep its daemon alive; agent_endpoint={via_agent} alive={alive}: {reply}"));
        } else {
            assert_eq!(
                plane.person(json!({"op":"hello","client_version":PROTOCOL_VERSION}))["ok"],
                true
            );
        }
        if !alive {
            continue;
        }
        let pending = stop_pending(&plane);
        for keep in [false, true] {
            if keep {
                assert_eq!(stop_answer(&plane, &pending, false)["ok"], true);
                assert_stop_permission(&plane, false);
            }
            for hello in ["fail", "delay:11000"] {
                let before = stop_hello(&plane);
                let pid = plane.daemon.pid();
                plane.enqueue(
                    "force-agent",
                    json!({"args":["daemon","stop","--force"],"endpoint":endpoint,
                        "stop_hello":hello}),
                );
                {
                    let daemon = RefCell::new(&mut plane.daemon);
                    assert!(
                        common::wait_until(
                            std::time::Duration::from_secs(10) + common::child_boot_budget(),
                            || reply_path.is_file() || !daemon.borrow_mut().is_alive_public()
                        ),
                        "unchecked force stop must reply or expose daemon exit: keep={keep} hello={hello} agent_endpoint={via_agent}"
                    );
                }
                let alive = plane.daemon.is_alive_public();
                let reply: Value = std::fs::read(&reply_path)
                    .ok()
                    .map(|bytes| serde_json::from_slice(&bytes).unwrap())
                    .unwrap_or_default();
                assert!(
                    reply["code"].as_i64().is_some_and(|code| code != 0)
                        && reply.to_string().contains(&format!("kill {pid}"))
                        && alive,
                    "unchecked agent --force must fail, name kill {pid}, and leave daemon alive: keep={keep} hello={hello} agent_endpoint={via_agent} alive={alive}: {reply}"
                );
                let after = stop_hello(&plane);
                for field in ["agent_permissions", "agent_permission_requests"] {
                    assert_eq!(
                        after[field], before[field],
                        "unchecked stop must leave consent unchanged: {field} keep={keep} hello={hello} agent_endpoint={via_agent}"
                    );
                }
            }
        }

        let mut allowed = Plane::new();
        allowed.start("force-agent", false);
        stop_ask(&allowed, "force-agent");
        assert_eq!(
            stop_answer(&allowed, &stop_pending(&allowed), true)["ok"],
            true
        );
        assert_stop_permission(&allowed, true);
        let endpoint = if via_agent {
            agent_socket(&allowed.daemon.attach_socket)
        } else {
            allowed.daemon.attach_socket.clone()
        };
        allowed.enqueue(
            "force-agent",
            json!({"args":["daemon","stop","--force"],"endpoint":endpoint}),
        );
        assert!(
            allowed.daemon.wait_for_exit(common::child_boot_budget()),
            "normal agent --force must stop after Allow: agent_endpoint={via_agent}"
        );
    }
    let mut plane = Plane::new();
    plane.shell_probe("force-person", None);
    plane.enqueue("force-person", json!({"args":["daemon","stop","--force"]}));
    let daemon = RefCell::new(&mut plane.daemon);
    assert!(
        common::wait_until(common::child_boot_budget(), || !daemon
            .borrow_mut()
            .is_alive_public()),
        "person's plain shell must still force stop its daemon"
    );
    assert!(
        failures.is_empty(),
        "force-stop guard failures:\n{}",
        failures.join("\n")
    );
}

/// Scenario: Local panes on both endpoints and a pane on a direct agent host send a message to a standalone pane. The recipient's inbox must show the message attributed to the actual sending pane after its real CLI reports success.
#[spec("orchestration/address/006")]
#[test]
fn orchestration_address_006_agent_endpoint_inbox_send_keeps_working() {
    let plane = direct_plane();
    plane.start("verb-sender", false);
    let folder = plane.root.path().join("addressed-folder");
    std::fs::create_dir(&folder).unwrap();
    plane.start_in("verb-recipient", false, &folder);
    plane.placed("actor-sender", "substrate", None);
    for (sender, via_agent) in [
        ("verb-sender", false),
        ("verb-sender", true),
        ("actor-sender", false),
    ] {
        let body = format!("CONTROL-PLANE-MESSAGE-1886-{sender}-{via_agent}");
        let address = if sender == "actor-sender" {
            ["--pane", "verb-recipient"]
        } else {
            ["--folder", folder.to_str().unwrap()]
        };
        let reply = plane.cli(
            sender,
            &["inbox", "send", address[0], address[1], "--text", &body],
            via_agent,
            false,
        );
        ok_cli(&reply);
        let messages = pane_messages(&plane, "verb-recipient");
        let message = messages
            .iter()
            .find(|m| m.to_string().contains(&body))
            .unwrap_or_else(|| panic!("sent message must reach recipient: {reply}; {messages:?}"));
        assert_eq!(message["from"]["type"], "agent", "{message}");
        assert_eq!(
            message["from"]["pane_id"], sender,
            "the daemon must bind the link's caller: {message}"
        );
    }
}

/// Scenario: A local pane on both attach endpoints and a pane on a direct agent host publish a numeric catalog field. Each sender's own card must contain its report and a numeric value, requiring the real CLI's catalog lookup and hook publication to succeed.
#[spec("agent-report/cli/001")]
#[test]
fn agent_report_cli_001_agent_endpoint_catalog_lookup_keeps_working() {
    let plane = direct_plane();
    plane.start("verb-sender", false);
    plane.placed("actor-sender", "substrate", None);
    for (sender, via_agent) in [
        ("verb-sender", false),
        ("verb-sender", true),
        ("actor-sender", false),
    ] {
        let reply = plane.cli(
            sender,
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
            entries.iter().any(|e| e["pane_id"] == sender
                && e["report"]["summary"] == "endpoint-catalog"
                && e["fields"].as_array().is_some_and(|fields| fields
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

/// Scenario: Two stand-in dispatchers each start a unit in a fixture directory, including through macOS's /var symlink, and wait until close lists both registered units. Through either endpoint one dispatcher cannot close the other's unit, then closes its own completed unit; the other unit remains live.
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
        let expected_cwd = json!(dir.canonicalize().unwrap());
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
                records.borrow().iter().any(|r| r["cwd"] == expected_cwd)
            }),
            "dispatched unit {name} must appear; expected cwd {expected_cwd}, records: {:?}",
            records.borrow()
        );
        let record = records
            .into_inner()
            .into_iter()
            .find(|r| r["cwd"] == expected_cwd)
            .unwrap();
        units.push(plane.ready(record["pane_id_env"].as_str().unwrap()));
    }
    // Dispatch acknowledges before its background spawn has registered the
    // unit. ListAgents and the stand-in's ready file only prove that the pane
    // exists; close's own listing proves its unit-name lookup is ready too.
    let listing = RefCell::new(Value::Null);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *listing.borrow_mut() = plane.person(json!({
                "op":"close-agents", "selector":{"kind":"all-units"}, "dry_run":true
            }));
            ["own-unit", "other-unit"].into_iter().all(|name| {
                listing.borrow()["close_report"]["targets"]
                    .as_array()
                    .is_some_and(|targets| {
                        targets
                            .iter()
                            .any(|target| target["name"] == name && target["outcome"] == "listed")
                    })
            })
        }),
        "both live units must be listed before testing close ownership: {}",
        listing.borrow()
    );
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

/// Scenario: Two synthetic agents try to stop the deck repeatedly, including the binary shutdown frame. The client sees one question, keeps stopping to themselves, and both waiting agents receive one notice; subsequent stops remain refused without asking again.
#[spec("control-plane/consent/001")]
#[test]
fn control_plane_consent_001_keep_is_shared_and_never_asks_again() {
    let plane = Plane::new();
    plane.start("asker-a", false);
    plane.start("asker-b", false);
    let first = stop_ask(&plane, "asker-a");
    assert_eq!(first["body"]["error"], STOP_PENDING_UNATTACHED, "{first}");
    let pending = stop_pending(&plane);
    for pane in ["asker-a", "asker-b"] {
        let reply = plane.probe(
            pane,
            json!({"kind":KIND_SHUTDOWN,"response_kind":KIND_RESP}),
        );
        assert_eq!(reply["body"]["error"], STOP_PENDING_UNATTACHED);
        assert_eq!(stop_pending(&plane)["request_id"], pending["request_id"]);
    }
    let answer = stop_answer(&plane, &pending, false);
    assert_eq!(
        answer["ok"], true,
        "Keep must answer an open question: {answer}"
    );
    assert_eq!(
        answer["agent_permission_answer"],
        json!({"allowed":false,"already_answered":false})
    );
    assert_stop_permission(&plane, false);
    for pane in ["asker-a", "asker-b"] {
        stop_notice(&plane, pane, STOP_KEEP_NOTICE);
        assert_eq!(stop_ask(&plane, pane)["body"]["error"], STOP_KEPT);
    }
    assert!(stop_requests(&plane).is_empty());
}

/// Scenario: A person allows an agent's pending stop request, then the agent retries a guarded stop, binary shutdown or CLI force stop on either endpoint. The answer sends one notice and the retry actually stops that fixture daemon.
#[spec("control-plane/consent/002")]
#[test]
fn control_plane_consent_002_allow_serves_stop_shutdown_and_force() {
    for mode in ["request", "shutdown", "force-agent", "force-client"] {
        let mut plane = Plane::new();
        plane.start("allowed-asker", false);
        stop_ask(&plane, "allowed-asker");
        let pending = stop_pending(&plane);
        let answer = stop_answer(&plane, &pending, true);
        assert_eq!(
            answer["ok"], true,
            "Allow must answer an open question: {answer}"
        );
        assert_stop_permission(&plane, true);
        stop_notice(&plane, "allowed-asker", STOP_ALLOW_NOTICE);
        let endpoint = if mode == "force-client" {
            plane.daemon.attach_socket.clone()
        } else {
            agent_socket(&plane.daemon.attach_socket)
        };
        let request = match mode {
            "request" => {
                json!({"endpoint":endpoint,"kind":KIND_REQ,"response_kind":KIND_RESP,"body":{"op":"stop-daemon","force":true}})
            }
            "shutdown" => {
                json!({"endpoint":endpoint,"kind":KIND_SHUTDOWN,"response_kind":KIND_RESP})
            }
            _ => json!({"endpoint":endpoint,"args":["daemon","stop","--force"]}),
        };
        plane.enqueue("allowed-asker", request);
        assert!(
            plane.daemon.wait_for_exit(common::child_boot_budget()),
            "allowed {mode} must stop the daemon"
        );
    }
}

/// Scenario: Answer the stop question with each choice, restart on the same state directory and sockets, then start a fresh agent. Hello retains the answer without a question and Keep still refuses an agent stop.
#[spec("control-plane/consent/003")]
#[test]
fn control_plane_consent_003_answers_survive_daemon_restart() {
    for allow in [false, true] {
        let mut plane = Plane::new();
        plane.start("before-restart", false);
        stop_ask(&plane, "before-restart");
        let pending = stop_pending(&plane);
        assert_eq!(stop_answer(&plane, &pending, allow)["ok"], true);
        let bytes = std::fs::read(stop_store_path(&plane)).unwrap();
        plane.restart();
        plane.start("after-restart", false);
        assert_stop_permission(&plane, allow);
        assert_eq!(std::fs::read(stop_store_path(&plane)).unwrap(), bytes);
        if !allow {
            assert_eq!(
                stop_ask(&plane, "after-restart")["body"]["error"],
                STOP_KEPT
            );
            assert!(stop_requests(&plane).is_empty());
        }
    }
}

/// Scenario: Two clients answer the same pending question with opposite choices at once. One durable choice wins, both replies name that choice, the loser is marked already answered, and replaying the old request or sending an unknown key cannot change it.
#[spec("control-plane/consent/004")]
#[test]
fn control_plane_consent_004_first_answer_wins_and_replay_changes_nothing() {
    let plane = Plane::new();
    plane.start("racing-asker", false);
    stop_ask(&plane, "racing-asker");
    let pending = stop_pending(&plane);
    let barrier = std::sync::Barrier::new(2);
    let replies = std::thread::scope(|scope| {
        let run = |allow| {
            barrier.wait();
            stop_answer(&plane, &pending, allow)
        };
        let a = scope.spawn(move || run(false));
        let b = scope.spawn(move || run(true));
        [a.join().unwrap(), b.join().unwrap()]
    });
    let stored = stop_stored(&plane);
    let allowed = stored["decks"][stop_deck_key(&plane)]["stop-deck"]["allowed"]
        .as_bool()
        .unwrap();
    let mut first = 0;
    for reply in &replies {
        assert_eq!(
            reply["agent_permission_answer"]["allowed"], allowed,
            "concurrent replies: {replies:?}"
        );
        if reply["agent_permission_answer"]["already_answered"] == false {
            first += 1;
        } else {
            assert_eq!(reply["agent_permission_answer"]["already_answered"], true);
        }
    }
    assert_eq!(first, 1, "exactly one answer wins: {replies:?}");
    stop_notice(
        &plane,
        "racing-asker",
        if allowed {
            STOP_ALLOW_NOTICE
        } else {
            STOP_KEEP_NOTICE
        },
    );
    let bytes = std::fs::read(stop_store_path(&plane)).unwrap();
    let replay = stop_answer(&plane, &pending, !allowed);
    assert_eq!(
        replay["ok"], false,
        "stale request is no longer open: {replay}"
    );
    assert_eq!(replay["agent_permission_answer"]["allowed"], allowed);
    let unknown = plane.person(json!({"op":"answer-agent-permission","request_id":pending["request_id"],"key":"stop-everything","allow":true}));
    assert_eq!(unknown["ok"], false);
    assert!(
        unknown["error"]
            .as_str()
            .unwrap()
            .contains("stop-everything")
    );
    assert_eq!(std::fs::read(stop_store_path(&plane)).unwrap(), bytes);
    assert_stop_permission(&plane, allowed);
}

/// Scenario: With a corrupt answers file, or a directory occupying its file path, an agent asks and a person tries Allow. The answer fails, the stored bytes or directory survive, and the same unanswered question remains while agent stops stay refused.
#[spec("control-plane/consent/005")]
#[test]
fn control_plane_consent_005_failed_store_never_grants_or_overwrites() {
    for corrupt in [true, false] {
        let mut plane = Plane::new();
        let path = stop_store_path(&plane);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if corrupt {
            std::fs::write(&path, b"CORRUPT-ANSWERS-1886\n").unwrap();
        } else {
            std::fs::create_dir(&path).unwrap();
        }
        plane.restart();
        plane.start("store-asker", false);
        stop_ask(&plane, "store-asker");
        let pending = stop_pending(&plane);
        let answer = stop_answer(&plane, &pending, true);
        assert_eq!(
            answer["ok"], false,
            "a failed durable write grants nothing: {answer}"
        );
        if corrupt {
            assert_eq!(std::fs::read(&path).unwrap(), b"CORRUPT-ANSWERS-1886\n");
        } else {
            assert!(path.is_dir());
        }
        assert_eq!(
            stop_ask(&plane, "store-asker")["body"]["error"],
            STOP_PENDING_UNATTACHED
        );
        assert_eq!(stop_pending(&plane)["request_id"], pending["request_id"]);
        assert!(stop_hello(&plane)["agent_permissions"].is_null());
    }
}

/// Scenario: Daemons A and B share one state root but bind different sockets, and each has a pending stop. Allowing B writes only B's entry; A remains unanswered and its agent is still refused.
#[spec("control-plane/consent/006")]
#[test]
fn control_plane_consent_006_shared_state_does_not_share_authority() {
    let a = Plane::new();
    a.start("namespace-a", false);
    stop_ask(&a, "namespace-a");
    let a_pending = stop_pending(&a);
    let mut b = Plane::new();
    // SAFETY: this fixture owns and holds the exact daemon child.
    assert_eq!(
        unsafe { libc::kill(b.daemon.pid() as libc::pid_t, libc::SIGTERM) },
        0
    );
    assert!(b.daemon.wait_for_exit(common::child_boot_budget()));
    let daemon = inbox::daemon(&[
        (
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            b.daemon.attach_socket.to_str().unwrap(),
        ),
        (
            "DOT_AGENT_DECK_SOCKET",
            b.daemon.hook_socket.to_str().unwrap(),
        ),
        (
            "DOT_AGENT_DECK_CONFIG",
            b.root.path().join("config.toml").to_str().unwrap(),
        ),
        (
            "DOT_AGENT_DECK_STATE_DIR",
            a.root.path().join("state").to_str().unwrap(),
        ),
        ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
    ]);
    b.gone.push(std::mem::replace(&mut b.daemon, daemon));
    b.start("namespace-b", false);
    stop_ask(&b, "namespace-b");
    let b_pending = stop_pending(&b);
    assert_eq!(stop_answer(&b, &b_pending, true)["ok"], true);
    let stored = stop_stored(&a);
    let decks = stored["decks"].as_object().unwrap();
    assert_eq!(decks.len(), 1, "only the answered daemon's entry: {stored}");
    assert_eq!(decks[&stop_deck_key(&b)]["stop-deck"]["allowed"], true);
    assert_eq!(
        stop_ask(&a, "namespace-a")["body"]["error"],
        STOP_PENDING_UNATTACHED
    );
    assert_eq!(stop_pending(&a)["request_id"], a_pending["request_id"]);
    assert!(stop_hello(&a)["agent_permissions"].is_null());
}

/// Scenario: An agent raises a real pending question and tries to approve it over both listeners, directly and through a descriptor inherited from an exited helper. Every answer is refused, no store appears, and the original question stays unanswered.
#[spec("control-plane/consent/007")]
#[test]
fn control_plane_consent_007_agents_cannot_answer_a_real_pending_request() {
    let plane = Plane::new();
    let agent = plane.start("self-approve", false);
    stop_ask(&plane, "self-approve");
    let pending = stop_pending(&plane);
    let body = json!({"op":"answer-agent-permission","request_id":pending["request_id"],"key":"stop-deck","allow":true});
    for endpoint in [
        plane.daemon.attach_socket.clone(),
        agent_socket(&plane.daemon.attach_socket),
    ] {
        assert!(refused(&plane.raw(
            "self-approve",
            &endpoint,
            body.clone(),
            None,
            false
        )));
    }
    for accepted in [true, false] {
        let mut request = handoff_request(&plane, "answer-agent-permission", &agent, accepted);
        request["body"] = body.clone();
        let reaped = plane.root.path().join("reaped-self-approve.json");
        let _ = std::fs::remove_file(&reaped);
        let paused = (!accepted).then(|| PausedDaemon::new(plane.daemon.pid()));
        plane.enqueue("self-approve", request);
        assert!(common::wait_until(common::child_boot_budget(), || reaped.is_file()));
        drop(paused);
        assert!(refused(&plane.reply("self-approve")));
    }
    if stop_store_path(&plane).exists() {
        assert!(stop_stored(&plane)["decks"][stop_deck_key(&plane)]["stop-deck"].is_null());
    }
    assert_eq!(stop_pending(&plane)["request_id"], pending["request_id"]);
    assert!(stop_hello(&plane)["agent_permissions"].is_null());
}

/// Scenario: One hundred distinct agent panes ask to stop their deck, with repeated attempts from the first caller. They share one question; Keep sends one answer notice to exactly the first sixty-four distinct callers and does not stop any pane.
#[spec("control-plane/consent/008")]
#[test]
#[ignore = "quarantined: vfarcic, #2789"]
fn control_plane_consent_008_one_question_and_sixty_four_waiters() {
    let plane = Plane::new();
    plane.start("bounded-000", false);
    stop_ask(&plane, "bounded-000");
    let pending = stop_pending(&plane);
    // Repeats from one generation must not consume the bounded waiter slots.
    for mode in ["request", "shutdown", "force"] {
        let reply = match mode {
            "request" => stop_ask(&plane, "bounded-000"),
            "shutdown" => plane.probe(
                "bounded-000",
                json!({"kind":KIND_SHUTDOWN,"response_kind":KIND_RESP}),
            ),
            _ => plane.cli("bounded-000", &["daemon", "stop", "--force"], true, false),
        };
        assert!(
            reply.to_string().contains(STOP_PENDING_UNATTACHED),
            "repeat caller joins the same request: {reply}"
        );
    }
    for index in 1..100 {
        let pane = format!("bounded-{index:03}");
        plane.start(&pane, false);
    }
    for index in 1..100 {
        let pane = format!("bounded-{index:03}");
        plane.enqueue(&pane, json!({"kind":KIND_REQ,"response_kind":KIND_RESP,"body":{"op":"stop-daemon","force":true}}));
    }
    for index in 1..100 {
        let reply = plane.reply(&format!("bounded-{index:03}"));
        assert_eq!(reply["body"]["ok"], false, "{reply}");
    }
    assert_eq!(stop_pending(&plane)["request_id"], pending["request_id"]);
    assert_eq!(stop_answer(&plane, &pending, false)["ok"], true);
    assert!(
        common::wait_until(common::child_boot_budget(), || (0..100)
            .filter(|index| inbox_view::count_containing(
                &plane.daemon.attach_socket,
                &format!("bounded-{index:03}"),
                STOP_KEEP_NOTICE
            ) == 1)
            .count()
            == 64),
        "exactly sixty-four distinct waiting panes must receive the answer"
    );
    let all = inbox_view::all_messages(&plane.daemon.attach_socket);
    assert_eq!(
        all.iter()
            .filter(|message| message
                .text
                .as_deref()
                .is_some_and(|text| text.contains(STOP_KEEP_NOTICE)))
            .count(),
        64
    );
    assert_eq!(plane.records().len(), 100, "no asking pane was stopped");
}

/// Scenario: An agent's learned folder contains bidi, invisible and C1 characters, literal HTML and Markdown, escape-like text and padding to 4096 bytes. Its pending request gives the client a single sanitized folder line of at most ninety-six characters, ending with an ellipsis where the budget cut it, while keeping the literal markup.
#[spec("control-plane/consent/009")]
#[test]
fn control_plane_consent_009_pending_labels_are_bounded_plain_text() {
    let plane = Plane::new();
    let agent = plane.start("hostile-label", false);
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/agent-permission-labels.json")).unwrap();
    let prefix = fixture["folder_prefix"].as_str().unwrap();
    let folder = format!("{prefix}{}", "x".repeat(4096 - prefix.len()));
    let label = plane.person(json!({"op":"set-agent-label","id":agent["agent"],"display_name":"hostile-label","cwd":folder}));
    assert_eq!(
        label["ok"], true,
        "hostile folder is accepted as an untrusted label"
    );
    let record = plane
        .records()
        .into_iter()
        .find(|r| r["id"] == agent["agent"])
        .unwrap();
    assert_eq!(
        record["cwd"], folder,
        "the fixture must reach the label boundary verbatim"
    );
    stop_ask(&plane, "hostile-label");
    let pending = stop_pending(&plane);
    let shown = pending["folder"].as_str().unwrap();
    let clean_prefix = fixture["clean_folder_prefix"].as_str().unwrap();
    assert_eq!(
        shown,
        format!(
            "{clean_prefix}{}…",
            "x".repeat(95 - clean_prefix.chars().count())
        ),
        "a folder cut by its budget ends with an ellipsis within the budget"
    );
    assert!(
        !shown
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{200b}' | '\u{feff}'))
    );
    assert!(shown.contains("<b>bold</b> **md** \\x1b[31m"));
    assert!(pending["pane_name"].as_str().unwrap().chars().count() <= 64);
}

/// Scenario: An agent's CLI stop opens the question in an attached TUI. After the key guard arms, Keep closes it, a retry visibly prints the permanent refusal in the pane, and the deck stays connected without another question.
#[spec("control-plane/consent-tui/001")]
#[test]
fn control_plane_consent_tui_001_keep_from_the_visible_prompt() {
    let plane = Plane::new();
    plane.start("visible-stop-asker", false);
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
    tui.wait_for_string("visible-stop-asker");
    let (col, row) = tui.wait_for_in_grid("visible-stop-asker");
    tui.click(col, row);
    tui.send_keys(b"\r");
    tui.wait_for_string("CONTROL-PLANE-READY");
    let reply = plane.cli("visible-stop-asker", &["daemon", "stop"], true, false);
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| grid
            .contains("Let agents stop the deck?")),
        "the stop question must appear in the TUI:\n{}",
        tui.snapshot_grid()
    );
    assert!(
        reply.to_string().contains(STOP_PENDING),
        "an attached current client can ask; expected {STOP_PENDING:?}: {reply}"
    );
    let grid = tui.snapshot_grid();
    for text in [
        "Keep it to me",
        "Let agents stop the deck",
        "Stopping the deck stops every agent it runs.",
        "visible-stop-asker",
    ] {
        assert!(grid.contains(text), "missing {text:?}:\n{grid}");
    }
    assert_stop_warning(&grid);
    tui.wait_until_grid_then_hold(
        "stop prompt while keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + std::time::Duration::from_millis(300),
        |grid| grid.contains("Let agents stop the deck?"),
    );
    tui.send_keys(b"k");
    assert!(common::wait_until(
        common::child_boot_budget(),
        || stop_hello(&plane)["agent_permissions"] == json!([{"key":"stop-deck","allowed":false}])
    ));
    let reply = plane.cli("visible-stop-asker", &["daemon", "stop"], true, false);
    assert!(reply.to_string().contains(STOP_KEPT), "{reply}");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect::<String>()
    };
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| compact(grid)
            .contains(&compact(STOP_KEPT))
            && !grid.contains("Let agents stop the deck?")),
        "kept refusal must be visible without another prompt:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(stop_hello(&plane)["ok"], true);
}

/// Scenario: An attached TUI receives an agent stop request, then Esc dismisses it without answering. A later stop shows the same question again, and after the key guard arms the Allow key stores consent without stopping the deck until the agent retries.
#[spec("control-plane/consent-tui/002")]
#[test]
fn control_plane_consent_tui_002_escape_keeps_pending_and_allow_key_answers() {
    let plane = Plane::new();
    plane.start("decide-later", false);
    let tui = common::TuiDeck::builder()
        .with_pty_size(160, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            plane.daemon.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            plane.daemon.hook_socket.to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    tui.wait_for_string("decide-later");
    stop_ask(&plane, "decide-later");
    tui.wait_for_in_grid("Let agents stop the deck?");
    let pending = stop_pending(&plane);
    tui.wait_until_grid_then_hold(
        "permission prompt while keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + std::time::Duration::from_millis(300),
        |grid| grid.contains("Let agents stop the deck?"),
    );
    tui.send_keys(b"\x1b");
    tui.wait_for_absence("Let agents stop the deck?");
    if stop_store_path(&plane).exists() {
        assert!(
            stop_stored(&plane)["decks"][stop_deck_key(&plane)]["stop-deck"].is_null(),
            "Esc stores no answer"
        );
    }
    assert!(stop_hello(&plane)["agent_permissions"].is_null());
    assert_eq!(stop_pending(&plane)["request_id"], pending["request_id"]);
    stop_ask(&plane, "decide-later");
    tui.wait_for_in_grid("Let agents stop the deck?");
    tui.wait_until_grid_then_hold(
        "retried permission prompt while keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + std::time::Duration::from_millis(300),
        |grid| grid.contains("Let agents stop the deck?"),
    );
    tui.send_keys(b"a");
    assert!(common::wait_until(
        common::child_boot_budget(),
        || stop_hello(&plane)["agent_permissions"] == json!([{"key":"stop-deck","allowed":true}])
    ));
    tui.wait_for_absence("Let agents stop the deck?");
    assert_stop_permission(&plane, true);
    assert_eq!(
        stop_hello(&plane)["ok"],
        true,
        "Allow itself does not perform the stop"
    );
}

/// Scenario: A pane learns a 4096-byte hostile folder and asks to stop the deck with the TUI attached. Its dialog shows the sanitized, quoted folder on one line while the complete warning and both choices stay visible.
#[spec("control-plane/consent-tui/003")]
#[test]
fn control_plane_consent_tui_003_hostile_folder_cannot_displace_the_choices() {
    let plane = Plane::new();
    let agent = plane.start("hostile-visible", false);
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/agent-permission-labels.json")).unwrap();
    assert_eq!(fixture["title"], "Let agents stop the deck?");
    assert_eq!(fixture["body"], STOP_BODY);
    assert_eq!(fixture["keep"], "Keep it to me");
    assert_eq!(fixture["allow"], "Let agents stop the deck");
    let prefix = fixture["folder_prefix"].as_str().unwrap();
    let folder = format!("{prefix}{}", "x".repeat(4096 - prefix.len()));
    assert_eq!(plane.person(json!({"op":"set-agent-label","id":agent["agent"],"display_name":"hostile-visible","cwd":folder}))["ok"], true);
    let tui = common::TuiDeck::builder()
        .with_pty_size(160, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            plane.daemon.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            plane.daemon.hook_socket.to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    tui.wait_for_string("hostile-visible");
    stop_ask(&plane, "hostile-visible");
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| grid
            .contains("Let agents stop the deck?")),
        "permission question must be visible:\n{}",
        tui.snapshot_grid()
    );
    let grid = tui.snapshot_grid();
    let row = grid
        .lines()
        .find(|line| line.contains("Folder: “"))
        .expect("one quoted folder row");
    let label = row
        .split_once("Folder: “")
        .unwrap()
        .1
        .split_once('”')
        .expect("folder closes on the same row")
        .0;
    assert!(label.chars().count() <= 96);
    assert!(label.starts_with(fixture["clean_folder_prefix"].as_str().unwrap()));
    assert!(
        !label
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{200b}' | '\u{feff}'))
    );
    for text in [
        "Keep it to me",
        "Let agents stop the deck",
        "An agent in pane “hostile-visible” asked to stop the deck.",
    ] {
        assert!(grid.contains(text), "missing fixed text {text:?}:\n{grid}");
    }
    assert_stop_warning(&grid);
}
