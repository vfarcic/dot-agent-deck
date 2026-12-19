#![cfg(all(feature = "e2e", unix))]

//! Usage accounting observed at a local OTLP receiver, using offline agents.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use dot_agent_deck::daemon_client::{DaemonClient, StartAgentOptions};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::event::AgentType;
use serde_json::{Value, json};
use spec::spec;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(25);

struct Receiver {
    addr: SocketAddr,
    endpoint: String,
    bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Receiver {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let captured = Arc::clone(&bodies);
        let stopped = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut size = 0;
                let mut chunked = false;
                loop {
                    line.clear();
                    assert_ne!(
                        reader.read_line(&mut line).unwrap(),
                        0,
                        "incomplete HTTP headers"
                    );
                    if line == "\r\n" {
                        break;
                    }
                    let (key, value) = line.trim_end().split_once(':').unwrap();
                    if key.eq_ignore_ascii_case("content-length") {
                        size = value.trim().parse().unwrap();
                    }
                    if key.eq_ignore_ascii_case("transfer-encoding")
                        && value.trim().eq_ignore_ascii_case("chunked")
                    {
                        chunked = true;
                    }
                }
                let mut body = Vec::new();
                if chunked {
                    loop {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        let size =
                            usize::from_str_radix(line.trim().split(';').next().unwrap(), 16)
                                .unwrap();
                        if size == 0 {
                            break;
                        }
                        let start = body.len();
                        body.resize(start + size, 0);
                        reader.read_exact(&mut body[start..]).unwrap();
                        let mut crlf = [0; 2];
                        reader.read_exact(&mut crlf).unwrap();
                    }
                } else {
                    body.resize(size, 0);
                    reader.read_exact(&mut body).unwrap();
                }
                captured.lock().unwrap().push(body);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            }
        });
        Self {
            addr,
            endpoint: format!("http://{addr}"),
            bodies,
            stop,
            worker: Some(worker),
        }
    }

    fn spans(&self) -> Vec<Value> {
        let mut spans = Vec::new();
        for body in self.bodies.lock().unwrap().iter() {
            let body: Value = serde_json::from_slice(body).expect("HTTP/JSON OTLP");
            for resource in body["resourceSpans"].as_array().into_iter().flatten() {
                for scope in resource["scopeSpans"].as_array().into_iter().flatten() {
                    spans.extend(scope["spans"].as_array().unwrap().iter().cloned());
                }
            }
        }
        spans
    }

    fn run(&self, id: &str) -> Value {
        let find = || {
            self.spans()
                .into_iter()
                .find(|span| span["name"] == "agent.run" && string(span, "deck.run.id") == id)
        };
        assert!(
            common::wait_until(WAIT, || find().is_some()),
            "completed agent.run {id} never reached OTLP receiver: {:?}",
            self.spans()
        );
        find().unwrap()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        self.worker.take().unwrap().join().unwrap();
    }
}

fn attr<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value["attributes"]
        .as_array()?
        .iter()
        .find(|attr| attr["key"] == key)
        .map(|attr| &attr["value"])
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    attr(value, key)
        .and_then(|v| v["stringValue"].as_str())
        .unwrap_or_default()
}

fn expect_string(value: &Value, key: &str, expected: &str) {
    assert_eq!(
        string(value, key),
        expected,
        "exported attribute {key}: {value}"
    );
}

fn expect_int(value: &Value, key: &str, expected: u64) {
    let actual = attr(value, key).and_then(|v| {
        v["intValue"]
            .as_u64()
            .or_else(|| v["intValue"].as_str()?.parse().ok())
    });
    assert_eq!(
        actual,
        Some(expected),
        "exported integer attribute {key}: {value}"
    );
}

fn unavailable(value: &Value, field: &str, reason: &str, numeric: &[&str]) {
    expect_string(value, &format!("deck.{field}.provenance"), "unavailable");
    expect_string(value, &format!("deck.{field}.unavailable_reason"), reason);
    for key in numeric {
        assert!(
            attr(value, key).is_none(),
            "unavailable {key} must be absent, never zero: {value}"
        );
    }
}

const TOKEN_KEYS: &[&str] = &[
    "gen_ai.usage.input_tokens",
    "gen_ai.usage.output_tokens",
    "gen_ai.usage.cache_read.input_tokens",
    "gen_ai.usage.cache_write.input_tokens",
];

fn tokens(value: &Value, counts: [u64; 4]) {
    expect_string(value, "deck.tokens.provenance", "provider_reported");
    for (key, count) in TOKEN_KEYS.iter().zip(counts) {
        expect_int(value, key, count);
    }
}

fn model(run: &Value, name: &str) -> Value {
    run["events"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|event| {
            event["name"] == "deck.model_usage" && string(event, "gen_ai.response.model") == name
        })
        .cloned()
        .unwrap_or_else(|| panic!("missing deck.model_usage for {name}: {run}"))
}

fn ended(run: &Value, termination: &str, provenance: &str) {
    expect_string(run, "deck.run.termination", termination);
    expect_string(run, "deck.run.termination.provenance", provenance);
}

fn launch(receiver: &Receiver) -> TuiDeck {
    let deck = TuiDeck::builder()
        .without_agent_credentials()
        .impersonating_pane_signals()
        .with_pty_size(180, 45)
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session("usage-bootstrap", "cat")
        .launch_with_fixture("minimal");
    deck.wait_for_string("[Command Mode Ctrl+D]");
    let boot = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .next()
        .unwrap();
    let reply = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::StopAgent {
            id: boot.id,
            keep_worktree: false,
        },
    )
    .unwrap();
    assert!(reply.ok);
    deck
}

