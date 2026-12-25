#![cfg(feature = "e2e")]

//! Fleet's daemon contract through the real binary, attach and hook sockets.
//! Raw JSON keeps these RED tests buildable before the additive verbs exist.
//! Agents and gh are recording stand-ins; this target needs no credentials.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/fleet_view_lines.rs"]
mod lines;
#[path = "support/inbox_route.rs"]
mod route;

use inbox::{Endpoint, Pane};
use serde_json::{Value, json};
use spec::spec;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(15);
const ROUND_THREE: &str = include_str!("fixtures/fleet_view/dispatcher_view.json");
const CONTROL_TEXT: &str =
    "Keep the user's words: café, $HOME, `main`.\nDo not merge; ask me first.";
const GUIDANCE: &str = "fleet-guidance-2616-sentinel: explain why this work needs me.";

fn repo_guidance(test: &FleetDeck) {
    std::fs::write(
        test.daemon.cwd().join(".dot-agent-deck.toml"),
        format!("[fleet_view]\nguidance = \"\"\"{GUIDANCE}\"\"\"\n"),
    )
    .unwrap();
}

fn item_view() -> Value {
    let mut composition = view();
    composition[1]["updateComponents"]["components"] = json!([
        {"id":"root", "component":"Column", "children":["item"]},
        {"id":"item", "component":"Item", "reference":"item-ref",
         "summary":"A decision needs you", "recommendation":"Hold this issue",
         "actions":["item-action"], "details":["item-details"]},
        {"id":"item-ref", "component":"DeckRef", "kind":"issue", "number":2616},
        {"id":"item-action", "component":"PromptButton", "agent":"dispatcher", "text":"Hold issue 2616"},
        {"id":"item-details", "component":"Text", "text":"Details stay available when expanded."}
    ]);
    composition
}

const HTML_PAGE_MAX_BYTES: usize = 128 * 1024;
const HTML_PAGE: &str = "<!doctype html><html><body><h1>Release train</h1><button id=\"hold\" data-fleet-prompt=\"Hold the release\">Hold</button></body></html>";

fn html_view(html: &str) -> Value {
    let mut composition = item_view();
    let nodes = composition[1]["updateComponents"]["components"]
        .as_array_mut()
        .unwrap();
    nodes[0]["children"] = json!(["item", "page"]);
    nodes.push(json!({"id":"page", "component":"HtmlPage", "html":html}));
    composition
}

struct FleetDeck {
    daemon: common::DaemonProc,
    scratch: tempfile::TempDir,
    worktrees: Vec<PathBuf>,
}

