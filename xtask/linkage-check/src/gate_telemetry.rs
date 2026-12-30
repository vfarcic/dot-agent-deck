//! Issue #1850: the OpenTelemetry spans `cargo xtask affected-checks --run`
//! sends — one `affected_checks.run` per invocation and one
//! `affected_checks.command` child per command it runs, saying how long each
//! took. `docs/develop/gate-telemetry.md` lists the attributes.
//!
//! **Off unless the standard `OTEL_*` variables turn it on.** With no
//! `OTEL_EXPORTER_OTLP_ENDPOINT` / `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, or with
//! `OTEL_SDK_DISABLED=true`, [`config_from`] returns `None`, no exporter is
//! built and nothing reaches the network. This module writes no output of its
//! own, so with telemetry off the helper prints exactly what it printed before.
//!
//! **It never fails or stalls the gates.** The send runs on its own thread and
//! [`report`] waits for it at most [`EXPORT_BOUND`]; an error, a panic or a
//! send still running after that is dropped, and the exit status is the gates'
//! own. A panic still prints Rust's panic message, as any thread's does.
//!
//! The workspace has no OpenTelemetry crate to reuse: the deck's own export
//! (PRD #1741, `src/telemetry/otlp.rs`) encodes OTLP by hand over `reqwest`,
//! and this does the same for the few fields it fills, with the same
//! `reqwest`.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const SPAN_RUN: &str = "affected_checks.run";
pub(crate) const SPAN_COMMAND: &str = "affected_checks.command";

/// The longest [`report`] waits for a send, whatever `OTEL_EXPORTER_OTLP_TIMEOUT`
/// says: an unreachable collector costs a gate run at most this.
pub(crate) const EXPORT_BOUND: Duration = Duration::from_secs(3);

/// `service.name` when neither `OTEL_SERVICE_NAME` nor a `service.name` pair in
/// `OTEL_RESOURCE_ATTRIBUTES` sets one: the deck's own, so the spans land
/// beside the deck's `agent.run` and `agent.operation` spans.
pub(crate) const DEFAULT_SERVICE_NAME: &str = "dot-agent-deck";

const SCOPE_NAME: &str = "xtask-affected-checks";

/// `SpanKind.SPAN_KIND_INTERNAL`.
const SPAN_KIND_INTERNAL: u64 = 1;
/// `Status.StatusCode.STATUS_CODE_ERROR`.
const STATUS_CODE_ERROR: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    HttpProtobuf,
    HttpJson,
}

/// Where and how to send, read from the standard `OTEL_*` variables.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) endpoint: String,
    pub(crate) protocol: Protocol,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) timeout: Duration,
    /// `service.name` first, then every `OTEL_RESOURCE_ATTRIBUTES` pair, then
    /// whichever of `deck.run.id`, `deck.pane.id` and `host.name` those lack
    /// and the deck's own variables or the machine supply.
    pub(crate) resource: Vec<(String, String)>,
}

/// Header values are credentials, so only their names are printed.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("endpoint", &self.endpoint)
            .field("protocol", &self.protocol)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .field("timeout", &self.timeout)
            .field("resource", &self.resource)
            .finish()
    }
}

/// The deck's run id in an agent's environment, equal to the run's
/// `deck.run.id` (`RUN_ID_ENV` in the deck's `src/telemetry/shim.rs`).
const RUN_ID_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_RUN_ID";
/// The deck's pane id in an agent's environment, the run's `deck.pane.id`.
const PANE_ID_ENV: &str = "DOT_AGENT_DECK_PANE_ID";

