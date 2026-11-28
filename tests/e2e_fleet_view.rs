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
    let reply = inbox::attach(
        &test.daemon,
        json!({"op":"request-fleet-view", "dispatcher_pane_id":dispatcher.id, "force":force}),
    );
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

/// Scenario: Run fleet catalog in an isolated home with neither socket present. It exits successfully and prints the input, reference and board components without starting a daemon.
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
        !hook.exists() && !attach.exists(),
        "catalog must not spawn a daemon"
    );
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

/// Scenario: Leave a dispatcher and its unit running without opening Fleet, polling only ListFleetViews for three seconds. Their inbox histories and captured input bytes stay unchanged and the daemon runs no additional gh lookups.
#[test]
#[spec("fleet-view/cost/001")]
fn fleet_view_cost_001_listing_without_opening_sends_nothing() {
    let mut test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let unit = test.unit(&dispatcher);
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

/// Scenario: Press a PromptButton containing punctuation, Unicode and a newline, then retry the same request id. The dispatcher's inbox receives the exact text once and the fleet listing tracks that delivery through acknowledgement.
#[test]
#[spec("fleet-view/control/001")]
fn fleet_view_control_001_exact_text_delivery_and_request_id_dedupe() {
    let test = FleetDeck::new(&[]);
    let dispatcher = test.dispatcher("fleet-dispatcher");
    let other = test.dispatcher("other-dispatcher");
    accepted(&test, &dispatcher, &view(), 1);
    let before = ids(&test, &dispatcher);
    let other_before = ids(&test, &other);
    // Since the 2026-11-28 review a control names the view it was pressed in.
    let view_id = view_id_of(&test, &dispatcher);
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
    assert_eq!(message_body(&added[0]), CONTROL_TEXT);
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

/// The `view_id` the listing gives `pane`'s stored view.
fn view_id_of(test: &FleetDeck, pane: &Pane) -> String {
    let row = entry(test, pane);
    row["view"]["view_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| panic!("a stored view has a view_id: {row}"))
        .to_owned()
}

/// Scenario: A dispatcher publishes a view; it is stopped and a new dispatcher starts in the same pane and publishes the same view, again as revision one. Pressing the old view's button, with the same revision, component id and text, is refused and sends nothing, as is a press naming no view; the new view's press is delivered.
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
    assert_eq!(message_body(&added[0]), CONTROL_TEXT);
}

/// Scenario: A dispatcher publishes a view with a hold-or-merge picker, a text field and buttons using them. A press whose picker value is not one of the offered options, and a press of twelve adjacent text placeholders whose final letter is missing, are both refused at once and send nothing; the picker's button with an offered option is delivered with exactly its filled text.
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