impl Drop for FleetDeck {
    fn drop(&mut self) {
        // Units' Pane guards stop their agents before this removes their worktrees.
        for path in &self.worktrees {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

impl FleetDeck {
    fn new(extra: &[(&str, &str)]) -> Self {
        Self::with_gh(
            extra,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FLEET_TEST_GH_CALLS\"\nexit 1\n",
        )
    }

    fn with_gh(extra: &[(&str, &str)], gh_script: &str) -> Self {
        let scratch = common::harness_tempdir().unwrap();
        let command = route::command(scratch.path());
        let config = scratch.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                "default_command = {}\n",
                serde_json::to_string(&command).unwrap()
            ),
        )
        .unwrap();
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let gh = bin.join("gh");
        std::fs::write(&gh, gh_script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let calls = scratch.path().join("gh-calls");
        let mut env = vec![
            ("DOT_AGENT_DECK_CONFIG", config.to_str().unwrap()),
            ("PATH", path.as_str()),
            ("FLEET_TEST_GH_CALLS", calls.to_str().unwrap()),
            // Test the daemon without the desktop's presentation gate.
            ("DOT_AGENT_DECK_EXPERIMENTAL", "0"),
        ];
        env.extend_from_slice(extra);
        let daemon = inbox::daemon_unbound(&env);
        let init = common::fixture_git(daemon.cwd(), daemon.home())
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        assert!(init.status.success(), "fixture git init: {init:?}");
        std::fs::write(
            daemon.cwd().join(".dot-agent-deck.toml"),
            "# Fleet fixture\n",
        )
        .unwrap();
        // The repository is the daemon's HOME, where a `codex` on `PATH` the
        // deck probes writes while `git add -A` runs.
        std::fs::write(daemon.cwd().join(".git/info/exclude"), "/.codex/\n").unwrap();
        common::commit_fixture_repo(daemon.cwd());
        Self {
            daemon,
            scratch,
            worktrees: Vec::new(),
        }
    }

    fn dispatcher(&self, name: &str) -> Pane {
        // The client's seeded start records AuthoringKind::Dispatcher without
        // posting a seed. This isolates fleet messages from setup's seed mail.
        let pane = route::start(
            &self.daemon,
            name,
            json!({"client_seeded_kind":"dispatcher"}),
        );
        inbox::status(&self.daemon, &pane, "session_start", "codex");
        inbox::status(&self.daemon, &pane, "thinking", "codex");
        pane
    }

    fn unit(&mut self, dispatcher: &Pane) -> Pane {
        let cwd = self.daemon.cwd();
        let worktree = cwd.parent().unwrap().join(format!(
            "{}-dispatch-fleet-unit",
            cwd.file_name().unwrap().to_string_lossy()
        ));
        self.worktrees.push(worktree.clone());
        route::cli(
            &self.daemon,
            dispatcher,
            cwd,
            &[
                "dispatch",
                "fleet-unit",
                "--single",
                "--task",
                "Wait for the fleet test; do not report.",
            ],
        );
        let agent = RefCell::new(None);
        assert!(
            common::wait_until(common::load_scaled(WAIT), || {
                *agent.borrow_mut() = common::agent_records_on(self.daemon.attach_socket())
                    .into_iter()
                    .find(|r| {
                        r.cwd
                            .as_deref()
                            .is_some_and(|p| std::path::Path::new(p) == worktree)
                    })
                    .map(|r| r.id);
                agent.borrow().is_some()
            }),
            "dispatched unit must start"
        );
        let unit = route::observe(&self.daemon, &agent.into_inner().unwrap());
        // Settle the dispatch task before measuring fleet's marginal traffic.
        inbox::fetch(&self.daemon, &unit, true);
        inbox::fetch(&self.daemon, dispatcher, true);
        unit
    }

    fn gh_calls(&self) -> Vec<u8> {
        std::fs::read(self.scratch.path().join("gh-calls")).unwrap_or_default()
    }
}

fn describe(out: &Output) -> String {
    format!(
        "exit {:?}; stdout={}; stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn view() -> Value {
    let fixture: Value = serde_json::from_str(ROUND_THREE).unwrap();
    json!([
        fixture[0],
        {"version":"1.0", "updateComponents":{"surfaceId":"fleet", "components":[
            {"id":"root", "component":"Column", "children":["send-control"]},
            {"id":"send-control", "component":"PromptButton", "agent":"dispatcher", "text":CONTROL_TEXT}
        ]}},
        {"version":"1.0", "updateDataModel":{"surfaceId":"fleet", "path":"/composedAt", "value":chrono::Utc::now().to_rfc3339()}}
    ])
}

fn send(test: &FleetDeck, pane: &Pane, messages: &Value) -> Output {
    let path = test.scratch.path().join(format!("view-{}.json", pane.id));
    std::fs::write(&path, messages.to_string()).unwrap();
    route::cli_output(
        &test.daemon,
        pane,
        test.daemon.cwd(),
        &["fleet", "send", "--file", path.to_str().unwrap()],
    )
}

fn accepted(test: &FleetDeck, pane: &Pane, messages: &Value, revision: u64) {
    let out = send(test, pane, messages);
    assert_eq!(out.status.code(), Some(0), "fleet send: {}", describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains(&format!("Fleet view accepted (revision {revision})")),
        "fleet send must acknowledge its revision: {}",
        describe(&out)
    );
}

fn list(test: &FleetDeck) -> Value {
    let reply = inbox::attach(&test.daemon, json!({"op":"list-fleet-views"}));
    assert_eq!(reply["ok"], true, "ListFleetViews: {reply}");
    assert!(
        reply["fleet_views"]["dispatchers"].is_array(),
        "ListFleetViews dispatchers: {reply}"
    );
    assert!(
        reply["fleet_views"]["unowned_agents"].is_array(),
        "ListFleetViews unowned_agents: {reply}"
    );
    reply["fleet_views"].clone()
}

fn entry(test: &FleetDeck, pane: &Pane) -> Value {
    let listing = list(test);
    listing["dispatchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["dispatcher_pane_id"] == pane.id)
        .unwrap_or_else(|| panic!("dispatcher {} absent: {listing}", pane.id))
        .clone()
}

fn request(test: &FleetDeck, dispatcher: &Pane, force: bool) -> Value {
    request_version(test, dispatcher, force, None)
}

fn request_version(
    test: &FleetDeck,
    dispatcher: &Pane,
    force: bool,
    version: Option<u32>,
) -> Value {
    let mut payload =
        json!({"op":"request-fleet-view", "dispatcher_pane_id":dispatcher.id, "force":force});
    if let Some(version) = version {
        payload["catalog_version"] = json!(version);
    }
    let reply = inbox::attach(&test.daemon, payload);
    assert_eq!(reply["ok"], true, "RequestFleetView: {reply}");
    assert!(
        reply["fleet_view_request"]["asked"].is_boolean(),
        "RequestFleetView result: {reply}"
    );
    reply["fleet_view_request"].clone()
}

fn messages(test: &FleetDeck, pane: &Pane) -> Vec<Value> {
    let reply = inbox::attach(
        &test.daemon,
        json!({"op":"list-inbox", "pane_id":pane.id, "bodies":true}),
    );
    assert_eq!(reply["ok"], true, "ListInbox: {reply}");
    reply["inbox_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn ids(test: &FleetDeck, pane: &Pane) -> Vec<String> {
    messages(test, pane)
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Remove the deck's envelope without trimming or normalising the body.
fn message_body(message: &Value) -> &str {
    let text = message["text"]
        .as_str()
        .expect("ListInbox bodies requested");
    let id = message["id"].as_str().unwrap();
    let (header, rest) = text.split_once('\n').expect("message envelope header");
    assert!(header.starts_with(&format!("[dot-agent-deck message {id} from ")));
    let (sender, rest) = rest.split_once('\n').expect("message sender line");
    assert!(sender.starts_with("Sent by: "));
    rest.strip_suffix(&format!("\n[end of dot-agent-deck message {id}]"))
        .expect("message envelope footer")
}

fn timestamp(value: &Value) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(value.as_str().expect("timestamp is a string"))
        .expect("timestamp is RFC3339")
}

/// Scenario: Run fleet catalog in an isolated home with neither socket present. It prints the version-one input, reference and board components without Item, repository guidance or starting a daemon.
#[test]
#[spec("fleet-view/cli/001")]
fn fleet_view_cli_001_catalog_needs_no_daemon() {
    let dir = common::harness_tempdir().unwrap();
    let hook = dir.path().join("absent-hook.sock");
    let attach = dir.path().join("absent-attach.sock");
    let out = Command::new(common::contained_deck_binary())
        .args(["fleet", "catalog"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.path())
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
        .env("DOT_AGENT_DECK_SOCKET", &hook)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "catalog: {}", describe(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    for name in [
        "PromptButton",
        "DeckRef",
        "ChoicePicker",
        "TextField",
        "Board",
    ] {
        assert!(text.contains(name), "catalog lacks {name}: {text}");
    }
    assert!(
        text.contains("/fleet/v1/catalog.json"),
        "default is version 1: {text}"
    );
    assert!(!text.contains("`Item`"), "version 1 must omit Item: {text}");
    assert!(
        !text.contains("Guidance for this repository"),
        "a folder without guidance has no guidance heading: {text}"
    );
    assert!(
        !hook.exists() && !attach.exists(),
        "catalog must not spawn a daemon"
    );
}

/// Scenario: Print both catalog versions from a folder with unique repository guidance, then request an unknown version. Both supported catalogs end with the guidance, only version two offers Item, and the unknown version is refused with a reason.
#[test]
#[spec("fleet-view/cli/002")]
fn fleet_view_cli_002_catalog_versions_and_repository_guidance() {
    let dir = common::harness_tempdir().unwrap();
    std::fs::write(
        dir.path().join(".dot-agent-deck.toml"),
        format!("[fleet_view]\nguidance = \"\"\"{GUIDANCE}\"\"\"\n"),
    )
    .unwrap();
    let catalog = |extra: &[&str]| {
        Command::new(common::contained_deck_binary())
            .args(["fleet", "catalog"])
            .args(extra)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    // Exercise the new flag first, so the initial RED identifies its absence.
    let second = catalog(&["--catalog-version", "2"]);
    assert_eq!(
        second.status.code(),
        Some(0),
        "version 2: {}",
        describe(&second)
    );
    let second_text = String::from_utf8_lossy(&second.stdout);
    assert!(
        second_text.contains("`Item`"),
        "version 2 offers Item: {second_text}"
    );
    for output in [catalog(&[]), catalog(&["--catalog-version", "1"]), second] {
        assert_eq!(
            output.status.code(),
            Some(0),
            "catalog: {}",
            describe(&output)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains("Guidance for this repository"),
            "guidance heading: {text}"
        );
        assert!(
            text.trim_end().ends_with(GUIDANCE),
            "guidance ends the catalog: {text}"
        );
    }
    let first = catalog(&[]);
    assert!(!String::from_utf8_lossy(&first.stdout).contains("`Item`"));
    let unknown = catalog(&["--catalog-version", "999"]);
    assert!(
        !unknown.status.success(),
        "unknown version accepted: {}",
        describe(&unknown)
    );
    let reason = describe(&unknown).to_lowercase();
    assert!(
        reason.contains("999")
            && reason.contains("version")
            && (reason.contains("unknown")
                || reason.contains("unsupported")
                || reason.contains("not supported")),
        "unknown catalog version needs a reason: {reason}"
    );
}

/// Scenario: Print each of the three Fleet catalogs with no daemon running. Version three offers HtmlPage alongside structured controls, and both its text and JSON guidance explain that agent scripts do not run and viewport-relative root heights must be avoided; older catalogs remain available without HtmlPage.
#[test]
#[spec("fleet-view/cli/003")]
fn fleet_view_cli_003_html_catalog_is_additive_and_needs_no_daemon() {
    let dir = common::harness_tempdir().unwrap();
    let hook = dir.path().join("absent-hook.sock");
    let attach = dir.path().join("absent-attach.sock");
    for version in [3, 1, 2] {
        let out = Command::new(common::contained_deck_binary())
            .args([
                "fleet",
                "catalog",
                "--catalog-version",
                &version.to_string(),
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
            .env("DOT_AGENT_DECK_SOCKET", &hook)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "catalog version {version}: {}",
            describe(&out)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("`PromptButton`"),
            "structured controls remain valid: {text}"
        );
        assert_eq!(
            text.contains("`HtmlPage`"),
            version == 3,
            "HtmlPage is new in v3: {text}"
        );
        if version == 3 {
            for field in ["`html`", "`Item`", "data-fleet-prompt", "data-fleet-open"] {
                assert!(text.contains(field), "v3 catalog lacks {field}: {text}");
            }
            let machine = Command::new(common::contained_deck_binary())
                .args(["fleet", "catalog", "--catalog-version", "3", "--json"])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", dir.path())
                .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
                .env("DOT_AGENT_DECK_SOCKET", &hook)
                .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                machine.status.success(),
                "JSON catalog: {}",
                describe(&machine)
            );
            let catalog: Value = serde_json::from_slice(&machine.stdout).unwrap();
            let page = catalog["components"]
                .as_array()
                .unwrap()
                .iter()
                .find(|component| component["name"] == "HtmlPage")
                .unwrap();
            let html = page["properties"]
                .as_array()
                .unwrap()
                .iter()
                .find(|property| property["name"] == "html")
                .unwrap();
            let doc = html["doc"].as_str().unwrap();
            let mut violations = Vec::new();
            if doc.to_lowercase().contains("scripts") {
                violations.push(format!(
                    "HtmlPage.html must not advertise scripts in text or JSON: {doc}"
                ));
            }
            assert!(
                text.contains(doc),
                "the text and JSON catalogs describe the same html prop"
            );
            for (format, guidance) in [
                ("text", text.as_ref()),
                ("JSON", catalog["guidance"].as_str().unwrap()),
            ] {
                if !guidance.contains("Scripts of your own do not run") {
                    violations.push(format!(
                        "{format} must explain that agent scripts do not run"
                    ));
                }
                if !guidance.contains("100vh")
                    || !guidance.contains("height: 100%")
                    || !guidance.contains("html")
                    || !guidance.contains("body")
                {
                    violations.push(format!(
                        "{format} must warn against 100vh and height: 100% on html/body"
                    ));
                }
            }
            assert!(violations.is_empty(), "{}", violations.join("\n"));
        }
    }
    assert!(
        !hook.exists() && !attach.exists(),
        "catalog must not spawn a daemon"
    );
}

/// Scenario: Print catalog three as text and as JSON with no daemon running. Its page guidance names every way a dispatcher keeps its page current and every page attribute the app draws (section updates, reading the page back, replies, review, decision names, deck targets and deck-checked badges), says how to name a decision (every button that answers a question, one name per question, kept while the question stays and never reused, since a press that lands during a page change needs the same text and name) and to keep the name on a pressed button it sends again, and no longer promises without qualification that a new page keeps the user's place.
#[test]
#[spec("fleet-view/cli/004")]
fn fleet_view_cli_004_page_catalog_names_updates_reads_replies_and_attributes() {
    let dir = common::harness_tempdir().unwrap();
    let hook = dir.path().join("absent-hook.sock");
    let attach = dir.path().join("absent-attach.sock");
    let catalog = |json: bool| {
        let mut args = vec!["fleet", "catalog", "--catalog-version", "3"];
        if json {
            args.push("--json");
        }
        let out = Command::new(common::contained_deck_binary())
            .args(&args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
            .env("DOT_AGENT_DECK_SOCKET", &hook)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "catalog 3: {}", describe(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let text = catalog(false);
    let machine: Value = serde_json::from_str(&catalog(true)).unwrap();
    let guidance = machine["guidance"].as_str().unwrap().to_owned();
    let mut missing = Vec::new();
    for (format, body) in [("text", &text), ("JSON guidance", &guidance)] {
        for keyword in [
            // The section-update form of fleet send (the coder may rename the
            // flag; then this keyword follows it).
            "fleet send --sections",
            "fleet get",
            // The reply form (see fleet-view/send/009).
            "--reply",
            "data-fleet-review",
            "data-fleet-decision",
            "data-fleet-ref",
            "data-fleet-open",
            // Deck targets for data-fleet-open and data-fleet-ref, in the
            // syntax the desktop stream reports.
            "agent:",
            "pr:",
        ] {
            if !body.contains(keyword) {
                missing.push(format!("{format} lacks {keyword:?}"));
            }
        }
        // What a decision's name has to be: the desktop compares it, with the
        // text, when a press lands while the page changes.
        let naming = body
            .lines()
            .find(|line| {
                line.trim_start()
                    .starts_with("- Give every button that answers a question")
            })
            .unwrap_or_default();
        for rule in [
            "`data-fleet-decision=\"<name>\"`",
            "the same name on all buttons of that question",
            "even if there is only one",
            "Keep the name while the question stays the same",
            "never reuse it for another",
            "only if the new page has a button with the same text and name",
            "the others are held until the next view or section you send",
            "Name the question, not its subject (`merge-pr-41`, not `pr-41`)",
            "in at most 256 characters",
            "Say in the text what it is about (`Merge PR #41 …`, not `Yes`)",
        ] {
            if !naming.contains(rule) {
                missing.push(format!("{format}: the decision naming rule lacks {rule:?}"));
            }
        }
        if !body.contains("`data-fleet-prompt` and `data-fleet-decision`: the deck draws the press")
        {
            missing.push(format!(
                "{format} does not say to keep a pressed button's decision name"
            ));
        }
        if body.contains("so the next page can change a part without the user losing their place") {
            missing.push(format!(
                "{format} still claims, unqualified, that a new page keeps the user's place"
            ));
        }
    }
    assert!(
        missing.is_empty(),
        "{}\n---\n{guidance}",
        missing.join("\n")
    );
    assert!(
        !hook.exists() && !attach.exists(),
        "catalog must not spawn a daemon"
    );
}

/// The `html` of the `HtmlPage` in `pane`'s stored view.
fn stored_page_html(test: &FleetDeck, pane: &Pane) -> String {
    let row = entry(test, pane);
    row["view"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("a stored view: {row}"))
        .iter()
        .filter_map(|message| message["updateComponents"]["components"].as_array())
        .flatten()
        .find(|component| component["component"] == "HtmlPage")
        .and_then(|component| component["html"].as_str())
        .unwrap_or_else(|| panic!("the stored view has an HtmlPage: {row}"))
        .to_owned()
}

/// `fleet get`, run as `pane`'s agent.
fn fleet_get(test: &FleetDeck, pane: &Pane) -> Output {
    route::cli_output(&test.daemon, pane, test.daemon.cwd(), &["fleet", "get"])
}

/// `fleet send --sections <file holding html>`, run as `pane`'s agent.
fn send_sections(test: &FleetDeck, pane: &Pane, html: &str) -> Output {
    let path = test
        .scratch
        .path()
        .join(format!("sections-{}.html", pane.id));
    std::fs::write(&path, html).unwrap();
    route::cli_output(
        &test.daemon,
        pane,
        test.daemon.cwd(),
        &["fleet", "send", "--sections", path.to_str().unwrap()],
    )
}

/// Scenario: A dispatcher runs fleet get before it has sent anything and is told plainly that the deck holds no view for it. After it sends an HTML page, and again after it sends a second one, fleet get prints the page the deck holds, unescaped, with that view's revision.
#[test]
#[spec("fleet-view/send/007")]
fn fleet_view_send_007_fleet_get_prints_the_held_page_and_revision() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-get");
    let empty = fleet_get(&test, &dispatcher);
    assert!(
        !empty.status.success(),
        "fleet get with no view held exits non-zero: {}",
        describe(&empty)
    );
    let said = describe(&empty).to_lowercase();
    assert!(
        said.contains("no") && said.contains("view"),
        "fleet get says plainly that no view is held: {said}"
    );
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    accepted(&test, &dispatcher, &html_view(HTML_PAGE), 1);
    let got = fleet_get(&test, &dispatcher);
    assert_eq!(got.status.code(), Some(0), "fleet get: {}", describe(&got));
    let printed = String::from_utf8_lossy(&got.stdout);
    assert!(
        printed.contains(HTML_PAGE),
        "fleet get prints the held page verbatim: {}",
        describe(&got)
    );
    assert!(
        printed.to_lowercase().contains("revision 1"),
        "fleet get names the revision: {}",
        describe(&got)
    );
    let second = HTML_PAGE.replace("Release train", "Release train, take two");
    accepted(&test, &dispatcher, &html_view(&second), 2);
    let got = fleet_get(&test, &dispatcher);
    assert_eq!(got.status.code(), Some(0), "fleet get: {}", describe(&got));
    let printed = String::from_utf8_lossy(&got.stdout);
    assert!(
        printed.contains(&second) && printed.to_lowercase().contains("revision 2"),
        "fleet get prints the newest page and its revision: {}",
        describe(&got)
    );
}

/// Scenario: A dispatcher sends a page with sections a and b, then sends a section update carrying only b. The view the deck serves holds a unchanged and b replaced, at a new revision; an update naming an id the page lacks is refused naming that id, and an update from a dispatcher with no stored page is refused, both leaving what the deck holds unchanged.
#[test]
#[spec("fleet-view/send/008")]
fn fleet_view_send_008_a_section_update_replaces_only_its_section() {
    const SECTION_A: &str = "<section id=\"a\"><h2>Alpha</h2><p>alpha-unchanged-2737</p></section>";
    const SECTION_B: &str = "<section id=\"b\"><p>beta-before-2737</p></section>";
    const NEW_B: &str = "<section id=\"b\"><p>beta-after-2737</p><button id=\"b-go\" data-fleet-prompt=\"Go on with b\">Go</button></section>";
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-sections");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let page = format!("<!doctype html><html><body>{SECTION_A}{SECTION_B}</body></html>");
    accepted(&test, &dispatcher, &html_view(&page), 1);

    let updated = send_sections(&test, &dispatcher, NEW_B);
    assert_eq!(
        updated.status.code(),
        Some(0),
        "section update: {}",
        describe(&updated)
    );
    assert!(
        String::from_utf8_lossy(&updated.stdout).contains("Fleet view accepted (revision 2)"),
        "a section update is stored as a new revision: {}",
        describe(&updated)
    );
    let row = entry(&test, &dispatcher);
    assert_eq!(row["view"]["revision"], 2, "{row}");
    let merged = stored_page_html(&test, &dispatcher);
    assert!(
        merged.contains(SECTION_A),
        "section a is unchanged: {merged}"
    );
    assert!(
        merged.contains("beta-after-2737"),
        "section b is replaced: {merged}"
    );
    assert!(
        merged.contains("data-fleet-prompt=\"Go on with b\""),
        "the new b's button arrives: {merged}"
    );
    assert!(
        !merged.contains("beta-before-2737"),
        "the old b is gone: {merged}"
    );
    assert_eq!(
        merged.matches("id=\"b\"").count(),
        1,
        "b is replaced, not appended: {merged}"
    );
    let held = entry(&test, &dispatcher)["view"].clone();

    let unknown = send_sections(
        &test,
        &dispatcher,
        "<section id=\"zz-missing-2737\"><p>nowhere</p></section>",
    );
    assert!(
        !unknown.status.success(),
        "an unknown section id is refused: {}",
        describe(&unknown)
    );
    assert!(
        describe(&unknown).contains("zz-missing-2737"),
        "the refusal names the id: {}",
        describe(&unknown)
    );
    assert_eq!(
        entry(&test, &dispatcher)["view"],
        held,
        "a refused update leaves the held page and revision unchanged"
    );

    let fresh = test.dispatcher("fleet-sections-empty");
    assert_eq!(
        request_version(&test, &fresh, false, Some(3))["asked"],
        true
    );
    let orphan = send_sections(&test, &fresh, NEW_B);
    assert!(
        !orphan.status.success(),
        "a section update with no stored page is refused: {}",
        describe(&orphan)
    );
    assert!(
        entry(&test, &fresh)["view"].is_null(),
        "nothing is stored for the dispatcher without a page"
    );
}

/// Scenario: A dispatcher that has sent nothing yet, and one whose view has no page, each run fleet send --sections with a file holding a whole view, part of one, a section of HTML, plain text or an HTML element with no id. Every time the deck answers that it holds no page and to send the whole view with fleet send --file, and what it holds is unchanged.
#[test]
#[spec("fleet-view/send/011")]
fn fleet_view_send_011_sections_without_a_page_name_the_command_that_works() {
    let test = FleetDeck::new(&[]);
    let fresh = test.dispatcher("sections-no-view");
    let plain = test.dispatcher("sections-no-page");
    accepted(&test, &plain, &view(), 1);
    let whole = view().to_string();
    let partial = json!([view()[1]]).to_string();
    let files = [
        ("a whole view", whole.as_str()),
        ("part of a view", partial.as_str()),
        (
            "a section of HTML",
            "<section id=\"status\"><p>Working on it</p></section>",
        ),
        ("plain text", "Working on it"),
        ("an element with no id", "<p>Working on it</p>"),
    ];
    let mut wrong = Vec::new();
    for (pane, held) in [(&fresh, "no view"), (&plain, "a view without a page")] {
        let before = entry(&test, pane)["view"].clone();
        for (name, content) in files {
            let sent = send_sections(&test, pane, content);
            let said = describe(&sent);
            assert!(!sent.status.success(), "{held}, {name}: refused: {said}");
            let told = [
                "[no_view]",
                "the deck holds no page",
                "send the whole view with `fleet send --file`",
            ]
            .iter()
            .all(|part| said.contains(part));
            if !told {
                wrong.push(format!("{held}, {name}: {said}"));
            }
            assert_eq!(
                entry(&test, pane)["view"],
                before,
                "{held}, {name}: what the deck holds is unchanged"
            );
        }
    }
    assert!(
        wrong.is_empty(),
        "each refusal must say there is no page and to send the whole view:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A dispatcher sends a large page of 64 sections, each full of raw-text elements, then updates all 64 sections at once, which the deck accepts as one new revision with every section replaced. An update that pairs a section of the page with an id the page lacks, or that would plant an id the page already has, is refused naming that id, and leaves the held page and revision unchanged.
#[test]
#[spec("fleet-view/send/010")]
fn fleet_view_send_010_a_section_update_is_checked_whole_and_scales() {
    const SECTIONS: usize = 64;
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-sections-large");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let filler = "<title></title>".repeat(100);
    let body: String = (0..SECTIONS)
        .map(|i| format!("<section id=\"s{i}\">{filler}<p>old-2737-{i}</p></section>"))
        .collect();
    let page = format!("<!doctype html><html><body>{body}</body></html>");
    accepted(&test, &dispatcher, &html_view(&page), 1);

    let held = entry(&test, &dispatcher)["view"].clone();
    for (fragment, named) in [
        (
            "<section id=\"s0\"><p>new</p></section><section id=\"zz-missing-2737\"></section>",
            "zz-missing-2737",
        ),
        ("<section id=\"s1\"><i id=\"s2\"></i></section>", "s2"),
    ] {
        let refused = send_sections(&test, &dispatcher, fragment);
        assert!(
            !refused.status.success(),
            "the update is refused whole: {}",
            describe(&refused)
        );
        assert!(
            describe(&refused).contains(named),
            "the refusal names `{named}`: {}",
            describe(&refused)
        );
        assert_eq!(
            entry(&test, &dispatcher)["view"],
            held,
            "a refused update leaves the held page and revision unchanged"
        );
    }

    let update: String = (0..SECTIONS)
        .map(|i| format!("<section id=\"s{i}\"><p>new-2737-{i}</p></section>"))
        .collect();
    let updated = send_sections(&test, &dispatcher, &update);
    assert_eq!(
        updated.status.code(),
        Some(0),
        "a {SECTIONS}-section update: {}",
        describe(&updated)
    );
    assert_eq!(entry(&test, &dispatcher)["view"]["revision"], 2);
    let merged = stored_page_html(&test, &dispatcher);
    for i in 0..SECTIONS {
        assert!(
            merged.contains(&format!("<p>new-2737-{i}</p>")),
            "section s{i} is replaced"
        );
    }
    assert!(!merged.contains("old-2737-"), "no old section is left");
}

/// Scenario: A dispatcher that has sent a view posts a reply through fleet send --reply, then forty more. The dispatcher's row in the fleet listing carries the replies newest last, each with its exact text and a timestamp, and keeps only a short bounded list, dropping the oldest.
#[test]
#[spec("fleet-view/send/009")]
fn fleet_view_send_009_replies_reach_the_view_newest_last_and_bounded() {
    const FIRST: &str = "Held issue 2616: café, `main`, nothing merged.";
    const TOTAL: usize = 40;
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-replies");
    accepted(&test, &dispatcher, &view(), 1);
    let before = entry(&test, &dispatcher);
    assert!(
        before["replies"].is_null() || before["replies"].as_array().is_some_and(Vec::is_empty),
        "no replies before the dispatcher posts one: {before}"
    );
    let reply = |text: &str| {
        let out = route::cli_output(
            &test.daemon,
            &dispatcher,
            test.daemon.cwd(),
            &["fleet", "send", "--reply", text],
        );
        assert_eq!(out.status.code(), Some(0), "reply: {}", describe(&out));
    };
    reply(FIRST);
    let row = entry(&test, &dispatcher);
    let replies = row["replies"]
        .as_array()
        .unwrap_or_else(|| panic!("the dispatcher's row carries replies: {row}"));
    assert_eq!(replies.len(), 1, "{row}");
    assert_eq!(replies[0]["text"], FIRST, "the reply's exact text: {row}");
    timestamp(&replies[0]["at"]);

    for n in 2..=TOTAL {
        reply(&format!("reply-{n:02}"));
    }
    let row = entry(&test, &dispatcher);
    let replies = row["replies"].as_array().expect("replies");
    assert!(
        !replies.is_empty() && replies.len() < TOTAL,
        "replies are a short bounded list: {} of {TOTAL}",
        replies.len()
    );
    assert_eq!(
        replies.last().unwrap()["text"],
        format!("reply-{TOTAL:02}"),
        "newest last: {row}"
    );
    assert!(
        replies.iter().all(|r| r["text"] != FIRST),
        "the oldest reply drops off: {row}"
    );
    let texts: Vec<_> = replies
        .iter()
        .map(|r| r["text"].as_str().unwrap().to_owned())
        .collect();
    let expected: Vec<_> = ((TOTAL - replies.len() + 1)..=TOTAL)
        .map(|n| format!("reply-{n:02}"))
        .collect();
    assert_eq!(texts, expected, "the most recent replies, in order");
}

/// Scenario: A dispatcher sends a page with a button whose decision name, then whose id, has 257 characters, first as a whole view and then as a section of a page the deck holds. Each time the deck refuses it with a reason that names the attribute, the limit, the length and a short name to use instead, and what it holds is unchanged. Both at 256 characters are accepted.
#[test]
#[spec("fleet-view/send/012")]
fn fleet_view_send_012_a_button_name_over_the_limit_is_refused_with_its_reason() {
    let section = |id: &str, decision: &str| {
        format!(
            "<section id=\"ask\"><button id=\"{id}\" data-fleet-prompt=\"Merge PR #41\" data-fleet-decision=\"{decision}\">Merge</button></section>"
        )
    };
    let longest = "é".repeat(256);
    let too_long = format!("{longest}x");
    let refused = [
        (
            section("go", &too_long),
            "data-fleet-decision",
            "merge-pr-41",
        ),
        (section(&too_long, "merge-pr-41"), "id", "merge-41"),
    ];
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-button-name");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let explained = |refused: &Output, attribute: &str, example: &str| {
        let reason = describe(refused);
        assert!(!refused.status.success(), "a long name accepted: {reason}");
        for words in [
            format!("a button's `{attribute}` is at most 256 characters"),
            "has 257".to_string(),
            format!("such as `{example}`"),
        ] {
            assert!(reason.contains(&words), "{words:?} in: {reason}");
        }
    };
    for (html, attribute, example) in &refused {
        explained(
            &send(&test, &dispatcher, &html_view(html)),
            attribute,
            example,
        );
        assert!(entry(&test, &dispatcher)["view"].is_null());
    }

    accepted(
        &test,
        &dispatcher,
        &html_view(&section(&longest, &longest)),
        1,
    );
    let held = entry(&test, &dispatcher)["view"].clone();
    for (html, attribute, example) in &refused {
        explained(&send_sections(&test, &dispatcher, html), attribute, example);
        assert_eq!(entry(&test, &dispatcher)["view"], held);
    }
}

/// Scenario: A dispatcher sends a page with a button whose prompt starts with `/`, `!` or `#`, with and without spaces before it, first as a whole view and then as a section of a page the deck holds. Each time the deck refuses it naming the button and the character, and what it holds is unchanged. A prompt with `#` in the middle is accepted both ways.
#[test]
#[spec("fleet-view/send/013")]
fn fleet_view_send_013_a_page_button_that_would_run_a_command_is_refused() {
    let section = |prompt: &str| {
        format!(
            "<section id=\"ask\"><button id=\"option-a\" data-fleet-prompt=\"{prompt}\" data-fleet-decision=\"pick-2997\">Option A</button></section>"
        )
    };
    let refused = [
        ("/clear", '/'),
        ("!ls", '!'),
        ("#2997: option A", '#'),
        ("  /clear", '/'),
        ("  !ls", '!'),
        ("  #2997: option A", '#'),
    ];
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-button-command");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let explained = |refused: &Output, leader: char| {
        let reason = describe(refused);
        assert!(!refused.status.success(), "a command accepted: {reason}");
        for words in ["`option-a`".to_string(), format!("starts with `{leader}`")] {
            assert!(reason.contains(&words), "{words:?} in: {reason}");
        }
    };
    for (prompt, leader) in refused {
        explained(
            &send(&test, &dispatcher, &html_view(&section(prompt))),
            leader,
        );
        assert!(entry(&test, &dispatcher)["view"].is_null());
    }

    accepted(
        &test,
        &dispatcher,
        &html_view(&section("Take option A of #2997")),
        1,
    );
    let held = entry(&test, &dispatcher)["view"].clone();
    for (prompt, leader) in refused {
        explained(&send_sections(&test, &dispatcher, &section(prompt)), leader);
        assert_eq!(entry(&test, &dispatcher)["view"], held);
    }
    let sent = send_sections(&test, &dispatcher, &section("Take option B of #2997"));
    assert!(sent.status.success(), "{}", describe(&sent));
    assert_eq!(entry(&test, &dispatcher)["view"]["revision"], 2);
}

/// Scenario: Request catalog three and publish an HTML page beside structured Item controls. Fleet preserves the exact composition and version, refuses empty or oversized HTML with the page's id and reason, and refuses HtmlPage when the viewer negotiated either older catalog.
#[test]
#[spec("fleet-view/send/006")]
fn fleet_view_send_006_html_page_round_trips_with_version_and_size_limits() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-html-send");
    let requested = request_version(&test, &dispatcher, false, Some(3));
    assert_eq!(requested["asked"], true, "request catalog 3: {requested}");
    let composition = html_view(HTML_PAGE);
    accepted(&test, &dispatcher, &composition, 1);
    let stored = entry(&test, &dispatcher)["view"].clone();
    assert_eq!(
        stored["messages"], composition,
        "agent HTML is stored unchanged"
    );
    assert_eq!(stored["catalog_version"], 3);

    for (html, reason_words) in [
        (" \n\t ".to_owned(), vec!["empty", "blank"]),
        (
            "x".repeat(HTML_PAGE_MAX_BYTES + 1),
            vec!["131072", "128", "large", "limit", "bytes"],
        ),
    ] {
        let refused = send(&test, &dispatcher, &html_view(&html));
        assert!(
            !refused.status.success(),
            "invalid HTML accepted: {}",
            describe(&refused)
        );
        let reason = describe(&refused).to_lowercase();
        assert!(
            reason.contains("page")
                && reason.contains("html")
                && reason_words.iter().any(|word| reason.contains(word)),
            "component-specific HTML refusal: {reason}"
        );
        assert_eq!(
            entry(&test, &dispatcher)["view"],
            stored,
            "a refusal preserves the last good page"
        );
    }
    // Exactly the cap is accepted; use multibyte content to distinguish bytes from characters.
    let at_cap = "é".repeat(HTML_PAGE_MAX_BYTES / 2);
    accepted(&test, &dispatcher, &html_view(&at_cap), 2);
    let over_cap = format!("{at_cap}é");
    let refused = send(&test, &dispatcher, &html_view(&over_cap));
    assert!(
        !refused.status.success(),
        "HTML cap counts UTF-8 bytes: {}",
        describe(&refused)
    );
    let reason = describe(&refused).to_lowercase();
    assert!(
        reason.contains("page") && reason.contains("html"),
        "component-specific byte cap: {reason}"
    );

    for version in [1, 2] {
        assert_eq!(
            request_version(&test, &dispatcher, true, Some(version))["asked"],
            true
        );
        // Isolate HtmlPage from Item, which independently requires version two.
        let mut html_only = view();
        html_only[1]["updateComponents"]["components"] = json!([
            {"id":"root", "component":"Column", "children":["page"]},
            {"id":"page", "component":"HtmlPage", "html":HTML_PAGE}
        ]);
        let refused = send(&test, &dispatcher, &html_only);
        assert!(
            !refused.status.success(),
            "old viewer accepted HTML: {}",
            describe(&refused)
        );
        let reason = describe(&refused);
        assert!(
            reason.contains("HtmlPage")
                && reason.contains("version 3")
                && reason.contains(&format!("version {version}")),
            "refusal names component and versions: {reason}"
        );
        accepted(&test, &dispatcher, &view(), 2 + u64::from(version));
    }
}

/// Scenario: Ask for version one and submit a view containing Item, then ask for version two and submit the same view. The first send is refused with the component and both versions and stores nothing; the second is listed unchanged with its catalog version.
#[test]
#[spec("fleet-view/send/005")]
fn fleet_view_send_005_item_requires_the_requested_catalog_version() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-versioned-send");
    assert_eq!(request(&test, &dispatcher, false)["asked"], true);
    let composition = item_view();
    let refused = send(&test, &dispatcher, &composition);
    assert_eq!(
        refused.status.code(),
        Some(1),
        "version 1 Item: {}",
        describe(&refused)
    );
    let reason = describe(&refused);
    assert!(
        reason.contains("Item") && reason.contains("version 2") && reason.contains("version 1"),
        "Item refusal must name its version and the requested version: {reason}"
    );
    assert!(entry(&test, &dispatcher)["view"].is_null());
    // Answer the pending v1 request before starting an independent v2 round.
    accepted(&test, &dispatcher, &view(), 1);
    assert_eq!(
        request_version(&test, &dispatcher, true, Some(2))["asked"],
        true
    );
    accepted(&test, &dispatcher, &composition, 2);
    let stored = entry(&test, &dispatcher);
    assert_eq!(stored["view"]["messages"], composition);
    assert_eq!(stored["view"]["catalog_version"], 2);
}

/// Scenario: A dispatcher submits the real round-three composition through fleet send --file. The CLI acknowledges revision one and the attach listing returns the original messages, author and publication time.
#[test]
#[spec("fleet-view/send/001")]
fn fleet_view_send_001_round_three_is_stored_with_author_and_time() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let fixture: Value = serde_json::from_str(ROUND_THREE).unwrap();
    accepted(&test, &dispatcher, &fixture, 1);
    let stored = entry(&test, &dispatcher);
    assert_eq!(stored["agent_id"], dispatcher.agent);
    assert_eq!(stored["name"], "fleet-dispatcher");
    assert_eq!(stored["view"]["revision"], 1);
    assert_eq!(stored["view"]["messages"], fixture);
    timestamp(&stored["view"]["composed_at"]);
}

/// Scenario: A dispatcher submits a Script component and a root with a missing child. The CLI refuses both with component-specific explanations and stores no view.
#[test]
#[spec("fleet-view/send/002")]
fn fleet_view_send_002_invalid_components_are_explained_and_not_stored() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let mut invalid = view();
    invalid[1]["updateComponents"]["components"][0]["children"] =
        json!(["send-control", "missing-child-2557", "forbidden-script"]);
    invalid[1]["updateComponents"]["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"forbidden-script", "component":"Script"}));
    let out = send(&test, &dispatcher, &invalid);
    assert_eq!(out.status.code(), Some(1), "refusal: {}", describe(&out));
    let reason = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        reason
            .lines()
            .any(|line| line.contains("forbidden-script") && line.contains("Script")),
        "unknown component needs its id and reason: {reason}"
    );
    assert!(
        reason
            .lines()
            .any(|line| line.contains("root") && line.contains("missing-child-2557")),
        "missing child needs parent id and reason: {reason}"
    );
    assert!(entry(&test, &dispatcher)["view"].is_null());
}

/// Scenario: An ordinary pane tries to compose a fleet view. The CLI refuses it as dispatcher-only and the daemon keeps no composed views.
#[test]
#[spec("fleet-view/send/003")]
fn fleet_view_send_003_only_dispatchers_can_compose() {
    let test = FleetDeck::new(&[]);
    let plain = inbox::pane(&test.daemon, "hand-started");
    let out = send(&test, &plain, &view());
    assert_eq!(out.status.code(), Some(1), "refusal: {}", describe(&out));
    let reason = describe(&out).to_lowercase();
    assert!(
        reason.contains("only dispatchers") && reason.contains("fleet view"),
        "explain the restriction: {reason}"
    );
    assert!(list(&test)["dispatchers"].as_array().unwrap().is_empty());
}

/// Scenario: Start a dispatcher, its dispatched unit, a hand-started pane and a hand-started orchestration. ListFleetViews puts the hand-started agents below the fleet but excludes the dispatcher and its unit.
#[test]
#[spec("fleet-view/send/004")]
fn fleet_view_send_004_unowned_agents_exclude_dispatchers_and_units() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let unit = test.unit(&dispatcher);
    let plain = inbox::pane(&test.daemon, "hand-started");
    let (orch, worker) = route::team(&test.daemon, false);
    let listing = list(&test);
    let unowned = listing["unowned_agents"].as_array().unwrap();
    for pane in [&plain, &orch, &worker] {
        assert!(
            unowned.contains(&json!(pane.id)),
            "hand-started {} must be unowned: {listing}",
            pane.id
        );
    }
    for pane in [&dispatcher, &unit] {
        assert!(
            !unowned.contains(&json!(pane.id)),
            "owned {} must not be unowned: {listing}",
            pane.id
        );
    }
}

/// Scenario: Wait for a dispatcher's start notice and fetch it before leaving the dispatcher and its unit running without opening Fleet. Polling only ListFleetViews for three seconds leaves their inbox histories and captured input bytes unchanged and runs no additional gh lookups.
#[test]
#[spec("fleet-view/cost/001")]
fn fleet_view_cost_001_listing_without_opening_sends_nothing() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let unit = test.unit(&dispatcher);
    // The unit can become observable before dispatch posts its start notice.
    // Settle that asynchronous setup mail before measuring Fleet's traffic.
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            messages(&test, &dispatcher)
                .iter()
                .any(|message| message["provenance"]["phase"] == "started")
        }),
        "dispatch must post its start notice before the observation window: {:?}",
        messages(&test, &dispatcher)
    );
    inbox::fetch(&test.daemon, &dispatcher, true);
    let before_ids = [ids(&test, &dispatcher), ids(&test, &unit)];
    let initial = messages(&test, &dispatcher);
    assert_eq!(
        initial.len(),
        1,
        "dispatcher starts with just its dispatch notice: {initial:?}"
    );
    assert_eq!(initial[0]["provenance"]["phase"], "started");
    assert_eq!(initial[0]["state"], "acknowledged");
    assert_eq!(
        before_ids[1].len(),
        1,
        "unit starts with just its dispatch task"
    );
    assert!(
        messages(&test, &unit)[0]["text"]
            .as_str()
            .unwrap()
            .contains("Wait for the fleet test; do not report.")
    );
    let before_bytes = [inbox::bytes(&dispatcher), inbox::bytes(&unit)];
    assert!(
        before_bytes.iter().all(Vec::is_empty),
        "setup must not type into either stand-in"
    );
    let before_calls = test.gh_calls();
    let start = Instant::now();
    let polls = Cell::new(0);
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            let _ = list(&test);
            for (index, pane) in [&dispatcher, &unit].iter().enumerate() {
                assert_eq!(
                    ids(&test, pane),
                    before_ids[index],
                    "Fleet must not create mail without a request"
                );
                assert_eq!(
                    inbox::bytes(pane),
                    before_bytes[index],
                    "Fleet must not type into a pane without a request"
                );
            }
            assert_eq!(
                test.gh_calls(),
                before_calls,
                "reading an unopened fleet must not start reference lookups"
            );
            polls.set(polls.get() + 1);
            start.elapsed() >= Duration::from_secs(3) && polls.get() >= 6
        }),
        "read-only observation window must finish"
    );
    assert_eq!(inbox::bytes(&dispatcher), before_bytes[0]);
    assert_eq!(inbox::bytes(&unit), before_bytes[1]);
}