/// The export configuration, or `None` when the environment does not turn
/// export on. `env` looks a variable up and `host_name` reads the machine's
/// host name; [`from_process_env`] passes the real ones.
///
/// Off when `OTEL_SDK_DISABLED` is `true`, when `OTEL_TRACES_EXPORTER` is set
/// and names no `otlp`, when no endpoint is set, and when the protocol is one
/// this cannot send (`grpc`, or anything unrecognised): a `grpc` endpoint does
/// not answer an HTTP POST, so sending would only spend the bound.
pub(crate) fn config_from(
    env: &dyn Fn(&str) -> Option<String>,
    host_name: &dyn Fn() -> Option<String>,
) -> Option<Config> {
    let get = |key: &str| {
        env(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if get("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return None;
    }
    if let Some(exporters) = get("OTEL_TRACES_EXPORTER")
        && !exporters
            .split(',')
            .any(|e| e.trim().eq_ignore_ascii_case("otlp"))
    {
        return None;
    }
    let endpoint = match get("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
        Some(traces) => traces,
        None => format!(
            "{}/v1/traces",
            get("OTEL_EXPORTER_OTLP_ENDPOINT")?.trim_end_matches('/')
        ),
    };
    let protocol = match get("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL")
        .or_else(|| get("OTEL_EXPORTER_OTLP_PROTOCOL"))
        .map(|p| p.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("http/protobuf") => Protocol::HttpProtobuf,
        Some("http/json") => Protocol::HttpJson,
        Some(_) => return None,
    };
    // Header names are case-insensitive, and a repeated one keeps its last
    // value, as the deck's exporter resolves them: sending both would hand the
    // backend a stale credential beside the current one.
    let mut headers: Vec<(String, String)> = Vec::new();
    for (key, value) in get("OTEL_EXPORTER_OTLP_TRACES_HEADERS")
        .or_else(|| get("OTEL_EXPORTER_OTLP_HEADERS"))
        .map(|raw| key_value_list(&raw))
        .unwrap_or_default()
    {
        match headers
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
        {
            Some(existing) => existing.1 = value,
            None => headers.push((key, value)),
        }
    }
    let timeout = get("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT")
        .or_else(|| get("OTEL_EXPORTER_OTLP_TIMEOUT"))
        .and_then(|ms| ms.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .map_or(EXPORT_BOUND, |t| t.min(EXPORT_BOUND));
    // As an SDK resolves it: `OTEL_SERVICE_NAME` wins over a `service.name`
    // pair, and a later pair wins over an earlier one with the same key.
    let mut user: Vec<(String, String)> = Vec::new();
    for (key, value) in get("OTEL_RESOURCE_ATTRIBUTES")
        .map(|raw| key_value_list(&raw))
        .unwrap_or_default()
    {
        user.retain(|(k, _)| *k != key);
        user.push((key, value));
    }
    let service = get("OTEL_SERVICE_NAME")
        .or_else(|| {
            user.iter()
                .find(|(k, _)| k == "service.name")
                .map(|(_, v)| v.clone())
        })
        .unwrap_or_else(|| DEFAULT_SERVICE_NAME.to_string());
    let mut resource = vec![("service.name".to_string(), service)];
    resource.extend(user.into_iter().filter(|(k, _)| k != "service.name"));
    // Issue #1893: Claude Code removes every `OTEL_*` variable from the
    // commands it runs, so a gate run an agent starts arrives without the
    // deck's `OTEL_RESOURCE_ATTRIBUTES`. The deck's own variables survive, and
    // fill the pairs that list would have carried; a pair from it still wins,
    // unless its value is blank, which identifies nothing.
    let fallbacks: [(&str, &dyn Fn() -> Option<String>); 3] = [
        ("deck.run.id", &|| get(RUN_ID_ENV)),
        ("deck.pane.id", &|| get(PANE_ID_ENV)),
        ("host.name", &|| {
            host_name()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
        }),
    ];
    for (key, value) in fallbacks {
        let at = resource.iter().position(|(k, _)| k == key);
        if at.is_some_and(|i| !resource[i].1.trim().is_empty()) {
            continue;
        }
        if let Some(value) = value() {
            match at {
                Some(i) => resource[i].1 = value,
                None => resource.push((key.to_string(), value)),
            }
        }
    }
    Some(Config {
        endpoint,
        protocol,
        headers,
        timeout,
        resource,
    })
}

pub(crate) fn from_process_env() -> Option<Config> {
    config_from(&|key| std::env::var(key).ok(), &read_host_name)
}

/// This machine's host name, read as the deck reads the `host.name` it
/// exports (`read_host_name` in its `src/telemetry/resource.rs`), so the spans
/// group with the deck's by machine.
#[cfg(unix)]
fn read_host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is writable for its whole length, which is what we pass;
    // the result is read only up to the first NUL, and the last byte is never
    // written past.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(unix))]
fn read_host_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// The W3C Baggage `key=value,key2=value2` list `OTEL_RESOURCE_ATTRIBUTES` and
/// `OTEL_EXPORTER_OTLP_HEADERS` use, values percent-decoded.
fn key_value_list(raw: &str) -> Vec<(String, String)> {
    raw.split(',')
        .filter_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            let key = percent_decode(key.trim());
            (!key.is_empty()).then(|| (key, percent_decode(value.trim())))
        })
        .collect()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = bytes
                .get(i + 1..i + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Str(String),
    Int(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) trace_id: [u8; 16],
    pub(crate) span_id: [u8; 8],
    pub(crate) parent_span_id: Option<[u8; 8]>,
    pub(crate) name: &'static str,
    pub(crate) start_unix_nanos: u64,
    pub(crate) end_unix_nanos: u64,
    pub(crate) attributes: Vec<(&'static str, Value)>,
    pub(crate) error: bool,
}

impl Span {
    #[cfg(test)]
    pub(crate) fn attr(&self, key: &str) -> Option<&Value> {
        self.attributes
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }
}

/// What one export sends: the resource and the run's spans, the run first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) resource: Vec<(String, String)>,
    pub(crate) spans: Vec<Span>,
}

/// What the run span says about the plan, known before the first command
/// starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunInfo {
    /// `full`, `text` or `none` (no change, so no command).
    pub(crate) plan: &'static str,
    pub(crate) commands: usize,
}

/// One command's result: its exit code when it exited with one, and whether
/// it passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandResult {
    pub(crate) exit_code: Option<i32>,
    pub(crate) passed: bool,
    /// How many files the command reformatted, for the formatting step that
    /// writes (issue #2074); `None` for every other command.
    pub(crate) files_reformatted: Option<usize>,
    /// The tests that failed, for a failed command whose test report could be
    /// read (issue #3077); empty for every other command.
    pub(crate) failed_tests: Vec<FailedTest>,
    /// What the command waited for (issue #3074); `None` when nothing measured
    /// it.
    pub(crate) waits: Option<Waits>,
}

/// What a command waited for while it ran, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Waits {
    /// For a slot to compile the main crate (`scripts/rustc-gate.sh`).
    pub(crate) compile_slot: SlotWaits,
    /// For a slot to link (`scripts/link-gate.sh`).
    pub(crate) link_slot: SlotWaits,
    /// How long some task on the machine, not just this command's, was
    /// stalled on each resource. `None` where the kernel does not say.
    pub(crate) stalls: Option<Stalls>,
}

/// The waits for one pool's slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SlotWaits {
    /// How many processes found every slot in use.
    pub(crate) count: usize,
    /// Wall time during which at least one of them was waiting, so waits that
    /// overlap count once. The gates write whole seconds.
    pub(crate) wall_ms: u64,
}

