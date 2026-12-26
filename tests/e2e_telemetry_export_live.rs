#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Join real interactive agent telemetry to the deck's exported run.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use dot_agent_deck::daemon_protocol::AttachRequest;
use serde_json::Value;
use spec::spec;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

const EXPORT_WAIT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug)]
struct Request {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct Receiver {
    addr: SocketAddr,
    endpoint: String,
    requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Receiver {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind isolated OTLP receiver");
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let captured = Arc::clone(&requests);
        let stopped = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            // Blocking accept: Drop wakes it with a connection of its own.
            for stream in listener.incoming() {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                let stream = stream.expect("accept OTLP request");
                // Native SDKs can open a connection and cancel it at shutdown
                // before sending an HTTP request. Keep accepting the deck's
                // final batch after that empty connection.
                let Some(request) = read_request(&stream) else {
                    continue;
                };
                let protobuf = request
                    .headers
                    .iter()
                    .any(|(key, value)| key == "content-type" && value.contains("protobuf"));
                captured.lock().unwrap().push(request);
                let mut stream = stream;
                let response: &[u8] = if protobuf {
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                };
                let _ = stream.write_all(response);
            }
        });
        Self {
            addr,
            endpoint,
            requests,
            stop,
            worker: Some(worker),
        }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn spans(&self) -> Vec<Value> {
        self.requests()
            .iter()
            .filter(|request| request.path == "/v1/traces")
            // OpenCode chooses its own encoding, independently of the deck's
            // HTTP/JSON setting. Only the deck's JSON traces contain agent.run.
            .filter(|request| serde_json::from_slice::<Value>(&request.body).is_ok())
            .flat_map(|request| {
                let body: Value =
                    serde_json::from_slice(&request.body).expect("OTLP traces must be JSON");
                let mut spans = Vec::new();
                for resource in body["resourceSpans"].as_array().expect("resourceSpans") {
                    for scope in resource["scopeSpans"].as_array().expect("scopeSpans") {
                        spans.extend(scope["spans"].as_array().expect("spans").iter().cloned());
                    }
                }
                spans
            })
            .collect()
    }

    fn run(&self, pane: &str) -> Value {
        assert!(
            common::wait_until(EXPORT_WAIT, || self.spans().iter().any(|span| {
                span["name"] == "agent.run" && attribute(span, "deck.pane.id") == pane
            })),
            "OTLP receiver never received agent.run for pane {pane}; request paths: {:?}",
            self.requests().iter().map(|r| &r.path).collect::<Vec<_>>()
        );
        self.spans()
            .into_iter()
            .find(|span| span["name"] == "agent.run" && attribute(span, "deck.pane.id") == pane)
            .unwrap()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Unblock the worker's accept so it can observe `stop`.
        let _ = TcpStream::connect(self.addr);
        if let Some(worker) = self.worker.take() {
            worker.join().expect("OTLP receiver thread");
        }
    }
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let path = line.split_whitespace().nth(1)?.to_string();
    let mut headers = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.trim_end().split_once(':')?;
        headers.push((key.to_ascii_lowercase(), value.trim().to_string()));
    }
    let mut body = Vec::new();
    if headers
        .iter()
        .any(|(key, value)| key == "transfer-encoding" && value.eq_ignore_ascii_case("chunked"))
    {
        loop {
            line.clear();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let size = usize::from_str_radix(line.trim().split(';').next()?, 16).ok()?;
            if size == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..]).ok()?;
            let mut crlf = [0; 2];
            reader.read_exact(&mut crlf).ok()?;
        }
    } else {
        let size = headers
            .iter()
            .find(|(key, _)| key == "content-length")
            .map(|(_, value)| value.parse::<usize>().expect("Content-Length"))
            .unwrap_or(0);
        body.resize(size, 0);
        reader.read_exact(&mut body).ok()?;
    }
    Some(Request {
        path,
        headers,
        body,
    })
}

fn attribute(value: &Value, key: &str) -> String {
    value["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|attr| attr["key"] == key)
        .and_then(|attr| attr["value"]["stringValue"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// Scenario: Start trusted interactive Claude Haiku in a real attached pane and ask it to copy a uniquely named sentinel through Bash, visibly completing its turn. Close the pane and require the deck's run plus Claude's own metrics or logs to reach the local receiver with the same run id, while deck-owned trace requests exclude the prompt, file contents, filenames and working-directory path.
#[spec("telemetry/otlp/005")]
#[test]
fn telemetry_otlp_005_real_claude_telemetry_joins_deck_run() {
    skip_unless!(common::check_claude_available());
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_env("OTEL_METRIC_EXPORT_INTERVAL", "2000")
        .with_env("OTEL_LOGS_EXPORT_INTERVAL", "2000")
        .with_continue_session(
            "telemetry-haiku",
            "claude --model claude-haiku-4-5-20251001 --allowedTools Bash Read Write",
        )
        .launch_with_fixture("chain-smoke-claude");
    const SENTINEL: &str = "telemetry_1741_sentinel_4b9e.txt";
    const PROOF: &str = "telemetry_1741_proof_4b9e.txt";
    std::fs::write(deck.workdir().join(SENTINEL), "TELEMETRY_REAL_AGENT_OK\n").unwrap();
    deck.wait_for_string("Claude Code v");
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let agent = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("telemetry-haiku"))
        .expect("real interactive Haiku pane");
    let pane = agent.pane_id_env.as_deref().expect("pane id");
    let start = deck.stream_text().len();
    let directive = format!(
        "Use Bash exactly once to run: sleep 3; cat '{}/{SENTINEL}' > '{}/{PROOF}'. Do not modify any other file. Then reply TELEMETRY_DONE and end your turn.",
        deck.workdir().display(),
        deck.workdir().display(),
    );
    common::post_message_on(deck.attach_socket_path(), pane, &agent.id, &directive)
        .expect("post sentinel task to Claude");
    assert!(
        common::wait_until(Duration::from_secs(120), || {
            let stream = deck.stream_text();
            let turn = stream.get(start..).unwrap_or_default();
            common::match_needles_in_order(
                turn.as_bytes(),
                &["Thinking", "Working", "Bash", "Idle"],
            ) == 4
        }),
        "real Claude must visibly complete Thinking → Working/Bash → Idle:\n{}",
        deck.snapshot_grid()
    );
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(PROOF),
        "TELEMETRY_REAL_AGENT_OK",
        Duration::from_secs(10),
    )
    .expect("real Claude must copy the unique fixture sentinel");
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            matches!(request.path.as_str(), "/v1/metrics" | "/v1/logs")
        })),
        "Claude Code never exported its own metrics or logs to the configured receiver"
    );
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::StopAgent {
            id: agent.id.clone(),
            keep_worktree: false,
        },
    )
    .unwrap();
    assert!(response.ok, "close Claude pane: {response:?}");
    let run = receiver.run(pane);
    let run_id = attribute(&run, "deck.run.id");
    assert!(!run_id.is_empty(), "deck run must have a join id");
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            if !matches!(request.path.as_str(), "/v1/metrics" | "/v1/logs") {
                return false;
            }
            let body: Value =
                serde_json::from_slice(&request.body).expect("Claude OTLP body must be JSON");
            ["resourceMetrics", "resourceLogs"].iter().any(|key| {
                body[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|resource| attribute(&resource["resource"], "deck.run.id") == run_id)
            })
        })),
        "Claude metrics/logs must carry the deck's deck.run.id"
    );
    assert!(
        receiver.requests().iter().any(|request| request
            .headers
            .iter()
            .any(|(key, value)| { key == "content-type" && value.contains("json") })),
        "receiver must observe HTTP/JSON telemetry"
    );
    assert_deck_requests_exclude(
        &receiver,
        &[
            &directive,
            "TELEMETRY_REAL_AGENT_OK",
            SENTINEL,
            PROOF,
            &deck.workdir().to_string_lossy(),
        ],
    );
}