// The stand-in writes only the documented local formats. On the old binary
// DOT_AGENT_DECK_USAGE_FILE is absent; still exit normally so RED describes
// the missing exported attributes rather than a stand-in setup exception.
const STANDIN: &str = r#"import json, os, pathlib, sys, time
name, kind = sys.argv[1:]
base = pathlib.Path.cwd()
ready = base / (name + '.ready')
ready.write_text(json.dumps(dict(os.environ)))
while not (base / (name + '.go')).exists(): time.sleep(.02)
data = json.loads((base / (name + '.fixture')).read_text())
if kind in ('pi', 'opencode'):
    target = os.environ.get('DOT_AGENT_DECK_USAGE_FILE')
else:
    target = data['path']
if target:
    target = pathlib.Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    with target.open('a') as out:
        for record in data['records']: out.write(json.dumps(record, separators=(',', ':')) + '\n')
print('USAGE_STANDIN_FINISHED_' + name, flush=True)
(base / (name + '.done')).write_text('done')
"#;

fn start(
    deck: &TuiDeck,
    name: &str,
    kind: AgentType,
    cwd: &std::path::Path,
    command: String,
) -> (String, String) {
    let pane = format!("usage-{name}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let id = runtime
        .block_on(
            DaemonClient::new(deck.attach_socket_path().to_path_buf()).start_agent(
                StartAgentOptions {
                    command: Some(command),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    display_name: Some(name.into()),
                    agent_type: Some(kind),
                    env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.clone())],
                    ..Default::default()
                },
            ),
        )
        .expect("start offline usage stand-in");
    // ListAgents omits exited processes, including commands that finish before
    // start_agent returns. Both identities are already known without that lookup.
    (id, pane)
}

fn fixture_run(
    deck: &TuiDeck,
    receiver: &Receiver,
    name: &str,
    kind: AgentType,
    path: Option<&std::path::Path>,
    records: Vec<Value>,
    cwd: &std::path::Path,
) -> Value {
    receiver.run(&fixture_start(deck, name, kind, path, records, cwd))
}

fn fixture_start(
    deck: &TuiDeck,
    name: &str,
    kind: AgentType,
    path: Option<&std::path::Path>,
    records: Vec<Value>,
    cwd: &std::path::Path,
) -> String {
    std::fs::write(cwd.join("usage-standin.py"), STANDIN).unwrap();
    std::fs::write(
        cwd.join(format!("{name}.fixture")),
        json!({"path":path,"records":records}).to_string(),
    )
    .unwrap();
    let family = match kind {
        AgentType::ClaudeCode => "claude",
        AgentType::Codex => "codex",
        AgentType::Pi => "pi",
        AgentType::OpenCode => "opencode",
        _ => unreachable!(),
    };
    let (agent_id, pane) = start(
        deck,
        name,
        kind.clone(),
        cwd,
        format!("python3 usage-standin.py {name} {family}"),
    );
    let ready = cwd.join(format!("{name}.ready"));
    assert!(
        common::wait_until(WAIT, || std::fs::read_to_string(&ready)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some()),
        "stand-in never became ready"
    );
    let environment: Value =
        serde_json::from_str(&std::fs::read_to_string(ready).unwrap()).unwrap();
    let id = environment["OTEL_RESOURCE_ATTRIBUTES"]
        .as_str()
        .unwrap()
        .split(',')
        .find_map(|s| s.strip_prefix("deck.run.id="))
        .unwrap();
    if matches!(kind, AgentType::ClaudeCode | AgentType::Codex) {
        let payload = json!({"session_id": name, "pane_id":pane, "agent_id":agent_id,
            "agent_type": if kind == AgentType::Codex {"codex"} else {"claude_code"}, "event_type":"thinking",
            "timestamp":chrono::Utc::now().to_rfc3339(), "cwd":cwd,
            "metadata":{"codex_transcript_path":path}});
        let events = deck.subscribe_events();
        common::write_hook_line(deck.hook_socket_path(), &payload.to_string()).unwrap();
        events.wait_for(|event| event.agent_id.as_deref() == Some(&agent_id), WAIT);
    }
    std::fs::write(cwd.join(format!("{name}.go")), "go").unwrap();
    id.to_string()
}

fn codex_records(ending: Value) -> Vec<Value> {
    vec![
        json!({"type":"turn_context","payload":{"model":"gpt-5.4-mini"}}),
        json!({"type":"event_msg","payload":{"type":"task_started"}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"output_tokens":50}},"rate_limits":{"plan_type":"pro","primary":{"used_percent":12.0,"window_minutes":10080,"resets_at":1790500000}}}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1500,"cached_input_tokens":900,"output_tokens":80}},"rate_limits":{"plan_type":"pro","primary":{"used_percent":13.5,"window_minutes":10080,"resets_at":1790500000}}}}),
        json!({"type":"event_msg","payload":ending}),
    ]
}