/// Linux's `/proc/pressure` `some` totals over a command, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Stalls {
    pub(crate) cpu_ms: u64,
    pub(crate) io_ms: u64,
    pub(crate) memory_ms: u64,
}

/// One test that failed in a gate command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FailedTest {
    pub(crate) name: String,
    /// Killed at nextest's time limit rather than failed by itself.
    pub(crate) timed_out: bool,
}

/// How many names `gates.failed_tests` carries. A broken change can fail
/// thousands of tests, and `gates.failed_tests.count` says how many there were.
pub(crate) const FAILED_TEST_NAMES: usize = 20;

/// Records a run's spans while it runs. Recording is a few vector pushes, so it
/// happens whether or not anything will be sent.
pub(crate) struct RunTrace {
    trace_id: [u8; 16],
    span_id: [u8; 8],
    start_unix_nanos: u64,
    started: Instant,
    info: RunInfo,
    commands: Vec<Span>,
    failed: bool,
    failed_command: Option<String>,
    failed_tests: Vec<FailedTest>,
}

fn unix_nanos_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// `N` random bytes, never all zero (an all-zero id is invalid in OTLP).
/// `RandomState` is seeded from the operating system's randomness, so this
/// needs no crate the workspace does not already build.
fn random_id<const N: usize>() -> [u8; N] {
    loop {
        let mut out = [0u8; N];
        for chunk in out.chunks_mut(8) {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u64(unix_nanos_now());
            hasher.write_u32(std::process::id());
            chunk.copy_from_slice(&hasher.finish().to_le_bytes()[..chunk.len()]);
        }
        if out.iter().any(|b| *b != 0) {
            return out;
        }
    }
}

/// When a run began: the run span starts here, so computing the change counts
/// towards the run's time.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Began {
    unix_nanos: u64,
    at: Instant,
}

impl Began {
    pub(crate) fn now() -> Self {
        Began {
            unix_nanos: unix_nanos_now(),
            at: Instant::now(),
        }
    }
}

impl RunTrace {
    pub(crate) fn start(began: Began, info: RunInfo) -> Self {
        RunTrace {
            trace_id: random_id(),
            span_id: random_id(),
            start_unix_nanos: began.unix_nanos,
            started: began.at,
            info,
            commands: Vec::new(),
            failed: false,
            failed_command: None,
            failed_tests: Vec::new(),
        }
    }

    /// Records one command that started at `started` and has just finished.
    pub(crate) fn command(&mut self, command: String, started: Instant, result: CommandResult) {
        let end = Instant::now();
        let offset = |at: Instant| {
            self.start_unix_nanos + at.saturating_duration_since(self.started).as_nanos() as u64
        };
        let mut attributes = vec![
            ("gates.command", Value::Str(command.clone())),
            (
                "gates.command.outcome",
                Value::Str(outcome(result.passed).to_string()),
            ),
        ];
        if let Some(code) = result.exit_code {
            attributes.push(("gates.command.exit_code", Value::Int(i64::from(code))));
        }
        if let Some(files) = result.files_reformatted {
            attributes.push(("gates.command.files_reformatted", Value::Int(files as i64)));
        }
        if let Some(waits) = result.waits {
            let ms = |n: u64| Value::Int(n as i64);
            attributes.extend([
                (
                    "gates.command.compile_slot.waits",
                    ms(waits.compile_slot.count as u64),
                ),
                (
                    "gates.command.compile_slot.wait_ms",
                    ms(waits.compile_slot.wall_ms),
                ),
                (
                    "gates.command.link_slot.waits",
                    ms(waits.link_slot.count as u64),
                ),
                (
                    "gates.command.link_slot.wait_ms",
                    ms(waits.link_slot.wall_ms),
                ),
            ]);
            if let Some(stalls) = waits.stalls {
                attributes.extend([
                    ("gates.command.stall.cpu_ms", ms(stalls.cpu_ms)),
                    ("gates.command.stall.io_ms", ms(stalls.io_ms)),
                    ("gates.command.stall.memory_ms", ms(stalls.memory_ms)),
                ]);
            }
        }
        self.commands.push(Span {
            trace_id: self.trace_id,
            span_id: random_id(),
            parent_span_id: Some(self.span_id),
            name: SPAN_COMMAND,
            start_unix_nanos: offset(started),
            end_unix_nanos: offset(end),
            attributes,
            error: !result.passed,
        });
        if !result.passed && self.failed_command.is_none() {
            self.failed = true;
            self.failed_command = Some(command);
            self.failed_tests = result.failed_tests;
        }
    }

    /// Marks the run failed before any command ran, for example when the
    /// change could not be computed.
    pub(crate) fn fail(&mut self) {
        self.failed = true;
    }