/// Scenario: Run trusted interactive Claude Haiku in an attached pane and ask it to copy a unique sentinel through Bash, observing Thinking, Working and Idle. Exit Claude normally so its final usage is written, then require provider-reported Haiku tokens, estimated cost and completed termination on the deck's exported run.
#[spec("telemetry/usage/007")]
#[test]
fn telemetry_usage_007_real_interactive_haiku_usage() {
    skip_unless!(common::check_claude_available());
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "usage-haiku",
            "claude --model claude-haiku-4-5-20251001 --allowedTools Bash Read Write",
        )
        .launch_with_fixture("chain-smoke-claude");
    const SENTINEL: &str = "usage_1858_sentinel_9f07.txt";
    const PROOF: &str = "usage_1858_proof_9f07.txt";
    std::fs::write(deck.workdir().join(SENTINEL), "USAGE_REAL_AGENT_OK_9f07\n").unwrap();
    deck.wait_for_string("Claude Code v");
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let agent = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("usage-haiku"))
        .expect("interactive Haiku pane");
    let pane = agent.pane_id_env.as_deref().unwrap();
    let start = deck.stream_text().len();
    let directive = format!(
        "Use Bash exactly once to run: sleep 3; cat '{}/{SENTINEL}' > '{}/{PROOF}'. Do not modify any other file. Then reply USAGE_DONE and end your turn.",
        deck.workdir().display(),
        deck.workdir().display(),
    );
    common::post_message_on(deck.attach_socket_path(), pane, &agent.id, &directive)
        .expect("post real usage task");
    assert!(
        common::wait_until(Duration::from_secs(120), || {
            let stream = deck.stream_text();
            common::match_needles_in_order(
                stream.get(start..).unwrap_or_default().as_bytes(),
                &["Thinking", "Working", "Bash", "Idle"],
            ) == 4
        }),
        "Haiku must visibly complete Thinking → Working/Bash → Idle:\n{}",
        deck.snapshot_grid()
    );
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(PROOF),
        "USAGE_REAL_AGENT_OK_9f07",
        Duration::from_secs(10),
    )
    .expect("Haiku must copy the unique sentinel");
    // Claude writes cost-state on a normal exit; killing its PTY discards it.
    deck.send_bytes(b"\x04");
    deck.send_keys(b"/exit");
    deck.wait_for_string("/exit");
    deck.send_keys(b"\r");
    let run = receiver.run(pane);
    assert_eq!(
        attribute(&run, "deck.tokens.provenance"),
        "provider_reported",
        "Haiku run must carry usage: {run}"
    );
    assert_eq!(
        attribute(&run, "deck.cost.provenance"),
        "estimated",
        "Haiku cost must be a labelled estimate: {run}"
    );
    assert_eq!(
        attribute(&run, "deck.run.termination"),
        "completed",
        "Haiku completed its turn: {run}"
    );
    assert_eq!(
        attribute(&run, "deck.run.termination.provenance"),
        "provider_reported"
    );
    let usage = run["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| {
            event["name"] == "deck.model_usage"
                && attribute(event, "gen_ai.response.model").starts_with("claude-haiku-")
        })
        .expect("Haiku model usage event");
    assert_eq!(
        attribute(usage, "deck.tokens.provenance"),
        "provider_reported"
    );
    assert_eq!(attribute(usage, "deck.cost.provenance"), "estimated");
    for value in [&run, usage] {
        for key in [
            "gen_ai.usage.input_tokens",
            "gen_ai.usage.output_tokens",
            "deck.cost.microusd",
        ] {
            let integer = value["attributes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|attr| attr["key"] == key)
                .and_then(|attr| {
                    attr["value"]["intValue"]
                        .as_u64()
                        .or_else(|| attr["value"]["intValue"].as_str()?.parse().ok())
                });
            assert!(
                integer.is_some_and(|n| n > 0),
                "positive {key} expected: {value}"
            );
        }
    }
}

// OTLP logs and traces both wrap each resource in field 1, whose resource is
// field 1 again. Decode resource string attributes only; do not search raw
// bytes, where a log body could accidentally satisfy the join assertion.
fn protobuf_messages(bytes: &[u8], wanted: u64) -> Vec<&[u8]> {
    fn varint(bytes: &[u8], offset: &mut usize) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = *bytes.get(*offset)?;
            *offset += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    let mut offset = 0;
    let mut found = Vec::new();
    while offset < bytes.len() {
        let tag = varint(bytes, &mut offset).expect("protobuf field tag");
        match tag & 7 {
            0 => {
                varint(bytes, &mut offset).expect("protobuf varint");
            }
            1 => offset += 8,
            2 => {
                let len = usize::try_from(varint(bytes, &mut offset).expect("protobuf length"))
                    .expect("protobuf length fits usize");
                let end = offset.checked_add(len).expect("protobuf field length");
                let value = bytes.get(offset..end).expect("complete protobuf field");
                if tag >> 3 == wanted {
                    found.push(value);
                }
                offset = end;
            }
            5 => offset += 4,
            wire => panic!("unsupported protobuf wire type {wire}"),
        }
        assert!(offset <= bytes.len(), "complete protobuf scalar");
    }
    found
}