/// Scenario: Offline Codex panes write rollout totals and allowance samples, then finish, fail or interrupt their turn. Their exported runs must retain per-model tokens, allowance endpoints and the provider's termination kind.
#[spec("telemetry/usage/001")]
#[test]
fn telemetry_usage_001_codex_tokens_quota_and_termination() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let mut runs = Vec::new();
    for (name, ending, termination) in [
        (
            "codex-completed",
            json!({"type":"task_complete","last_agent_message":"done"}),
            "completed",
        ),
        (
            "codex-failed",
            json!({"type":"task_complete","error":{"message":"offline failure","codex_error_info":"server_overloaded"}}),
            "failed",
        ),
        (
            "codex-interrupted",
            json!({"type":"turn_aborted"}),
            "interrupted",
        ),
    ] {
        let path = deck
            .home_dir()
            .join(format!(".codex/sessions/2026/10/26/rollout-{name}.jsonl"));
        runs.push((
            fixture_run(
                &deck,
                &receiver,
                name,
                AgentType::Codex,
                Some(&path),
                codex_records(ending),
                deck.workdir(),
            ),
            termination,
        ));
    }
    for (run, termination) in runs {
        tokens(&run, [1500, 80, 900, 0]);
        tokens(&model(&run, "gpt-5.4-mini"), [1500, 80, 900, 0]);
        unavailable(&run, "cost", "no_channel", &["deck.cost.microusd"]);
        expect_string(&run, "deck.quota.provenance", "provider_reported");
        expect_string(&run, "deck.quota.plan", "pro");
        for (key, count) in [
            ("deck.quota.window_minutes", 10080),
            ("deck.quota.resets_at", 1790500000),
            ("deck.quota.used_from_bp", 1200),
            ("deck.quota.used_to_bp", 1350),
        ] {
            expect_int(&run, key, count);
        }
        ended(&run, termination, "provider_reported");
        expect_string(&run, "deck.run.last_turn", termination);
        if termination == "failed" {
            expect_string(&run, "error.type", "server_overloaded");
        }
    }
}

/// Scenario: An offline OpenCode pane reports tokens with a subscription cost of zero. Its exported model and run totals must retain the tokens while reporting cost as unavailable with subscription_zero rather than a numeric zero.
#[spec("telemetry/usage/002")]
#[test]
fn telemetry_usage_002_opencode_subscription_zero_is_unavailable() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let run = fixture_run(
        &deck,
        &receiver,
        "opencode-subscription",
        AgentType::OpenCode,
        None,
        vec![
            json!({"v":1,"type":"reply","agent":"opencode","id":"msg_1","model":"gpt-5.4-mini","input":100,"output":20,"cache_read":0,"cache_write":0,"cost_usd":0,"stop":"stop"}),
        ],
        deck.workdir(),
    );
    for value in [&run, &model(&run, "gpt-5.4-mini")] {
        tokens(value, [100, 20, 0, 0]);
        unavailable(value, "cost", "subscription_zero", &["deck.cost.microusd"]);
    }
    ended(&run, "completed", "provider_reported");
}

/// Scenario: An offline Pi pane appends one reply with input, cache and output counts and a list-price cost. Its exported model and run totals must include cache reads in input and label cost as an estimate.
#[spec("telemetry/usage/003")]
#[test]
fn telemetry_usage_003_pi_tokens_and_estimated_cost() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let run = fixture_run(
        &deck,
        &receiver,
        "pi-estimate",
        AgentType::Pi,
        None,
        vec![
            json!({"v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini","input":100,"output":20,"cache_read":50,"cache_write":0,"cost_usd":0.0042,"stop":"stop"}),
        ],
        deck.workdir(),
    );
    for value in [&run, &model(&run, "gpt-5.4-mini")] {
        tokens(value, [150, 20, 50, 0]);
        expect_int(value, "deck.cost.microusd", 4200);
        expect_string(value, "deck.cost.provenance", "estimated");
    }
    unavailable(
        &run,
        "quota",
        "no_channel",
        &["deck.quota.used_from_bp", "deck.quota.used_to_bp"],
    );
    ended(&run, "completed", "provider_reported");
}

/// Scenario: Arbitrary shell commands exit immediately with success and failure, without waiting for a live-agent lookup. Their exported runs must report measured termination and no-channel usage, with numeric usage fields absent and nonzero_exit only on failure.
#[spec("telemetry/usage/004")]
#[test]
fn telemetry_usage_004_commands_have_no_channel_and_measured_exit() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let mut runs = Vec::new();
    for code in [0, 3] {
        let (_, pane) = start(
            &deck,
            &format!("command-{code}"),
            AgentType::None,
            deck.workdir(),
            format!("sh -c 'exit {code}'"),
        );
        let find = || {
            receiver
                .spans()
                .into_iter()
                .find(|s| s["name"] == "agent.run" && string(s, "deck.pane.id") == pane)
        };
        assert!(
            common::wait_until(WAIT, || find().is_some()),
            "command run never exported"
        );
        runs.push((find().unwrap(), code));
    }
    for (run, code) in runs {
        unavailable(&run, "tokens", "no_channel", TOKEN_KEYS);
        unavailable(&run, "cost", "no_channel", &["deck.cost.microusd"]);
        unavailable(
            &run,
            "quota",
            "no_channel",
            &["deck.quota.used_from_bp", "deck.quota.used_to_bp"],
        );
        let events: Vec<_> = run["events"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["name"] == "deck.model_usage")
            .collect();
        assert_eq!(events.len(), 1, "one unavailable model event: {run}");
        assert!(attr(events[0], "gen_ai.response.model").is_none());
        unavailable(events[0], "tokens", "no_channel", TOKEN_KEYS);
        unavailable(events[0], "cost", "no_channel", &["deck.cost.microusd"]);
        ended(
            &run,
            if code == 0 { "completed" } else { "failed" },
            "measured",
        );
        if code == 3 {
            expect_string(&run, "error.type", "nonzero_exit");
        } else {
            assert!(attr(&run, "error.type").is_none());
        }
    }
}

