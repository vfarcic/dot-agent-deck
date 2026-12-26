#![cfg(all(unix, feature = "e2e"))]

//! Offline daemon PR resolution and dashboard interaction, using strict PATH
//! stubs and genuine fixture git repositories. No GitHub or agent credentials.

dot_agent_deck_test_harness::link!();

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{DaemonProc, TuiDeck};
use dot_agent_deck::agent_pty::AgentRecord;
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, KIND_EVENT, KIND_REQ, KIND_RESP,
};
use dot_agent_deck::pull_request::{
    PullRequestChecks, PullRequestChecksState, PullRequestInfo, PullRequestReview, PullRequestState,
};
use serde_json::{Value, json};
use spec::spec;

const PR_URL: &str = "https://github.com/test-org/test-repo/pull/1234";
const WAIT: Duration = Duration::from_secs(10);

// Reject malformed queries instead of making an incorrect resolver look good.
// Every invocation stays offline, including the deliberate API-failure case.
const GH_STUB: &str = r#"#!/bin/sh
all_args="$*"
[ "$1" = pr ] && [ "$2" = list ] || exit 91
shift 2
head= state= repo= fields=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --head) shift; head="$1" ;;
        --state) shift; state="$1" ;;
        --repo) shift; repo="$1" ;;
        --json) shift; fields="$1" ;;
        *) printf 'unexpected gh flag: %s\n' "$1" >&2; exit 92 ;;
    esac
    shift
done
printf '%s\n' "$all_args" >> "$PR_STUB_DIR/calls"
[ "$repo" = test-org/test-repo ] && [ "$state" = all ] && [ -n "$head" ] || exit 93
for field in number state isDraft reviewDecision url headRefName headRefOid statusCheckRollup; do
    case ",$fields," in
        *",$field,"*) ;;
        *) printf 'missing JSON field: %s\n' "$field" >&2; exit 94 ;;
    esac
done
[ ! -f "$PR_STUB_DIR/fail" ] || exit 1
# Like gh, list each pull request's commits only when they are asked for.
case ",$fields," in
    *,commits,*) cat "$PR_STUB_DIR/reply-commits.json" ;;
    *) cat "$PR_STUB_DIR/reply.json" ;;
esac
"#;