fn request_resources(request: &Request) -> Vec<Value> {
    if let Ok(body) = serde_json::from_slice::<Value>(&request.body) {
        return ["resourceLogs", "resourceSpans", "resourceMetrics"]
            .iter()
            .flat_map(|key| body[key].as_array().into_iter().flatten())
            .map(|entry| entry["resource"].clone())
            .collect();
    }
    assert!(
        request
            .headers
            .iter()
            .any(|(key, value)| key == "content-type" && value.contains("protobuf")),
        "native OpenCode request must use OTLP JSON or protobuf"
    );
    protobuf_messages(&request.body, 1)
        .into_iter()
        .flat_map(|entry| protobuf_messages(entry, 1))
        .map(|resource| {
            let attributes: Vec<Value> = protobuf_messages(resource, 1)
                .into_iter()
                .filter_map(|entry| {
                    let key = *protobuf_messages(entry, 1).first()?;
                    let value = *protobuf_messages(entry, 2).first()?;
                    let strings = protobuf_messages(value, 1);
                    let value = *strings.first()?;
                    Some(serde_json::json!({
                        "key": std::str::from_utf8(key).expect("resource attribute key"),
                        "value": {"stringValue": std::str::from_utf8(value).expect("resource string value")}
                    }))
                })
                .collect();
            serde_json::json!({"attributes": attributes})
        })
        .collect()
}

fn assert_deck_requests_exclude(receiver: &Receiver, private_strings: &[&str]) {
    let requests: Vec<_> = receiver
        .requests()
        .into_iter()
        .filter(|request| {
            request.path == "/v1/traces"
                && request_resources(request)
                    .iter()
                    .any(|resource| attribute(resource, "service.name") == "dot-agent-deck")
        })
        .collect();
    assert!(
        !requests.is_empty(),
        "privacy assertion must inspect at least one deck-owned trace request"
    );
    for request in requests {
        for private in private_strings {
            assert!(!private.is_empty(), "privacy sentinel must be nonempty");
            assert!(
                !request
                    .body
                    .windows(private.len())
                    .any(|window| window == private.as_bytes()),
                "private string {private:?} leaked into a deck-owned OTLP trace request"
            );
        }
    }
}

/// Scenario: Start real interactive OpenCode on the default Haiku, a cheap mini model or the subscription-compatible Luna override and ask it to copy a uniquely named fixture sentinel with Bash, visibly completing its turn. Close the pane and require its deck run and OpenCode's own logs or traces to reach the local receiver with the same resource run id, while deck-owned trace requests exclude the prompt, file contents, filenames and working-directory path.
#[spec("telemetry/otlp/007")]
#[test]
fn telemetry_otlp_007_real_opencode_telemetry_joins_deck_run() {
    skip_unless!(if common::opencode_test_model().contains("mini")
        || common::opencode_test_model() == "openai/gpt-5.6-luna"
        || common::opencode_test_model() == common::OPENCODE_TEST_MODEL_DEFAULT
    {
        Ok(())
    } else {
        Err(
            "telemetry/otlp/007 requires the default Haiku model or a cheap mini or openai/gpt-5.6-luna override in DOT_AGENT_DECK_OPENCODE_TEST_MODEL"
                .to_string(),
        )
    });
    skip_unless!(common::check_opencode_available());
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_opencode_credentials()
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "telemetry-opencode-mini",
            common::opencode_interactive_command(false, true, ""),
        )
        .launch_with_fixture("minimal");
    const SENTINEL: &str = "telemetry_opencode_sentinel_7c31.txt";
    const PROOF: &str = "telemetry_opencode_proof_7c31.txt";
    std::fs::write(deck.workdir().join(SENTINEL), "TELEMETRY_OPENCODE_OK\n").unwrap();
    let composer_wait = std::time::Instant::now();
    let composer = deck.wait_for_grid_string_within("Ask anything", Duration::from_secs(60))
        && deck.wait_for_grid_string_within(common::OPENCODE_SUBMIT_READY, Duration::from_secs(60));
    let agent = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("telemetry-opencode-mini"));
    assert!(
        composer,
        "real interactive OpenCode must render its composer:\n{}\n{}",
        deck.snapshot_grid(),
        opencode_startup_evidence(
            &deck,
            &receiver,
            agent.as_ref().map(|agent| agent.id.as_str())
        )
    );
    eprintln!(
        "OpenCode composer appeared after {:?}",
        composer_wait.elapsed()
    );
    let agent = agent.expect("real interactive OpenCode pane");
    let pane = agent.pane_id_env.as_deref().expect("pane id");
    let start = deck.stream_text().len();
    let directive = format!(
        "Use Bash exactly once to run: sleep 3; cat '{}/{SENTINEL}' > '{}/{PROOF}'. Do not modify any other file. Then reply with TELEMETRY_ followed immediately by OPENCODE_DONE and end your turn.",
        deck.workdir().display(),
        deck.workdir().display(),
    );
    let mut input = common::AttachInput::attach(deck.attach_socket_path(), &agent.id);
    input.write_steps([
        (directive.as_str(), Duration::from_millis(750)),
        ("\r", Duration::ZERO),
    ]);
    assert!(
        common::wait_until(Duration::from_secs(120), || {
            deck.stream_text()
                .get(start..)
                .unwrap_or_default()
                .contains("Working")
        }),
        "real OpenCode must visibly work after the task:\n{}",
        deck.snapshot_grid()
    );
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(PROOF),
        "TELEMETRY_OPENCODE_OK",
        Duration::from_secs(120),
    )
    .expect("real OpenCode must copy the unique fixture sentinel");
    assert!(
        deck.wait_for_grid_string_within("TELEMETRY_OPENCODE_DONE", Duration::from_secs(60)),
        "real OpenCode must visibly finish its turn:\n{}",
        deck.snapshot_grid()
    );
    deck.send_bytes(b"\x04");
    assert!(
        deck.wait_for_grid_string_within("Idle", Duration::from_secs(30)),
        "the completed real OpenCode card must show Idle:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            matches!(request.path.as_str(), "/v1/logs" | "/v1/traces")
                && request_resources(request)
                    .iter()
                    .any(|resource| attribute(resource, "service.name") == "opencode")
        })),
        "OpenCode never exported its own logs or traces to the configured receiver"
    );
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::StopAgent {
            id: agent.id.clone(),
            keep_worktree: false,
        },
    )
    .unwrap();
    assert!(response.ok, "close OpenCode pane: {response:?}");
    let run = receiver.run(pane);
    let run_id = attribute(&run, "deck.run.id");
    assert!(!run_id.is_empty(), "deck run must have a join id");
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            matches!(request.path.as_str(), "/v1/logs" | "/v1/traces")
                && request_resources(request).iter().any(|resource| {
                    attribute(resource, "service.name") == "opencode"
                        && attribute(resource, "deck.run.id") == run_id
                })
        })),
        "OpenCode logs/traces must carry the deck's deck.run.id in their resource"
    );
    assert_deck_requests_exclude(
        &receiver,
        &[
            &directive,
            "TELEMETRY_OPENCODE_OK",
            SENTINEL,
            PROOF,
            &deck.workdir().to_string_lossy(),
        ],
    );
}