fn claude_records(name: &str, model: &str, error: Option<(&str, &str)>) -> Vec<Value> {
    let mut assistant = json!({"type":"assistant","isSidechain":false,"message":{"model":model,"stop_reason":"end_turn","content":[{"type":"text","text":"offline reply"}]}});
    if let Some((kind, message)) = error {
        assistant["isApiErrorMessage"] = json!(true);
        assistant["error"] = json!(kind);
        assistant["apiErrorStatus"] = json!(429);
        assistant["message"]["stop_reason"] = json!("stop_sequence");
        assistant["message"]["content"][0]["text"] = json!(message);
    }
    vec![
        json!({"type":"user","isSidechain":false,"message":{"role":"user","content":"offline prompt"}}),
        assistant,
        json!({"type":"cost-state","sessionId":name,"totalCostUSD":0.0123,"startTime":1790000000000_u64,"modelUsage":{model:{"inputTokens":10,"outputTokens":20,"cacheReadInputTokens":300,"cacheCreationInputTokens":40,"costUSD":0.0123}},"hasUnknownModelCost":false}),
    ]
}

fn claude_path(deck: &TuiDeck, name: &str, cwd: &std::path::Path) -> std::path::PathBuf {
    let project: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    deck.home_dir()
        .join(".claude/projects")
        .join(project)
        .join(format!("{name}.jsonl"))
}

/// Scenario: Offline Claude panes append their completed transcript and cost-state, including a rate-limited final turn. Their exported model and run totals must match the transcript, label cost estimated and preserve the failure kind and HTTP status.
#[spec("telemetry/usage/005")]
#[test]
fn telemetry_usage_005_claude_cost_state_and_api_failure() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let mut runs = Vec::new();
    for (name, error) in [
        ("claude-completed", None),
        (
            "claude-rate-limit",
            Some(("rate_limit", "offline provider error")),
        ),
    ] {
        let path = claude_path(&deck, name, deck.workdir());
        runs.push((
            fixture_run(
                &deck,
                &receiver,
                name,
                AgentType::ClaudeCode,
                Some(&path),
                claude_records(name, "claude-haiku-5-5", error),
                deck.workdir(),
            ),
            error.is_some(),
        ));
    }
    for (run, failed) in runs {
        for value in [&run, &model(&run, "claude-haiku-5-5")] {
            tokens(value, [350, 20, 300, 40]);
            expect_int(value, "deck.cost.microusd", 12300);
            expect_string(value, "deck.cost.provenance", "estimated");
        }
        let termination = if failed { "failed" } else { "completed" };
        ended(&run, termination, "provider_reported");
        expect_string(&run, "deck.run.last_turn", termination);
        if failed {
            expect_string(&run, "error.type", "rate_limit");
            expect_int(&run, "http.response.status_code", 429);
        }
    }
}