/// Scenario: A dispatcher submits two PR references, a closed issue and main CI, while its own text claims everything is ready. The daemon's stand-in gh reports conflicts, a needs-human-eye label and failing main CI; ListFleetViews keeps those deck facts separate from the unchanged composition and runs no gh before publication. Replacing the view without references removes the checked facts and stops their refresh lookups.
#[test]
#[spec("fleet-view/refs/001")]
fn fleet_view_refs_001_deck_facts_stay_separate_and_retire_with_the_view() {
    // Refuse unexpected kinds, repositories, numbers and field selections:
    // a wrong lookup must not accidentally receive a usable answer.
    const GH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FLEET_TEST_GH_CALLS"
case "$1 $2" in
    "pr view"|"issue view")
        [ "$4" = --repo ] && [ "$5" = fleet-tests/checked-refs ] && [ "$6" = --json ] && [ "$#" -eq 7 ] || exit 91
        case "$1 $3" in
            "pr 101"|"pr 102")
                [ "$7" = number,state,isDraft,reviewDecision,url,headRefName,statusCheckRollup,title,mergeable,mergeStateStatus,labels ] || exit 92 ;;
            "issue 103")
                [ "$7" = number,state,title,url,labels ] || exit 93 ;;
            *) exit 94 ;;
        esac
        answer="$1-$3" ;;
    "api graphql")
        [ "$#" -eq 8 ] && [ "$3" = -f ] && [ "$5" = -f ] && [ "$6" = owner=fleet-tests ] && [ "$7" = -f ] && [ "$8" = name=checked-refs ] || exit 95
        [ "$4" = 'query=query($owner:String!,$name:String!){repository(owner:$owner,name:$name){defaultBranchRef{name target{... on Commit{oid committedDate statusCheckRollup{state}}}}}}' ] || exit 96
        answer=main-ci ;;
    *) exit 97 ;;