/// Issue #2022: what OpenCode was doing when its composer never appeared —
/// the bytes it wrote to its PTY, its processes, its own log and the logs it
/// exported. Only read on a failure.
fn opencode_startup_evidence(deck: &TuiDeck, receiver: &Receiver, agent: Option<&str>) -> String {
    use std::fmt::Write as _;
    // Redact before shortening: a credential cut in half no longer matches.
    let clip = |text: &str, max: usize| -> String {
        common::redact_credentials_for_output(text)
            .chars()
            .take(max)
            .collect()
    };
    let mut out = String::from("--- OpenCode startup evidence (issue #2022) ---\n");
    match agent {
        Some(id) => {
            let raw = common::pane_snapshot_on(deck.attach_socket_path(), id);
            let text = common::redact_credentials_for_output(&String::from_utf8_lossy(&raw));
            let tail: String = text
                .chars()
                .skip(text.chars().count().saturating_sub(2048))
                .collect();
            let _ = writeln!(
                out,
                "pane PTY bytes from the daemon: {}; tail: {tail:?}",
                raw.len()
            );
        }
        None => out.push_str("no agent record named telemetry-opencode-mini\n"),
    }
    let workdir = deck.workdir().canonicalize().unwrap_or_default();
    let processes: Vec<_> = match std::fs::read_dir("/proc") {
        Ok(entries) => entries.flatten().collect(),
        Err(error) => {
            let _ = writeln!(out, "no process details: cannot read /proc: {error}");
            Vec::new()
        }
    };
    for entry in processes {
        let dir = entry.path();
        if std::fs::read_link(dir.join("cwd")).ok().as_deref() != Some(workdir.as_path()) {
            continue;
        }
        let cmdline = std::fs::read(dir.join("cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
            .unwrap_or_default();
        let stat = std::fs::read_to_string(dir.join("stat")).unwrap_or_default();
        let wchan = std::fs::read_to_string(dir.join("wchan")).unwrap_or_default();
        let _ = writeln!(
            out,
            "process {} wchan={wchan} cmd={}",
            clip(&stat, 120),
            clip(&cmdline, 200)
        );
        let pid = entry.file_name().to_string_lossy().to_string();
        if let Ok(ss) = std::process::Command::new("ss").args(["-tnpH"]).output() {
            for line in String::from_utf8_lossy(&ss.stdout).lines() {
                if line.contains(&format!("pid={pid},")) {
                    let _ = writeln!(out, "  socket {line}");
                }
            }
        }
    }
    let home = deck.home_dir();
    for dir in [
        home.join(".local/share/opencode/log"),
        home.join(".local/state/opencode/locks"),
        home.join(".cache/opencode"),
    ] {
        let _ = writeln!(out, "{}:", dir.display());
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let _ = writeln!(out, "  {}", path.display());
            if dir.ends_with("log") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let lines: Vec<_> = text.lines().collect();
                for line in &lines[lines.len().saturating_sub(80)..] {
                    let _ = writeln!(out, "    {}", clip(line, 400));
                }
            }
        }
    }
    for request in receiver.requests() {
        if request_resources(&request)
            .iter()
            .any(|resource| attribute(resource, "service.name") == "opencode")
        {
            let body = String::from_utf8_lossy(&request.body);
            let _ = writeln!(out, "OpenCode {}: {}", request.path, clip(&body, 4000));
        }
    }
    common::redact_credentials_for_output(&out)
}

fn finish_native_join(
    receiver: &Receiver,
    deck: &TuiDeck,
    native_name: &str,
    private_strings: &[&str],
    forbid_logs: bool,
) {
    let agent = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .next()
        .unwrap();
    let pane = agent.pane_id_env.as_deref().unwrap();
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            request_resources(request).iter().any(|resource| {
                attribute(resource, "service.name") != "dot-agent-deck"
                    && !attribute(resource, "deck.run.id").is_empty()
            })
        })),
        "{native_name} never exported its own telemetry before pane close; request paths: {:?}",
        receiver
            .requests()
            .iter()
            .map(|request| &request.path)
            .collect::<Vec<_>>()
    );
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::StopAgent {
            id: agent.id.clone(),
            keep_worktree: false,
        },
    )
    .unwrap();
    assert!(response.ok, "close {native_name} pane: {response:?}");
    let run = receiver.run(pane);
    let run_id = attribute(&run, "deck.run.id");
    assert!(!run_id.is_empty());
    assert!(
        common::wait_until(EXPORT_WAIT, || receiver.requests().iter().any(|request| {
            (!forbid_logs || matches!(request.path.as_str(), "/v1/traces" | "/v1/metrics"))
                && request_resources(request).iter().any(|resource| {
                    attribute(resource, "service.name") != "dot-agent-deck"
                        && attribute(resource, "deck.run.id") == run_id
                })
        })),
        "{native_name} never exported its own telemetry with resource deck.run.id={run_id}; paths/resources: {:?}",
        receiver
            .requests()
            .iter()
            .map(|request| (&request.path, request_resources(request)))
            .collect::<Vec<_>>()
    );
    let requests = receiver.requests();
    if forbid_logs {
        // Issue #1981 M8: the deck's own warnings arrive as logs too; only
        // the agent's must stay off.
        assert!(
            !requests.iter().any(|request| request.path == "/v1/logs"
                && request_resources(request)
                    .iter()
                    .any(|resource| attribute(resource, "service.name") != "dot-agent-deck")),
            "Codex logs carry tool content and must stay off"
        );
    }
    for request in &requests {
        for private in private_strings {
            assert!(!private.is_empty());
            assert!(
                !request
                    .body
                    .windows(private.len())
                    .any(|bytes| bytes == private.as_bytes()),
                "private sentinel {private:?} in {native_name} or deck OTLP payload"
            );
        }
    }
}

