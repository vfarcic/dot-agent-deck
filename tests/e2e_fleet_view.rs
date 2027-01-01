#![cfg(feature = "e2e")]

//! Fleet's daemon contract through the real binary, attach and hook sockets.
//! Raw JSON keeps these RED tests buildable before the additive verbs exist.
//! Agents and gh are recording stand-ins; this target needs no credentials.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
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
            .contains(&format!("Brief accepted (revision {revision})")),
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

fn request_brief(test: &FleetDeck, pane: &Pane, force: bool) -> Value {
    let reply = inbox::attach(
        &test.daemon,
        json!({"op":"request-brief", "pane_id":pane.id, "agent_id":pane.agent,
            "force":force, "catalog_version":3}),
    );
    assert_eq!(reply["ok"], true, "RequestBrief: {reply}");
    assert!(reply["brief_request"]["asked"].is_boolean(), "{reply}");
    reply["brief_request"].clone()
}

fn brief(test: &FleetDeck, pane: &Pane) -> Value {
    let reply = inbox::attach(
        &test.daemon,
        json!({"op":"get-brief", "pane_id":pane.id, "agent_id":pane.agent}),
    );
    assert_eq!(reply["ok"], true, "GetBrief: {reply}");
    let row = reply["brief"].clone();
    assert!(row.is_object(), "GetBrief returns one agent's row: {reply}");
    assert_eq!(row["dispatcher_pane_id"], pane.id, "{row}");
    assert_eq!(row["agent_id"], pane.agent, "{row}");
    row
}

fn raw_send(test: &FleetDeck, pane: &Pane, kind: &str, text: &str) -> Value {
    let mut payload = inbox::request(pane, "fleet_view_send");
    payload["kind"] = json!(kind);
    payload["fleet_view"] = json!(text);
    payload["timestamp"] = json!(chrono::Utc::now().to_rfc3339());
    inbox::hook(&test.daemon, payload)
}