esac
exec cat "${FLEET_TEST_GH_CALLS%/*}/$answer.json"
"#;
    const REPO: &str = "fleet-tests/checked-refs";
    let test = FleetDeck::with_gh(&[("DOT_AGENT_DECK_PR_REFRESH_SECS", "1")], GH);
    for (number, merge, labels) in [
        (101, "DIRTY", json!([])),
        (
            102,
            "CLEAN",
            json!([{"name":"needs-human-eye", "color":"c0ffee"}]),
        ),
    ] {
        let answer = json!({
            "number":number, "state":"OPEN", "isDraft":false,
            "reviewDecision":"APPROVED", "headRefName":"feature",
            "url":format!("https://github.com/{REPO}/pull/{number}"),
            "title":format!("Fleet reference {number}"),
            "statusCheckRollup":[{"status":"COMPLETED", "conclusion":"SUCCESS", "name":"build"}],
            "mergeable":if merge == "DIRTY" { "CONFLICTING" } else { "MERGEABLE" },
            "mergeStateStatus":merge, "labels":labels
        });
        std::fs::write(
            test.scratch.path().join(format!("pr-{number}.json")),
            answer.to_string(),
        )
        .unwrap();
    }
    std::fs::write(
        test.scratch.path().join("issue-103.json"),
        json!({
            "number":103, "state":"CLOSED", "title":"Finished fleet issue", "labels":[],
            "url":format!("https://github.com/{REPO}/issues/103")
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        test.scratch.path().join("main-ci.json"),
        json!({
            "data":{"repository":{"defaultBranchRef":{"name":"main", "target":{
                "oid":"abcdef0123456789abcdef0123456789abcdef01",
                "committedDate":"2026-01-01T00:00:00Z", "statusCheckRollup":{"state":"FAILURE"}
            }}}}
        })
        .to_string(),
    )
    .unwrap();

    let dispatcher = test.dispatcher("fleet-dispatcher");
    // Poll before sending, across two refresh intervals, to expose an eager
    // lookup even when the reference monitor has not had its first tick yet.
    let premature = common::wait_until(common::load_scaled(Duration::from_secs(2)), || {
        assert!(
            entry(&test, &dispatcher)["checked_refs"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        !test.gh_calls().is_empty()
    });
    assert!(
        !premature,
        "gh ran before the view was sent: {}",
        String::from_utf8_lossy(&test.gh_calls())
    );
    let mut composition = view();
    composition[1]["updateComponents"]["components"] = json!([
        {"id":"root", "component":"Column", "children":["claim", "conflicted", "human", "issue", "main"]},
        {"id":"claim", "component":"Text", "text":"Both PRs are ready to merge; main is green. Leave my words as written."},
        {"id":"conflicted", "component":"DeckRef", "kind":"pull_request", "number":101, "repo":REPO},
        {"id":"human", "component":"DeckRef", "kind":"pull_request", "number":102, "repo":REPO},
        {"id":"issue", "component":"DeckRef", "kind":"issue", "number":103, "repo":REPO},
        {"id":"main", "component":"DeckRef", "kind":"main-ci", "repo":REPO}
    ]);
    accepted(&test, &dispatcher, &composition, 1);
    let last = RefCell::new(Value::Null);
    let checked = common::wait_until(common::load_scaled(WAIT), || {
        let row = entry(&test, &dispatcher);
        assert_eq!(
            row["view"]["messages"], composition,
            "the deck must not rewrite the dispatcher's claims"
        );
        let refs = &row["checked_refs"];
        let done = refs["conflicted"]["result"]["verdict"] == "conflicts"
            && refs["human"]["result"]["verdict"] == "needs_person"
            && refs["human"]["result"]["pull_request_labels"]
                == json!([{"name":"needs-human-eye", "color":"c0ffee"}])
            && refs["issue"]["result"]["state"] == "closed"
            && refs["main"]["result"]["state"] == "failing";
        *last.borrow_mut() = row;
        done
    });
    assert!(
        checked,
        "deck-checked facts never arrived: {}; gh calls: {}",
        last.borrow(),
        String::from_utf8_lossy(&test.gh_calls())
    );
    let row = last.into_inner();
    let refs = &row["checked_refs"];
    assert_eq!(refs.as_object().unwrap().len(), 4);
    for (id, number, kind) in [
        ("conflicted", 101, "pull_request"),
        ("human", 102, "pull_request"),
        ("issue", 103, "issue"),
    ] {
        assert_eq!(refs[id]["type"], "reference");
        assert_eq!(refs[id]["field"], id);
        assert_eq!(refs[id]["kind"], kind);
        assert_eq!(refs[id]["repo"], REPO);
        assert_eq!(refs[id]["number"], number);
        assert_eq!(refs[id]["result"]["status"], "checked");
        timestamp(&refs[id]["result"]["checked_at"]);
    }
    for (id, merge) in [("conflicted", "dirty"), ("human", "clean")] {
        assert_eq!(refs[id]["result"]["state"], "open");
        assert_eq!(refs[id]["result"]["merge_state"], merge);
        assert_eq!(refs[id]["result"]["review"], "approved");
        assert_eq!(refs[id]["result"]["ci"]["state"], "passing");
    }
    assert_eq!(refs["main"]["type"], "main_ci");
    assert_eq!(refs["main"]["repo"], REPO);
    assert_eq!(refs["main"]["result"]["status"], "checked");
    assert_eq!(refs["main"]["result"]["branch"], "main");
    timestamp(&refs["main"]["result"]["checked_at"]);

    // Prove periodic refresh is active before testing that replacement stops it.
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            let calls = String::from_utf8(test.gh_calls()).unwrap();
            ["pr view 101 ", "pr view 102 ", "api graphql "]
                .iter()
                .all(|prefix| {
                    calls
                        .lines()
                        .filter(|line| line.starts_with(prefix))
                        .count()
                        >= 2
                })
        }),
        "open PRs and main CI must refresh: {}",
        String::from_utf8_lossy(&test.gh_calls())
    );
    accepted(&test, &dispatcher, &view(), 2);
    assert!(
        entry(&test, &dispatcher)["checked_refs"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    // An admitted lookup may still start while replacement is being stored.
    // Let those short stand-in calls drain before measuring the quiet window.
    let replaced = Instant::now();
    assert!(common::wait_until(common::load_scaled(WAIT), || {
        replaced.elapsed() >= Duration::from_millis(1200)
    }));
    let baseline = test.gh_calls();
    let refreshed = common::wait_until(common::load_scaled(Duration::from_secs(3)), || {
        let row = entry(&test, &dispatcher);
        assert_eq!(row["view"]["revision"], 2);
        assert!(row["checked_refs"].as_object().unwrap().is_empty());
        test.gh_calls() != baseline
    });
    assert!(
        !refreshed,
        "references removed from the view were looked up again: {}",
        String::from_utf8_lossy(&test.gh_calls())
    );
}

/// Scenario: A dispatcher whose folder's origin is a GitHub repository sends an HTML page whose data-fleet-ref and data-fleet-open attributes name a pull request, an issue, a live agent (by agent id, by pane id and by its name in another case), an absent agent, a web address and an unparseable target. The fleet listing carries the deck's own checked facts under each deck target exactly as the page wrote it (the stand-in gh's PR and issue states; for the live agent its display name, pane and status, whichever form named it; not_found for the absent one), and nothing for the web address or the unparseable target.
#[test]
#[spec("fleet-view/refs/002")]
fn fleet_view_refs_002_page_targets_are_checked_like_deck_and_agent_refs() {
    const GH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FLEET_TEST_GH_CALLS"
case "$1 $2 $3" in
    "pr view 41") answer=pr-41 ;;
    "issue view 7") answer=issue-7 ;;
    *) exit 97 ;;