/// Scenario: Offline Claude, Codex, Pi and OpenCode panes report private content and lowercase path-shaped or namespaced model names through each reader route. Completed runs must retain token counts while request bodies, attributes, events and telemetry-module logs omit private names; recognized model names still export normally.
#[spec("telemetry/usage/006")]
#[test]
fn telemetry_usage_006_content_is_excluded_from_usage_exports() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let secrets = [
        "PRIVATE_USAGE_PROMPT_81ab",
        "PRIVATE_USAGE_REPLY_22cd",
        "PRIVATE_USAGE_TOOL_33ef",
        "PRIVATE_USAGE_ERROR_44ab",
        "PRIVATE_USAGE_CWD_55cd",
        "PRIVATE_USAGE_MODEL_66ef",
        "PRIVATE_USAGE_KIND_77ab",
    ];
    let cwd = deck.workdir().join(secrets[4]);
    std::fs::create_dir(&cwd).unwrap();
    let name = "claude-private";
    let path = claude_path(&deck, name, &cwd);
    let mut records = claude_records(name, secrets[5], Some((secrets[6], secrets[3])));
    records[0]["message"]["content"] = json!(secrets[0]);
    records.insert(1,json!({"type":"assistant","message":{"model":secrets[5],"content":[{"type":"text","text":secrets[1]}],"stop_reason":"tool_use"}}));
    records.insert(2,json!({"type":"user","toolUseResult":secrets[2],"message":{"role":"user","content":[{"type":"tool_result","content":secrets[2]}]}}));
    let run = fixture_run(
        &deck,
        &receiver,
        name,
        AgentType::ClaudeCode,
        Some(&path),
        records,
        &cwd,
    );
    for body in receiver.bodies.lock().unwrap().iter() {
        let body = String::from_utf8_lossy(body);
        for secret in secrets {
            assert!(
                !body.contains(secret),
                "private marker {secret} leaked into OTLP request body"
            );
        }
    }
    let log = std::fs::read_to_string(deck.workdir().join("deck.log")).unwrap();
    let telemetry: Vec<_> = log
        .lines()
        .filter(|line| {
            line.contains(" dot_agent_deck::telemetry:")
                || line.contains(" dot_agent_deck::telemetry::")
        })
        .collect();
    assert!(
        telemetry
            .iter()
            .any(|line| line.contains("exporting agent-run traces")),
        "telemetry log capture must be active"
    );
    for secret in secrets {
        assert!(
            telemetry.iter().all(|line| !line.contains(secret)),
            "private marker {secret} leaked into telemetry log"
        );
    }
    // Positive control: dropping the entire accounting record is not privacy.
    tokens(&run, [350, 20, 300, 40]);
    ended(&run, "failed", "provider_reported");
    expect_string(&run, "error.type", "other");
    let events: Vec<_> = run["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["name"] == "deck.model_usage")
        .collect();
    assert_eq!(events.len(), 1);
    assert!(attr(events[0], "gen_ai.response.model").is_none());

    let private_models = [
        "home/alice/private/gpt-5",
        "private/customer/llama-3.gguf",
        "customer-secret.example/gpt-5",
        "customer-secret.example.gpt-5",
        "gpt-confidential-project",
    ];
    let mut violations = Vec::new();
    let mut runs = Vec::new();
    for route in ["claude-total", "claude-message", "codex", "pi", "opencode"] {
        // Each route gets its own recognized-name control, so discarding a
        // reader's entire record or all model names cannot satisfy privacy.
        let known = if route.starts_with("claude") {
            "claude-haiku-5-5"
        } else {
            "gpt-5.4-mini"
        };
        for (index, candidate) in private_models
            .iter()
            .chain([known].iter())
            .copied()
            .enumerate()
        {
            let name = format!("private-{route}-{index}");
            let (kind, path, records, counts, exported_name) = match route {
                "claude-total" | "claude-message" => {
                    let mut records = claude_records(&name, known, None);
                    if route == "claude-total" {
                        records[2]["modelUsage"] = json!({candidate:{
                            "inputTokens":10,"outputTokens":20,"cacheReadInputTokens":300,
                            "cacheCreationInputTokens":40,"costUSD":0.0123
                        }});
                    } else {
                        records[1]["message"]["model"] = json!(candidate);
                    }
                    (
                        AgentType::ClaudeCode,
                        Some(claude_path(&deck, &name, deck.workdir())),
                        records,
                        [350, 20, 300, 40],
                        if route == "claude-message" {
                            known
                        } else {
                            candidate
                        },
                    )
                }
                "codex" => {
                    let mut records = codex_records(json!({"type":"task_complete"}));
                    records[0]["payload"]["model"] = json!(candidate);
                    (
                        AgentType::Codex,
                        Some(
                            deck.home_dir()
                                .join(format!(".codex/sessions/2026/10/26/rollout-{name}.jsonl")),
                        ),
                        records,
                        [1500, 80, 900, 0],
                        candidate,
                    )
                }
                _ => (
                    if route == "pi" {
                        AgentType::Pi
                    } else {
                        AgentType::OpenCode
                    },
                    None,
                    vec![json!({
                        "v":1,"type":"reply","agent":route,"id":"private-reply",
                        "model":candidate,"input":100,"output":20,"cache_read":0,
                        "cache_write":0,"cost_usd":0.0042,"stop":"stop"
                    })],
                    [100, 20, 0, 0],
                    candidate,
                ),
            };
            // Start all cases before waiting for OTLP's export batch, so the
            // matrix pays one flush interval instead of one per reply.
            let id = fixture_start(&deck, &name, kind, path.as_deref(), records, deck.workdir());
            runs.push((id, route, candidate, known, exported_name, counts));
        }
    }
    for (id, route, candidate, known, exported_name, counts) in runs {
        let run = receiver.run(&id);
        tokens(&run, counts);
        ended(&run, "completed", "provider_reported");
        let events: Vec<_> = run["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "deck.model_usage")
            .collect();
        assert_eq!(events.len(), 1, "{route}: retain the reply's model usage");
        tokens(events[0], counts);
        if exported_name == known {
            expect_string(events[0], "gen_ai.response.model", known);
        } else if let Some(value) = attr(events[0], "gen_ai.response.model") {
            violations.push(format!(
                "{route}: private model {candidate} exported as {value}"
            ));
        }
    }
    // Check entire serialized bodies, including attributes and events outside
    // agent.run, rather than only the model field we expect to be vulnerable.
    for body in receiver.bodies.lock().unwrap().iter() {
        let body = String::from_utf8_lossy(body);
        for secret in private_models {
            if body.contains(secret) {
                violations.push(format!(
                    "private model {secret} leaked into OTLP request body"
                ));
            }
        }
    }
    let log = std::fs::read_to_string(deck.workdir().join("deck.log")).unwrap();
    for line in log.lines().filter(|line| {
        line.contains(" dot_agent_deck::telemetry:")
            || line.contains(" dot_agent_deck::telemetry::")
    }) {
        for secret in private_models {
            if line.contains(secret) {
                violations.push(format!("private model {secret} leaked into telemetry log"));
            }
        }
    }
    violations.sort();
    violations.dedup();
    assert!(
        violations.is_empty(),
        "model privacy violations:\n{}",
        violations.join("\n")
    );
}

/// Scenario: A synthetic Pi parent records its telemetry environment, which a person's client passes to a second Pi pane's spawn request. Parent and child append different usage, and the receiver must associate each model total with its own run id rather than combining them.
#[spec("telemetry/usage/008")]
#[test]
fn telemetry_usage_008_child_usage_has_its_own_run_identity() {
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let child_name = "pi-child";
    std::fs::write(
        deck.workdir().join(format!("{child_name}.fixture")),
        json!({"records":[{
            "v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini","input":100,"output":20,
            "cache_read":0,"cache_write":0,"cost_usd":0.0042,"stop":"stop"
        }]})
        .to_string(),
    )
    .unwrap();
    let parent = fixture_run(
        &deck,
        &receiver,
        "pi-parent",
        AgentType::Pi,
        None,
        vec![json!({
            "v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini","input":10,"output":2,
            "cache_read":0,"cache_write":0,"cost_usd":0.00042,"stop":"stop"
        })],
        deck.workdir(),
    );
    let parent_environment: Value =
        serde_json::from_slice(&std::fs::read(deck.workdir().join("pi-parent.ready")).unwrap())
            .unwrap();
    // Dispatch goes through the hook socket and has no spawn-env field. A
    // command-prefix assignment would override the already sanitized child
    // environment, bypassing the boundary this regression protects (#1858).
    // Use the person's client instead: agents cannot issue StartAgent, and
    // passing the parent's real values in env still exercises spawn isolation.
    let mut env = vec![("DOT_AGENT_DECK_PANE_ID".into(), "usage-child".into())];
    for key in ["DOT_AGENT_DECK_USAGE_FILE", "OTEL_RESOURCE_ATTRIBUTES"] {
        env.push((key.into(), parent_environment[key].as_str().unwrap().into()));
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(
            DaemonClient::new(deck.attach_socket_path().to_path_buf()).start_agent(
                StartAgentOptions {
                    command: Some(format!("python3 usage-standin.py {child_name} pi")),
                    cwd: Some(deck.workdir().to_string_lossy().into_owned()),
                    display_name: Some(child_name.into()),
                    agent_type: Some(AgentType::Pi),
                    env,
                    ..Default::default()
                },
            ),
        )
        .expect("a person's client starts the child with inherited telemetry env");
    let ready = deck.workdir().join(format!("{child_name}.ready"));
    assert!(
        common::wait_until(WAIT, || std::fs::read_to_string(&ready)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some()),
        "child stand-in never became ready"
    );
    let environment: Value =
        serde_json::from_str(&std::fs::read_to_string(ready).unwrap()).unwrap();
    assert_ne!(
        environment["DOT_AGENT_DECK_USAGE_FILE"], parent_environment["DOT_AGENT_DECK_USAGE_FILE"],
        "child usage must not append to the parent's channel"
    );
    let child_id = environment["OTEL_RESOURCE_ATTRIBUTES"]
        .as_str()
        .unwrap()
        .split(',')
        .find_map(|s| s.strip_prefix("deck.run.id="))
        .unwrap();
    std::fs::write(deck.workdir().join(format!("{child_name}.go")), "go").unwrap();
    let child = receiver.run(child_id);
    assert_ne!(
        string(&parent, "deck.run.id"),
        string(&child, "deck.run.id"),
        "parent and child require independent run ids"
    );
    for (run, counts, cost) in [
        (&parent, [10, 2, 0, 0], 420),
        (&child, [100, 20, 0, 0], 4200),
    ] {
        tokens(run, counts);
        tokens(&model(run, "gpt-5.4-mini"), counts);
        expect_int(run, "deck.cost.microusd", cost);
        expect_string(run, "deck.cost.provenance", "estimated");
        ended(run, "completed", "provider_reported");
    }
}

/// Scenario: A daemon inherits a parent's usage-file path and starts Pi and OpenCode stand-ins with export disabled, then a plain command with export enabled. Each stand-in records its environment and attempts a usage append; without an allocated channel it must see no usage path and leave the parent's file unchanged.
#[spec("telemetry/usage/009")]
#[test]
fn telemetry_usage_009_unallocated_usage_file_is_not_inherited() {
    let receiver = Receiver::start();
    let mut violations = Vec::new();
    for enabled in [false, true] {
        let scratch = common::harness_tempdir().unwrap();
        let inherited = scratch.path().join("parent-usage.jsonl");
        let parent_contents = "parent-run-only\n";
        std::fs::write(&inherited, parent_contents).unwrap();
        let mut builder = TuiDeck::builder()
            .without_agent_credentials()
            .impersonating_pane_signals()
            .with_env("PATH", common::path_with_binary_dir())
            .with_env("DOT_AGENT_DECK_USAGE_FILE", inherited.to_string_lossy())
            .with_continue_session("usage-bootstrap", "cat");
        if enabled {
            builder = builder
                .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
                .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json");
        } else {
            builder = builder.with_env("OTEL_SDK_DISABLED", "true");
        }
        let deck = builder.launch_with_fixture("minimal");
        deck.wait_for_string("[Command Mode Ctrl+D]");
        std::fs::write(deck.workdir().join("usage-standin.py"), STANDIN).unwrap();
        let kinds = if enabled {
            vec![("command", AgentType::None)]
        } else {
            vec![("pi", AgentType::Pi), ("opencode", AgentType::OpenCode)]
        };
        for (family, kind) in kinds {
            let name = format!("unallocated-{enabled}-{family}");
            std::fs::write(
                deck.workdir().join(format!("{name}.fixture")),
                json!({
                    "records":[{"v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini",
                        "input":100,"output":20,"cost_usd":0.0042,"stop":"stop"}]
                })
                .to_string(),
            )
            .unwrap();
            // The plain command uses the same append attempt as Pi so the
            // environment contract is observable even without an agent reader.
            start(
                &deck,
                &name,
                kind,
                deck.workdir(),
                format!("python3 usage-standin.py {name} pi"),
            );
            let ready = deck.workdir().join(format!("{name}.ready"));
            assert!(
                common::wait_until(WAIT, || std::fs::read_to_string(&ready)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .is_some()),
                "{name}: stand-in never recorded its environment"
            );
            let environment: Value =
                serde_json::from_str(&std::fs::read_to_string(ready).unwrap()).unwrap();
            std::fs::write(deck.workdir().join(format!("{name}.go")), "go").unwrap();
            assert!(
                common::wait_until(WAIT, || deck
                    .workdir()
                    .join(format!("{name}.done"))
                    .exists()),
                "{name}: stand-in never completed its append attempt"
            );
            if environment["DOT_AGENT_DECK_USAGE_FILE"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            {
                violations.push(format!("{name}: inherited DOT_AGENT_DECK_USAGE_FILE survived without an allocated channel"));
            }
            if std::fs::read_to_string(&inherited).unwrap() != parent_contents {
                violations.push(format!(
                    "{name}: stand-in appended to the parent's usage file"
                ));
            }
            // Give each case the same pristine parent file, even in RED.
            std::fs::write(&inherited, parent_contents).unwrap();
        }
    }
    assert!(
        violations.is_empty(),
        "usage-file isolation violations:\n{}",
        violations.join("\n")
    );
}

/// PRD #1858: a stand-in for an agent that starts other agents inside its own
/// terminal, by name, as Claude Code's or Codex's shell tool does. Installed
/// where npm installs Codex's launcher, so the deck's launch shim is certain
/// it is the agent itself. Its role is the argument that names one. As
/// `parent` it reports its own Codex session, then
/// runs `codex child` and `pi pi-child` by name, through the shim, and waits
/// for `parent.go`; as a Codex child it writes its rollout and reports it
/// through the real `dot-agent-deck hook`, and as a Pi child it appends to the
/// usage file it was handed and reports through `dot-agent-deck agent-event`.
const NESTED_STANDIN: &str = r#"import json, os, pathlib, subprocess, sys, time
# The deck puts options of its own around a Codex's arguments, and asks it
# things of its own (`codex app-server`): the role is whichever argument names one.
role = next((a for a in sys.argv[1:] if a in ('parent', 'child', 'pi-child')), None)
if role is None: sys.exit(1)
base = pathlib.Path(os.environ['NESTED_BASE'])
(base / (role + '.env')).write_text(json.dumps(dict(os.environ)))
records = json.loads((base / (role + '.records')).read_text())
if role.startswith('pi'):
    target = os.environ.get('DOT_AGENT_DECK_USAGE_FILE')
    if target:
        with open(target, 'a') as out:
            for record in records: out.write(json.dumps(record, separators=(',', ':')) + '\n')
    subprocess.run(['dot-agent-deck', 'agent-event', '--type', 'running', '--cwd', str(base)], check=True)
else:
    home = pathlib.Path(os.environ.get('CODEX_HOME') or os.path.join(os.environ['HOME'], '.codex'))
    rollout = home / 'sessions' / ('rollout-nested-' + role + '.jsonl')
    rollout.parent.mkdir(parents=True, exist_ok=True)
    with rollout.open('a') as out:
        for record in records: out.write(json.dumps(record, separators=(',', ':')) + '\n')
    payload = {'hook_event_name': 'SessionStart', 'session_id': 'nested-' + role, 'cwd': str(base), 'transcript_path': str(rollout), 'source': 'startup'}
    subprocess.run(['dot-agent-deck', 'hook', '--agent', 'codex'], input=json.dumps(payload), text=True, check=True)
if role == 'parent':
    subprocess.run(['codex', 'child'], check=True)
    subprocess.run(['pi', 'pi-child'], check=True)
    while not (base / 'parent.go').exists(): time.sleep(.02)
print('NESTED_STANDIN_DONE_' + role, flush=True)
"#;

fn codex_total(input: u64, output: u64) -> Vec<Value> {
    vec![
        json!({"type":"turn_context","payload":{"model":"gpt-5.4-mini"}}),
        json!({"type":"event_msg","payload":{"type":"task_started"}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":0,"output_tokens":output}}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"done"}}),
    ]
}

/// The run id `environment` hands its agent in `OTEL_RESOURCE_ATTRIBUTES`.
fn resource_attribute<'a>(environment: &'a Value, key: &str) -> Option<&'a str> {
    environment["OTEL_RESOURCE_ATTRIBUTES"]
        .as_str()?
        .split(',')
        .find_map(|pair| pair.strip_prefix(&format!("{key}=")))
}

/// Scenario: A Codex stand-in in a pane starts a second Codex and a Pi inside its own terminal, by name, through the deck's launch shim; each reports through the real hook CLI and writes its own usage. Each nested agent must be exported as its own agent.run, a child of the pane's run in its trace, with only its own tokens, and the pane's run must no longer count them.
#[spec("telemetry/usage/010")]
#[test]
fn telemetry_usage_010_an_agent_started_inside_another_gets_its_own_run() {
    use std::os::unix::fs::PermissionsExt as _;
    let receiver = Receiver::start();
    let deck = launch(&receiver);
    let base = deck.workdir().join("nested");
    std::fs::create_dir_all(&base).unwrap();
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("python3"))
        .find(|p| p.is_file())
        .expect("python3 on PATH for the nested stand-in");
    let package = base.join("lib/node_modules/@openai/codex/bin");
    std::fs::create_dir_all(&package).unwrap();
    let launcher = package.join("codex.js");
    std::fs::write(
        &launcher,
        format!("#!{}\n{NESTED_STANDIN}", python.display()),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let real = base.join("real");
    std::fs::create_dir_all(&real).unwrap();
    for name in ["codex", "pi"] {
        std::os::unix::fs::symlink(&launcher, real.join(name)).unwrap();
    }
    for (role, records) in [
        ("parent", codex_total(1000, 50)),
        ("child", codex_total(30, 5)),
        (
            "pi-child",
            vec![json!({
                "v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini","input":100,"output":20,
                "cache_read":0,"cache_write":0,"cost_usd":0.0042,"stop":"stop"
            })],
        ),
    ] {
        std::fs::write(
            base.join(format!("{role}.records")),
            Value::Array(records).to_string(),
        )
        .unwrap();
    }
    let path = std::env::join_paths(
        std::iter::once(real.clone()).chain(std::env::split_paths(&common::path_with_binary_dir())),
    )
    .unwrap();
    let events = deck.subscribe_events();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(
            DaemonClient::new(deck.attach_socket_path().to_path_buf()).start_agent(
                StartAgentOptions {
                    command: Some("codex parent".into()),
                    cwd: Some(base.to_string_lossy().into_owned()),
                    display_name: Some("nested-parent".into()),
                    agent_type: Some(AgentType::Codex),
                    env: vec![
                        ("DOT_AGENT_DECK_PANE_ID".into(), "usage-nested".into()),
                        ("PATH".into(), path.to_string_lossy().into_owned()),
                        ("NESTED_BASE".into(), base.to_string_lossy().into_owned()),
                    ],
                    ..Default::default()
                },
            ),
        )
        .expect("start the nesting stand-in");
    let environment = |role: &str| -> Value {
        let file = base.join(format!("{role}.env"));
        assert!(
            common::wait_until(WAIT, || std::fs::read_to_string(&file)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .is_some()),
            "the {role} stand-in never started"
        );
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap()
    };
    let parent_env = environment("parent");
    let child_env = environment("child");
    let pi_env = environment("pi-child");
    let parent_id = resource_attribute(&parent_env, "deck.run.id")
        .expect("the pane's run in its agent's resource attributes")
        .to_string();
    assert_eq!(
        parent_env["DOT_AGENT_DECK_TELEMETRY_INSIDE_RUN"], parent_id,
        "the shim marks the agent it is certain of with its run: {parent_env}"
    );
    let mut nested = Vec::new();
    for (role, env, agent) in [("child", &child_env, "codex"), ("pi-child", &pi_env, "pi")] {
        let id = resource_attribute(env, "deck.run.id")
            .unwrap_or_else(|| panic!("{role}: no run id: {env}"))
            .to_string();
        assert_ne!(id, parent_id, "{role} must get a run of its own");
        assert_eq!(env["DOT_AGENT_DECK_TELEMETRY_RUN_ID"], id, "{role}");
        assert_eq!(
            env["DOT_AGENT_DECK_TELEMETRY_PARENT_RUN_ID"], parent_id,
            "{role}"
        );
        assert_eq!(
            resource_attribute(env, "deck.run.parent_id"),
            Some(parent_id.as_str())
        );
        assert_eq!(resource_attribute(env, "deck.agent"), Some(agent));
        nested.push((role, id));
    }
    let usage_file = pi_env["DOT_AGENT_DECK_USAGE_FILE"]
        .as_str()
        .unwrap_or_default();
    assert!(
        usage_file.contains(&format!("{}-", nested[1].1)),
        "the nested Pi writes to a usage file of its own run: {usage_file:?}"
    );
    for (_, id) in &nested {
        events.wait_for(
            |event| event.metadata.get("deck_nested_run") == Some(id),
            WAIT,
        );
    }
    std::fs::write(base.join("parent.go"), "go").unwrap();

    let parent = receiver.run(&parent_id);
    let child = receiver.run(&nested[0].1);
    let pi = receiver.run(&nested[1].1);
    tokens(&parent, [1000, 50, 0, 0]);
    tokens(&child, [30, 5, 0, 0]);
    tokens(&pi, [100, 20, 0, 0]);
    expect_int(&pi, "deck.cost.microusd", 4200);
    assert!(
        attr(&parent, "deck.run.parent_id").is_none(),
        "the pane's run has no parent: {parent}"
    );
    for (run, agent) in [(&child, "codex"), (&pi, "pi")] {
        expect_string(run, "deck.run.parent_id", &parent_id);
        expect_string(run, "deck.agent", agent);
        assert_eq!(
            run["parentSpanId"], parent["spanId"],
            "a child of the pane's run"
        );
        assert_eq!(
            run["traceId"], parent["traceId"],
            "in the pane's run's trace"
        );
        ended(run, "completed", "provider_reported");
    }
}