/// Scenario: Start real interactive Codex on cheap Luna through a shell script that exports a variable and calls codex by name, then ask it to copy a unique fixture through its shell and observe the proof and completed response. Closing the pane must deliver Codex's own traces or metrics with the deck's resource run id, no Codex logs and no prompt/file/output sentinel in any captured request.
#[spec("telemetry/otlp/018")]
#[test]
fn telemetry_otlp_018_real_codex_safe_telemetry_joins_deck_run() {
    skip_unless!(common::check_codex_available());
    let receiver = Receiver::start();
    let scratch = common::harness_tempdir().unwrap();
    let wrapper = scratch.path().join("run-codex.sh");
    std::fs::write(&wrapper, "#!/bin/sh\nexport FOO=1\ncodex \"$@\"\n").unwrap();
    let wrapper = wrapper.to_str().unwrap().replace('\'', "'\\''");
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_codex_credentials()
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_env("OTEL_METRIC_EXPORT_INTERVAL", "1000")
        .with_continue_session("telemetry-codex-luna", format!("/bin/sh '{wrapper}' --model {} --dangerously-bypass-approvals-and-sandbox -c 'model_reasoning_effort=\"low\"' -c 'analytics.enabled=false'", common::codex_test_model()))
        .launch_with_fixture("minimal");
    const SENTINEL: &str = "telemetry_codex_private_fixture_1741.txt";
    const PROOF: &str = "telemetry_codex_proof_1741.txt";
    const CONTENT: &str = "PRIVATE_CODEX_FILE_1741_e6da";
    const PROMPT: &str = "PRIVATE_CODEX_PROMPT_1741_ae51";
    const OUTPUT: &str = "PRIVATE_CODEX_OUTPUT_1741_d9a7";
    std::fs::write(deck.workdir().join(SENTINEL), CONTENT).unwrap();
    assert!(
        deck.wait_for_grid_string_within("Ask Codex to do anything", Duration::from_secs(60)),
        "Codex composer did not become ready:\n{}",
        deck.snapshot_grid()
    );
    let directive = format!(
        "{PROMPT}: Use the shell exactly once to copy {SENTINEL} to {PROOF} in the current directory. Do not change any other file. Then reply exactly {OUTPUT} and end the turn."
    );
    deck.send_keys(directive.as_bytes());
    deck.wait_for_string(PROMPT);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        deck.send_keys(b"\r");
        if deck.wait_for_grid_string_within("Ask Codex to do anything", Duration::from_secs(2)) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Codex did not submit prompt:\n{}",
            deck.snapshot_grid()
        );
    }
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(PROOF),
        CONTENT,
        Duration::from_secs(100),
    )
    .unwrap_or_else(|state| {
        panic!(
            "real Codex did not do the sentinel work: {state}\n{}",
            deck.snapshot_grid()
        )
    });
    assert!(
        deck.wait_for_grid_string_within(OUTPUT, Duration::from_secs(30)),
        "Codex did not visibly finish:\n{}",
        deck.snapshot_grid()
    );
    deck.send_bytes(b"\x04");
    assert!(
        deck.wait_for_grid_string_within("Idle", Duration::from_secs(20)),
        "Codex card did not settle:\n{}",
        deck.snapshot_grid()
    );
    finish_native_join(
        &receiver,
        &deck,
        "Codex",
        &[PROMPT, CONTENT, SENTINEL, OUTPUT],
        true,
    );
}

/// Scenario: Start real interactive Pi Haiku through the deck's bundled extension and post an inbox directive to copy a uniquely named fixture and reply with a private output marker. Observe the real work and settled card, then require Pi's own metadata export to share the deck's resource run id and the deck's export of the run to carry busy and idle status intervals, while prompt, file and output markers stay out of every captured request.
#[spec("telemetry/otlp/019")]
#[test]
fn telemetry_otlp_019_real_pi_metadata_joins_deck_run() {
    skip_unless!(common::anthropic_api_key().map(|_| ()).ok_or_else(|| {
        "Pi Haiku requires an Anthropic API key; no provider fallback".to_string()
    }));
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("ANTHROPIC_API_KEY", common::anthropic_api_key().unwrap())
        .with_env("DOT_AGENT_DECK_EXPERIMENTAL", "1")
        .with_env("PI_TELEMETRY", "0")
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "telemetry-pi-haiku",
            "pi --provider anthropic --model claude-haiku-4-5 --approve",
        )
        .launch_with_fixture("minimal");
    const SENTINEL: &str = "telemetry_pi_private_fixture_1741.txt";
    const PROOF: &str = "telemetry_pi_proof_1741.txt";
    const CONTENT: &str = "PRIVATE_PI_FILE_1741_79a1";
    const PROMPT: &str = "PRIVATE_PI_PROMPT_1741_f7ab";
    const OUTPUT: &str = "PRIVATE_PI_OUTPUT_1741_a9d3";
    std::fs::write(deck.workdir().join(SENTINEL), CONTENT).unwrap();
    assert!(
        deck.wait_for_grid_string_within("claude-haiku", Duration::from_secs(60)),
        "Pi Haiku did not become ready:\n{}",
        deck.snapshot_grid()
    );
    let directive = format!(
        "{PROMPT}: Use bash exactly once to copy {SENTINEL} to {PROOF} in the current directory. Do not change any other file. Then reply exactly {OUTPUT} and end the turn."
    );
    let agent = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .next()
        .unwrap();
    common::post_message_on(
        deck.attach_socket_path(),
        agent.pane_id_env.as_deref().unwrap(),
        &agent.id,
        &directive,
    )
    .expect("post sentinel directive to Pi's native inbox");
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(PROOF),
        CONTENT,
        Duration::from_secs(100),
    )
    .unwrap_or_else(|state| {
        panic!(
            "real Pi Haiku did not do the sentinel work: {state}\n{}",
            deck.snapshot_grid()
        )
    });
    assert!(
        deck.wait_for_grid_string_within(OUTPUT, Duration::from_secs(30)),
        "Pi did not visibly finish:\n{}",
        deck.snapshot_grid()
    );
    deck.send_bytes(b"\x04");
    assert!(
        deck.wait_for_grid_string_within("Idle", Duration::from_secs(20)),
        "Pi card did not settle:\n{}",
        deck.snapshot_grid()
    );
    finish_native_join(
        &receiver,
        &deck,
        "Pi",
        &[PROMPT, CONTENT, SENTINEL, OUTPUT],
        false,
    );
    // Issue #2078: the deck's own status intervals for the Pi run — what its
    // card showed while Pi worked — reach the export, not only its shell
    // commands.
    let pane = agent.pane_id_env.as_deref().unwrap();
    let run = receiver.run(pane);
    let statuses: Vec<String> = receiver
        .spans()
        .iter()
        .filter(|span| {
            span["name"] == "agent.status"
                && attribute(span, "deck.run.id") == attribute(&run, "deck.run.id")
        })
        .map(|span| attribute(span, "deck.status"))
        .collect();
    assert!(
        statuses.iter().any(|s| s == "thinking" || s == "working"),
        "the Pi run exported no busy status interval: {statuses:?}"
    );
    assert!(
        statuses.iter().any(|s| s == "idle"),
        "the Pi run exported no idle status interval: {statuses:?}"
    );
}