esac
exec cat "${FLEET_TEST_GH_CALLS%/*}/$answer.json"
"#;
    const REPO: &str = "fleet-tests/page-targets";
    let test = FleetDeck::with_gh(&[("DOT_AGENT_DECK_PR_REFRESH_SECS", "1")], GH);
    let remote = common::fixture_git(test.daemon.cwd(), test.daemon.home())
        .args([
            "remote",
            "add",
            "origin",
            &format!("https://github.com/{REPO}.git"),
        ])
        .output()
        .unwrap();
    assert!(remote.status.success(), "git remote add: {remote:?}");
    std::fs::write(
        test.scratch.path().join("pr-41.json"),
        json!({
            "number":41, "state":"OPEN", "isDraft":false, "reviewDecision":"APPROVED",
            "headRefName":"feature", "url":format!("https://github.com/{REPO}/pull/41"),
            "title":"Page target PR", "mergeable":"MERGEABLE", "mergeStateStatus":"CLEAN",
            "statusCheckRollup":[{"status":"COMPLETED", "conclusion":"SUCCESS", "name":"build"}],
            "labels":[]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        test.scratch.path().join("issue-7.json"),
        json!({
            "number":7, "state":"CLOSED", "title":"Page target issue", "labels":[],
            "url":format!("https://github.com/{REPO}/issues/7")
        })
        .to_string(),
    )
    .unwrap();
    let dispatcher = test.dispatcher("fleet-page-targets");
    let worker = route::start(&test.daemon, "page-target-worker", json!({}));
    inbox::status(&test.daemon, &worker, "session_start", "codex");
    inbox::status(&test.daemon, &worker, "thinking", "codex");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let live = format!("agent:{}", worker.agent);
    let by_pane = format!("agent:{}", worker.id);
    let by_name = "agent:PAGE-TARGET-WORKER".to_string();
    let page = format!(
        "<!doctype html><html><body><section id=\"work\">\
         <p>PR <span data-fleet-ref=\"pr:41\"></span> <button id=\"open-41\" data-fleet-open=\"pr:41\">Open</button></p>\
         <p>Issue <span data-fleet-ref=\"issue:7\"></span></p>\
         <p>Worker <span data-fleet-ref=\"{live}\"></span> <button id=\"go-worker\" data-fleet-open=\"{live}\">Show</button></p>\
         <p>By pane <span data-fleet-ref=\"{by_pane}\"></span> by name <span data-fleet-ref=\"{by_name}\"></span></p>\
         <p>Gone <span data-fleet-ref=\"agent:no-such-agent-2737\"></span></p>\
         <a id=\"web\" href=\"https://example.com/x\" data-fleet-open=\"https://example.com/x\">web</a>\
         <span data-fleet-ref=\"pr:not-a-number\"></span>\
         </section></body></html>"
    );
    accepted(&test, &dispatcher, &html_view(&page), 1);
    let last = RefCell::new(Value::Null);
    let checked = common::wait_until(common::load_scaled(WAIT), || {
        let row = entry(&test, &dispatcher);
        let refs = &row["checked_refs"];
        let done = refs["pr:41"]["result"]["state"] == "open"
            && refs["issue:7"]["result"]["state"] == "closed";
        *last.borrow_mut() = row;
        done
    });
    assert!(
        checked,
        "page targets were never checked: {}; gh calls: {}",
        last.borrow(),
        String::from_utf8_lossy(&test.gh_calls())
    );
    let row = last.into_inner();
    let refs = row["checked_refs"].as_object().unwrap();
    // `html_view` also carries an Item whose DeckRef is keyed by its
    // component id; the page's targets are the keys with a `:`.
    let mut keys: Vec<_> = refs.keys().filter(|k| k.contains(':')).cloned().collect();
    keys.sort();
    let mut expected = vec![
        "agent:no-such-agent-2737".to_string(),
        "issue:7".to_string(),
        "pr:41".to_string(),
        live.clone(),
        by_pane.clone(),
        by_name.clone(),
    ];
    expected.sort();
    expected.dedup();
    assert_eq!(keys, expected, "one fact per deck target: {row}");
    for (key, number, kind) in [("pr:41", 41, "pull_request"), ("issue:7", 7, "issue")] {
        assert_eq!(refs[key]["type"], "reference", "{row}");
        assert_eq!(refs[key]["field"], key, "{row}");
        assert_eq!(refs[key]["kind"], kind, "{row}");
        assert_eq!(refs[key]["repo"], REPO, "{row}");
        assert_eq!(refs[key]["number"], number, "{row}");
        assert_eq!(refs[key]["result"]["status"], "checked", "{row}");
    }
    assert_eq!(refs["pr:41"]["result"]["review"], "approved", "{row}");
    for key in [&live, &by_pane, &by_name] {
        assert_eq!(refs[key]["type"], "agent", "{key}: {row}");
        assert_eq!(refs[key]["pane_id"], worker.id, "{key}: {row}");
        assert_eq!(refs[key]["agent_id"], worker.agent, "{key}: {row}");
        assert_eq!(
            refs[key]["agent"], "page-target-worker",
            "{key}: the badge names the agent's display name: {row}"
        );
        assert_ne!(refs[key]["status"], "not_found", "{key}: {row}");
    }
    assert_eq!(refs["agent:no-such-agent-2737"]["type"], "agent", "{row}");
    assert_eq!(
        refs["agent:no-such-agent-2737"]["status"], "not_found",
        "{row}"
    );
    assert_eq!(
        stored_page_html(&test, &dispatcher),
        page,
        "the deck checks the page's targets without rewriting it"
    );
}

/// Scenario: Open Fleet with no saved view, then immediately open it again. Exactly one short request naming the catalog and send commands reaches only the selected dispatcher, not its unit or another dispatcher.
#[test]
#[spec("fleet-view/request/001")]
fn fleet_view_request_001_only_target_dispatcher_is_asked_and_requests_dedupe() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let other = test.dispatcher("other-dispatcher");
    let unit = test.unit(&dispatcher);
    let before = ids(&test, &dispatcher);
    let unit_before = ids(&test, &unit);
    let other_before = ids(&test, &other);
    let first = request(&test, &dispatcher, false);
    assert_eq!(first["asked"], true);
    timestamp(&first["asked_at"]);
    let again = request(&test, &dispatcher, false);
    assert_eq!(again["asked"], false, "unanswered request must dedupe");
    assert_eq!(again["asked_at"], first["asked_at"]);
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "exactly one compose request: {added:?}");
    let message = &added[0];
    assert_eq!(message["from"]["type"], "deck");
    assert_eq!(message["bind_agent"], dispatcher.agent);
    let text = message_body(message);
    assert!(
        text.contains("dot-agent-deck fleet catalog"),
        "request: {text}"
    );
    assert!(
        text.contains("dot-agent-deck fleet send"),
        "request: {text}"
    );
    assert!(
        text.len() < 1024,
        "request is short, not an embedded catalog: {text}"
    );
    assert_eq!(ids(&test, &unit), unit_before);
    assert_eq!(ids(&test, &other), other_before);
}

/// Scenario: Ask one dispatcher for catalog version two and another without a version, from a repository with guidance. Their short inbox requests name versions two and one without embedding the guidance; a lower-version request before the first dispatcher answers sends no second message and causes Item to be refused.
#[test]
#[spec("fleet-view/request/004")]
fn fleet_view_request_004_catalog_version_is_named_and_lowered_while_pending() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-version-two");
    let legacy = test.dispatcher("fleet-default-version");
    repo_guidance(&test);
    for (pane, version) in [(&dispatcher, Some(2)), (&legacy, None)] {
        let before = ids(&test, pane);
        let result = request_version(&test, pane, false, version);
        assert_eq!(result["asked"], true);
        let added: Vec<_> = messages(&test, pane)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "one compose request: {added:?}");
        let text = message_body(&added[0]);
        let command = format!("fleet catalog --catalog-version {}", version.unwrap_or(1));
        assert!(
            text.contains(&command),
            "request must name {command}: {text}"
        );
        assert!(text.len() < 1024, "keep the request short: {text}");
        assert!(
            !text.contains(GUIDANCE),
            "repository guidance belongs in the catalog: {text}"
        );
    }
    let before_lowering = ids(&test, &dispatcher);
    let lowered = request_version(&test, &dispatcher, false, Some(1));
    assert_eq!(
        lowered["asked"], false,
        "pending request still deduplicates"
    );
    assert_eq!(
        ids(&test, &dispatcher),
        before_lowering,
        "lowering sends no second message"
    );
    // Observe negotiation through the CLI's refusal, rather than slot internals.
    let refused = send(&test, &dispatcher, &item_view());
    assert_eq!(
        refused.status.code(),
        Some(1),
        "lowered request: {}",
        describe(&refused)
    );
    let reason = describe(&refused);
    assert!(
        reason.contains("Item") && reason.contains("version 2") && reason.contains("version 1"),
        "pending version must lower to the oldest viewing app: {reason}"
    );
    assert!(entry(&test, &dispatcher)["view"].is_null());
}