/// Scenario: Run brief catalog and its fleet alias in an isolated home with neither socket present, then read the top-level help. Both spellings print the same version-one catalog without starting a daemon, and help offers brief.
#[test]
#[spec("fleet-view/cli/001")]
fn fleet_view_cli_001_catalog_needs_no_daemon() {
    let dir = common::harness_tempdir().unwrap();
    let hook = dir.path().join("absent-hook.sock");
    let attach = dir.path().join("absent-attach.sock");
    let run = |args: &[&str]| {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
            .env("DOT_AGENT_DECK_SOCKET", &hook)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    let mut catalogs = Vec::new();
    for spelling in ["brief", "fleet"] {
        let out = run(&[spelling, "catalog"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{spelling} catalog: {}",
            describe(&out)
        );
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
        assert!(!text.contains("`Item`"), "version 1 omits Item: {text}");
        assert!(!text.contains("Guidance for this repository"), "{text}");
        catalogs.push(out.stdout);
    }
    assert_eq!(catalogs[0], catalogs[1], "fleet is an alias of brief");
    let help = run(&["--help"]);
    assert!(help.status.success(), "{}", describe(&help));
    assert!(
        String::from_utf8_lossy(&help.stdout)
            .lines()
            .any(|line| line.trim_start().starts_with("brief ")),
        "brief is in help: {}",
        describe(&help)
    );
    assert!(
        !hook.exists() && !attach.exists(),
        "catalog and help must not spawn a daemon"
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

/// Scenario: Print the catalogs older apps ask an agent to read. Versions one through three keep their complete pre-script text, including the static-page instructions in version three.
#[test]
#[spec("fleet-view/cli/003")]
fn fleet_view_cli_003_legacy_catalog_text_is_unchanged() {
    for (version, expected) in [
        (1, include_str!("fixtures/fleet_view/catalog-v1.txt")),
        (2, include_str!("fixtures/fleet_view/catalog-v2.txt")),
        (3, include_str!("fixtures/fleet_view/catalog-v3.txt")),
    ] {
        assert_eq!(
            dot_agent_deck::fleet_view::catalog_text_at(version).trim_end(),
            expected.trim_end(),
            "catalog {version} text changed for an older app"
        );
    }
}

/// Scenario: An agent reads catalog four as text and JSON to learn how a page opens something. One section says that a web link, or data-fleet-open on any element, opens it, and that pressing a badge opens what the badge names; nothing outside that section explains it again.
#[test]
#[spec("fleet-view/cli/003")]
fn fleet_view_cli_003_script_catalog_says_once_how_to_open_something() {
    use dot_agent_deck::fleet_view;
    let text = fleet_view::catalog_text_at(4);
    let catalog = fleet_view::catalog_json_at(4);
    for (format, body) in [
        ("text", text.as_str()),
        ("JSON guidance", catalog["guidance"].as_str().unwrap()),
    ] {
        let (before, rest) = body
            .split_once("## Opening something\n")
            .unwrap_or_else(|| panic!("{format} has a section on opening something: {body}"));
        let (section, after) = rest.split_once("\n## ").unwrap();
        for fact in [
            "any part of the page",
            "`<a>` with an `http` or `https` `href`",
            "`data-fleet-open=\"<target>\"` on the element the user presses, whatever it is",
            "Pressing the badge opens its target",
        ] {
            assert!(section.contains(fact), "{format} lacks {fact:?}: {section}");
        }
        for outside in [before, after] {
            assert!(
                !outside.contains("user's browser") && !outside.contains("`agent:<agent id>`"),
                "{format} explains a second time how to open something: {outside}"
            );
        }
    }
}

/// Scenario: An agent reads catalog four as text and JSON before composing a page. It finds ScriptPage, the offline page model, the send outcomes and update event, the bundled library versions, and examples of forms, charts and diagrams.
#[test]
#[spec("fleet-view/cli/003")]
fn fleet_view_cli_003_script_catalog_teaches_pages_and_bundled_libraries() {
    use dot_agent_deck::{fleet_view, page_libraries::PAGE_LIBRARIES};
    let text = fleet_view::catalog_text_at(4);
    let catalog = fleet_view::catalog_json_at(4);
    let mut missing = Vec::new();
    let page = catalog["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|component| component["name"] == "ScriptPage");
    if let Some(page) = page {
        let html = page["properties"]
            .as_array()
            .unwrap()
            .iter()
            .find(|property| property["name"] == "html");
        assert!(html.is_some(), "ScriptPage declares html: {catalog}");
        assert_eq!(
            html.unwrap()["required"],
            true,
            "ScriptPage.html is required"
        );
    } else {
        missing.push("JSON components: ScriptPage".to_owned());
    }
    for (format, body) in [
        ("text", text.as_str()),
        ("JSON guidance", catalog["guidance"].as_str().unwrap()),
    ] {
        for fact in [
            "ScriptPage",
            "HTML",
            "CSS",
            "SVG",
            "deck.send(",
            "decision",
            "sent",
            "cancelled",
            "refused",
            "deck-update",
            "<script",
            "lib/mermaid.js",
            "lib/chart.js",
            "lib/d3.js",
        ] {
            if !body.contains(fact) {
                missing.push(format!("{format}: {fact}"));
            }
        }
        let lower = body.to_lowercase();
        for fact in ["network", "form", "chart", "diagram", "example"] {
            if !lower.contains(fact) {
                missing.push(format!("{format}: {fact}"));
            }
        }
        if ![
            "no network",
            "nothing loads from the network",
            "without network",
            "no access to the network",
            "network access is blocked",
        ]
        .iter()
        .any(|fact| lower.contains(fact))
        {
            missing.push(format!("{format}: offline/no-network guidance"));
        }
        for library in PAGE_LIBRARIES {
            if !body.contains(library.version()) {
                missing.push(format!("{format}: bundled version {}", library.version()));
            }
        }
        if body.contains("Scripts of your own do not run") {
            missing.push(format!(
                "{format}: still tells the author scripts do not run"
            ));
        }
    }
    assert!(
        missing.is_empty(),
        "catalog four is missing facts:\n{}",
        missing.join("\n")
    );
    let dir = common::harness_tempdir().unwrap();
    for json in [false, true] {
        let mut command = Command::new(common::contained_deck_binary());
        command.args(["brief", "catalog", "--catalog-version", "4"]);
        if json {
            command.arg("--json");
        }
        let out = command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "catalog four flag: {}",
            describe(&out)
        );
        let body = String::from_utf8_lossy(&out.stdout);
        assert!(
            body.contains("ScriptPage") && body.contains("deck.send("),
            "CLI catalog four: {body}"
        );
        if json {
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["catalog_version"],
                4
            );
        }
    }
}

/// A page-only composition, so a version refusal is about the page rather than Item.
fn page_component_view(component: &str, html: &str) -> Value {
    let mut composition = view();
    composition[1]["updateComponents"]["components"] = json!([
        {"id":"root", "component":"Column", "children":["page"]},
        {"id":"page", "component":component, "html":html}
    ]);
    composition
}

/// Scenario: An agent sends the same script examples the app uses to choose its page view. At catalog four an HtmlPage with executable content is refused with ScriptPage named, while inert examples and catalog-three pages keep their prior meaning.
#[test]
#[spec("fleet-view/send/006")]
fn fleet_view_send_006_html_script_refusals_agree_with_the_app() {
    let examples: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/fleet_view/page_script_cases.json")).unwrap();
    let mut wrong = Vec::new();
    for example in examples {
        let name = example["name"].as_str().unwrap();
        let composition = page_component_view("HtmlPage", example["html"].as_str().unwrap());
        let bytes = serde_json::to_vec(&composition).unwrap();
        assert!(
            dot_agent_deck::fleet_view::validate_view_at(&bytes, 3).is_ok(),
            "legacy catalog three still accepts {name}"
        );
        let result = dot_agent_deck::fleet_view::validate_view_at(&bytes, 4);
        if example["scripted"] == true {
            match result {
                Ok(_) => wrong.push(format!("{name}: catalog four accepted executable HtmlPage")),
                Err(refusals) => {
                    let reason = format!("{refusals:?}");
                    if !reason.contains("ScriptPage") {
                        wrong.push(format!("{name}: refusal must name ScriptPage: {reason}"));
                    }
                }
            }
        } else if let Err(refusals) = result {
            wrong.push(format!("{name}: inert HtmlPage refused: {refusals:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "catalog and app disagree:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: An agent sends ScriptPage with a form and a script under catalog four, then uses the same component under older catalogs. Four accepts it; each older version refuses it naming ScriptPage, the supported version four and the requested version.
#[test]
#[spec("fleet-view/send/006")]
fn fleet_view_send_006_script_page_names_its_catalog_version() {
    let bytes = serde_json::to_vec(&page_component_view(
        "ScriptPage",
        "<section id=\"answer\"><input id=\"typed\"></section><script>/* a form */</script>",
    ))
    .unwrap();
    let mut wrong = Vec::new();
    if let Err(refusals) = dot_agent_deck::fleet_view::validate_view_at(&bytes, 4) {
        wrong.push(format!("catalog four must accept ScriptPage: {refusals:?}"));
    }
    for version in [1, 2, 3] {
        match dot_agent_deck::fleet_view::validate_view_at(&bytes, version) {
            Ok(_) => wrong.push(format!("catalog {version} accepted ScriptPage")),
            Err(refusals) => {
                let reason = format!("{refusals:?}");
                if !reason.contains("ScriptPage")
                    || !reason.contains("version 4")
                    || !reason.contains(&format!("version {version}"))
                {
                    wrong.push(format!(
                        "refusal must name ScriptPage and versions 4/{version}: {reason}"
                    ));
                }
            }
        }
    }
    for (name, html, valid) in [
        ("empty", Some(String::new()), false),
        ("missing", None, false),
        (
            "exact byte limit",
            Some("x".repeat(HTML_PAGE_MAX_BYTES)),
            true,
        ),
        (
            "over byte limit",
            Some("x".repeat(HTML_PAGE_MAX_BYTES + 1)),
            false,
        ),
        (
            "wide over byte limit",
            Some("é".repeat(HTML_PAGE_MAX_BYTES / 2 + 1)),
            false,
        ),
    ] {
        let mut composition = page_component_view("ScriptPage", html.as_deref().unwrap_or(""));
        if html.is_none() {
            composition[1]["updateComponents"]["components"][1]
                .as_object_mut()
                .unwrap()
                .remove("html");
        }
        let result = dot_agent_deck::fleet_view::validate_view_at(
            &serde_json::to_vec(&composition).unwrap(),
            4,
        );
        assert_eq!(result.is_ok(), valid, "ScriptPage {name}: {result:?}");
        if let Err(refusals) = result {
            assert!(
                refusals
                    .iter()
                    .any(|refusal| refusal.component_id.as_deref() == Some("page")),
                "ScriptPage {name}: refusal identifies page: {refusals:?}"
            );
        }
    }
    assert!(
        wrong.is_empty(),
        "ScriptPage catalog negotiation:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Print catalog three as text and as JSON with no daemon running. Its page guidance names every way a dispatcher keeps its page current and every page attribute the app draws (section updates, reading the page back, review, decision names, deck targets and deck-checked badges), says how to name a decision (every button that answers a question, one name per question, kept while the question stays and never reused, since a press that lands during a page change needs the same text and name) and to keep the name on a pressed button it sends again, and no longer promises without qualification that a new page keeps the user's place.
#[test]
#[spec("fleet-view/cli/004")]
fn fleet_view_cli_004_page_catalog_names_updates_reads_and_attributes() {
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
        assert!(
            !body.contains("--reply"),
            "{format} must not teach retired replies: {body}"
        );
        for keyword in [
            // The supported page update and read commands.
            "brief send --sections",
            "brief get",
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
        .find(|component| {
            component["component"] == "HtmlPage" || component["component"] == "ScriptPage"
        })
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

/// Scenario: An agent runs fleet get before it has sent anything and is told plainly, in generic agent wording, that the deck holds no view for it. After it sends an HTML page, and again after it sends a second one, fleet get prints the page the deck holds, unescaped, with that view's revision.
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
    assert!(
        !said.contains("dispatcher"),
        "Brief CLI sentences use generic agent wording: {said}"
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

/// Scenario: An agent sends static and scripted pages with sections a and b, then updates b. The saved page keeps a and the script, replaces b at a new revision, and remains readable through the CLI; unknown sections and sections without a saved page are refused.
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
        String::from_utf8_lossy(&updated.stdout).contains("Brief accepted (revision 2)"),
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
    let scripted = test.dispatcher("script-sections");
    assert_eq!(
        request_version(&test, &scripted, false, Some(4))["asked"],
        true
    );
    let script = "<script>/* keep the form running */</script>";
    accepted(
        &test,
        &scripted,
        &page_component_view("ScriptPage", &format!("{SECTION_A}{SECTION_B}{script}")),
        1,
    );
    let update = send_sections(&test, &scripted, NEW_B);
    assert!(
        update.status.success(),
        "ScriptPage sections: {}",
        describe(&update)
    );
    let merged = stored_page_html(&test, &scripted);
    assert!(
        merged.contains(SECTION_A) && merged.contains(NEW_B) && merged.contains(script),
        "ScriptPage update preserves siblings and scripts: {merged}"
    );
    assert!(
        !merged.contains("beta-before-2737"),
        "old scripted section was replaced"
    );
    assert_eq!(entry(&test, &scripted)["view"]["revision"], 2);
    let got = fleet_get(&test, &scripted);
    assert!(
        got.status.success() && String::from_utf8_lossy(&got.stdout).contains(&merged),
        "ScriptPage is printed by get: {}",
        describe(&got)
    );
}

/// Scenario: A dispatcher that has sent nothing yet, and one whose view has no page, each run fleet send --sections with a file holding a whole view, part of one, a section of HTML, plain text or an HTML element with no id. Every time the deck answers that it holds no page and to send the whole view with brief send --file, and what it holds is unchanged.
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
                "send the whole view with `brief send --file`",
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

/// Scenario: Send the old reply hook from an agent with a stored page. The daemon refuses with a retirement code and a sentence directing the agent to the conversation, leaves the page and replies unchanged, and rings no doorbell.
#[test]
#[spec("fleet-view/send/015")]
fn fleet_view_send_015_old_reply_is_refused_without_storage_or_doorbell() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("retired-reply");
    accepted(&test, &dispatcher, &view(), 1);
    inbox::fetch(&test.daemon, &dispatcher, true);
    let before = entry(&test, &dispatcher);
    let mail_before = ids(&test, &dispatcher);
    let rings_before = inbox::rings(&dispatcher);
    let bytes_before = inbox::bytes(&dispatcher);
    let mut payload = inbox::request(&dispatcher, "fleet_view_send");
    payload["kind"] = json!("reply");
    payload["fleet_view"] = json!("Retired reply must not be stored");
    payload["answers"] = json!("old-press-id");
    payload["timestamp"] = json!(chrono::Utc::now().to_rfc3339());
    let reply = inbox::hook(&test.daemon, payload);
    assert_eq!(
        reply["accepted"], false,
        "old reply must be refused: {reply}"
    );
    assert_eq!(
        reply["code"], "reply_removed",
        "stable retirement code: {reply}"
    );
    let sentence = reply["message"]
        .as_str()
        .expect("retirement sentence")
        .to_lowercase();
    assert!(
        sentence.contains("repl")
            && sentence.contains("removed")
            && sentence.contains("conversation"),
        "clear retirement notice: {reply}"
    );
    assert_eq!(
        entry(&test, &dispatcher),
        before,
        "reply changes no stored row"
    );
    assert_eq!(ids(&test, &dispatcher), mail_before);
    inbox::unchanged(&dispatcher, Duration::from_millis(350));
    assert_eq!(
        inbox::bytes(&dispatcher),
        bytes_before,
        "reply rings no doorbell"
    );
    assert_eq!(inbox::rings(&dispatcher), rings_before);
}

/// Scenario: Run send --reply, with and without --answers, through brief and fleet in an isolated home without a daemon. Both spellings exit successfully with a notice directing the agent to the conversation and leave both sockets absent; help hides the retired options.
#[test]
#[spec("fleet-view/send/015")]
fn fleet_view_send_015_reply_cli_is_a_notice_without_a_daemon() {
    let dir = common::harness_tempdir().unwrap();
    let hook = dir.path().join("absent-hook.sock");
    let attach = dir.path().join("absent-attach.sock");
    let run = |args: &[&str]| {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
            .env("DOT_AGENT_DECK_SOCKET", &hook)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    let mut wrong = Vec::new();
    for spelling in ["brief", "fleet"] {
        for answers in [false, true] {
            let mut args = vec![spelling, "send", "--reply", "Answer in the conversation"];
            if answers {
                args.extend(["--answers", "old-press-id"]);
            }
            let out = run(&args);
            let text = describe(&out).to_lowercase();
            if !out.status.success()
                || !text.contains("repl")
                || !text.contains("removed")
                || !text.contains("conversation")
            {
                wrong.push(format!("{spelling}, answers={answers}: {}", describe(&out)));
            }
        }
        let help = run(&[spelling, "send", "--help"]);
        if !help.status.success()
            || String::from_utf8_lossy(&help.stdout).contains("--reply")
            || String::from_utf8_lossy(&help.stdout).contains("--answers")
        {
            wrong.push(format!(
                "{spelling} hides retired flags: {}",
                describe(&help)
            ));
        }
    }
    assert!(
        !hook.exists() && !attach.exists(),
        "reply must not start a daemon"
    );
    assert!(
        wrong.is_empty(),
        "retired replies are successful offline notices:\n{}",
        wrong.join("\n")
    );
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

/// Scenario: An ordinary agent and an orchestration worker each send a page, revise one section, and read it back with both brief and fleet. Their own pages keep the other section intact, while the older fleet listing still contains just dispatchers.
#[test]
#[spec("fleet-view/send/014")]
fn fleet_view_send_014_ordinary_agents_and_workers_compose_and_update() {
    let test = FleetDeck::new(&[]);
    let plain = inbox::pane(&test.daemon, "hand-started");
    let (_orchestrator, worker) = route::team(&test.daemon, false);
    // Pin role removal independently of the new per-agent request verb.
    let out = send(&test, &plain, &view());
    assert!(
        out.status.success(),
        "an ordinary agent can send: {}",
        describe(&out)
    );
    const PAGE: &str =
        "<section id=\"a\">keep-this-section</section><section id=\"b\">before</section>";
    const UPDATE: &str = "<section id=\"b\">after-brief-update</section>";
    for pane in [&plain, &worker] {
        request_brief(&test, pane, true);
        let page_file = test.scratch.path().join(format!("brief-{}.json", pane.id));
        let sections_file = test.scratch.path().join(format!("brief-{}.html", pane.id));
        std::fs::write(&page_file, html_view(PAGE).to_string()).unwrap();
        std::fs::write(&sections_file, UPDATE).unwrap();
        for spelling in ["brief", "fleet"] {
            let whole = route::cli_output(
                &test.daemon,
                pane,
                test.daemon.cwd(),
                &[spelling, "send", "--file", page_file.to_str().unwrap()],
            );
            assert!(
                whole.status.success(),
                "{spelling} send --file: {}",
                describe(&whole)
            );
            let updated = route::cli_output(
                &test.daemon,
                pane,
                test.daemon.cwd(),
                &[
                    spelling,
                    "send",
                    "--sections",
                    sections_file.to_str().unwrap(),
                ],
            );
            assert!(
                updated.status.success(),
                "{spelling} send --sections: {}",
                describe(&updated)
            );
            let mut reads = Vec::new();
            for get_spelling in ["brief", "fleet"] {
                let got = route::cli_output(
                    &test.daemon,
                    pane,
                    test.daemon.cwd(),
                    &[get_spelling, "get"],
                );
                assert!(
                    got.status.success(),
                    "{get_spelling} get: {}",
                    describe(&got)
                );
                let text = String::from_utf8_lossy(&got.stdout);
                assert!(
                    text.contains("<section id=\"a\">keep-this-section</section>")
                        && text.contains("after-brief-update")
                        && !text.contains(">before<"),
                    "section merge read back: {text}"
                );
                reads.push(got.stdout);
            }
            assert_eq!(reads[0], reads[1], "both get spellings read the same page");
        }
        assert!(brief(&test, pane)["view"].is_object());
    }
    let listing = list(&test);
    assert!(
        listing["dispatchers"].as_array().unwrap().is_empty(),
        "ordinary pages must not enter the older dispatcher list: {listing}"
    );
}

/// Scenario: Try sending a page with a forged token, then replace an ordinary agent in the same pane and reuse the previous agent's token. Both requests are refused and leave the dispatcher listing empty; the replacement receives no inbox message.
#[test]
#[spec("fleet-view/send/014")]
fn fleet_view_send_014_wrong_token_and_previous_agent_are_refused() {
    let test = FleetDeck::new(&[]);
    let first = route::start(&test.daemon, "brief-auth", json!({}));
    let mut bad = inbox::request(&first, "fleet_view_send");
    bad["fleet_view"] = json!(view().to_string());
    bad["timestamp"] = json!(chrono::Utc::now().to_rfc3339());
    bad["token"] = json!("forged-token");
    let refused = inbox::hook(&test.daemon, bad);
    assert_eq!(refused["accepted"], false, "wrong token: {refused}");
    let stop = inbox::attach(&test.daemon, json!({"op":"stop-agent", "id":first.agent}));
    assert_eq!(stop["ok"], true, "{stop}");
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            common::agent_records_on(test.daemon.attach_socket())
                .iter()
                .all(|r| r.id != first.agent)
        }),
        "previous fixture agent stopped"
    );
    let second = route::start(&test.daemon, "brief-auth", json!({}));
    assert_ne!(first.agent, second.agent);
    let before = ids(&test, &second);
    let refused = raw_send(&test, &first, "view", &view().to_string());
    assert_eq!(
        refused["accepted"], false,
        "previous agent token: {refused}"
    );
    assert!(list(&test)["dispatchers"].as_array().unwrap().is_empty());
    assert_eq!(ids(&test, &second), before);
    let own = raw_send(&test, &second, "get", "");
    assert_eq!(
        own["accepted"], false,
        "replacement has no stored view: {own}"
    );
    assert!(
        own["view"].is_null(),
        "forged or retired sends stored no page: {own}"
    );
}

/// Scenario: Start a dispatcher, its dispatched unit, a hand-started pane and a hand-started orchestration, then give the ordinary pane a page. ListFleetViews still lists just the dispatcher and keeps the hand-started agents in unowned_agents, excluding the dispatcher's unit.
#[test]
#[spec("fleet-view/send/004")]
fn fleet_view_send_004_unowned_agents_exclude_dispatchers_and_units() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let unit = test.unit(&dispatcher);
    let plain = inbox::pane(&test.daemon, "hand-started");
    let (orch, worker) = route::team(&test.daemon, false);
    let sent = send(&test, &plain, &view());
    assert!(
        sent.status.success(),
        "ordinary agent publishes before older-client listing: {}",
        describe(&sent)
    );
    let listing = list(&test);
    let dispatchers = listing["dispatchers"].as_array().unwrap();
    assert_eq!(
        dispatchers.len(),
        1,
        "older client lists dispatchers only: {listing}"
    );
    assert_eq!(dispatchers[0]["agent_id"], dispatcher.agent);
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

/// Scenario: Open Brief for an ordinary agent with no page, then reopen while its request is outstanding. One short request naming brief catalog and brief send reaches that agent, no other ordinary agent or dispatcher, and the per-agent read exposes its empty page and outstanding request.
#[test]
#[spec("fleet-view/request/001")]
fn fleet_view_request_001_only_selected_agent_is_asked_and_requests_dedupe() {
    let test = FleetDeck::new(&[]);
    let agent = inbox::pane(&test.daemon, "brief-selected");
    let other = inbox::pane(&test.daemon, "brief-other");
    let dispatcher = test.dispatcher("brief-dispatcher");
    let before = ids(&test, &agent);
    let other_before = ids(&test, &other);
    let dispatcher_before = ids(&test, &dispatcher);
    let empty = brief(&test, &agent);
    assert!(
        empty["view"].is_null(),
        "a live agent with no page is a successful empty read: {empty}"
    );
    assert!(
        empty["asked_at"].is_null(),
        "read does not ask for a page: {empty}"
    );
    assert_eq!(ids(&test, &agent), before, "reading sends nothing");
    let first = request_brief(&test, &agent, false);
    assert_eq!(first["asked"], true);
    timestamp(&first["asked_at"]);
    let again = request_brief(&test, &agent, false);
    assert_eq!(again["asked"], false, "outstanding request dedupes");
    assert_eq!(again["asked_at"], first["asked_at"]);
    let row = brief(&test, &agent);
    assert_eq!(row["asked_at"], first["asked_at"]);
    assert_eq!(row["not_answering"], false);
    assert!(
        row["checked_refs"].is_object() && row["deliveries"].is_array(),
        "read includes the renderer's row fields: {row}"
    );
    let added: Vec<_> = messages(&test, &agent)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(added.len(), 1, "one compose request: {added:?}");
    assert_eq!(added[0]["bind_agent"], agent.agent);
    let text = message_body(&added[0]);
    assert!(
        text.contains("dot-agent-deck brief catalog") && text.contains("dot-agent-deck brief send"),
        "request points to composing instructions: {text}"
    );
    assert!(text.len() < 1024, "request stays short: {text}");
    assert_eq!(ids(&test, &other), other_before);
    assert_eq!(ids(&test, &dispatcher), dispatcher_before);
}

/// Scenario: Replace an ordinary agent in the same pane, then open or refresh Brief using the previous agent's identity and try reading that old page. The stale requests and read are refused in generic agent wording, the replacement receives no message, and opening Brief with its current identity succeeds.
#[test]
#[spec("fleet-view/request/001")]
fn fleet_view_request_001_stale_agent_identity_reaches_nobody() {
    let test = FleetDeck::new(&[]);
    let first = route::start(&test.daemon, "brief-reused", json!({}));
    let stop = inbox::attach(&test.daemon, json!({"op":"stop-agent", "id":first.agent}));
    assert_eq!(stop["ok"], true, "{stop}");
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            common::agent_records_on(test.daemon.attach_socket())
                .iter()
                .all(|r| r.id != first.agent)
        }),
        "previous fixture agent stopped"
    );
    let second = route::start(&test.daemon, "brief-reused", json!({}));
    assert_ne!(first.agent, second.agent);
    let before = ids(&test, &second);
    let other = inbox::pane(&test.daemon, "brief-bystander");
    let other_before = ids(&test, &other);
    for op in ["request-brief", "get-brief"] {
        for force in [false, true] {
            let mut payload = json!({"op":op, "pane_id":second.id,"agent_id":first.agent});
            if op == "request-brief" {
                payload["force"] = json!(force);
                payload["catalog_version"] = json!(3);
            }
            let refused = inbox::attach(&test.daemon, payload);
            assert_eq!(refused["ok"], false, "stale {op}: {refused}");
            assert!(
                refused["error"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty()),
                "stale identity gets a reason: {refused}"
            );
            assert!(
                !refused["error"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("dispatcher"),
                "the daemon's sentence reaches Brief without role-specific wording: {refused}"
            );
            assert_eq!(ids(&test, &second), before);
            assert_eq!(ids(&test, &other), other_before);
        }
    }
    assert_eq!(request_brief(&test, &second, false)["asked"], true);
    assert_eq!(ids(&test, &second).len(), before.len() + 1);
    assert!(brief(&test, &second)["view"].is_null());
}

/// Scenario: Open an ordinary agent's Brief, publish its page, reopen it while fresh, then press Refresh. Fresh opens send nothing, Refresh asks for a whole page, and the per-agent read returns its page, checked agent reference and exact-text press receipt without adding it to the older dispatcher list.
#[test]
#[spec("fleet-view/request/002")]
fn fleet_view_request_002_ordinary_agent_freshness_refresh_and_read() {
    let test = FleetDeck::new(&[]);
    let agent = inbox::pane(&test.daemon, "brief-fresh");
    let other = inbox::pane(&test.daemon, "brief-reference");
    assert_eq!(request_brief(&test, &agent, false)["asked"], true);
    let page = format!(
        "<section id=\"work\"><span data-fleet-ref=\"agent:{}\"></span><button data-fleet-prompt=\"Hold the release\">Hold</button></section>",
        other.agent
    );
    let composition = html_view(&page);
    let out = send(&test, &agent, &composition);
    assert!(out.status.success(), "ordinary page: {}", describe(&out));
    let before = ids(&test, &agent);
    assert_eq!(request_brief(&test, &agent, false)["asked"], false);
    assert_eq!(ids(&test, &agent), before);
    let row = brief(&test, &agent);
    assert_eq!(row["view"]["messages"], composition, "page round-trips");
    assert!(
        row["asked_at"].is_null(),
        "publication answered request: {row}"
    );
    assert!(
        common::wait_until(common::load_scaled(WAIT), || {
            brief(&test, &agent)["checked_refs"]
                .as_object()
                .is_some_and(|r| r.contains_key(&format!("agent:{}", other.agent)))
        }),
        "checked page reference reaches the reader: {}",
        brief(&test, &agent)
    );
    let pressed = inbox::attach(
        &test.daemon,
        json!({"op":"fleet-control", "dispatcher_pane_id":agent.id,
        "revision":row["view"]["revision"], "view_id":row["view"]["view_id"],
        "source_component_id":"page","text":"Hold the release","request_id":"brief-ordinary-press"}),
    );
    assert_eq!(pressed["ok"], true, "ordinary page press: {pressed}");
    let added = messages(&test, &agent)
        .into_iter()
        .find(|m| m["id"] == pressed["fleet_control"]["message_id"])
        .expect("ordinary agent receives page press");
    assert_eq!(message_body(&added), "Hold the release");
    assert!(
        brief(&test, &agent)["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["request_id"] == "brief-ordinary-press" && d["text"] == "Hold the release"),
        "reader receives the press ledger"
    );
    let before = ids(&test, &agent);
    assert_eq!(request_brief(&test, &agent, true)["asked"], true);
    let requests: Vec<_> = messages(&test, &agent)
        .into_iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(requests.len(), 1, "Refresh asks once: {requests:?}");
    let text = message_body(&requests[0]);
    assert!(
        text.contains("brief send --file") && !text.contains("--sections"),
        "Refresh asks for the whole page: {text}"
    );
    assert!(
        list(&test)["dispatchers"].as_array().unwrap().is_empty(),
        "old clients still list dispatchers only"
    );
    let hello = inbox::attach(
        &test.daemon,
        json!({"op":"hello", "client_version":dot_agent_deck::daemon_protocol::PROTOCOL_VERSION}),
    );
    assert!(
        hello["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("brief")),
        "new verbs advertise their capability: {hello}"
    );
}

/// Scenario: RequestFleetView names the viewer's catalog without embedding repository guidance, and a pending request takes the lower version without a duplicate. Item at one and ScriptPage at three are refused with both versions named; a static page still publishes when old and new apps meet in either order.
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
    for (first, second) in [(4, 3), (3, 4)] {
        let pane = test.dispatcher(&format!("mixed-{first}-{second}"));
        assert_eq!(
            request_version(&test, &pane, false, Some(first))["asked"],
            true
        );
        let before = ids(&test, &pane);
        assert_eq!(
            request_version(&test, &pane, false, Some(second))["asked"],
            false
        );
        assert_eq!(
            ids(&test, &pane),
            before,
            "mixed viewers share one pending request"
        );
        let refused = send(
            &test,
            &pane,
            &page_component_view("ScriptPage", "<script>/* a form */</script>"),
        );
        let reason = describe(&refused);
        assert!(
            !refused.status.success()
                && reason.contains("ScriptPage")
                && reason.contains("version 3")
                && reason.contains("version 4"),
            "both viewer orders negotiate three: {reason}"
        );
        accepted(&test, &pane, &page_component_view("HtmlPage", HTML_PAGE), 1);
        assert_eq!(entry(&test, &pane)["view"]["catalog_version"], 3);
    }
}

/// Scenario: Open Brief with a viewer that supports catalog three, then with one that supports four. Each agent receives one short compose request naming the viewer's catalog and making free HTML design the default, and reopening while that request is pending sends no duplicate.
#[test]
#[spec("fleet-view/request/005")]
fn fleet_view_request_005_v3_asks_for_free_design_by_default() {
    let test = FleetDeck::new(&[]);
    for version in [3, 4] {
        let dispatcher = test.dispatcher(&format!("fleet-free-design-{version}"));
        let before = ids(&test, &dispatcher);
        let requested = request_version(&test, &dispatcher, false, Some(version));
        assert_eq!(
            requested["asked"], true,
            "version {version} request: {requested}"
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "one compose request: {added:?}");
        let text = message_body(&added[0]);
        assert!(
            text.contains(&format!("fleet catalog --catalog-version {version}")),
            "request must offer catalog version {version}: {text}"
        );
        assert!(
            text.contains("Design the page freely in HTML by default"),
            "free design is the default: {text}"
        );
        assert!(text.len() < 1024, "request stays short: {text}");
        let after = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(version))["asked"],
            false
        );
        assert_eq!(
            ids(&test, &dispatcher),
            after,
            "pending request deduplicates"
        );
    }
}

/// Compare the entire sent instruction, normalizing the fixture binary's command word and its wall-clock age. Revision, acceptance minute, CLI spelling, arguments and all remaining prose are asserted exactly.
fn assert_exact_compose_request(text: &str, spelling: &str, seen: &Value, catch_up: bool) {
    let binary = common::contained_deck_binary().to_string_lossy();
    let quoted = format!("'{}'", binary.replace('\'', "'\\''"));
    let normalized_binary = text
        .replace(quoted.as_str(), "dot-agent-deck")
        .replace(binary.as_ref(), "dot-agent-deck");
    let text = normalized_binary.as_str();
    let opening = if catch_up {
        "The user opened your Brief again"
    } else {
        "The user opened your Brief"
    };
    let (normalized, clause) = if seen.is_null() {
        (text.to_owned(), String::new())
    } else {
        let prefix = format!(
            "{opening} and sees revision {}, sent {}, ",
            seen["revision"],
            timestamp(&seen["composed_at"]).format("%Y-%m-%dT%H:%MZ")
        );
        let remainder = text
            .strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("the sent instruction names the held view: {text}"));
        let (age, rest) = remainder
            .split_once(" before this request")
            .expect("the request names its age");
        let words: Vec<_> = age.split_whitespace().collect();
        assert_eq!(words.len(), 2, "only the volatile age is normalized: {age}");
        assert!(words[0].parse::<u64>().is_ok(), "a numeric age: {age}");
        assert!(
            [
                "second", "seconds", "minute", "minutes", "hour", "hours", "day", "days"
            ]
            .contains(&words[1]),
            "an age unit: {age}"
        );
        let clause = format!(
            " and sees revision {}, sent {}, <age> before this request",
            seen["revision"],
            timestamp(&seen["composed_at"]).format("%Y-%m-%dT%H:%MZ")
        );
        (format!("{opening}{clause}{rest}"), clause)
    };
    let conversation = "A question for the user, or anything that needs their approval, belongs in this conversation, because your terminal is where they answer it.";
    let expected = if catch_up {
        format!(
            "{opening}{clause}, and your page may be out of date. Catch it up: run \"dot-agent-deck {spelling} get\" to read the page the deck holds, then send only the sections that changed with \"dot-agent-deck {spelling} send --sections <path>\" (each element keeps its id). If nothing changed, send the element with id \"release-train\" as it is. {conversation} Act on nothing while catching up."
        )
    } else {
        format!(
            "{opening}{clause}. Your Brief is the page you compose for them about the work you are doing and what needs them: run \"dot-agent-deck {spelling} catalog --catalog-version 3\" for the components and how to use them if you do not have that version, then send it with \"dot-agent-deck {spelling} send --file <path>\". Design the page freely in HTML by default. The deck refuses a component that catalog version does not list. {conversation} Act on nothing while composing."
        )
    };
    assert_eq!(
        normalized, expected,
        "the exact {spelling} instruction sent to the agent"
    );
}

fn exercise_request_spelling(spelling: &str) {
    let test = FleetDeck::new(&[("DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS", "3")]);
    let dispatcher = test.dispatcher(&format!("request-spelling-{spelling}"));
    let request_now = |force: bool| {
        if spelling == "fleet" {
            request_version(&test, &dispatcher, force, Some(3))
        } else {
            request_brief(&test, &dispatcher, force)
        }
    };
    let asked = |force: bool, catch_up: bool| {
        let seen = entry(&test, &dispatcher)["view"].clone();
        let before = ids(&test, &dispatcher);
        assert_eq!(request_now(force)["asked"], true, "force={force} must ask");
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "one request: {added:?}");
        assert_eq!(added[0]["bind_agent"], dispatcher.agent);
        let text = message_body(&added[0]);
        assert_exact_compose_request(text, spelling, &seen, catch_up);
        assert!(text.len() < 1024, "the request stays short: {text}");
        text.to_owned()
    };
    let compose = asked(false, false);
    let page = html_view("<section id=\"release-train\"><p>Held release</p></section>");
    accepted(&test, &dispatcher, &page, 1);
    let rebuild = asked(true, false);
    accepted(&test, &dispatcher, &page, 2);
    let answered_at = Instant::now();
    assert!(
        common::wait_until(common::load_scaled(WAIT), || answered_at.elapsed()
            >= Duration::from_millis(3200)),
        "the held page reaches the configured maximum age"
    );
    let catch_up = asked(false, true);
    assert_ne!(catch_up, rebuild, "catch-up is not a rebuild");
    assert_ne!(catch_up, compose, "catch-up is not first compose");
    let before_retry = ids(&test, &dispatcher);
    assert_eq!(
        request_now(false)["asked"],
        false,
        "pending catch-up deduplicates"
    );
    assert_eq!(
        ids(&test, &dispatcher),
        before_retry,
        "a pending retry sends no second instruction"
    );
}

/// Scenario: an older desktop sends request-fleet-view for first open, forced Refresh and an aged-page catch-up. Each exact instruction teaches only fleet commands, including fleet get and fleet send --sections for catch-up, and pending requests still deduplicate.
#[test]
#[spec("fleet-view/request/006")]
fn fleet_view_request_006_an_aged_page_gets_a_catch_up_and_refresh_a_rebuild() {
    exercise_request_spelling("fleet");
}

/// Scenario: a current desktop sends request-brief for first open, forced Refresh and aged-page catch-up. The entire sent instruction uses brief commands on each path, with the held view's revision and acceptance minute and the correct whole-page or section guidance.
#[test]
#[spec("fleet-view/request/006")]
fn fleet_view_request_006_brief_commands_are_exact_on_every_path() {
    exercise_request_spelling("brief");
}

/// Scenario: An agent publishes a page that has no replaceable section, or an executable page the asking app's catalog cannot keep. Once the maximum age passes, opening Brief asks for a whole page; a page both versions can keep still gets a usable section update.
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
    for (name, component, held, asking, scripted, sections) in [
        ("older app with ScriptPage", "ScriptPage", 4, 3, true, false),
        ("new app with legacy scripts", "HtmlPage", 3, 4, true, false),
        (
            "new app with static legacy page",
            "HtmlPage",
            3,
            4,
            false,
            true,
        ),
        ("new app with ScriptPage", "ScriptPage", 4, 4, true, true),
    ] {
        let dispatcher = test.dispatcher(&name.replace(' ', "-"));
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(held))["asked"],
            true
        );
        let html = format!(
            "<section id=\"answer\">Before</section>{}",
            if scripted {
                "<script>/* a form */</script>"
            } else {
                ""
            }
        );
        accepted(
            &test,
            &dispatcher,
            &page_component_view(component, &html),
            1,
        );
        let saved = Instant::now();
        assert!(
            common::wait_until(common::load_scaled(WAIT), || saved.elapsed()
                >= Duration::from_millis(3200)),
            "page reaches maximum age"
        );
        let before = ids(&test, &dispatcher);
        assert_eq!(
            request_version(&test, &dispatcher, false, Some(asking))["asked"],
            true
        );
        let added: Vec<_> = messages(&test, &dispatcher)
            .into_iter()
            .filter(|message| !before.contains(&message["id"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(added.len(), 1, "{name}: one request");
        let text = message_body(&added[0]);
        if text.contains("--sections") != sections || (!sections && !text.contains("send --file")) {
            wrong.push(format!(
                "{name}: expected {}, got {text}",
                if sections {
                    "section catch-up"
                } else {
                    "whole-page request"
                }
            ));
        }
        if sections {
            let updated =
                send_sections(&test, &dispatcher, "<section id=\"answer\">After</section>");
            assert!(
                updated.status.success(),
                "{name}: compatible catch-up accepted: {}",
                describe(&updated)
            );
            assert!(
                fleet_get(&test, &dispatcher)
                    .stdout
                    .windows(5)
                    .any(|bytes| bytes == b"After"),
                "updated page can be read back"
            );
        }
    }
    assert!(
        wrong.is_empty(),
        "an aged page incompatible with the viewer needs a whole-page request:\n{}",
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

/// Scenario: A dispatcher publishes a page with sections, without sections, and with sections again. Each press and older-desktop message delivers its exact text without a suffix; page_sections still follows the saved page, and aged requests still ask for sections or the whole page as appropriate.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_page_replacement_keeps_exact_press_text_and_section_requests() {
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
        for (name, request, expected) in [
            (
                "a press",
                json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id,
                    "revision":revision, "view_id":view_id, "source_component_id":"page",
                    "text":"Hold the release", "request_id":format!("flip-press-{revision}")}),
                "Hold the release".to_owned(),
            ),
            (
                "a message",
                json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                    "expected_agent_id":dispatcher.agent,
                    "text":CONTROL_TEXT, "request_id":format!("flip-message-{revision}")}),
                format!("Message from the user in Fleet: {CONTROL_TEXT}"),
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
        "page replacement preserves exact press text and request mode:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: A dispatcher sends section updates that would destroy its last replaceable section and updates that preserve it. Invalid updates leave the page unchanged, valid ones advance its revision, and a page press delivers exactly its previewed prompt.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_a_section_update_never_leaves_a_page_without_a_section() {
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
    let expected = "Hold the release";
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

/// Scenario: Two apps on one deck confirm a form's answers on an agent's ScriptPage, one with typed-press and one with the inbox verb, each naming its decision. Every app's listing then names both decisions, the agent receives only the texts, a decision over the limit or an empty one is refused with nothing sent, and a repeated press under another decision is not taken for the first.
#[test]
#[spec("fleet-view/control/004")]
fn fleet_view_control_004_a_form_decision_is_listed_and_never_sent() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let html = "<section id=\"ask\"><form></form></section><script>/* a form */</script>";
    assert_eq!(
        request_version(&test, &dispatcher, false, Some(4))["asked"],
        true
    );
    accepted(
        &test,
        &dispatcher,
        &page_component_view("ScriptPage", html),
        1,
    );
    let view_id = view_id_of(&test, &dispatcher);
    let typed = |id: &str, text: &str, decision: &str| {
        json!({"op":"typed-press", "request_id":id, "decision":decision, "press":{
            "kind":"fleet_control", "dispatcher_pane_id":dispatcher.id, "revision":1,
            "view_id":view_id, "source_component_id":"page", "text":text}})
    };
    let inbox_verb = |id: &str, text: &str, decision: &str| {
        json!({"op":"fleet-control", "dispatcher_pane_id":dispatcher.id, "revision":1,
            "view_id":view_id, "source_component_id":"page", "text":text,
            "request_id":id, "decision":decision})
    };
    let before = ids(&test, &dispatcher);
    let most = "é".repeat(256);
    for refused in [String::new(), format!("{most}é")] {
        let reply = inbox::attach(&test.daemon, typed("bad-typed", "Keep 1 day", &refused));
        assert_eq!(reply["typed_press"]["outcome"], "refused", "{reply}");
        let reply = inbox::attach(
            &test.daemon,
            inbox_verb("bad-inbox", "Keep 1 day", &refused),
        );
        assert_eq!(reply["ok"], false, "{reply}");
    }
    assert_eq!(ids(&test, &dispatcher), before, "nothing was sent");
    assert_eq!(entry(&test, &dispatcher)["deliveries"], json!([]));

    let reply = inbox::attach(
        &test.daemon,
        typed("form-typed", "Keep 14 days", "retention"),
    );
    assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
    let reply = inbox::attach(&test.daemon, typed("form-typed", "Keep 14 days", "another"));
    assert_eq!(
        reply["typed_press"]["outcome"], "refused",
        "one id, two presses: {reply}"
    );
    let reply = inbox::attach(
        &test.daemon,
        inbox_verb("form-inbox", "Archive them", &most),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let listed: Vec<_> = entry(&test, &dispatcher)["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["text"].clone(), d["decision"].clone()))
        .collect();
    assert_eq!(
        listed,
        [
            (json!("Keep 14 days"), json!("retention")),
            (json!("Archive them"), json!(most)),
        ]
    );
    for message in messages(&test, &dispatcher)
        .iter()
        .filter(|m| !before.contains(&m["id"].as_str().unwrap().to_owned()))
    {
        let text = message_body(message);
        assert!(
            ["Keep 14 days", "Archive them"].contains(&text),
            "the agent reads the text alone: {text}"
        );
    }
}

/// Scenario: Use the legacy fleet-control verb to press a button containing punctuation, Unicode and a newline, then retry its request id. The inbox receives the exact previewed text once without appended instructions, while the listing tracks acknowledgement.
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
    assert_eq!(
        message_body(&added[0]),
        shown,
        "deliver exactly the shown text with nothing appended"
    );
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

/// Scenario: Send an older desktop Fleet message and retry its request id. Its marked text reaches only that dispatcher once with nothing appended, acknowledgement updates its ledger, blank messages are refused and catalog negotiation is preserved.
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
        format!("Message from the user in Fleet: {CONTROL_TEXT}")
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

/// Scenario: A dispatcher publishes a page with one button. A legacy page press and an older-desktop message each deliver the previewed text in the normal inbox envelope with no update instruction appended.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_page_inbox_bodies_preserve_exact_previewed_text() {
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
            "Hold the release".to_owned(),
        ),
        (
            "a message",
            json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                "expected_agent_id":dispatcher.agent,
                "text":CONTROL_TEXT, "request_id":"page-line-message"}),
            format!("Message from the user in Fleet: {CONTROL_TEXT}"),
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
        "page inbox bodies contain exactly the previewed text:\n{}",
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

/// Scenario: A dispatcher publishes pages without a replaceable section, then one with a section. The listing reports section availability correctly, and legacy presses and older-desktop messages deliver their text without appended instructions in either case.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_pages_without_sections_preserve_exact_previewed_text() {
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
                "Hold the release".to_owned(),
            ),
            (
                "a message",
                json!({"op":"send-fleet-view-message", "dispatcher_pane_id":dispatcher.id,
                    "expected_agent_id":dispatcher.agent,
                    "text":CONTROL_TEXT, "request_id":format!("no-section-message-{case}")}),
                format!("Message from the user in Fleet: {CONTROL_TEXT}"),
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
        "pages without sections preserve exact delivery and section availability:\n{}",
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
        format!("Message from the user in Fleet: {CONTROL_TEXT}")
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

/// Scenario: Replace an agent in the same pane with a new one publishing the same first revision. Old and unnamed view presses reach nobody, the old-page refusal uses generic agent wording, and a press in the replacement view delivers the exact prompt without a suffix.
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
    assert!(
        !stale["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("dispatcher"),
        "the page-press refusal uses generic agent wording: {stale}"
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
    assert_eq!(message_body(&added[0]), CONTROL_TEXT);
}

/// Scenario: Press buttons with an invalid picker option and an incomplete text substitution; both are refused and send nothing. A press with an offered option delivers exactly its filled prompt without appended instructions.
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
    assert_eq!(message_body(&added[0]), "Do merge now");
}