/// Scenario: When Devin is authenticated, start its real interactive pane, ask it to write a unique proof file and visibly complete, then close it. Its own metadata export must carry the deck's resource run id and omit the directive and output markers; missing authentication is reported as unverified by the required-real gate.
#[spec("telemetry/otlp/020")]
#[test]
#[ignore = "quarantined: vfarcic, #2641"]
fn telemetry_otlp_020_real_devin_telemetry_join_when_authenticated() {
    skip_unless!(common::check_devin_available());
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_devin_credentials()
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "telemetry-devin-live",
            "devin --respect-workspace-trust false --permission-mode auto",
        )
        .launch_with_fixture("minimal");
    assert!(
        deck.wait_for_grid_string_within("Ask Devin", Duration::from_secs(60)),
        "Devin did not become ready:\n{}",
        deck.snapshot_grid()
    );
    const PROMPT: &str = "PRIVATE_DEVIN_PROMPT_1741_e8ac";
    const OUTPUT: &str = "PRIVATE_DEVIN_OUTPUT_1741_a18b";
    let directive = format!(
        "{PROMPT}: Use exec once to write exactly TELEMETRY_DEVIN_OK to telemetry_devin_proof_1741.txt. Then reply exactly {OUTPUT} and end the turn."
    );
    deck.send_keys(directive.as_bytes());
    deck.wait_for_string(PROMPT);
    deck.send_keys(b"\r");
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join("telemetry_devin_proof_1741.txt"),
        "TELEMETRY_DEVIN_OK",
        Duration::from_secs(100),
    )
    .expect("real Devin sentinel work");
    assert!(
        deck.wait_for_grid_string_within(OUTPUT, Duration::from_secs(30)),
        "Devin did not visibly finish:\n{}",
        deck.snapshot_grid()
    );
    finish_native_join(&receiver, &deck, "Devin", &[PROMPT, OUTPUT], false);
}

/// Type `input` into the pane of agent `agent_id`, as a person at that pane
/// would, through the daemon's attach socket. The connection is held while
/// the pane streams, so the daemon reads the input before it sees the
/// connection close (issue #1137).
fn type_into_pane(socket: &std::path::Path, agent_id: &str, input: &str) {
    use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_STREAM_IN};
    let mut stream = std::os::unix::net::UnixStream::connect(socket).expect("attach socket");
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let request = serde_json::to_vec(&AttachRequest::AttachStream {
        id: agent_id.to_string(),
        rows: None,
        cols: None,
        geometry_updates: false,
        client_id: None,
        shown: None,
    })
    .unwrap();
    for (kind, bytes) in [(KIND_REQ, &request[..]), (KIND_STREAM_IN, input.as_bytes())] {
        let mut header = [0u8; 5];
        header[0] = kind;
        header[1..5].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        stream.write_all(&header).unwrap();
        stream.write_all(bytes).unwrap();
    }
    stream.flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut buf = [0u8; 4096];
    while std::time::Instant::now() < deadline {
        if let Ok(0) = stream.read(&mut buf) {
            break;
        }
    }
}

/// One `cost-state` record: its `startTime` and its per-model counts (input,
/// output, cache read, cache write).
type CostState = (u64, Vec<(String, [u64; 4])>);

/// End the Claude Code in agent `agent_id`'s pane with `/exit`: typed, then
/// submitted once its command menu offers it, so the Enter is not taken while
/// the command is still being typed.
fn exit_claude(socket: &std::path::Path, agent_id: &str) {
    type_into_pane(socket, agent_id, "/exit");
    assert!(
        common::wait_for_pane_text_on(socket, agent_id, "Exit the CLI", Duration::from_secs(15)),
        "Claude Code never offered /exit"
    );
    type_into_pane(socket, agent_id, "\r");
}

/// Claude Code's own session totals in `transcript`, in order.
fn cost_states(transcript: &std::path::Path) -> Vec<CostState> {
    std::fs::read_to_string(transcript)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["type"] == "cost-state")
        .map(|record| {
            let start = record["startTime"].as_u64().unwrap_or_default();
            let models = record["modelUsage"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(model, usage)| {
                    let count = |key: &str| usage[key].as_u64().unwrap_or_default();
                    (
                        model.clone(),
                        [
                            count("inputTokens"),
                            count("outputTokens"),
                            count("cacheReadInputTokens"),
                            count("cacheCreationInputTokens"),
                        ],
                    )
                })
                .collect();
            (start, models)
        })
        .collect()
}

/// The exported counts of a total — input including both cache parts, as
/// the GenAI conventions count it, output, cache read, cache write — summed
/// over its models.
fn exported_counts(models: &[(String, [u64; 4])]) -> [u64; 4] {
    models.iter().fold([0; 4], |acc, (_, [i, o, r, w])| {
        [acc[0] + i + r + w, acc[1] + o, acc[2] + r, acc[3] + w]
    })
}