    /// Ends the run span now and returns every span, the run first.
    pub(crate) fn finish(self) -> Vec<Span> {
        let end = self.start_unix_nanos + self.started.elapsed().as_nanos() as u64;
        let info = self.info;
        let mut attributes = vec![
            ("gates.plan", Value::Str(info.plan.to_string())),
            ("gates.commands.count", Value::Int(info.commands as i64)),
        ];
        attributes.push((
            "gates.outcome",
            Value::Str(outcome(!self.failed).to_string()),
        ));
        let error = self.failed;
        if let Some(failed) = self.failed_command {
            attributes.push(("gates.failed_command", Value::Str(failed)));
        }
        if !self.failed_tests.is_empty() {
            let count = |n: usize| Value::Int(n as i64);
            let timed_out = self.failed_tests.iter().filter(|t| t.timed_out).count();
            let names: Vec<&str> = self
                .failed_tests
                .iter()
                .take(FAILED_TEST_NAMES)
                .map(|t| t.name.as_str())
                .collect();
            attributes.push(("gates.failed_tests", Value::Str(names.join(", "))));
            attributes.push(("gates.failed_tests.count", count(self.failed_tests.len())));
            attributes.push(("gates.failed_tests.timed_out", count(timed_out)));
        }
        let mut spans = vec![Span {
            trace_id: self.trace_id,
            span_id: self.span_id,
            parent_span_id: None,
            name: SPAN_RUN,
            start_unix_nanos: self.start_unix_nanos,
            end_unix_nanos: end,
            attributes,
            error,
        }];
        spans.extend(self.commands);
        spans
    }
}

fn outcome(passed: bool) -> &'static str {
    if passed { "passed" } else { "failed" }
}

/// Sends a batch somewhere. The real one is [`Http`]; the tests use in-memory
/// ones.
pub(crate) trait Exporter: Send + 'static {
    fn export(&self, batch: &Batch) -> Result<(), String>;
}

/// OTLP over HTTP, one attempt, no redirects followed.
pub(crate) struct Http(pub(crate) Config);

impl Exporter for Http {
    fn export(&self, batch: &Batch) -> Result<(), String> {
        let config = &self.0;
        let (body, content_type) = match config.protocol {
            Protocol::HttpProtobuf => (encode_protobuf(batch), "application/x-protobuf"),
            Protocol::HttpJson => (encode_json(batch), "application/json"),
        };
        let client = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            .connect_timeout(config.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        let mut request = client
            .post(&config.endpoint)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        for (key, value) in &config.headers {
            request = request.header(key.as_str(), value.as_str());
        }
        let response = request.send().map_err(|e| e.to_string())?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {}", response.status()))
        }
    }
}

/// Sends `spans` through `exporter` and returns `status` unchanged.
///
/// The send runs on its own thread, and this waits for it at most `bound`. Its
/// error and a send still running after `bound` are dropped without output,
/// and a panic in it does not reach the caller, though Rust's default hook
/// still prints the panic message. A thread still sending when `main` returns
/// ends with the process.
pub(crate) fn report(
    status: ExitCode,
    exporter: Option<Box<dyn Exporter>>,
    resource: Vec<(String, String)>,
    spans: Vec<Span>,
    bound: Duration,
) -> ExitCode {
    let Some(exporter) = exporter else {
        return status;
    };
    let batch = Batch { resource, spans };
    let (done, wait) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("gate-telemetry".to_string())
        .spawn(move || {
            let _ = done.send(exporter.export(&batch));
        });
    if spawned.is_ok() {
        let _ = wait.recv_timeout(bound);
    }
    status
}

// ---- OTLP encoding: only the fields filled above ----

fn put_varint(buf: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        buf.push((value as u8) | 0x80);
        value >>= 7;
    }
    buf.push(value as u8);
}

fn put_tag(buf: &mut Vec<u8>, field: u32, wire: u8) {
    put_varint(buf, (u64::from(field) << 3) | u64::from(wire));
}

fn put_bytes(buf: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    put_tag(buf, field, 2);
    put_varint(buf, bytes.len() as u64);
    buf.extend_from_slice(bytes);
}

fn put_uint(buf: &mut Vec<u8>, field: u32, value: u64) {
    put_tag(buf, field, 0);
    put_varint(buf, value);
}

fn put_fixed64(buf: &mut Vec<u8>, field: u32, value: u64) {
    put_tag(buf, field, 1);
    buf.extend_from_slice(&value.to_le_bytes());
}

/// `common.v1.KeyValue`, with an `AnyValue` of `string_value` (1) or
/// `int_value` (3).
fn key_value(key: &str, value: &Value) -> Vec<u8> {
    let mut any = Vec::new();
    match value {
        Value::Str(s) => put_bytes(&mut any, 1, s.as_bytes()),
        Value::Int(i) => put_uint(&mut any, 3, *i as u64),
    }
    let mut buf = Vec::new();
    put_bytes(&mut buf, 1, key.as_bytes());
    put_bytes(&mut buf, 2, &any);
    buf
}