/// Scenario: Open Fleet with a viewer that supports catalog three. Its dispatcher receives one short compose request naming version three and making free HTML design the default, and reopening while that request is pending sends no duplicate.
#[test]
#[spec("fleet-view/request/005")]
fn fleet_view_request_005_v3_asks_for_free_design_by_default() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-free-design");
    let before = ids(&test, &dispatcher);
    let requested = request_version(&test, &dispatcher, false, Some(3));
    assert_eq!(
        requested["asked"], true,
        "version three request: {requested}"
    );
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "one compose request: {added:?}");
    let text = message_body(&added[0]);
    assert!(
        text.contains("fleet catalog --catalog-version 3"),
        "offers version three: {text}"
    );
    assert!(
        text.contains("Design the page freely in HTML by default"),
        "free design is the default: {text}"
    );
    assert!(text.len() < 1024, "request stays short: {text}");
    let after = ids(&test, &dispatcher);
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        false
    );
    assert_eq!(
        ids(&test, &dispatcher),
        after,
        "pending request deduplicates"
    );
}

/// Scenario: Open Fleet on a catalog-three dispatcher with no page, answer, press Refresh and answer again, then let the small configured maximum age pass and open Fleet again. The first open and Refresh ask for a whole page, while the open of the aged page asks for a short catch-up: read the page with fleet get and send section updates of only what changed.
#[test]
#[spec("fleet-view/request/006")]
fn fleet_view_request_006_an_aged_page_gets_a_catch_up_and_refresh_a_rebuild() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let dispatcher = test.dispatcher("fleet-catch-up");
    let asked = |force: bool| {
        let before = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, force, Some(3))["asked"],
            true,
            "force={force} must ask"
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "one request: {added:?}");
        message_body(&added[0]).to_owned()
    };
    let compose = asked(false);
    assert!(
        compose.contains("fleet send --file") && !compose.contains("fleet get"),
        "with no page the first open asks for a whole page: {compose}"
    );
    accepted(&test, &dispatcher, &html_view(HTML_PAGE), 1);
    let rebuild = asked(true);
    assert!(
        rebuild.contains("fleet send --file")
            && rebuild.contains("fleet catalog --catalog-version 3")
            && !rebuild.contains("fleet get"),
        "Refresh still asks for a full rebuild: {rebuild}"
    );
    accepted(&test, &dispatcher, &html_view(HTML_PAGE), 2);
    let answered_at = Instant::now();
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            answered_at.elapsed() >= Duration::from_millis(3200)
        }),
        "saved view must reach the configured maximum age"
    );
    let catch_up = asked(false);
    let mut missing = Vec::new();
    for keyword in ["fleet get", "fleet send --sections", "changed"] {
        if !catch_up.contains(keyword) {
            missing.push(keyword);
        }
    }
    assert!(
        missing.is_empty(),
        "the catch-up lacks {missing:?}: {catch_up}"
    );
    assert_ne!(catch_up, rebuild, "a catch-up is not a rebuild");
    assert!(
        catch_up.len() < 1024,
        "the catch-up stays short: {catch_up}"
    );
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        false,
        "a pending catch-up deduplicates"
    );
}

/// Scenario: A catalog-three dispatcher publishes pages the deck accepts but holds no element a section update could replace (no id, a shared id, an element never closed). Once the small configured maximum age passes, opening Fleet again asks for the whole page with fleet send --file, not for a catch-up by sections with fleet get.
#[test]
#[spec("fleet-view/request/006")]
fn fleet_view_request_006_an_aged_page_without_a_section_is_asked_for_whole() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let mut wrong = Vec::new();
    for (case, (page, html)) in PAGES_WITHOUT_SECTIONS.iter().enumerate() {
        let dispatcher = test.dispatcher(&format!("fleet-catch-up-whole-{case}"));
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true
        );
        accepted(&test, &dispatcher, &html_view(html), 1);
        let answered_at = Instant::now();
        assert!(
            common::wait_until(common::load_scaled(WAIT), || {
                answered_at.elapsed() >= Duration::from_millis(3200)
            }),
            "saved view must reach the configured maximum age"
        );
        let before = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true,
            "{page}: the aged page must be asked for"
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "{page}: one request: {added:?}");
        let text = message_body(&added[0]);
        if !text.contains("fleet send --file")
            || text.contains("fleet get")
            || text.contains("--sections")
        {
            wrong.push(format!("{page}: {text}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "an aged page with no section the deck would accept must be asked for whole:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A catalog-three dispatcher publishes pages whose first element with an id cannot be replaced by a section update (its id is shared, or it is never closed) while a later `release-train` section can. Once the small configured maximum age passes, opening Fleet again asks for a catch-up whose advice for an unchanged page names `release-train`, not the first id.
#[test]
#[spec("fleet-view/request/006")]
fn fleet_view_request_006_the_catch_up_names_a_section_the_deck_can_replace() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let mut wrong = Vec::new();
    for (case, (first, html)) in [
        (
            "note",
            "<p id=\"note\">One</p><p id=\"note\">Two</p><section id=\"release-train\"><button data-fleet-prompt=\"Hold the release\">Hold</button></section>",
        ),
        (
            "open",
            "<div id=\"open\"><section id=\"release-train\"><button data-fleet-prompt=\"Hold the release\">Hold</button></section>",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let dispatcher = test.dispatcher(&format!("fleet-catch-up-names-{case}"));
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true
        );
        accepted(&test, &dispatcher, &html_view(html), 1);
        let answered_at = Instant::now();
        assert!(
            common::wait_until(common::load_scaled(WAIT), || {
                answered_at.elapsed() >= Duration::from_millis(3200)
            }),
            "saved view must reach the configured maximum age"
        );
        let before = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "{first}: one request: {added:?}");
        let text = message_body(&added[0]);
        if !text.contains("fleet send --sections")
            || !text.contains("id \"release-train\"")
            || text.contains(&format!("\"{first}\""))
            || text.contains("first section")
        {
            wrong.push(format!("first id {first}: {text}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the catch-up must name a section the deck can replace:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A catalog-three dispatcher publishes a page with an id, then the whole page again with no id, then again with one. After each publish a press of the page's button and a message end with the line for that page: section lines, then the whole-view lines, then section lines again; the listing's page_sections follows (true, false, true), and once the small configured maximum age passes, the open after the page without an id asks for the whole page while the open after the last asks for a catch-up by sections.
#[test]
#[spec("fleet-view/typed/026")]
fn typed_026_the_line_follows_the_page_each_publish_brings() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let dispatcher = test.dispatcher("fleet-sections-flip");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    let with_id = HTML_PAGE;
    let without_id = PAGES_WITHOUT_SECTIONS[0].1;
    let mut wrong = Vec::new();
    for (revision, html, sections) in [
        (1, with_id, true),
        (2, without_id, false),
        (3, with_id, true),
    ] {
        accepted(&test, &dispatcher, &html_view(html), revision);
        let view_id = view_id_of(&test, &dispatcher);
        let listed = entry(&test, &dispatcher)["view"]["page_sections"].clone();
        if listed != json!(sections) {
            wrong.push(format!(
                "revision {revision}: page_sections is {listed}, expected {sections}"
            ));
        }
        let (press_line, message_line) = if sections {
            (lines::PRESS_PAGE, lines::MESSAGE_PAGE)
        } else {
            (lines::PRESS_WHOLE_VIEW, lines::MESSAGE_WHOLE_VIEW)
        };
        for (name, request, expected) in [
            (
                "a press",
                json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
                    "revision":revision, "view_id":view_id, "source_component_id":"page",
                    "text":"Hold the release", "request_id":format!("flip-press-{revision}")}),
                format!("Hold the release\n{press_line}"),
            ),
            (
                "a message",
                json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                    "expected_agent_id":dispatcher.agent,
                    "text":CONTROL_TEXT, "request_id":format!("flip-message-{revision}")}),
                format!("Message from the user in Fleet: {CONTROL_TEXT}\n{message_line}"),
            ),
        ] {
            let before = ids(&test, &dispatcher);
            let reply = inbox::attach(&test.daemon, request);
            assert_eq!(reply["ok"], true, "revision {revision}, {name}: {reply}");
            let added: Vec<_> = messages(&test, &dispatcher)
                .into_iter()
                .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
                .collect();
            assert_eq!(added.len(), 1, "revision {revision}, {name}: {added:?}");
            if message_body(&added[0]) != expected {
                wrong.push(format!(
                    "revision {revision}, {name}: the inbox holds {:?}, expected {expected:?}",
                    message_body(&added[0])
                ));
            }
        }
        if revision == 1 {
            continue;
        }
        let answered_at = Instant::now();
        assert!(
            common::wait_until(common::load_scaled(WAIT), || {
                answered_at.elapsed() >= Duration::from_millis(3200)
            }),
            "saved view must reach the configured maximum age"
        );
        let before = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true,
            "revision {revision}: the aged page must be asked for"
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(
            added.len(),
            1,
            "revision {revision}: one request: {added:?}"
        );
        let text = message_body(&added[0]);
        let by_sections = text.contains("fleet get") && text.contains("--sections");
        if by_sections != sections {
            wrong.push(format!(
                "revision {revision}: the open of the aged page asked {text}"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "each publish must bring the lines its page has:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A dispatcher publishes a page whose one replaceable element is its `train` section, then sends section updates that would leave no element a section update could replace: `train` with a second `train` inside, a section the page does not have, `train` left open by a script, and `train` sent twice. Each is refused and the page stays as it was; two updates that keep `train` (one with an element left open inside it) are accepted. Throughout, the listing's page_sections stays true, and a press of the page's button still asks for its section.
#[test]
#[spec("fleet-view/typed/026")]
fn typed_026_a_section_update_never_leaves_a_page_without_a_section() {
    const PAGE: &str = "<section id=\"train\"><h2>Train</h2><button data-fleet-prompt=\"Hold the release\">Hold</button></section>";
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-sections-stay");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    accepted(&test, &dispatcher, &html_view(PAGE), 1);
    let mut wrong = Vec::new();
    let mut revision = 1;
    for (update, accept) in [
        (
            "<section id=\"train\"><p id=\"train\">again</p></section>",
            false,
        ),
        ("<section id=\"other\">Other</section>", false),
        (
            "<section id=\"train\"><script>let open = 1;</section>",
            false,
        ),
        (
            "<section id=\"train\">One</section><section id=\"train\">Two</section>",
            false,
        ),
        (
            "<section id=\"train\"><h2>Train</h2><p>Working on it</p><button data-fleet-prompt=\"Hold the release\">Hold</button></section>",
            true,
        ),
        (
            "<section id=\"train\"><div id=\"note\">left open<button data-fleet-prompt=\"Hold the release\">Hold</button></section>",
            true,
        ),
    ] {
        let sent = send_sections(&test, &dispatcher, update);
        if sent.status.success() != accept {
            wrong.push(format!(
                "{update}: expected accepted={accept}: {}",
                describe(&sent)
            ));
        }
        if accept {
            revision += 1;
        }
        let view = entry(&test, &dispatcher)["view"].clone();
        if view["revision"] != json!(revision) || view["page_sections"] != json!(true) {
            wrong.push(format!(
                "{update}: the listing has revision {} and page_sections {}, expected {revision} and true",
                view["revision"], view["page_sections"]
            ));
        }
    }
    let view_id = view_id_of(&test, &dispatcher);
    let before = ids(&test, &dispatcher);
    let reply = inbox::attach(
        &test.daemon,
        json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
            "revision":revision, "view_id":view_id, "source_component_id":"page",
            "text":"Hold the release", "request_id":"sections-stay-press"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "one press: {added:?}");
    let expected = format!("Hold the release\n{}", lines::PRESS_PAGE);
    if message_body(&added[0]) != expected {
        wrong.push(format!("the press holds {:?}", message_body(&added[0])));
    }
    assert!(
        wrong.is_empty(),
        "a section update must never leave the page without a section:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A recently submitted view does not trigger another compose request, but Refresh does. After the dispatcher answers Refresh, the small configured maximum age elapses and an ordinary open asks once again.
#[test]
#[spec("fleet-view/request/002")]
fn fleet_view_request_002_fresh_force_and_age_rules() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    accepted(&test, &dispatcher, &view(), 1);
    let before = ids(&test, &dispatcher);
    assert_eq!(request(&test, &dispatcher, false)["asked"], false);
    assert_eq!(ids(&test, &dispatcher), before);
    assert_eq!(request(&test, &dispatcher, true)["asked"], true);
    assert_eq!(ids(&test, &dispatcher).len(), before.len() + 1);
    accepted(&test, &dispatcher, &view(), 2);
    let answered_at = Instant::now();
    assert_eq!(request(&test, &dispatcher, false)["asked"], false);
    // Wait beyond the configured age from the acknowledged send, rather than
    // assuming a daemon tick will have run after a fixed subsecond sleep.
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            answered_at.elapsed() >= Duration::from_millis(3200)
        }),
        "saved view must reach the configured maximum age"
    );
    assert_eq!(request(&test, &dispatcher, false)["asked"], true);
    assert_eq!(request(&test, &dispatcher, false)["asked"], false);
    assert_eq!(ids(&test, &dispatcher).len(), before.len() + 2);
}

/// Scenario: A dispatcher sends two versions of its view, and the second ages past the small configured maximum. Opening Fleet sends one request that names revision 2 and how long ago it was sent, opening it again sends nothing, and the listing keeps showing revision 2 with the time of the request until revision 3 arrives.
#[test]
#[spec("fleet-view/request/007")]
fn fleet_view_request_007_an_open_names_the_version_on_screen_and_its_age() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let dispatcher = test.dispatcher("fleet-seen-version");
    accepted(&test, &dispatcher, &view(), 1);
    accepted(&test, &dispatcher, &view(), 2);
    let sent_at = Instant::now();
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            sent_at.elapsed() >= Duration::from_millis(3200)
        }),
        "saved view must reach the configured maximum age"
    );
    let before = ids(&test, &dispatcher);
    assert_eq!(request(&test, &dispatcher, false)["asked"], true);
    assert_eq!(request(&test, &dispatcher, false)["asked"], false);
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "one request, not one per open: {added:?}");
    let text = message_body(&added[0]);
    let age = text
        .split_once("sees revision 2, sent ")
        .unwrap_or_else(|| panic!("the request names the version on screen: {text}"))
        .1;
    assert!(
        age.split_once(" before this request")
            .is_some_and(|(age, _)| age.ends_with(" seconds") || age.contains(" minute")),
        "the request says how old that version is: {text}"
    );
    let row = entry(&test, &dispatcher);
    assert_eq!(row["view"]["revision"], 2, "the last version stays: {row}");
    timestamp(&row["view"]["composed_at"]);
    timestamp(&row["asked_at"]);
    accepted(&test, &dispatcher, &view(), 3);
    assert!(
        entry(&test, &dispatcher)["asked_at"].is_null(),
        "the fresh version answers the request"
    );
}