fn int_attribute(value: &Value, key: &str) -> Option<u64> {
    value["attributes"]
        .as_array()?
        .iter()
        .find(|attr| attr["key"] == key)
        .and_then(|attr| {
            attr["value"]["intValue"]
                .as_u64()
                .or_else(|| attr["value"]["intValue"].as_str()?.parse().ok())
        })
}

/// The transcript of Claude Code session `session` beneath `home`.
fn find_transcript(home: &std::path::Path, session: &str) -> Option<std::path::PathBuf> {
    let name = format!("{session}.jsonl");
    let mut dirs = vec![home.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !kind.is_symlink() {
                dirs.push(path);
            } else if kind.is_file() && entry.file_name().to_string_lossy() == name {
                return Some(path);
            }
        }
    }
    None
}

/// Scenario: A real interactive Claude Code on Haiku, started with a fixed session id, copies one sentinel file and exits; a second pane then resumes that session with `claude --resume`, copies a second sentinel and exits. The resumed run must carry only what the session's own total grew by during it, as Claude Code's transcript records that total, and the first run its whole total.
#[spec("telemetry/usage/011")]
#[test]
fn telemetry_usage_011_real_claude_resume_counts_only_the_resumed_run() {
    skip_unless!(common::check_claude_available());
    const MODEL: &str = "claude-haiku-4-5-20251001";
    let receiver = Receiver::start();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let session = format!(
        "{:08x}-1858-4{:03x}-8{:03x}-{:012x}",
        (nanos >> 64) as u32 ^ std::process::id(),
        (nanos >> 48) as u16 & 0xfff,
        (nanos >> 36) as u16 & 0xfff,
        nanos as u64 & 0xffff_ffff_ffff,
    );
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "usage-resume-first",
            format!("claude --model {MODEL} --session-id {session} --allowedTools Bash Read Write"),
        )
        .launch_with_fixture("chain-smoke-claude");
    let workdir = deck.workdir().to_path_buf();
    for (sentinel, text) in [
        (
            "resume_1858_first_sentinel_4c2e.txt",
            "RESUME_FIRST_OK_4c2e\n",
        ),
        (
            "resume_1858_second_sentinel_4c2e.txt",
            "RESUME_SECOND_OK_4c2e\n",
        ),
    ] {
        std::fs::write(workdir.join(sentinel), text).unwrap();
    }
    let directive = |n: &str| {
        format!(
            "Use Bash exactly once to run: cat '{dir}/resume_1858_{n}_sentinel_4c2e.txt' > '{dir}/resume_1858_{n}_proof_4c2e.txt'. Do not modify any other file. Then reply RESUME_DONE and end your turn.",
            dir = workdir.display(),
        )
    };
    let socket = deck.attach_socket_path().to_path_buf();
    let agent = |name: &str| {
        let find = || {
            common::agent_records_on(&socket)
                .into_iter()
                .find(|agent| agent.display_name.as_deref() == Some(name))
        };
        assert!(
            common::wait_until(Duration::from_secs(30), || find().is_some()),
            "no agent {name}"
        );
        find().unwrap()
    };
    // The task's proof is written, then the turn that wrote it ends: an Idle
    // from the pane stamped after the proof, not one from before the task.
    let idle_after_proof = |pane: &str, events: &common::EventSub, n: &str| {
        let proof = workdir.join(format!("resume_1858_{n}_proof_4c2e.txt"));
        common::wait_for_file_trimmed_eq(
            &proof,
            &format!("RESUME_{}_OK_4c2e", n.to_ascii_uppercase()),
            Duration::from_secs(180),
        )
        .unwrap_or_else(|e| panic!("Haiku must copy the {n} sentinel: {e:?}"));
        let written: chrono::DateTime<chrono::Utc> = std::fs::metadata(&proof)
            .unwrap()
            .modified()
            .unwrap()
            .into();
        events.wait_for(
            |event| {
                event.pane_id.as_deref() == Some(pane)
                    && event.event_type == dot_agent_deck::event::EventType::Idle
                    && event.timestamp > written
            },
            Duration::from_secs(120),
        );
    };

    // The first run: a new session under the fixed id.
    deck.wait_for_string("Claude Code v");
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let first = agent("usage-resume-first");
    let first_pane = first.pane_id_env.clone().unwrap();
    let events = deck.subscribe_events();
    common::post_message_on(&socket, &first_pane, &first.id, &directive("first"))
        .expect("post the first task");
    idle_after_proof(&first_pane, &events, "first");
    // Claude writes its total on a normal exit; killing its PTY discards it.
    exit_claude(&socket, &first.id);
    let first_run = receiver.run(&first_pane);
    let transcript = find_transcript(deck.home_dir(), &session).expect("the session's transcript");
    let baseline = cost_states(&transcript)
        .pop()
        .expect("Claude Code wrote its total on the first exit");

    // The second run resumes that session in a new pane.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(
            dot_agent_deck::daemon_client::DaemonClient::new(socket.clone()).start_agent(
                dot_agent_deck::daemon_client::StartAgentOptions {
                    command: Some(format!(
                        "claude --model {MODEL} --resume {session} --allowedTools Bash Read Write"
                    )),
                    cwd: Some(workdir.to_string_lossy().into_owned()),
                    display_name: Some("usage-resume-second".into()),
                    agent_type: Some(dot_agent_deck::event::AgentType::ClaudeCode),
                    env: vec![(
                        "DOT_AGENT_DECK_PANE_ID".into(),
                        "usage-resume-second".into(),
                    )],
                    ..Default::default()
                },
            ),
        )
        .expect("start the resumed session");
    let second = agent("usage-resume-second");
    let second_pane = second.pane_id_env.clone().unwrap();
    assert!(
        common::wait_for_pane_text_on(&socket, &second.id, "Claude Code", Duration::from_secs(60)),
        "the resumed Claude Code never started"
    );
    let events = deck.subscribe_events();
    common::post_message_on(&socket, &second_pane, &second.id, &directive("second"))
        .expect("post the second task");
    idle_after_proof(&second_pane, &events, "second");
    exit_claude(&socket, &second.id);
    let second_run = receiver.run(&second_pane);
    let states = cost_states(&transcript);
    let last = states
        .last()
        .expect("a total after the resumed run")
        .clone();
    assert!(
        states.len() > 1 && last != baseline,
        "Claude Code wrote a new total on the resumed run's exit: {states:?}"
    );

    // What the deck must credit each run, from Claude Code's own record: the
    // first its whole total; the resumed one what the total grew by since the
    // first run's, when Claude Code carried that total into the resumed
    // session (same `startTime`), else the resumed session's whole new total.
    let carried = last.0 == baseline.0;
    let grown: Vec<(String, [u64; 4])> = last
        .1
        .iter()
        .map(|(model, now)| {
            let before = baseline
                .1
                .iter()
                .find(|(m, _)| m == model)
                .map(|(_, c)| *c)
                .filter(|_| carried)
                .unwrap_or_default();
            let mut diff = [0; 4];
            for k in 0..4 {
                diff[k] = now[k]
                    .checked_sub(before[k])
                    .expect("a total never goes down");
            }
            (model.clone(), diff)
        })
        .collect();
    eprintln!(
        "telemetry/usage/011: Claude Code {} its total on --resume; baseline {baseline:?}, final {last:?}",
        if carried { "carried" } else { "restarted" }
    );
    for (run, expected) in [
        (&first_run, exported_counts(&baseline.1)),
        (&second_run, exported_counts(&grown)),
    ] {
        assert_eq!(
            attribute(run, "deck.tokens.provenance"),
            "provider_reported",
            "a resumed run's usage must be a number, not incomplete: {run}"
        );
        let exported = [
            "gen_ai.usage.input_tokens",
            "gen_ai.usage.output_tokens",
            "gen_ai.usage.cache_read.input_tokens",
            "gen_ai.usage.cache_write.input_tokens",
        ]
        .map(|key| int_attribute(run, key).unwrap_or_default());
        assert_eq!(exported, expected, "{run}");
    }
    assert!(
        int_attribute(&second_run, "gen_ai.usage.output_tokens").is_some_and(|n| n > 0),
        "the resumed run did work of its own"
    );
}