struct Fixture {
    scratch: tempfile::TempDir,
    repo: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new(branch: &str) -> Self {
        let scratch = common::harness_tempdir().expect("PR fixture scratch");
        let repo = scratch.path().join("repo");
        let bin = scratch.path().join("bin");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let fixture = Self { scratch, repo, bin };
        fixture.git(&["init", "-b", "main"]);
        fixture.git(&["commit", "--allow-empty", "-m", "fixture"]);
        fixture.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/test-org/test-repo.git",
        ]);
        // Establish the remote default entirely locally; nothing fetches GitHub.
        fixture.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        fixture.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        if branch != "main" {
            fixture.git(&["checkout", "-b", branch]);
        }
        fixture.executable("gh", GH_STUB);
        fixture.executable(
            "browser",
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$PR_STUB_DIR/browser-urls\"\n",
        );
        fixture.set_reply(json!([pr_json(
            1234,
            branch,
            "OPEN",
            false,
            json!("REVIEW_REQUIRED")
        )]));
        fixture
    }

    fn git(&self, args: &[&str]) {
        let output = common::fixture_git(&self.repo, self.scratch.path())
            .args(args)
            .output()
            .expect("fixture git command");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The commit the checked-out branch points at.
    fn tip(&self) -> String {
        let output = common::fixture_git(&self.repo, self.scratch.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("fixture git rev-parse");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn executable(&self, name: &str, content: &str) {
        let path = self.bin.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Every entry of `reply` that names no `headRefOid` gets the branch's
    /// tip as its head, so a canned pull request reads as the branch's own
    /// unless a case says otherwise (issue #2510: a merged or closed pull
    /// request counts only when the branch's tip is one of its commits).
    fn set_reply(&self, mut reply: Value) {
        let tip = self.tip();
        for entry in reply.as_array_mut().into_iter().flatten() {
            if entry.get("headRefOid").is_none() {
                entry["headRefOid"] = json!(tip);
            }
        }
        // The reply with commits goes first, so a lookup that reads the
        // reply without them and then asks again finds both in place.
        let mut without = reply.clone();
        for entry in without.as_array_mut().into_iter().flatten() {
            entry.as_object_mut().map(|entry| entry.remove("commits"));
        }
        for (name, reply) in [("reply-commits.json", &reply), ("reply.json", &without)] {
            let pending = self.scratch.path().join("reply.pending");
            std::fs::write(&pending, serde_json::to_vec(reply).unwrap()).unwrap();
            std::fs::rename(pending, self.scratch.path().join(name)).unwrap();
        }
    }

    fn path_env(&self) -> String {
        format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    fn daemon(&self) -> DaemonProc {
        common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[
                ("PATH", &self.path_env()),
                ("PR_STUB_DIR", self.scratch.path().to_str().unwrap()),
                ("DOT_AGENT_DECK_PR_REFRESH_SECS", "1"),
                // The stand-in below emits synthetic hook telemetry from the
                // test process; explicitly opt into that existing test seam.
                ("DOT_AGENT_DECK_HOOK_PROVENANCE", "warn"),
            ],
        )
    }

    fn start(&self, daemon: &DaemonProc) -> AgentRecord {
        let response = daemon
            .send_attach_request(&AttachRequest::StartAgent {
                repository: None,
                size: None,
                command: Some("cat".into()),
                cwd: Some(self.repo.to_string_lossy().into_owned()),
                rows: 24,
                cols: 80,
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "pr-fixture-pane".into())],
                display_name: Some("pr-fixture-agent".into()),
                tab_membership: None,
                agent_type: None,
                seed: None,
                authoring_kind: None,
                client_seeded_kind: None,
                remember_command: false,
                from_snapshot: false,
            })
            .expect("StartAgent response");
        assert!(response.ok, "start fixture agent: {response:?}");
        let record = daemon
            .wait_for_agent_count(1, WAIT)
            .into_iter()
            .next()
            .expect("registered fixture agent");
        common::write_hook_line(
            &daemon.hook_socket,
            &json!({
                "session_id": "pr-fixture-session",
                "agent_type": "claude_code",
                "event_type": "session_start",
                "timestamp": chrono::Utc::now().to_rfc3339(),
                "agent_id": record.id,
                "pane_id": "pr-fixture-pane"
            })
            .to_string(),
        )
        .expect("seed stand-in live session through hook socket");
        daemon
            .wait_for_agent_where(|agent| agent.id == record.id && agent.live.is_some(), WAIT)
            .expect("fixture SessionStart must produce a live snapshot before PR assertions")
    }

    fn tui(&self, daemon: &DaemonProc) -> TuiDeck {
        TuiDeck::builder()
            .with_env(
                "DOT_AGENT_DECK_SOCKET",
                daemon.hook_socket.to_string_lossy().into_owned(),
            )
            .with_env(
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                daemon.attach_socket.to_string_lossy().into_owned(),
            )
            .with_env(
                "PR_STUB_DIR",
                self.scratch.path().to_string_lossy().into_owned(),
            )
            .with_env(
                "BROWSER",
                self.bin.join("browser").to_string_lossy().into_owned(),
            )
            .launch_with_fixture("minimal")
    }
}

fn pr_json(number: u64, branch: &str, state: &str, draft: bool, review: Value) -> Value {
    json!({"number": number, "headRefName": branch, "state": state,
        "isDraft": draft, "reviewDecision": review,
        "url": format!("https://github.com/test-org/test-repo/pull/{number}")})
}

/// `pr` with a CI rollup of `passing` successful check runs, `failing` failed
/// ones and one commit status in `status_state`, as `gh` reports them. Each run
/// has a name of its own, since repeated runs of one check count once.
fn with_checks(mut pr: Value, passing: usize, failing: usize, status_state: &str) -> Value {
    let conclusions =
        std::iter::repeat_n("SUCCESS", passing).chain(std::iter::repeat_n("FAILURE", failing));
    let mut rollup: Vec<Value> = conclusions
        .enumerate()
        .map(|(i, conclusion)| {
            json!({"__typename": "CheckRun", "name": format!("job-{i}"), "status": "COMPLETED",
                "conclusion": conclusion, "workflowName": "CI"})
        })
        .collect();
    rollup.push(
        json!({"__typename": "StatusContext", "context": "ci/legacy", "state": status_state}),
    );
    pr["statusCheckRollup"] = Value::Array(rollup);
    pr
}

fn select_dashboard_card(deck: &TuiDeck) {
    deck.wait_until_grid("TUI input mode chip", |grid| {
        grid.lines()
            .any(|line| line.starts_with(" TYPING ") || line.starts_with(" COMMAND "))
    });
    if deck
        .snapshot_grid()
        .lines()
        .any(|line| line.starts_with(" TYPING "))
    {
        deck.send_keys(b"\x04");
    }
    deck.wait_until_grid("dashboard command mode", |grid| {
        grid.lines().any(|line| line.starts_with(" COMMAND "))
    });
    deck.send_keys(b"j");
}

fn expect_pr(daemon: &DaemonProc, expected: &PullRequestInfo) {
    assert!(
        daemon
            .wait_for_agent_where(
                |record| {
                    record
                        .live
                        .as_ref()
                        .and_then(|live| live.pull_request.as_ref())
                        == Some(expected)
                },
                WAIT
            )
            .is_some(),
        "ListAgents must report the resolved pull_request {expected:?}; got {:?}",
        daemon.agent_records()
    );
}

/// Scenario: Start a synthetic agent on a GitHub PR branch and inspect its live
/// daemon listing. Exact branch matching, open-PR preference, lifecycle/review
/// mapping, and the highest-number fallback are reflected in the served PR; a
/// merged PR of an earlier branch with the same name is not served, and the
/// branch's own PR is once it exists.
#[spec("session/pr/001")]
#[test]
fn pr_001_daemon_resolves_branch_pull_request() {
    let fixture = Fixture::new("feat/x");
    // A fuzzy match and a newer merged PR must not mask the open exact match.
    fixture.set_reply(json!([
        pr_json(9000, "feat/x-other", "OPEN", false, json!("APPROVED")),
        pr_json(8000, "feat/x", "MERGED", false, json!("APPROVED")),
        with_checks(
            pr_json(1234, "feat/x", "OPEN", false, json!("REVIEW_REQUIRED")),
            23,
            1,
            "PENDING"
        ),
        pr_json(1000, "feat/x", "CLOSED", false, Value::Null)
    ]));
    let daemon = fixture.daemon();
    fixture.start(&daemon);
    expect_pr(
        &daemon,
        &PullRequestInfo {
            number: 1234,
            url: PR_URL.into(),
            state: PullRequestState::Open,
            review: Some(PullRequestReview::ReviewRequired),
            // Issue #1781: GitHub's rollup, failing first.
            checks: Some(PullRequestChecks {
                state: PullRequestChecksState::Failing,
                passing: 23,
                failing: 1,
                pending: 1,
                skipped: 0,
            }),
        },
    );

    // Fresh daemons exercise startup mapping without imposing polling of a
    // terminal PR, which the contract deliberately stops doing.
    for (state, draft, decision, expected_state, review) in [
        (
            "OPEN",
            true,
            json!("CHANGES_REQUESTED"),
            PullRequestState::Draft,
            Some(PullRequestReview::ChangesRequested),
        ),
        (
            "MERGED",
            false,
            json!("APPROVED"),
            PullRequestState::Merged,
            Some(PullRequestReview::Approved),
        ),
        ("CLOSED", false, Value::Null, PullRequestState::Closed, None),
        ("OPEN", false, json!(""), PullRequestState::Open, None),
    ] {
        let fixture = Fixture::new("feat/x");
        fixture.set_reply(json!([
            pr_json(1000, "feat/x", "CLOSED", false, Value::Null),
            pr_json(1234, "feat/x", state, draft, decision)
        ]));
        let daemon = fixture.daemon();
        fixture.start(&daemon);
        expect_pr(
            &daemon,
            &PullRequestInfo {
                number: 1234,
                url: PR_URL.into(),
                state: expected_state,
                review,
                checks: None,
            },
        );
    }

    // Issue #2510: the branch name was used before, by a branch whose pull
    // request merged and was deleted. `gh` lists that merged pull request for
    // the name, but its commits are not this branch's, so the card shows no
    // pull request — until the branch's own one opens.
    let fixture = Fixture::new("feat/x");
    let calls = |fields: &str| {
        std::fs::read_to_string(fixture.scratch.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(fields))
            .count()
    };
    let earlier = "1111111111111111111111111111111111111111";
    let mut earlier_pr = pr_json(1972, "feat/x", "MERGED", false, json!("APPROVED"));
    earlier_pr["headRefOid"] = json!(earlier);
    earlier_pr["commits"] = json!([{"oid": earlier}]);
    fixture.set_reply(json!([earlier_pr.clone()]));
    let daemon = fixture.daemon();
    fixture.start(&daemon);
    // The stub answers at once, so the two seconds below follow the
    // lookup's answer, not race it.
    assert!(
        common::wait_until(WAIT, || fixture.scratch.path().join("calls").exists()),
        "the branch's pull request must be looked up"
    );
    assert!(
        !common::wait_until(Duration::from_secs(2), || {
            daemon.agent_records().iter().any(|record| {
                record
                    .live
                    .as_ref()
                    .and_then(|live| live.pull_request.as_ref())
                    .is_some()
            })
        }),
        "an earlier branch's merged pull request must not be this branch's badge: {:?}",
        daemon.agent_records()
    );
    // Telling it apart took one lookup that asked for its commits; the
    // polls after it remember the answer and ask for them no more.
    assert!(
        common::wait_until(WAIT, || calls("--json") >= 4),
        "the branch with no pull request of its own is polled every interval"
    );
    assert_eq!(calls(",commits"), 1, "commits are asked for once at a tip");
    // Control: once the branch's own pull request has merged too, with its
    // tip as the head, it is the badge, although the earlier one has the
    // higher number that would otherwise win.
    fixture.set_reply(json!([
        earlier_pr,
        pr_json(1234, "feat/x", "MERGED", false, json!("APPROVED"))
    ]));
    let merged = PullRequestInfo {
        number: 1234,
        url: PR_URL.into(),
        state: PullRequestState::Merged,
        review: Some(PullRequestReview::Approved),
        checks: None,
    };
    expect_pr(&daemon, &merged);

    // A commit after the merge is in no pull request, so the badge goes, on
    // the same daemon: the commit is a new tip, and the lookup runs again.
    fixture.git(&["commit", "--allow-empty", "-m", "after the merge"]);
    assert!(
        daemon
            .wait_for_agent_where(
                |record| record
                    .live
                    .as_ref()
                    .is_some_and(|l| l.pull_request.is_none()),
                WAIT
            )
            .is_some(),
        "a commit after the merge must take the merged badge away: {:?}",
        daemon.agent_records()
    );
    drop(daemon);

    // A merged pull request whose head moved on GitHub after the branch's
    // last push (`gh pr update-branch`, for one) has the tip among its
    // commits, and only the second lookup, which asks for them, can see it.
    let fixture = Fixture::new("feat/x");
    let mut moved = pr_json(1234, "feat/x", "MERGED", false, json!("APPROVED"));
    moved["headRefOid"] = json!(earlier);
    moved["commits"] = json!([{"oid": fixture.tip()}, {"oid": earlier}]);
    fixture.set_reply(json!([moved]));
    let daemon = fixture.daemon();
    fixture.start(&daemon);
    expect_pr(&daemon, &merged);
}

/// Scenario: Start agents on the remote default branch and on branches with
/// unavailable PR data, then repeatedly list them after completed git probes.
/// Switching away from a PR branch clears its badge even if the new lookup
/// fails, while a same-branch transient failure preserves the known PR.
#[spec("session/pr/002")]
#[test]
fn pr_002_absent_pull_request_keeps_daemon_healthy() {
    for case in [
        "default",
        "gh-failure",
        "empty",
        "detached",
        "non-github",
        "non-git",
    ] {
        let fixture = Fixture::new(if case == "default" { "main" } else { "feat/x" });
        if case == "default" {
            // Record completion, not just launch. Seeing a second default-
            // branch probe proves the monitor got through its first pass.
            fixture.executable("git", "#!/bin/sh\n/usr/bin/git \"$@\"\nresult=$?\nprintf '%s\\n' \"$*\" >> \"$PR_STUB_DIR/git-probes\"\nexit \"$result\"\n");
        }
        match case {
            "gh-failure" => std::fs::write(fixture.scratch.path().join("fail"), "fail").unwrap(),
            "empty" => fixture.set_reply(json!([])),
            "detached" => fixture.git(&["checkout", "--detach"]),
            "non-github" => fixture.git(&[
                "remote",
                "set-url",
                "origin",
                "https://gitlab.com/test-org/test-repo.git",
            ]),
            "non-git" => std::fs::remove_dir_all(fixture.repo.join(".git")).unwrap(),
            _ => {}
        }
        let mut daemon = fixture.daemon();
        fixture.start(&daemon);
        assert!(
            !common::wait_until(Duration::from_secs(2), || {
                let records = daemon.agent_records();
                records.len() != 1
                    || records[0]
                        .live
                        .as_ref()
                        .and_then(|live| live.pull_request.as_ref())
                        .is_some()
            }),
            "agent must stay served without a PR for {case}: {:?}",
            daemon.agent_records()
        );
        assert!(
            daemon.is_alive_public(),
            "daemon remains healthy for {case}"
        );
        if case == "default" {
            assert!(
                common::wait_until(WAIT, || {
                    std::fs::read_to_string(fixture.scratch.path().join("git-probes"))
                        .unwrap_or_default()
                        .lines()
                        // The deck puts global `-c` options ahead of every
                        // subcommand (issue #1888), so match the subcommand.
                        .filter(|line| {
                            line.ends_with("symbolic-ref --quiet --short refs/remotes/origin/HEAD")
                        })
                        .count()
                        >= 2
                }),
                "two completed default-branch probes must precede the no-gh assertion"
            );
            assert!(
                !fixture.scratch.path().join("calls").exists(),
                "default branch must not query gh"
            );
        }
    }

    for case in [
        "same-key-failure",
        "default",
        "detached",
        "other-branch-failure",
    ] {
        let fixture = Fixture::new("feat/x");
        let daemon = fixture.daemon();
        fixture.start(&daemon);
        let open = PullRequestInfo {
            number: 1234,
            url: PR_URL.into(),
            state: PullRequestState::Open,
            review: Some(PullRequestReview::ReviewRequired),
            checks: None,
        };
        expect_pr(&daemon, &open);
        let calls_before = std::fs::read_to_string(fixture.scratch.path().join("calls"))
            .unwrap()
            .lines()
            .count();
        std::fs::write(fixture.scratch.path().join("fail"), "fail").unwrap();
        match case {
            "default" => fixture.git(&["checkout", "main"]),
            "detached" => fixture.git(&["checkout", "--detach"]),
            "other-branch-failure" => fixture.git(&["checkout", "-b", "feat/y"]),
            _ => {}
        }
        if matches!(case, "same-key-failure" | "other-branch-failure") {
            assert!(
                common::wait_until(WAIT, || {
                    let calls = std::fs::read_to_string(fixture.scratch.path().join("calls"))
                        .unwrap_or_default();
                    if case == "other-branch-failure" {
                        calls.lines().any(|line| line.contains("--head feat/y "))
                    } else {
                        calls.lines().count() > calls_before
                    }
                }),
                "resolver must attempt the failing lookup for {case}"
            );
        }
        if case == "same-key-failure" {
            assert!(
                !common::wait_until(Duration::from_secs(2), || {
                    let records = daemon.agent_records();
                    records.len() != 1
                        || records[0]
                            .live
                            .as_ref()
                            .and_then(|live| live.pull_request.as_ref())
                            != Some(&open)
                }),
                "same-key transient failure must preserve the known PR"
            );
        } else {
            assert!(
                daemon
                    .wait_for_agent_where(
                        |record| {
                            record
                                .live
                                .as_ref()
                                .is_some_and(|live| live.pull_request.is_none())
                        },
                        WAIT
                    )
                    .is_some(),
                "switching away from feat/x must clear its old PR for {case}; got {:?}",
                daemon.agent_records()
            );
        }
    }
}

// Join on unwinding too: a failing assertion must stop its synthetic producer.
struct ToolTraffic {
    stop: std::sync::mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ToolTraffic {
    fn start(daemon: &DaemonProc, agent: &AgentRecord) -> Self {
        let (stop, stopped) = std::sync::mpsc::channel();
        let socket = daemon.hook_socket.clone();
        let id = agent.id.clone();
        let thread = std::thread::spawn(move || {
            loop {
                common::write_hook_line(
                    &socket,
                    &json!({
                        "session_id": "pr-fixture-session",
                        "agent_type": "claude_code",
                        "event_type": "tool_start",
                        "tool_name": "Read",
                        "timestamp": chrono::Utc::now().to_rfc3339(),
                        "agent_id": id,
                        "pane_id": "pr-fixture-pane"
                    })
                    .to_string(),
                )
                .expect("synthetic non-trigger tool event");
                // This timeout generates arrivals at a deliberate cadence;
                // all assertions wait on observable state, not elapsed time.
                if !matches!(
                    stopped.recv_timeout(Duration::from_millis(20)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for ToolTraffic {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            thread.join().expect("tool traffic producer stopped");
        }
    }
}

// A protocol client holds ONE subscription throughout the transition. Read
// arbitrary broadcast JSON so this test does not dictate the event used by the
// implementation; nested metadata JSON strings are also valid payloads.
fn subscribe(socket: &Path) -> UnixStream {
    let mut stream = UnixStream::connect(socket).expect("connect event client");
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let request =
        serde_json::to_vec(&AttachRequest::SubscribeEvents { agent_cards: false }).unwrap();
    stream.write_all(&[KIND_REQ]).unwrap();
    stream
        .write_all(&(request.len() as u32).to_be_bytes())
        .unwrap();
    stream.write_all(&request).unwrap();
    let (kind, body) = read_frame(&mut stream).expect("subscription ack");
    assert_eq!(kind, KIND_RESP);
    assert!(serde_json::from_slice::<AttachResponse>(&body).unwrap().ok);
    stream
}

fn read_frame(stream: &mut UnixStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0; 5];
    stream.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    assert!(len <= 16 * 1024 * 1024, "bounded broadcast frame");
    let mut body = vec![0; len];
    stream.read_exact(&mut body)?;
    Ok((header[0], body))
}

fn contains_pr(value: &Value, expected: &PullRequestInfo) -> bool {
    if serde_json::from_value::<PullRequestInfo>(value.clone()).is_ok_and(|pr| &pr == expected) {
        return true;
    }
    match value {
        Value::Object(fields) => fields.values().any(|v| contains_pr(v, expected)),
        Value::Array(values) => values.iter().any(|v| contains_pr(v, expected)),
        Value::String(text) => {
            serde_json::from_str::<Value>(text).is_ok_and(|v| contains_pr(&v, expected))
        }
        _ => false,
    }
}

/// Scenario: Keep a headless client subscribed while an open PR becomes merged
/// and approved behind the gh stub, with continuous non-trigger tool events.
/// Both ListAgents and that same attached connection receive the new PR within
/// a bounded number of shortened poll intervals despite the broadcast traffic.
#[spec("session/pr/003")]
#[test]
fn pr_003_refresh_reaches_attached_client_without_reconnect() {
    let fixture = Fixture::new("feat/x");
    let daemon = fixture.daemon();
    let mut client = subscribe(&daemon.attach_socket);
    let agent = fixture.start(&daemon);
    expect_pr(
        &daemon,
        &PullRequestInfo {
            number: 1234,
            url: PR_URL.into(),
            state: PullRequestState::Open,
            review: Some(PullRequestReview::ReviewRequired),
            checks: None,
        },
    );
    let _traffic = ToolTraffic::start(&daemon, &agent);
    assert!(
        daemon
            .wait_for_agent_where(
                |record| record.live.as_ref().is_some_and(|live| {
                    live.active_tool
                        .as_ref()
                        .is_some_and(|tool| tool.name == "Read")
                }),
                WAIT,
            )
            .is_some(),
        "non-trigger tool traffic must reach the live session before changing the gh reply"
    );
    fixture.set_reply(json!([pr_json(
        1234,
        "feat/x",
        "MERGED",
        false,
        json!("APPROVED")
    )]));
    let expected = PullRequestInfo {
        number: 1234,
        url: PR_URL.into(),
        state: PullRequestState::Merged,
        review: Some(PullRequestReview::Approved),
        checks: None,
    };
    assert!(
        daemon
            .wait_for_agent_where(
                |record| record
                    .live
                    .as_ref()
                    .and_then(|live| live.pull_request.as_ref())
                    == Some(&expected),
                WAIT,
            )
            .is_some(),
        "continuous tool traffic must not starve periodic PR refresh; gh calls: {}; agents: {:?}",
        std::fs::read_to_string(fixture.scratch.path().join("calls")).unwrap_or_default(),
        daemon.agent_records()
    );
    let deadline = Instant::now() + WAIT;
    let mut observed = Vec::new();
    let mut received = false;
    while Instant::now() < deadline {
        client
            .set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .unwrap();
        let Ok((kind, body)) = read_frame(&mut client) else {
            break;
        };
        if kind == KIND_EVENT {
            let value: Value = serde_json::from_slice(&body).expect("broadcast JSON");
            received = contains_pr(&value, &expected);
            observed.push(value);
            if received {
                break;
            }
        }
    }
    assert!(
        received,
        "already-attached client must receive merged/approved PR without reconnecting; observed {observed:?}"
    );
}

/// Scenario: Attach the real TUI to a synthetic agent on a PR branch whose CI
/// passes. Its dashboard card shows #1234 with open, CI-passing and
/// review-required glyphs, the review as a filled cell and the CI mark bare,
/// and pressing o invokes the configured browser with the exact GitHub PR URL;
/// the same key on a default-branch card opens nothing and leaves the
/// dashboard usable.
#[spec("session/pr/004")]
#[test]
fn pr_004_dashboard_badge_and_browser_shortcut() {
    // Exercise the no-PR shortcut first so RED also validates input setup.
    {
        let fixture = Fixture::new("main");
        let daemon = fixture.daemon();
        fixture.start(&daemon);
        let deck = fixture.tui(&daemon);
        deck.wait_for_string("pr-fixture-agent");
        select_dashboard_card(&deck);
        deck.send_keys(b"o?");
        deck.wait_for_string("Global (chords work from any pane)");
        assert!(
            !fixture.scratch.path().join("browser-urls").exists(),
            "o on a card without a PR must not spawn an opener"
        );
        let records = daemon.agent_records();
        assert_eq!(records.len(), 1, "o must leave the no-PR agent served");
        assert!(
            records[0]
                .live
                .as_ref()
                .and_then(|live| live.pull_request.as_ref())
                .is_none()
        );
    }
    let fixture = Fixture::new("feat/x");
    fixture.set_reply(json!([with_checks(
        pr_json(1234, "feat/x", "OPEN", false, json!("REVIEW_REQUIRED")),
        24,
        0,
        "SUCCESS"
    )]));
    let daemon = fixture.daemon();
    fixture.start(&daemon);
    let deck = fixture.tui(&daemon);
    deck.wait_for_string("pr-fixture-agent");
    assert!(
        deck.wait_for_grid_string_within("#1234 ⊙ ✓ ◉", WAIT),
        "dashboard card must show #1234 with open, CI-passing and review-required glyphs:\n{}",
        deck.snapshot_grid()
    );
    // Issue #1781: the review is a filled cell and the CI mark is not, so the
    // two never read alike.
    let grid = deck.snapshot_grid();
    let (row, line) = grid
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("#1234 ⊙ ✓ ◉"))
        .expect("badge row");
    let col = line[..line.find("#1234").unwrap()].chars().count() as u16;
    let ci = deck.grid_cell_style(row as u16, col + 8).expect("CI cell");
    let review = deck
        .grid_cell_style(row as u16, col + 10)
        .expect("review cell");
    assert!(
        !ci.inverse && review.inverse,
        "the CI mark must be bare and the review filled: CI {ci:?}, review {review:?}"
    );
    select_dashboard_card(&deck);
    deck.send_keys(b"o");
    common::wait_for_file_trimmed_eq(&fixture.scratch.path().join("browser-urls"), PR_URL, WAIT)
        .expect("o must open the selected PR URL through BROWSER");
}

/// Scenario: Start a synthetic agent on a branch pushed to the contributor's
/// fork while `origin` is the upstream, with `gh` listing the pull request
/// from that fork and a stranger's higher-numbered one from a same-named
/// branch. The daemon serves the fork's own pull request as the agent's badge
/// (issue #1779).
#[spec("session/pr/006")]
#[test]
fn pr_006_a_pull_request_from_the_fork_the_branch_is_pushed_to_is_served() {
    let fixture = Fixture::new("feat/x");
    fixture.git(&[
        "remote",
        "add",
        "fork",
        "git@github.com:contributor/test-repo.git",
    ]);
    fixture.git(&["config", "branch.feat/x.pushRemote", "fork"]);
    let from_fork = |number, owner: &str| {
        let mut pr = pr_json(number, "feat/x", "OPEN", false, json!("REVIEW_REQUIRED"));
        pr["isCrossRepository"] = json!(true);
        pr["headRepository"] = json!({"id": "R_1", "name": "test-repo"});
        pr["headRepositoryOwner"] = json!({"id": "U_1", "login": owner});
        pr
    };
    fixture.set_reply(json!([
        from_fork(9000, "stranger"),
        from_fork(1234, "contributor")
    ]));
    let daemon = fixture.daemon();
    fixture.start(&daemon);
    expect_pr(
        &daemon,
        &PullRequestInfo {
            number: 1234,
            url: PR_URL.into(),
            state: PullRequestState::Open,
            review: Some(PullRequestReview::ReviewRequired),
            checks: None,
        },
    );
}