/// An `ExportTraceServiceRequest` for `http/protobuf`.
pub(crate) fn encode_protobuf(batch: &Batch) -> Vec<u8> {
    let mut resource = Vec::new();
    for (key, value) in &batch.resource {
        put_bytes(
            &mut resource,
            1,
            &key_value(key, &Value::Str(value.clone())),
        );
    }
    let mut scope = Vec::new();
    put_bytes(&mut scope, 1, SCOPE_NAME.as_bytes());
    let mut scope_spans = Vec::new();
    put_bytes(&mut scope_spans, 1, &scope);
    for span in &batch.spans {
        let mut msg = Vec::new();
        put_bytes(&mut msg, 1, &span.trace_id);
        put_bytes(&mut msg, 2, &span.span_id);
        if let Some(parent) = &span.parent_span_id {
            put_bytes(&mut msg, 4, parent);
        }
        put_bytes(&mut msg, 5, span.name.as_bytes());
        put_uint(&mut msg, 6, SPAN_KIND_INTERNAL);
        put_fixed64(&mut msg, 7, span.start_unix_nanos);
        put_fixed64(&mut msg, 8, span.end_unix_nanos);
        for (key, value) in &span.attributes {
            put_bytes(&mut msg, 9, &key_value(key, value));
        }
        if span.error {
            let mut status = Vec::new();
            put_uint(&mut status, 3, STATUS_CODE_ERROR);
            put_bytes(&mut msg, 15, &status);
        }
        put_bytes(&mut scope_spans, 2, &msg);
    }
    let mut resource_spans = Vec::new();
    put_bytes(&mut resource_spans, 1, &resource);
    put_bytes(&mut resource_spans, 2, &scope_spans);
    let mut request = Vec::new();
    put_bytes(&mut request, 1, &resource_spans);
    request
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn json_kv(key: &str, value: &Value) -> serde_json::Value {
    let value = match value {
        Value::Str(s) => serde_json::json!({ "stringValue": s }),
        // OTLP/JSON writes 64-bit integers as decimal strings.
        Value::Int(i) => serde_json::json!({ "intValue": i.to_string() }),
    };
    serde_json::json!({ "key": key, "value": value })
}

/// The OTLP/JSON body for `http/json`; ids are lowercase hex, as that mapping
/// requires.
pub(crate) fn encode_json(batch: &Batch) -> Vec<u8> {
    let spans: Vec<serde_json::Value> = batch
        .spans
        .iter()
        .map(|span| {
            let mut value = serde_json::json!({
                "traceId": hex(&span.trace_id),
                "spanId": hex(&span.span_id),
                "name": span.name,
                "kind": SPAN_KIND_INTERNAL,
                "startTimeUnixNano": span.start_unix_nanos.to_string(),
                "endTimeUnixNano": span.end_unix_nanos.to_string(),
                "attributes": span.attributes.iter()
                    .map(|(k, v)| json_kv(k, v))
                    .collect::<Vec<_>>(),
            });
            if let Some(parent) = &span.parent_span_id {
                value["parentSpanId"] = serde_json::Value::String(hex(parent));
            }
            if span.error {
                value["status"] = serde_json::json!({ "code": STATUS_CODE_ERROR });
            }
            value
        })
        .collect();
    serde_json::json!({
        "resourceSpans": [{
            "resource": {
                "attributes": batch.resource.iter()
                    .map(|(k, v)| json_kv(k, &Value::Str(v.clone())))
                    .collect::<Vec<_>>(),
            },
            "scopeSpans": [{
                "scope": { "name": SCOPE_NAME },
                "spans": spans,
            }],
        }],
    })
    .to_string()
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    /// [`config_from`] on `pairs`, on a machine that reports no host name.
    fn from_pairs(pairs: &[(&str, &str)]) -> Option<Config> {
        config_from(&env(pairs), &|| None)
    }

    const BASE: (&str, &str) = ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector:4318/");

    #[test]
    fn no_otel_environment_builds_no_exporter() {
        let off: &[&[(&str, &str)]] = &[
            &[],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", "  ")],
            &[
                ("OTEL_SERVICE_NAME", "x"),
                ("OTEL_RESOURCE_ATTRIBUTES", "a=b"),
            ],
            &[
                (RUN_ID_ENV, "run-1"),
                (PANE_ID_ENV, "pane-1"),
                ("OTEL_RESOURCE_ATTRIBUTES", "deck.run.id=run-1"),
            ],
            &[BASE, ("OTEL_SDK_DISABLED", "true")],
            &[BASE, ("OTEL_SDK_DISABLED", "TRUE")],
            &[BASE, ("OTEL_TRACES_EXPORTER", "none")],
            &[BASE, ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc")],
            &[BASE, ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "grpc")],
        ];
        for pairs in off {
            assert_eq!(from_pairs(pairs), None, "{pairs:?}");
        }
        let on: &[&[(&str, &str)]] = &[
            &[BASE],
            &[("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://c:4318/x")],
            &[BASE, ("OTEL_SDK_DISABLED", "false")],
            &[BASE, ("OTEL_TRACES_EXPORTER", "console, OTLP")],
            &[BASE, ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")],
        ];
        for pairs in on {
            assert!(from_pairs(pairs).is_some(), "{pairs:?}");
        }
    }

    #[test]
    fn the_endpoint_protocol_headers_and_timeout_follow_the_standard_variables() {
        let config = from_pairs(&[
            BASE,
            (
                "OTEL_EXPORTER_OTLP_HEADERS",
                "x-honeycomb-team=k%3D1, other=2",
            ),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "500"),
        ])
        .unwrap();
        assert_eq!(config.endpoint, "https://collector:4318/v1/traces");
        assert_eq!(config.protocol, Protocol::HttpProtobuf);
        assert_eq!(
            config.headers,
            [
                ("x-honeycomb-team".to_string(), "k=1".to_string()),
                ("other".to_string(), "2".to_string()),
            ]
        );
        assert_eq!(config.timeout, Duration::from_millis(500));
        assert!(
            !format!("{config:?}").contains("k=1"),
            "header values are not printed"
        );

        let config = from_pairs(&[
            BASE,
            ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://c:4318/x"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "a=1"),
            ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", "b=2"),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf"),
            ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "HTTP/JSON"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "600000"),
        ])
        .unwrap();
        assert_eq!(config.endpoint, "http://c:4318/x");
        assert_eq!(config.protocol, Protocol::HttpJson);
        assert_eq!(config.headers, [("b".to_string(), "2".to_string())]);
        assert_eq!(config.timeout, EXPORT_BOUND, "a long timeout is capped");

        let config = from_pairs(&[
            BASE,
            (
                "OTEL_EXPORTER_OTLP_HEADERS",
                "x-honeycomb-team=old,other=1,X-Honeycomb-Team=new",
            ),
        ])
        .unwrap();
        assert_eq!(
            config.headers,
            [
                ("x-honeycomb-team".to_string(), "new".to_string()),
                ("other".to_string(), "1".to_string()),
            ],
            "a repeated header name, in any case, keeps one value: the last"
        );
    }

    #[test]
    fn otel_resource_attributes_reach_the_resource() {
        let deck = "deck.run.id=run-1,deck.pane.id=7,deck.role=coder,host.name=box";
        let config = from_pairs(&[BASE, ("OTEL_RESOURCE_ATTRIBUTES", deck)]).unwrap();
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(
            config.resource,
            pairs(&[
                ("service.name", DEFAULT_SERVICE_NAME),
                ("deck.run.id", "run-1"),
                ("deck.pane.id", "7"),
                ("deck.role", "coder"),
                ("host.name", "box"),
            ])
        );

        let batch = Batch {
            resource: config.resource.clone(),
            spans: RunTrace::start(Began::now(), info()).finish(),
        };
        let json: serde_json::Value = serde_json::from_slice(&encode_json(&batch)).unwrap();
        let attrs = &json["resourceSpans"][0]["resource"]["attributes"];
        for (key, value) in &config.resource {
            assert!(
                attrs.as_array().unwrap().iter().any(
                    |a| a["key"] == key.as_str() && a["value"]["stringValue"] == value.as_str()
                ),
                "{key}={value} missing from {attrs}"
            );
        }
        let protobuf = encode_protobuf(&batch);
        for (key, value) in &config.resource {
            for needle in [key, value] {
                assert!(
                    protobuf
                        .windows(needle.len())
                        .any(|w| w == needle.as_bytes()),
                    "{needle} missing from the protobuf body"
                );
            }
        }
    }

    #[test]
    fn the_service_name_resolves_as_an_sdk_resolves_it() {
        let name = |pairs: &[(&str, &str)]| from_pairs(pairs).unwrap().resource;
        assert_eq!(
            name(&[BASE, ("OTEL_RESOURCE_ATTRIBUTES", "service.name=a,k=v")]),
            [
                ("service.name".to_string(), "a".to_string()),
                ("k".to_string(), "v".to_string())
            ]
        );
        assert_eq!(
            name(&[
                BASE,
                ("OTEL_RESOURCE_ATTRIBUTES", "service.name=a"),
                ("OTEL_SERVICE_NAME", "b"),
            ]),
            [("service.name".to_string(), "b".to_string())]
        );
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_decks_own_variables_fill_a_missing_run_pane_and_host() {
        let resource = |vars: &[(&str, &str)], host: Option<&str>| {
            let host = host.map(str::to_string);
            config_from(&env(vars), &move || host.clone())
                .unwrap()
                .resource
        };

        assert_eq!(
            resource(&[BASE], None),
            pairs(&[("service.name", DEFAULT_SERVICE_NAME)]),
            "nothing is added when neither source has a value"
        );
        assert_eq!(
            resource(&[BASE, (RUN_ID_ENV, " "), (PANE_ID_ENV, "")], Some("  ")),
            pairs(&[("service.name", DEFAULT_SERVICE_NAME)]),
            "a blank value is no value"
        );
        assert_eq!(
            resource(
                &[BASE, (RUN_ID_ENV, "run-1"), (PANE_ID_ENV, "pane-7")],
                Some("box")
            ),
            pairs(&[
                ("service.name", DEFAULT_SERVICE_NAME),
                ("deck.run.id", "run-1"),
                ("deck.pane.id", "pane-7"),
                ("host.name", "box"),
            ]),
            "without OTEL_RESOURCE_ATTRIBUTES, each comes from its fallback"
        );

        // Each fallback applies only to its own missing attribute.
        for (otel, kept) in [
            ("deck.run.id=otel-run", ("deck.run.id", "otel-run")),
            ("deck.pane.id=otel-pane", ("deck.pane.id", "otel-pane")),
            ("host.name=otel-host", ("host.name", "otel-host")),
        ] {
            let got = resource(
                &[
                    BASE,
                    ("OTEL_RESOURCE_ATTRIBUTES", otel),
                    (RUN_ID_ENV, "env-run"),
                    (PANE_ID_ENV, "env-pane"),
                ],
                Some("env-host"),
            );
            for (key, fallback) in [
                ("deck.run.id", "env-run"),
                ("deck.pane.id", "env-pane"),
                ("host.name", "env-host"),
            ] {
                let values: Vec<&str> = got
                    .iter()
                    .filter(|(k, _)| k == key)
                    .map(|(_, v)| v.as_str())
                    .collect();
                let want = if key == kept.0 { kept.1 } else { fallback };
                assert_eq!(values, [want], "{key} with {otel}: {got:?}");
            }
        }

        let config = config_from(
            &env(&[
                BASE,
                (
                    "OTEL_RESOURCE_ATTRIBUTES",
                    "deck.run.id=a,deck.pane.id=b,host.name=c",
                ),
                (RUN_ID_ENV, "env-run"),
                (PANE_ID_ENV, "env-pane"),
            ]),
            &|| panic!("the host name is not read when the resource has one"),
        )
        .unwrap();
        assert_eq!(
            config.resource,
            pairs(&[
                ("service.name", DEFAULT_SERVICE_NAME),
                ("deck.run.id", "a"),
                ("deck.pane.id", "b"),
                ("host.name", "c"),
            ]),
            "a value from OTEL_RESOURCE_ATTRIBUTES wins"
        );

        assert_eq!(
            resource(
                &[
                    BASE,
                    (
                        "OTEL_RESOURCE_ATTRIBUTES",
                        "deck.run.id=,k=v,deck.pane.id=%20,host.name=",
                    ),
                    (RUN_ID_ENV, "env-run"),
                    (PANE_ID_ENV, "env-pane"),
                ],
                Some("env-host"),
            ),
            pairs(&[
                ("service.name", DEFAULT_SERVICE_NAME),
                ("deck.run.id", "env-run"),
                ("k", "v"),
                ("deck.pane.id", "env-pane"),
                ("host.name", "env-host"),
            ]),
            "a blank value in OTEL_RESOURCE_ATTRIBUTES is replaced by its fallback, in place"
        );
    }

    #[test]
    fn the_host_name_is_never_empty() {
        assert!(read_host_name().is_none_or(|h| !h.is_empty() && h == h.trim()));
    }

    fn info() -> RunInfo {
        RunInfo {
            plan: "full",
            commands: 3,
        }
    }

    #[test]
    fn each_command_is_a_child_of_the_run_and_the_first_failure_is_the_outcome() {
        let mut trace = RunTrace::start(Began::now(), info());
        let passed = CommandResult {
            exit_code: Some(0),
            passed: true,
            files_reformatted: None,
            failed_tests: Vec::new(),
            waits: None,
        };
        let failed = CommandResult {
            exit_code: Some(101),
            passed: false,
            files_reformatted: None,
            failed_tests: Vec::new(),
            waits: None,
        };
        trace.command("cargo fmt --check".into(), Instant::now(), passed);
        trace.command("cargo test-fast".into(), Instant::now(), failed);
        let spans = trace.finish();
        let [run, fmt, tests] = spans.as_slice() else {
            panic!("{spans:?}")
        };
        assert_eq!(run.name, SPAN_RUN);
        assert_eq!(run.parent_span_id, None);
        assert!(run.error);
        assert_eq!(
            run.attr("gates.outcome"),
            Some(&Value::Str("failed".into()))
        );
        assert_eq!(
            run.attr("gates.failed_command"),
            Some(&Value::Str("cargo test-fast".into()))
        );
        assert_eq!(run.attr("gates.commands.count"), Some(&Value::Int(3)));
        for (child, command, code) in [
            (fmt, "cargo fmt --check", 0),
            (tests, "cargo test-fast", 101),
        ] {
            assert_eq!(child.name, SPAN_COMMAND);
            assert_eq!(child.trace_id, run.trace_id);
            assert_eq!(child.parent_span_id, Some(run.span_id));
            assert_ne!(child.span_id, run.span_id);
            assert_eq!(
                child.attr("gates.command"),
                Some(&Value::Str(command.into()))
            );
            assert_eq!(
                child.attr("gates.command.exit_code"),
                Some(&Value::Int(code))
            );
            assert!(run.start_unix_nanos <= child.start_unix_nanos);
            assert!(child.start_unix_nanos <= child.end_unix_nanos);
            assert!(child.end_unix_nanos <= run.end_unix_nanos);
        }
        assert!(!fmt.error && tests.error);
    }

    #[test]
    fn a_run_failed_before_any_command_is_failed_without_a_failed_command() {
        let mut trace = RunTrace::start(Began::now(), info());
        trace.fail();
        let spans = trace.finish();
        assert_eq!(spans.len(), 1);
        assert!(spans[0].error);
        assert_eq!(
            spans[0].attr("gates.outcome"),
            Some(&Value::Str("failed".into()))
        );
        assert_eq!(spans[0].attr("gates.failed_command"), None);
    }

    #[test]
    fn a_passing_run_has_no_failed_command_and_no_error_status() {
        let mut trace = RunTrace::start(Began::now(), info());
        let result = CommandResult {
            exit_code: None,
            passed: true,
            files_reformatted: None,
            failed_tests: Vec::new(),
            waits: None,
        };
        trace.command("true".into(), Instant::now(), result);
        let spans = trace.finish();
        assert_eq!(
            spans[0].attr("gates.outcome"),
            Some(&Value::Str("passed".into()))
        );
        assert_eq!(spans[0].attr("gates.failed_command"), None);
        assert_eq!(spans[1].attr("gates.command.exit_code"), None);
        assert_eq!(spans[1].attr("gates.command.files_reformatted"), None);
        assert!(spans.iter().all(|s| !s.error));
        let json = String::from_utf8(encode_json(&Batch {
            resource: Vec::new(),
            spans,
        }))
        .unwrap();
        assert!(!json.contains("status"), "{json}");
    }

    struct Failing;
    impl Exporter for Failing {
        fn export(&self, _: &Batch) -> Result<(), String> {
            Err("connection refused".to_string())
        }
    }

    struct Panicking;
    impl Exporter for Panicking {
        fn export(&self, _: &Batch) -> Result<(), String> {
            panic!("exporter bug")
        }
    }

    /// Never returns: it waits on a channel whose sender the test keeps.
    struct Hanging(Mutex<mpsc::Receiver<()>>);
    impl Exporter for Hanging {
        fn export(&self, _: &Batch) -> Result<(), String> {
            let _ = self.0.lock().unwrap().recv();
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Vec<Batch>>>);
    impl Exporter for Memory {
        fn export(&self, batch: &Batch) -> Result<(), String> {
            self.0.lock().unwrap().push(batch.clone());
            Ok(())
        }
    }

    #[test]
    fn an_export_failure_does_not_change_the_exit_code() {
        for status in [ExitCode::SUCCESS, ExitCode::FAILURE] {
            let spans = || RunTrace::start(Began::now(), info()).finish();
            let bound = Duration::from_secs(5);
            assert_eq!(
                report(status, Some(Box::new(Failing)), Vec::new(), spans(), bound),
                status
            );
            assert_eq!(
                report(
                    status,
                    Some(Box::new(Panicking)),
                    Vec::new(),
                    spans(),
                    bound
                ),
                status
            );
            assert_eq!(report(status, None, Vec::new(), spans(), bound), status);
        }
    }

    #[test]
    fn a_send_that_does_not_finish_is_abandoned_at_the_bound() {
        let (_keep, never) = mpsc::channel();
        let started = Instant::now();
        let status = report(
            ExitCode::FAILURE,
            Some(Box::new(Hanging(Mutex::new(never)))),
            Vec::new(),
            RunTrace::start(Began::now(), info()).finish(),
            Duration::from_millis(50),
        );
        assert_eq!(status, ExitCode::FAILURE);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_exporter_receives_the_resource_and_every_span() {
        let memory = Memory::default();
        let resource = vec![("service.name".to_string(), "s".to_string())];
        let spans = RunTrace::start(Began::now(), info()).finish();
        let status = report(
            ExitCode::SUCCESS,
            Some(Box::new(memory.clone())),
            resource.clone(),
            spans.clone(),
            Duration::from_secs(5),
        );
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(*memory.0.lock().unwrap(), [Batch { resource, spans }]);
    }

    /// Issue #3077: a failed run names the tests that failed, up to a bound,
    /// and counts them all; a run with none carries no such attribute.
    #[test]
    fn a_failed_run_names_the_tests_that_failed() {
        let run = |failed_tests: Vec<FailedTest>| {
            let mut trace = RunTrace::start(Began::now(), info());
            trace.command(
                "cargo test-fast".into(),
                Instant::now(),
                CommandResult {
                    exit_code: Some(100),
                    passed: false,
                    files_reformatted: None,
                    failed_tests,
                    waits: None,
                },
            );
            trace.finish().remove(0)
        };
        let failed = |name: &str, timed_out| FailedTest {
            name: name.into(),
            timed_out,
        };
        let span = run(vec![failed("a::one", false), failed("two", true)]);
        assert_eq!(
            span.attr("gates.failed_tests"),
            Some(&Value::Str("a::one, two".into()))
        );
        assert_eq!(span.attr("gates.failed_tests.count"), Some(&Value::Int(2)));
        assert_eq!(
            span.attr("gates.failed_tests.timed_out"),
            Some(&Value::Int(1))
        );

        let span = run(vec![failed("t", false); FAILED_TEST_NAMES + 5]);
        assert_eq!(
            span.attr("gates.failed_tests"),
            Some(&Value::Str(["t"; FAILED_TEST_NAMES].join(", ")))
        );
        assert_eq!(
            span.attr("gates.failed_tests.count"),
            Some(&Value::Int(FAILED_TEST_NAMES as i64 + 5))
        );

        let span = run(Vec::new());
        assert_eq!(span.attr("gates.failed_tests"), None);
        assert_eq!(span.attr("gates.failed_tests.count"), None);
    }

    /// Issue #2074: the formatting step that writes records how many files it
    /// rewrote, zero included, so a run where it changed nothing is told apart
    /// from one where it did.
    #[test]
    fn the_formatting_step_records_how_many_files_it_reformatted() {
        let mut trace = RunTrace::start(Began::now(), info());
        for files in [0, 2] {
            trace.command(
                "cargo fmt -- -l".into(),
                Instant::now(),
                CommandResult {
                    exit_code: Some(0),
                    passed: true,
                    files_reformatted: Some(files),
                    failed_tests: Vec::new(),
                    waits: None,
                },
            );
        }
        let spans = trace.finish();
        assert_eq!(
            spans[1].attr("gates.command.files_reformatted"),
            Some(&Value::Int(0))
        );
        assert_eq!(
            spans[2].attr("gates.command.files_reformatted"),
            Some(&Value::Int(2))
        );
    }

    #[test]
    fn the_json_body_is_otlp_json() {
        let mut trace = RunTrace::start(Began::now(), info());
        trace.command(
            "cargo test-fast".into(),
            Instant::now(),
            CommandResult {
                exit_code: Some(1),
                passed: false,
                files_reformatted: None,
                failed_tests: Vec::new(),
                waits: None,
            },
        );
        let spans = trace.finish();
        let json: serde_json::Value = serde_json::from_slice(&encode_json(&Batch {
            resource: Vec::new(),
            spans: spans.clone(),
        }))
        .unwrap();
        let out = &json["resourceSpans"][0]["scopeSpans"][0]["spans"];
        assert_eq!(out[0]["name"], SPAN_RUN);
        assert_eq!(out[0]["traceId"], hex(&spans[0].trace_id));
        assert_eq!(out[0]["traceId"].as_str().unwrap().len(), 32);
        assert_eq!(out[1]["parentSpanId"], hex(&spans[0].span_id));
        assert_eq!(out[1]["status"]["code"], STATUS_CODE_ERROR);
        assert!(
            out[1]["attributes"].as_array().unwrap().iter().any(|a| {
                a["key"] == "gates.command.exit_code" && a["value"]["intValue"] == "1"
            })
        );
    }

    #[test]
    fn ids_are_random_and_never_zero() {
        let a: [u8; 16] = random_id();
        let b: [u8; 16] = random_id();
        assert_ne!(a, b);
        assert!(a.iter().any(|x| *x != 0));
    }
}