/// Scenario: A real interactive Claude Code on Haiku is asked to run `claude -p` on Haiku through its Bash tool, writing the nested agent's reply to a proof file, then exits. The deck must export the nested Claude Code as an agent.run of its own, a child of the pane's run in its trace, and the pane's run and the nested run must each carry provider-reported tokens of their own.
#[spec("telemetry/usage/012")]
#[test]
fn telemetry_usage_012_real_claude_started_inside_claude_gets_its_own_run() {
    skip_unless!(common::check_claude_available());
    const MODEL: &str = "claude-haiku-4-5-20251001";
    const PROOF: &str = "nested_1858_proof_7d1a.txt";
    const ANSWER: &str = "NESTED_1858_OK_7d1a";
    let receiver = Receiver::start();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", &receiver.endpoint)
        .with_env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
        .with_continue_session(
            "usage-nesting",
            format!("claude --model {MODEL} --allowedTools Bash Read Write"),
        )
        .launch_with_fixture("chain-smoke-claude");
    deck.wait_for_string("Claude Code v");
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let socket = deck.attach_socket_path().to_path_buf();
    let agent = common::agent_records_on(&socket)
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("usage-nesting"))
        .expect("interactive Haiku pane");
    let pane = agent.pane_id_env.clone().unwrap();
    // Claude Code refuses to start inside another unless CLAUDECODE is unset;
    // `env` then starts it by name, as a shell tool would.
    let directive = format!(
        "Use Bash exactly once to run: env -u CLAUDECODE claude -p --model {MODEL} 'Reply with exactly {ANSWER} and nothing else.' > '{}/{PROOF}'. Do not modify any other file. Then reply NESTING_DONE and end your turn.",
        deck.workdir().display(),
    );
    common::post_message_on(&socket, &pane, &agent.id, &directive).expect("post the nesting task");
    let proof = deck.workdir().join(PROOF);
    assert!(
        common::wait_until(Duration::from_secs(150), || std::fs::read_to_string(&proof)
            .is_ok_and(|s| s.contains(ANSWER))),
        "the nested Claude Code must answer into the proof file:\n{}",
        deck.snapshot_grid()
    );
    let events = deck.subscribe_events();
    events.wait_for(
        |event| {
            event.pane_id.as_deref() == Some(pane.as_str())
                && event.event_type == dot_agent_deck::event::EventType::Idle
                && !event.metadata.contains_key("deck_nested_run")
        },
        Duration::from_secs(120),
    );
    exit_claude(&socket, &agent.id);
    let runs_of_pane = || -> Vec<Value> {
        receiver
            .spans()
            .into_iter()
            .filter(|span| span["name"] == "agent.run" && attribute(span, "deck.pane.id") == pane)
            .collect()
    };
    assert!(
        common::wait_until(EXPORT_WAIT, || runs_of_pane().len() >= 2),
        "the pane's run and the nested run: {:?}",
        runs_of_pane()
    );
    let runs = runs_of_pane();
    let parent = runs
        .iter()
        .find(|run| attribute(run, "deck.run.parent_id").is_empty())
        .expect("the pane's own run");
    let child = runs
        .iter()
        .find(|run| !attribute(run, "deck.run.parent_id").is_empty())
        .expect("the nested run");
    assert_eq!(runs.len(), 2, "one nested run: {runs:?}");
    assert_eq!(
        attribute(child, "deck.run.parent_id"),
        attribute(parent, "deck.run.id")
    );
    assert_ne!(
        attribute(child, "deck.run.id"),
        attribute(parent, "deck.run.id")
    );
    assert_eq!(attribute(child, "deck.agent"), "claude");
    assert_eq!(child["parentSpanId"], parent["spanId"], "{child}");
    assert_eq!(child["traceId"], parent["traceId"]);
    eprintln!(
        "telemetry/usage/012: nested run tokens {} end {}; pane run tokens {}",
        attribute(child, "deck.tokens.provenance"),
        attribute(child, "deck.run.end_reason"),
        attribute(parent, "deck.tokens.provenance"),
    );
    for run in [parent, child] {
        assert_eq!(
            attribute(run, "deck.tokens.provenance"),
            "provider_reported",
            "each run's own usage: {run}"
        );
        assert!(
            int_attribute(run, "gen_ai.usage.output_tokens").is_some_and(|n| n > 0),
            "{run}"
        );
    }
}