/// Scenario: Open Fleet on a dispatcher that is busy in a turn and never takes the request, and let the small configured answer timeout pass. Opening Fleet again sends nothing more, since the first request still waits in its inbox, while Refresh does ask again.
#[test]
#[spec("fleet-view/request/008")]
fn fleet_view_request_008_a_busy_dispatcher_is_not_asked_again_by_each_open() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_ANSWER_SECS", "1")]);
    let dispatcher = test.dispatcher("fleet-busy");
    let first = request(&test, &dispatcher, false);
    assert_eq!(first["asked"], true);
    let after_request = ids(&test, &dispatcher);
    assert!(
        common::wait_until(
            common::load_scaled(WAIT),
            || entry(&test, &dispatcher)["not_answering"] == true
        ),
        "the answer timeout must pass"
    );
    let again = request(&test, &dispatcher, false);
    assert_eq!(again["asked"], false, "the first request still waits");
    assert_eq!(again["asked_at"], first["asked_at"]);
    assert_eq!(ids(&test, &dispatcher), after_request);
    assert_eq!(request(&test, &dispatcher, true)["asked"], true);
    assert_eq!(ids(&test, &dispatcher).len(), after_request.len() + 1);
}

/// Scenario: Ask a dispatcher that does not answer and wait for the configured answer timeout. Its listing becomes not answering without another message, and publishing a view clears that state.
#[test]
#[spec("fleet-view/request/003")]
fn fleet_view_request_003_unanswered_marker_clears_on_publication() {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_ANSWER_SECS", "1")]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    assert_eq!(request(&test, &dispatcher, false)["asked"], true);
    let after_request = ids(&test, &dispatcher);
    assert!(
        common::wait_until(
            common::load_scaled(WAIT),
            || entry(&test, &dispatcher)["not_answering"] == true
        ),
        "unanswered compose request must time out"
    );
    assert_eq!(
        ids(&test, &dispatcher),
        after_request,
        "timeout must not itself ask again"
    );
    accepted(&test, &dispatcher, &view(), 1);
    assert_eq!(entry(&test, &dispatcher)["not_answering"], false);
    assert_eq!(ids(&test, &dispatcher), after_request);
}

/// Scenario: Against a daemon advertising typed presses, use the legacy fleet-control verb to press a PromptButton containing punctuation, Unicode and a newline, then retry its request id. The dispatcher's inbox receives that unchanged text once with a final updated-view request, while the listing tracks acknowledgement.
#[test]
#[spec("fleet-view/control/001")]
fn fleet_view_control_001_exact_text_delivery_and_request_id_dedupe() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let hello = inbox::attach(
        &test.daemon,
        json!({"op":"hello", "client_version":dot_agent_deck::daemon_protocol::PROTOCOL_VERSION}),
    );
    assert!(
        hello["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("typed-presses")),
        "new daemon: {hello}"
    );
    let other = test.dispatcher("other-dispatcher");
    accepted(&test, &dispatcher, &view(), 1);
    let before = ids(&test, &dispatcher);
    let other_before = ids(&test, &other);
    // Since the 2026-11-28 review a control names the view it was pressed in.
    let view_id = view_id_of(&test, &dispatcher);
    let shown = entry(&test, &dispatcher)["view"]["messages"]
        .as_array()
        .expect("stored view messages")
        .iter()
        .filter_map(|message| message["updateComponents"]["components"].as_array())
        .flatten()
        .find(|component| component["id"] == "send-control")
        .expect("shown PromptButton")["text"]
        .as_str()
        .expect("shown button text")
        .to_owned();
    assert_eq!(shown, CONTROL_TEXT, "the view's shown text is unchanged");
    let control = json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
        "revision":1, "view_id":view_id, "source_component_id":"send-control", "text":CONTROL_TEXT,
        "request_id":"fleet-control-2557-dedupe"});
    let first = inbox::attach(&test.daemon, control.clone());
    assert_eq!(first["ok"], true, "FleetControl: {first}");
    let id = first["fleet_control"]["message_id"]
        .as_str()
        .expect("FleetControl message id");
    let again = inbox::attach(&test.daemon, control);
    assert_eq!(again["ok"], true, "repeated FleetControl: {again}");
    assert_eq!(again["fleet_control"]["message_id"], id);
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        added.len(),
        1,
        "one control delivery despite retry: {added:?}"
    );
    assert_eq!(added[0]["id"], id);
    const UPDATE_REQUEST: &str = lines::PRESS_WHOLE_VIEW;
    assert_eq!(
        message_body(&added[0]),
        format!("{shown}\n{UPDATE_REQUEST}"),
        "deliver the exact shown text followed by one final updated-view request line"
    );
    assert_eq!(message_body(&added[0]).lines().last(), Some(UPDATE_REQUEST));
    assert_eq!(added[0]["bind_agent"], dispatcher.agent);
    assert_eq!(ids(&test, &other), other_before);
    let current = entry(&test, &dispatcher);
    let deliveries = current["deliveries"].as_array().expect("delivery ledger");
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0]["request_id"], "fleet-control-2557-dedupe");
    assert_eq!(deliveries[0]["source_component_id"], "send-control");
    assert_eq!(deliveries[0]["text"], CONTROL_TEXT);
    timestamp(&deliveries[0]["sent_at"]);
    assert!(matches!(
        deliveries[0]["state"].as_str(),
        Some("queued" | "delivered" | "uncertain" | "not_delivered")
    ));
    inbox::fetch(&test.daemon, &dispatcher, true);
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            let current = entry(&test, &dispatcher);
            current["deliveries"].as_array().unwrap().iter().any(|d| {
                d["request_id"] == "fleet-control-2557-dedupe" && d["state"] == "delivered"
            })
        }),
        "acknowledged control must read delivered"
    );
}

/// Scenario: Against a daemon advertising typed presses, send a message through the legacy send-fleet-view-message verb and retry its request id. Its marked body reaches only that dispatcher's inbox once and acknowledgement updates the ledger; blank messages are refused and sending preserves the remembered catalog version.
#[test]
#[spec("fleet-view/message/001")]
fn fleet_view_message_001_exact_targeted_message_tracks_acknowledgement() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-message");
    let other = test.dispatcher("other-dispatcher");
    let unit = test.unit(&dispatcher);
    request_version(&test, &dispatcher, false, Some(2));
    accepted(&test, &dispatcher, &view(), 1);
    let before = ids(&test, &dispatcher);
    let unit_before = ids(&test, &unit);
    let other_before = ids(&test, &other);
    let message = json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
        "expected_agent_id":dispatcher.agent,
        "text":CONTROL_TEXT, "request_id":"fleet-message-2616-dedupe"});
    let first = inbox::attach(&test.daemon, message.clone());
    assert_eq!(first["ok"], true, "SendFleetViewMessage: {first}");
    let id = first["fleet_view_message"]["message_id"]
        .as_str()
        .expect("SendFleetViewMessage message id");
    let again = inbox::attach(&test.daemon, message);
    assert_eq!(again["ok"], true, "repeated message: {again}");
    assert_eq!(again["fleet_view_message"]["message_id"], id);
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        added.len(),
        1,
        "one message delivery despite retry: {added:?}"
    );
    assert_eq!(added[0]["id"], id);
    assert!(matches!(
        serde_json::from_value::<dot_agent_deck::inbox::Sender>(added[0]["from"].clone())
            .expect("message sender"),
        dot_agent_deck::inbox::Sender::Deck { .. }
    ));
    assert_eq!(
        message_body(&added[0]),
        format!(
            "Message from the user in Fleet: {CONTROL_TEXT}\n{}",
            lines::MESSAGE_WHOLE_VIEW
        )
    );
    assert_eq!(added[0]["bind_agent"], dispatcher.agent);
    assert_eq!(ids(&test, &unit), unit_before);
    assert_eq!(ids(&test, &other), other_before);
    let current = entry(&test, &dispatcher);
    let deliveries = current["deliveries"]
        .as_array()
        .expect("message delivery ledger");
    assert_eq!(deliveries.len(), 1, "{current}");
    assert_eq!(deliveries[0]["request_id"], "fleet-message-2616-dedupe");
    assert_eq!(deliveries[0]["message_id"], id);
    assert_eq!(deliveries[0]["text"], CONTROL_TEXT);
    timestamp(&deliveries[0]["sent_at"]);
    assert!(matches!(
        deliveries[0]["state"].as_str(),
        Some("queued" | "delivered" | "uncertain" | "not_delivered")
    ));
    inbox::fetch(&test.daemon, &dispatcher, true);
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            entry(&test, &dispatcher)["deliveries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| {
                    d["request_id"] == "fleet-message-2616-dedupe" && d["state"] == "delivered"
                })
        }),
        "acknowledged message must read delivered"
    );
    let after = ids(&test, &dispatcher);
    for blank in ["", " \n\t "] {
        let refused = inbox::attach(
            &test.daemon,
            json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                "expected_agent_id":dispatcher.agent,
                "text":blank, "request_id":format!("fleet-message-blank-{}", blank.len())}),
        );
        assert_eq!(refused["ok"], false, "blank message: {refused}");
        let reason = refused["error"]
            .as_str()
            .expect("blank message reason")
            .to_lowercase();
        assert!(
            reason.contains("empty") || reason.contains("blank"),
            "{refused}"
        );
    }
    assert_eq!(
        ids(&test, &dispatcher),
        after,
        "blank message sends nothing"
    );
    // No new catalog request: Item is valid only if the message preserved v2.
    accepted(&test, &dispatcher, &item_view(), 2);
    assert_eq!(entry(&test, &dispatcher)["view"]["catalog_version"], 2);
    let hello = inbox::attach(
        &test.daemon,
        json!({"op":"hello", "client_version":dot_agent_deck::daemon_protocol::PROTOCOL_VERSION}),
    );
    assert_eq!(hello["ok"], true, "Hello: {hello}");
    for capability in [
        "fleet-view-message",
        "fleet-view-catalog-versions",
        "typed-presses",
    ] {
        assert!(
            hello["capabilities"]
                .as_array()
                .expect("daemon capabilities")
                .contains(&json!(capability)),
            "daemon must advertise {capability}: {hello}"
        );
    }
}

/// Scenario: A dispatcher publishes a page with one button. Pressing it through the legacy fleet-control verb, and writing to the dispatcher through send-fleet-view-message, each post one inbox message that ends with the line for a page: update it by section, with no mention of sending the whole view.
#[test]
#[spec("fleet-view/typed/026")]
fn typed_026_inbox_bodies_from_a_page_ask_for_its_sections() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-page-line");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    accepted(&test, &dispatcher, &html_view(HTML_PAGE), 1);
    let view_id = view_id_of(&test, &dispatcher);
    let mut wrong = Vec::new();
    for (name, request, expected) in [
        (
            "a press",
            json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
                "revision":1, "view_id":view_id, "source_component_id":"page",
                "text":"Hold the release", "request_id":"page-line-press"}),
            format!("Hold the release\n{}", lines::PRESS_PAGE),
        ),
        (
            "a message",
            json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                "expected_agent_id":dispatcher.agent,
                "text":CONTROL_TEXT, "request_id":"page-line-message"}),
            format!(
                "Message from the user in Fleet: {CONTROL_TEXT}\n{}",
                lines::MESSAGE_PAGE
            ),
        ),
    ] {
        let before = ids(&test, &dispatcher);
        let reply = inbox::attach(&test.daemon, request);
        assert_eq!(reply["ok"], true, "{name}: {reply}");
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "{name}: one inbox message: {added:?}");
        if message_body(&added[0]) != expected {
            wrong.push(format!(
                "{name}: the inbox holds {:?}, expected {expected:?}",
                message_body(&added[0])
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "a page's inbox messages must ask for its sections:\n{}",
        wrong.join("\n")
    );
}

/// Pages the deck accepts that hold no element a section update could
/// replace: no id at all, an id two elements share, and an id on an element
/// the page never closes.
const PAGES_WITHOUT_SECTIONS: [(&str, &str); 3] = [
    (
        "no id",
        "<!doctype html><html><body><h1>Release train</h1><button data-fleet-prompt=\"Hold the release\">Hold</button></body></html>",
    ),
    (
        "an id two elements share",
        "<h1>Release train</h1><p id=\"note\">One</p><p id=\"note\">Two</p><button data-fleet-prompt=\"Hold the release\">Hold</button>",
    ),
    (
        "an id on an element never closed",
        "<h1>Release train</h1><button data-fleet-prompt=\"Hold the release\">Hold</button><div id=\"open\">left open",
    ),
];

/// Scenario: A dispatcher publishes a page the deck accepts but holds no element a section update could replace: no id, an id two elements share, or an id on an element never closed. Pressing its button and writing to the dispatcher each post an inbox message ending with the line that asks for the whole view, never for sections, and the listing says the page has no sections; a page with an id says it has.
#[test]
#[spec("fleet-view/typed/026")]
fn typed_026_a_page_without_a_section_asks_for_the_whole_view() {
    let test = FleetDeck::new(&[]);
    let mut wrong = Vec::new();
    for (case, (page, html)) in PAGES_WITHOUT_SECTIONS.iter().enumerate() {
        let dispatcher = test.dispatcher(&format!("fleet-no-section-{case}"));
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(3))["asked"],
            true
        );
        accepted(&test, &dispatcher, &html_view(html), 1);
        let view_id = view_id_of(&test, &dispatcher);
        let sections = entry(&test, &dispatcher)["view"]["page_sections"].clone();
        if sections != json!(false) {
            wrong.push(format!(
                "{page}: the listing's page_sections is {sections}, expected false"
            ));
        }
        for (name, request, expected) in [
            (
                "a press",
                json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
                    "revision":1, "view_id":view_id, "source_component_id":"page",
                    "text":"Hold the release", "request_id":format!("no-section-press-{case}")}),
                format!("Hold the release\n{}", lines::PRESS_WHOLE_VIEW),
            ),
            (
                "a message",
                json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                    "expected_agent_id":dispatcher.agent,
                    "text":CONTROL_TEXT, "request_id":format!("no-section-message-{case}")}),
                format!(
                    "Message from the user in Fleet: {CONTROL_TEXT}\n{}",
                    lines::MESSAGE_WHOLE_VIEW
                ),
            ),
        ] {
            let before = ids(&test, &dispatcher);
            let reply = inbox::attach(&test.daemon, request);
            assert_eq!(reply["ok"], true, "{page}, {name}: {reply}");
            let added: Vec<_> = messages(&test, &dispatcher)
                .into_iter()
                .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
                .collect();
            assert_eq!(
                added.len(),
                1,
                "{page}, {name}: one inbox message: {added:?}"
            );
            if message_body(&added[0]) != expected {
                wrong.push(format!(
                    "{page}, {name}: the inbox holds {:?}, expected {expected:?}",
                    message_body(&added[0])
                ));
            }
        }
    }
    let dispatcher = test.dispatcher("fleet-with-section");
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(3))["asked"],
        true
    );
    accepted(&test, &dispatcher, &html_view(HTML_PAGE), 1);
    let sections = entry(&test, &dispatcher)["view"]["page_sections"].clone();
    if sections != json!(true) {
        wrong.push(format!(
            "a page with an id: the listing's page_sections is {sections}, expected true"
        ));
    }
    assert!(
        wrong.is_empty(),
        "a page with no section the deck would accept must be asked for whole:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Send a message to a dispatcher, then stop it and start a replacement in the same pane before it has composed any view. A stale field naming the old agent is refused without posting anything, and the old request id cannot be reused to send to the replacement; a fresh request bound to the replacement reaches only that agent.
#[test]
#[spec("fleet-view/message/002")]
fn fleet_view_message_002_a_reused_pane_refuses_the_old_dispatchers_message() {
    let test = FleetDeck::new(&[]);
    let first = test.dispatcher("fleet-message-restart");
    let pane_id = first.id.clone();
    let old_agent = first.agent.clone();
    let message = |agent: &str, request_id: &str| {
        json!({"op":"send-fleet-view-message", "dispatcher_pane_id":pane_id,
            "expected_agent_id":agent, "text":CONTROL_TEXT, "request_id":request_id})
    };
    let initial = inbox::attach(
        &test.daemon,
        message(&old_agent, "fleet-message-generation-dedupe"),
    );
    assert_eq!(initial["ok"], true, "initial generation: {initial}");
    inbox::fetch(&test.daemon, &first, true);
    drop(first);
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            list(&test)["dispatchers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["dispatcher_pane_id"] != pane_id.as_str())
        }),
        "the old dispatcher must stop before pane reuse: {}",
        list(&test)
    );
    let second = test.dispatcher("fleet-message-restart");
    assert_eq!(second.id, pane_id, "the pane is reused");
    assert_ne!(
        second.agent, old_agent,
        "the replacement has a new agent identity"
    );
    assert!(
        entry(&test, &second)["view"].is_null(),
        "identity binding works before a view exists"
    );
    let before = ids(&test, &second);
    let stale = inbox::attach(
        &test.daemon,
        message(&old_agent, "fleet-message-stale-generation"),
    );
    assert_eq!(
        stale["ok"], false,
        "a message from the old dispatcher's field must be refused: {stale}"
    );
    let reason = stale["error"]
        .as_str()
        .expect("replacement refusal reason")
        .to_lowercase();
    assert!(
        reason.contains("dispatcher")
            && (reason.contains("changed")
                || reason.contains("replaced")
                || reason.contains("agent")),
        "{stale}"
    );
    assert_eq!(
        ids(&test, &second),
        before,
        "a stale field posts no trusted message to the replacement"
    );

    let reused = inbox::attach(
        &test.daemon,
        message(&second.agent, "fleet-message-generation-dedupe"),
    );
    assert_eq!(
        reused["ok"], false,
        "dedupe must include the expected agent identity: {reused}"
    );
    assert_eq!(
        ids(&test, &second),
        before,
        "a cross-generation retry posts nothing"
    );
    let fresh = inbox::attach(
        &test.daemon,
        message(&second.agent, "fleet-message-new-generation"),
    );
    assert_eq!(fresh["ok"], true, "fresh replacement message: {fresh}");
    let added: Vec<_> = messages(&test, &second)
        .into_iter()
        .filter(|message| !before.contains(&message["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        added.len(),
        1,
        "only the correctly addressed message is posted: {added:?}"
    );
    assert_eq!(added[0]["bind_agent"], second.agent);
    assert_eq!(
        message_body(&added[0]),
        format!(
            "Message from the user in Fleet: {CONTROL_TEXT}\n{}",
            lines::MESSAGE_WHOLE_VIEW
        )
    );
}

/// The `view_id` the listing gives `pane`'s stored view.
fn view_id_of(test: &FleetDeck, pane: &Pane) -> String {
    let row = entry(test, pane);
    row["view"]["view_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| panic!("a stored view has a view_id: {row}"))
        .to_owned()
}

/// Scenario: A dispatcher publishes a view; it is stopped and a new dispatcher starts in the same pane and publishes the same view, again as revision one. Pressing the old view's button, with the same revision, component id and text, is refused and sends nothing, as is a press naming no view; the new view's press delivers its shown text followed by one newline and the request to send an updated fleet view after acting.
#[test]
#[spec("fleet-view/control/002")]
fn fleet_view_control_002_a_press_in_a_replaced_dispatchers_view_is_refused() {
    let test = FleetDeck::new(&[]);
    let first = test.dispatcher("fleet-restart");
    accepted(&test, &first, &view(), 1);
    let old_view_id = view_id_of(&test, &first);
    let pane_id = first.id.clone();
    let old_agent = first.agent.clone();
    // Stop the first generation; the pane leaves the listing once it is gone.
    drop(first);
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            list(&test)["dispatchers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["dispatcher_pane_id"] != pane_id.as_str())
        }),
        "the stopped dispatcher must leave the listing: {}",
        list(&test)
    );
    let second = test.dispatcher("fleet-restart");
    assert_eq!(second.id, pane_id, "the same pane");
    assert_ne!(second.agent, old_agent, "a new generation");
    accepted(&test, &second, &view(), 1);
    let new_view_id = view_id_of(&test, &second);
    assert_ne!(new_view_id, old_view_id, "a view id is never reused");
    let before = ids(&test, &second);
    let press = |view_id: Option<&str>, request_id: &str| {
        let mut control = json!({"op":"fleet-control", "dispatcher_pane_id":pane_id,
            "revision":1, "source_component_id":"send-control", "text":CONTROL_TEXT,
            "request_id":request_id});
        if let Some(view_id) = view_id {
            control["view_id"] = json!(view_id);
        }
        inbox::attach(&test.daemon, control)
    };
    let stale = press(Some(&old_view_id), "fleet-control-2557-stale");
    assert_eq!(stale["ok"], false, "a press in the old view: {stale}");
    assert!(
        stale["error"]
            .as_str()
            .is_some_and(|e| e.contains("no longer shown") && e.contains("nothing was sent")),
        "the refusal says the view is gone: {stale}"
    );
    let unnamed = press(None, "fleet-control-2557-unnamed");
    assert_eq!(unnamed["ok"], false, "a press naming no view: {unnamed}");
    assert!(
        unnamed["error"]
            .as_str()
            .is_some_and(|e| e.contains("view_id")),
        "{unnamed}"
    );
    assert_eq!(
        ids(&test, &second),
        before,
        "nothing reached the new dispatcher"
    );
    let fresh = press(Some(&new_view_id), "fleet-control-2557-fresh");
    assert_eq!(fresh["ok"], true, "a press in the new view: {fresh}");
    let added: Vec<_> = messages(&test, &second)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(
        message_body(&added[0]),
        format!("{CONTROL_TEXT}\n{}", lines::PRESS_WHOLE_VIEW)
    );
}

/// Scenario: A dispatcher publishes a view with a hold-or-merge picker, a text field and buttons using them. A press whose picker value is not one of the offered options, and a press of twelve adjacent text placeholders whose final letter is missing, are both refused at once and send nothing; the picker's button with an offered option delivers exactly its filled text followed by one newline and the request to send an updated fleet view after acting.
#[test]
#[spec("fleet-view/control/003")]
fn fleet_view_control_003_values_are_checked_against_the_views_inputs() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-values");
    let fixture: Value = serde_json::from_str(ROUND_THREE).unwrap();
    let adjacent = format!("{}z", "{/note}".repeat(12));
    let messages_sent = json!([
        fixture[0],
        {"version":"1.0", "updateComponents":{"surfaceId":"fleet", "components":[
            {"id":"root", "component":"Column", "children":["how", "note", "pick-go", "many-go"]},
            {"id":"how", "component":"ChoicePicker", "path":"/how", "options":["hold", "merge"]},
            {"id":"note", "component":"TextField", "path":"/note"},
            {"id":"pick-go", "component":"PromptButton", "agent":"dispatcher", "text":"Do {/how} now"},
            {"id":"many-go", "component":"PromptButton", "agent":"dispatcher", "text":adjacent}
        ]}},
        {"version":"1.0", "updateDataModel":{"surfaceId":"fleet", "path":"/composedAt", "value":chrono::Utc::now().to_rfc3339()}}
    ]);
    accepted(&test, &dispatcher, &messages_sent, 1);
    let view_id = view_id_of(&test, &dispatcher);
    let before = ids(&test, &dispatcher);
    let press = |component: &str, text: &str, values: Value, request_id: &str| {
        inbox::attach(
            &test.daemon,
            json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id, "revision":1,
                "view_id":view_id, "source_component_id":component, "text":text,
                "values":values, "request_id":request_id}),
        )
    };
    let offered = press(
        "pick-go",
        "Do delete every repository now",
        json!({"/how":"delete every repository"}),
        "fleet-control-2557-offered",
    );
    assert_eq!(offered["ok"], false, "{offered}");
    assert!(
        offered["error"]
            .as_str()
            .is_some_and(|e| e.contains("not one of the options")),
        "{offered}"
    );
    let started = Instant::now();
    let adversarial = press(
        "many-go",
        &"a".repeat(40),
        json!({"/note":"a"}),
        "fleet-control-2557-adjacent",
    );
    let took = started.elapsed();
    assert_eq!(adversarial["ok"], false, "{adversarial}");
    assert!(
        took < common::load_scaled(Duration::from_secs(5)),
        "the refusal is immediate, not a search: {took:?}"
    );
    assert_eq!(ids(&test, &dispatcher), before, "nothing was sent");
    let chosen = press(
        "pick-go",
        "Do merge now",
        json!({"/how":"merge"}),
        "fleet-control-2557-chosen",
    );
    assert_eq!(chosen["ok"], true, "{chosen}");
    let added: Vec<_> = messages(&test, &dispatcher)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(
        message_body(&added[0]),
        format!("Do merge now\n{}", lines::PRESS_WHOLE_VIEW)
    );
}
