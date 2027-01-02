//! `scripts/main-red-backstop.sh` decides whether the maintainer hears about a
//! red `main` (issue #2897): once per red stretch, after an hour, and only when
//! no agent owns the red. A wrong answer either pages for a red that cleared on
//! its own or someone is fixing, or stays quiet about one nobody is. These
//! tests run the script under `bash` against a fake `gh` that serves canned API
//! pages from a temporary directory and records what it is asked to write, and
//! a fake sender that records the message: no network, no token.
//!
//! The last test reads the workflow, the script and the `merge-pr` skill, and
//! fails when the pieces that must agree drift apart.
//!
//! Unix-only, like `ci_unacquired_runners`: the script is bash, and its caller
//! is an Ubuntu job.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn script() -> PathBuf {
    repo_root().join("scripts/main-red-backstop.sh")
}

/// A stand-in for `gh api`. Reads serve `runs.json`, `jobs-<id>.json` (for an
/// earlier attempt's jobs too) and
/// `status-<sha>.json` (a commit with no file has no statuses), applying
/// `--jq` with the real `jq`. A missing runs or jobs file, or a `fail-status`
/// file, is an API error. A `-X POST` to a statuses URL is recorded in
/// `posts` and fails when a `fail-post` or `fail-post-<sha>` file exists. Every URL is appended to
/// `calls`.
const FAKE_GH: &str = r#"#!/usr/bin/env bash
url=""; expr="."; method=GET; fields=""
while [ $# -gt 0 ]; do
  case "$1" in
    api|--paginate) ;;
    --jq) shift; expr="$1" ;;
    -X) shift; method="$1" ;;
    -f) shift; fields="$fields $1" ;;
    *) url="$1" ;;
  esac
  shift
done
echo "$method $url" >> "$FAKE_GH_DIR/calls"
if [ "$method" = POST ]; then
  [ -f "$FAKE_GH_DIR/fail-post" ] && { echo "fake gh: HTTP 403 for $url" >&2; exit 1; }
  [ -f "$FAKE_GH_DIR/fail-post-${url##*/}" ] && { echo "fake gh: HTTP 502 for $url" >&2; exit 1; }
  echo "${url##*/}$fields" >> "$FAKE_GH_DIR/posts"
  echo '{}'
  exit 0
fi
case "$url" in
  */actions/workflows/ci.yml/runs\?*) f="$FAKE_GH_DIR/runs.json" ;;
  */actions/runs/*/attempts/*/jobs\?per_page=100)
    id="${url#*/actions/runs/}"; f="$FAKE_GH_DIR/jobs-${id%%/*}.json" ;;
  */actions/runs/*/jobs\?per_page=100) id="${url%/jobs*}"; f="$FAKE_GH_DIR/jobs-${id##*/}.json" ;;
  */commits/*/status\?per_page=100)
    [ -f "$FAKE_GH_DIR/fail-status" ] && { echo "fake gh: HTTP 502 for $url" >&2; exit 1; }
    sha="${url%/status*}"; f="$FAKE_GH_DIR/status-${sha##*/}.json"
    [ -f "$f" ] || f="$FAKE_GH_DIR/no-statuses.json" ;;
  *) echo "fake gh: unexpected URL $url" >&2; exit 1 ;;
esac
[ -f "$f" ] || { echo "fake gh: HTTP 502 for $url" >&2; exit 1; }
jq -r "$expr" "$f"
"#;

/// Records the message instead of sending it, and writes the log line
/// `scripts/notify.sh` writes: a `message_id=` on delivery, or a
/// `send=failed:` when a `notify-fail` file exists (exiting 0 either way, as
/// the real one does).
const FAKE_NOTIFY: &str = r#"#!/usr/bin/env bash
if [ -f "$FAKE_GH_DIR/notify-fail" ]; then
  printf '| t | m | send=failed: Bad Request: chat not found |\n' >> "$NOTIFY_LOG"
  exit 0
fi
printf '%s\n' "$1" >> "$FAKE_GH_DIR/sent"
printf '| t | m | message_id=42 |\n' >> "$NOTIFY_LOG"
"#;

/// 2026-12-16T16:00:00Z, the moment every test judges at.
const NOW: i64 = 1_797_436_800;

fn at(minutes_before_now: i64) -> String {
    let t = NOW - minutes_before_now * 60;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        for (name, body) in [("bin/gh", FAKE_GH), ("notify", FAKE_NOTIFY)] {
            let path = dir.path().join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(dir.path().join("no-statuses.json"), r#"{"statuses":[]}"#).unwrap();
        Fake { dir }
    }

    fn runs(&self, runs: &[serde_json::Value]) -> &Self {
        let page = serde_json::json!({ "total_count": runs.len(), "workflow_runs": runs });
        fs::write(self.dir.path().join("runs.json"), page.to_string()).unwrap();
        self
    }

    fn jobs(&self, run: u64, jobs: &[(&str, &str)]) -> &Self {
        let list: Vec<_> = jobs
            .iter()
            .map(|(name, conclusion)| {
                serde_json::json!({ "name": name, "status": "completed", "conclusion": conclusion })
            })
            .collect();
        fs::write(
            self.dir.path().join(format!("jobs-{run}.json")),
            serde_json::json!({ "jobs": list }).to_string(),
        )
        .unwrap();
        self
    }

    /// The commit's latest status per context: (context, state, minutes ago, description).
    fn statuses(&self, sha: &str, statuses: &[(&str, &str, i64, &str)]) -> &Self {
        let list: Vec<_> = statuses
            .iter()
            .map(|(context, state, ago, description)| {
                serde_json::json!({
                    "context": context,
                    "state": state,
                    "updated_at": at(*ago),
                    "description": description,
                })
            })
            .collect();
        fs::write(
            self.dir.path().join(format!("status-{sha}.json")),
            serde_json::json!({ "statuses": list }).to_string(),
        )
        .unwrap();
        self
    }

    fn flag(&self, name: &str) -> &Self {
        fs::write(self.dir.path().join(name), "").unwrap();
        self
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(script())
            .args(args)
            .env("PATH", path)
            .env("FAKE_GH_DIR", self.dir.path())
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("NOW", NOW.to_string())
            .env("NOTIFY", self.dir.path().join("notify"))
            .env_remove("RED_FOR_SECS")
            .env_remove("OWNER_LEASE_SECS")
            .output()
            .expect("bash runs")
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }
}

/// A finished push run: pushed `pushed` minutes ago, finished `finished`
/// minutes ago.
fn run(id: u64, sha: &str, pushed: i64, finished: i64, conclusion: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "head_sha": sha,
        "status": "completed",
        "conclusion": conclusion,
        "created_at": at(pushed),
        "updated_at": at(finished),
        "run_attempt": 1,
        "display_title": format!("commit {sha}"),
        "html_url": format!("https://github.com/owner/repo/actions/runs/{id}"),
    })
}

fn running(id: u64, sha: &str, pushed: i64) -> serde_json::Value {
    let mut r = run(id, sha, pushed, 0, "");
    r["status"] = "in_progress".into();
    r["conclusion"] = serde_json::Value::Null;
    r
}

/// A run that is being rerun: attempt 2 is going, attempt 1 is over.
fn rerunning(id: u64, sha: &str, pushed: i64) -> serde_json::Value {
    let mut r = running(id, sha, pushed);
    r["run_attempt"] = 2.into();
    r
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn first_word(out: &Output) -> String {
    stdout(out)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `jq` is what the script parses with; without it the script cannot run at
/// all, on a runner or here, so its absence is a failure, not a skip.
fn tools_present() {
    for tool in ["bash", "jq"] {
        let ok = Command::new(tool)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "{tool} is needed to test scripts/main-red-backstop.sh");
    }
}

/// A red behind a green run is over: `main` is green, and nothing is read
/// about owners or sent.
#[test]
fn main_red_backstop_001_a_green_latest_run_ends_the_stretch() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(2, "bbb", 200, 150, "success"),
        run(1, "aaa", 300, 250, "failure"),
    ])
    .jobs(1, &[("test", "failure"), ("mobile", "skipped")]);
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(first_word(&out), "GREEN", "{}", stdout(&out));
    assert!(
        !fake.file("calls").contains("/status"),
        "{}",
        fake.file("calls")
    );
    assert_eq!(fake.file("sent"), "");

    fake.runs(&[]);
    assert_eq!(first_word(&fake.run(&[])), "NONE");
}

/// The latest finished run is the latest PUSH that finished, not the run that
/// finished last, and a run still going (or being rerun) is not finished.
#[test]
fn main_red_backstop_002_latest_is_by_push_order_among_finished_runs() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        running(3, "ccc", 30),
        run(2, "bbb", 200, 90, "failure"),
        run(1, "aaa", 300, 80, "success"),
    ])
    .jobs(2, &[("test", "failure")]);
    let out = fake.run(&[]);
    assert_eq!(first_word(&out), "ALERT", "{}", stdout(&out));
    assert!(stdout(&out).contains("/actions/runs/2"), "{}", stdout(&out));
}

/// The hour counts from the earliest moment a run of the stretch last
/// finished red, so a newer red does not restart it, and a green run before
/// the stretch bounds it.
#[test]
fn main_red_backstop_003_the_hour_runs_from_the_stretchs_first_red() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc", 40, 10, "failure"),
        run(2, "bbb", 100, 70, "failure"),
        run(1, "aaa", 300, 250, "success"),
    ])
    .jobs(3, &[("test", "failure")]);
    let out = fake.run(&[]);
    assert_eq!(first_word(&out), "ALERT", "{}", stdout(&out));
    assert!(stdout(&out).contains("red for 70 min"), "{}", stdout(&out));

    fake.runs(&[
        run(3, "ccc", 40, 10, "failure"),
        run(2, "bbb", 100, 59, "failure"),
        run(1, "aaa", 300, 250, "success"),
    ]);
    let out = fake.run(&["--send"]);
    assert_eq!(first_word(&out), "YOUNG", "{}", stdout(&out));
    assert_eq!(fake.file("sent"), "");
    assert_eq!(fake.file("posts"), "");
}

/// With `--send` the stretch is marked on every commit first, then one message
/// names the commit, the failed jobs and the run. Without it nothing is
/// written or sent.
#[test]
fn main_red_backstop_004_send_marks_every_commit_then_sends_once() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc0000011", 40, 20, "failure"),
        run(2, "bbb0000011", 100, 90, "cancelled"),
        run(1, "aaa0000011", 300, 250, "success"),
    ])
    .jobs(
        3,
        &[
            ("fmt", "success"),
            ("build-macos", "cancelled"),
            ("e2e (2)", "failure"),
            ("nix", "skipped"),
        ],
    );

    let out = fake.run(&[]);
    assert_eq!(first_word(&out), "ALERT", "{}", stdout(&out));
    assert_eq!(fake.file("posts"), "", "a dry run writes nothing");
    assert_eq!(fake.file("sent"), "", "a dry run sends nothing");

    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let posts = fake.file("posts");
    for sha in ["ccc0000011", "bbb0000011"] {
        assert!(
            posts.contains(&format!("{sha} state=success context=main-red/backstop")),
            "{sha} not marked: {posts}"
        );
    }
    assert!(!posts.contains("aaa0000011"), "{posts}");
    let sent = fake.file("sent");
    assert_eq!(sent.matches("dot-agent-deck CI").count(), 1, "{sent}");
    assert!(
        sent.contains("main red for 90 min, no agent owns it"),
        "{sent}"
    );
    assert!(
        sent.contains("commit: ccc00000 commit ccc0000011"),
        "{sent}"
    );
    assert!(sent.contains("failed: build-macos, e2e (2)"), "{sent}");
    assert!(
        sent.contains("https://github.com/owner/repo/actions/runs/3"),
        "{sent}"
    );
}

/// One message per stretch: a marker on any commit of the stretch, the
/// newest one included, means it went out.
#[test]
fn main_red_backstop_005_a_marked_stretch_sends_nothing_more() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc", 40, 20, "failure"),
        run(2, "bbb", 100, 90, "failure"),
    ])
    .statuses("bbb", &[("main-red/backstop", "success", 30, "sent")]);
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(first_word(&out), "SENT", "{}", stdout(&out));
    assert_eq!(fake.file("sent"), "");
    assert_eq!(fake.file("posts"), "");
}

/// An owner's pending mark counts for two hours after it was last set; a
/// failure mark means the owner gave up and sent the stretch's message; a
/// success mark is ignored.
#[test]
fn main_red_backstop_006_an_owner_mark_quiets_it_while_it_is_live() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[run(2, "bbb", 300, 240, "failure")])
        .jobs(2, &[("test", "failure")]);

    fake.statuses("bbb", &[("main-red/owner", "pending", 119, "fixing")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "OWNED");

    fake.statuses("bbb", &[("main-red/owner", "failure", 200, "Gave up: x")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "GAVE_UP");
    assert_eq!(fake.file("sent"), "");

    fake.statuses("bbb", &[("ci/other", "pending", 1, "unrelated")]);
    assert_eq!(first_word(&fake.run(&[])), "ALERT");

    fake.statuses("bbb", &[("main-red/owner", "success", 5, "Fixed by #1")]);
    assert_eq!(first_word(&fake.run(&[])), "ALERT");

    fake.statuses("bbb", &[("main-red/owner", "pending", 121, "fixing")]);
    let out = fake.run(&["--send"]);
    assert_eq!(first_word(&out), "ALERT", "a lapsed mark: {}", stdout(&out));
    assert_eq!(fake.file("sent").matches("dot-agent-deck CI").count(), 1);
}

/// The message goes out before the marker, so a marker that cannot be written
/// at all fails the job and lets the next tick repeat the message rather than
/// lose it.
#[test]
fn main_red_backstop_007_a_delivered_message_it_cannot_mark_fails_the_job() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[run(2, "bbb", 300, 240, "failure")])
        .flag("fail-post");
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).contains("UNMARKED"), "{}", stdout(&out));
    assert_eq!(fake.file("sent").matches("dot-agent-deck CI").count(), 1);
}

/// `scripts/notify.sh` exits 0 when Telegram rejects or skips the message, so
/// delivery is read from its log line. An undelivered message marks nothing
/// and fails the job, and the next tick tries again (Qodo on #2899).
#[test]
fn main_red_backstop_013_an_undelivered_message_is_not_marked_sent() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[run(2, "bbb", 300, 240, "failure")])
        .flag("notify-fail");
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("NOT_SENT send=failed: Bad Request: chat not found"),
        "{}",
        stdout(&out)
    );
    assert_eq!(fake.file("posts"), "", "nothing may read as SENT");
    assert_eq!(
        first_word(&fake.run(&[])),
        "ALERT",
        "the next tick tries again"
    );
}

/// A marker written on some commits but not all still sends: the commits it
/// marked answer SENT on the next tick, so holding back would lose the message
/// for good (Greptile on #2899). The job still fails, so the gap is visible.
#[test]
fn main_red_backstop_010_a_partly_written_marker_still_sends() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc", 100, 90, "failure"),
        run(2, "bbb", 200, 150, "failure"),
    ])
    .flag("fail-post-bbb");
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("PARTIAL could not mark bbb"),
        "{}",
        stdout(&out)
    );
    assert_eq!(fake.file("sent").matches("dot-agent-deck CI").count(), 1);
    assert!(
        fake.file("posts").contains("ccc state=success"),
        "{}",
        fake.file("posts")
    );
}

/// A run being rerun is not finished, but its commit's marks still count: a
/// sent marker or a live owner mark on it keeps the stretch quiet (Greptile on
/// #2899).
#[test]
fn main_red_backstop_011_marks_on_a_rerun_commit_still_count() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc", 100, 90, "failure"),
        running(2, "bbb", 200),
        run(1, "aaa", 400, 350, "success"),
    ])
    .statuses("bbb", &[("main-red/backstop", "success", 60, "sent")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "SENT");

    fake.statuses("bbb", &[("main-red/owner", "pending", 10, "fixing")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "OWNED");

    fake.statuses(
        "aaa",
        &[("main-red/backstop", "success", 300, "old stretch")],
    )
    .statuses("bbb", &[]);
    assert_eq!(
        first_word(&fake.run(&[])),
        "ALERT",
        "a marker from before the newest green run belongs to an older stretch"
    );
    assert_eq!(fake.file("sent"), "");
}

/// The owner's check before it gives up: marks are read before the age, so a
/// red younger than an hour still answers SENT or GAVE_UP when it has its
/// message.
#[test]
fn main_red_backstop_012_marks_are_read_before_the_age() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[run(2, "bbb", 30, 10, "failure")]);
    assert_eq!(first_word(&fake.run(&[])), "YOUNG");

    fake.statuses("bbb", &[("main-red/owner", "failure", 5, "Gave up: x")]);
    assert_eq!(first_word(&fake.run(&[])), "GAVE_UP");

    fake.statuses("bbb", &[("main-red/backstop", "success", 5, "sent")]);
    assert_eq!(first_word(&fake.run(&[])), "SENT");
}

/// What cannot be read is not an answer: nothing is sent, and the job fails.
#[test]
fn main_red_backstop_008_unreadable_runs_or_statuses_are_exit_2() {
    tools_present();
    let fake = Fake::new();
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(2), "no runs page: {}", stdout(&out));

    fake.runs(&[run(2, "bbb", 300, 240, "failure")])
        .flag("fail-status");
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(2), "no statuses: {}", stdout(&out));
    assert_eq!(fake.file("sent"), "");
    assert_eq!(fake.file("posts"), "");
}

const NO_MOBILE: &[(&str, &str)] = &[("test", "success"), ("mobile", "skipped")];
const MOBILE_RED: &[(&str, &str)] = &[
    ("test", "success"),
    ("mobile / mobile-web", "success"),
    ("mobile / mobile-ios", "failure"),
];
const MOBILE_GREEN: &[(&str, &str)] = &[
    ("mobile / mobile-web", "success"),
    ("mobile / mobile-ios", "success"),
];

/// A merge that does not change the mobile app starts none of its jobs, so its
/// green run says nothing about a mobile red before it (PRD #3113). The message
/// goes out once, and its mark does not quiet a later red of `main` itself.
#[test]
fn main_red_backstop_014_a_green_run_without_mobile_jobs_does_not_hide_a_mobile_red() {
    tools_present();
    let fake = Fake::new();
    let runs = [
        run(4, "ddd", 50, 40, "success"),
        run(3, "ccc", 150, 130, "failure"),
        run(2, "bbb", 250, 230, "success"),
        run(1, "aaa", 400, 350, "failure"),
    ];
    fake.runs(&runs)
        .jobs(4, NO_MOBILE)
        .jobs(3, MOBILE_RED)
        .jobs(2, NO_MOBILE)
        .jobs(1, MOBILE_RED);
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(first_word(&out), "ALERT", "{}", stdout(&out));
    let sent = fake.file("sent");
    assert!(
        sent.contains("the mobile app on main red for 350 min") && sent.contains("commit: ccc"),
        "{sent}"
    );
    assert!(sent.contains("failed: mobile / mobile-ios"), "{sent}");
    let posts = fake.file("posts");
    assert!(
        posts.contains("aaa state=success") && posts.contains("ccc state=success"),
        "{posts}"
    );
    assert!(
        !posts.contains("bbb") && !posts.contains("ddd"),
        "only the app's failed commits are marked: {posts}"
    );

    fake.statuses("aaa", &[("main-red/backstop", "success", 5, "sent")]);
    assert_eq!(first_word(&fake.run(&[])), "SENT");

    let mut later = vec![run(5, "eee", 90, 80, "failure")];
    later.extend(runs[1..].iter().cloned());
    fake.runs(&later);
    assert_eq!(first_word(&fake.run(&[])), "ALERT", "a red of its own");
}

/// A later push that passes the mobile jobs ends it, whatever else that push
/// broke, and a red before that push stays over.
#[test]
fn main_red_backstop_015_a_later_mobile_pass_ends_a_mobile_red() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(3, "ccc", 90, 80, "success"),
        run(2, "bbb", 250, 230, "success"),
        run(1, "aaa", 400, 350, "failure"),
    ])
    .jobs(3, NO_MOBILE)
    .jobs(2, MOBILE_GREEN)
    .jobs(1, MOBILE_RED);
    assert_eq!(first_word(&fake.run(&[])), "GREEN");

    fake.runs(&[
        run(4, "ddd", 50, 40, "success"),
        run(3, "ccc", 90, 80, "failure"),
        run(2, "bbb", 250, 230, "success"),
        run(1, "aaa", 400, 350, "failure"),
    ])
    .jobs(4, NO_MOBILE)
    .jobs(3, MOBILE_RED);
    let out = fake.run(&[]);
    assert!(
        stdout(&out).contains("ALERT red for 80 min"),
        "{}",
        stdout(&out)
    );

    fs::remove_file(fake.dir.path().join("jobs-4.json")).unwrap();
    let out = fake.run(&["--send"]);
    assert_eq!(out.status.code(), Some(2), "unreadable: {}", stdout(&out));
    assert_eq!(fake.file("sent"), "");
}

/// As 011, for a mobile red: a rerun takes the run out of the stretch, and its
/// commit's marks still count. A rerun of a run that passed the mobile jobs
/// does not bring back the red before it.
#[test]
fn main_red_backstop_016_marks_on_a_rerun_mobile_red_still_count() {
    tools_present();
    let fake = Fake::new();
    fake.runs(&[
        run(4, "ddd", 50, 40, "success"),
        run(3, "ccc", 200, 180, "failure"),
        rerunning(2, "bbb", 300),
        run(1, "aaa", 400, 350, "success"),
    ])
    .jobs(4, NO_MOBILE)
    .jobs(3, MOBILE_RED)
    .jobs(2, MOBILE_RED)
    .jobs(1, MOBILE_GREEN);
    assert_eq!(first_word(&fake.run(&[])), "ALERT", "no mark yet");

    fake.statuses("bbb", &[("main-red/backstop", "success", 60, "sent")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "SENT");

    fake.statuses("bbb", &[("main-red/owner", "pending", 10, "fixing")]);
    assert_eq!(first_word(&fake.run(&["--send"])), "OWNED");
    assert_eq!(fake.file("sent"), "");

    fake.statuses("bbb", &[]).jobs(2, NO_MOBILE).statuses(
        "bbb",
        &[("main-red/backstop", "success", 60, "about another red")],
    );
    assert_eq!(
        first_word(&fake.run(&[])),
        "ALERT",
        "the mark of a run without a mobile red is not the app's"
    );

    fake.runs(&[
        run(4, "ddd", 50, 40, "success"),
        rerunning(3, "ccc", 200),
        run(2, "bbb", 300, 280, "failure"),
    ])
    .jobs(3, MOBILE_GREEN)
    .jobs(2, MOBILE_RED);
    assert_eq!(first_word(&fake.run(&[])), "GREEN");
}

/// `GITHUB_TOKEN` has 1,000 API calls an hour for every workflow of the
/// repository, and this runs four times an hour. The worst case is a stretch
/// longer than the window; the usual ones are far cheaper.
#[test]
fn main_red_backstop_017_a_check_stays_within_its_api_budget() {
    tools_present();
    let fake = Fake::new();
    let calls = || {
        let calls = fake.file("calls");
        fs::remove_file(fake.dir.path().join("calls")).unwrap();
        let mut urls: Vec<_> = calls.lines().collect();
        let all = urls.len();
        urls.sort_unstable();
        urls.dedup();
        (all, urls.len())
    };
    let mut runs: Vec<_> = (1..100)
        .map(|i| {
            fake.jobs(i, MOBILE_RED);
            let ago = 2000 - i as i64 * 10;
            run(i, &format!("s{i}"), ago, ago - 5, "failure")
        })
        .collect();
    runs.push(run(100, "s100", 50, 40, "success"));
    fake.runs(&runs).jobs(100, NO_MOBILE);

    assert_eq!(first_word(&fake.run(&[])), "ALERT");
    // The runs, the jobs of 50 of them, the marks of 49, and the names of the
    // failed jobs, which reads the newest red a second time.
    assert_eq!(calls(), (101, 100), "unowned");

    // What the schedule runs: the same, and a mark on each of the 49 commits.
    assert_eq!(fake.run(&["--send"]).status.code(), Some(0));
    assert_eq!(fake.file("posts").lines().count(), 49);
    assert_eq!(calls(), (150, 149), "unowned, and the message is sent");

    fake.statuses("s99", &[("main-red/owner", "pending", 10, "fixing")]);
    assert_eq!(first_word(&fake.run(&[])), "OWNED");
    assert_eq!(calls(), (100, 100), "owned");

    fake.jobs(100, MOBILE_GREEN);
    assert_eq!(first_word(&fake.run(&[])), "GREEN");
    assert_eq!(calls().0, 1 + 8 + 1, "fixed: one batch, then the fix");

    fake.jobs(99, MOBILE_GREEN);
    assert_eq!(first_word(&fake.run(&[])), "GREEN");
    assert_eq!(calls().0, 1 + 8, "a pass in the newest red run settles it");
}

fn read(rel: &str) -> String {
    fs::read_to_string(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn assignment(sh: &str, var: &str) -> String {
    sh.lines()
        .find_map(|l| {
            l.strip_prefix(&format!("{var}='"))
                .and_then(|r| r.strip_suffix('\''))
        })
        .unwrap_or_else(|| panic!("the script defines {var}"))
        .to_string()
}

/// The workflow sends on its schedule with the permission the marker needs,
/// and the owner mark the `merge-pr` skill tells agents to set is the one the
/// script reads, with the lease the skill states.
#[test]
fn main_red_backstop_009_the_workflow_the_script_and_merge_pr_agree() {
    let wf = read(".github/workflows/main-red-backstop.yml");
    let sh = read("scripts/main-red-backstop.sh");
    let skill = read(".claude/skills/merge-pr/SKILL.md");

    assert!(
        wf.contains("  schedule:\n"),
        "the backstop lost its schedule"
    );
    assert!(
        wf.contains("SEND: ${{ github.event_name == 'schedule' || inputs.send }}")
            && wf.contains("args=(--send)")
            && wf.contains("scripts/main-red-backstop.sh \"${args[@]}\""),
        "the scheduled run no longer sends"
    );
    assert!(
        wf.contains("statuses: write"),
        "the backstop cannot mark a stretch"
    );
    assert!(
        wf.contains("group: main-red-backstop") && wf.contains("cancel-in-progress: false"),
        "two backstop runs at once could both send"
    );

    // GitHub names a called workflow's jobs "<caller> / <job>", and the caller
    // is its key as long as it has no `name:`.
    assert!(
        sh.contains(r#"startswith(\"mobile / \")"#)
            && read(".github/workflows/ci.yml").contains("\n  mobile:\n    needs: changes\n"),
        "the backstop no longer finds the mobile jobs by name"
    );

    let owner = assignment(&sh, "OWNER_CONTEXT");
    assert!(
        skill.contains(&format!("-f context={owner} -f state=pending")),
        "merge-pr does not tell the owner to set `{owner}`, the status the backstop reads"
    );
    assert!(
        sh.contains(r#"lease="${OWNER_LEASE_SECS:-7200}""#)
            && skill.contains("A mark counts for two hours after you last set it"),
        "the owner's lease in the script and in merge-pr disagree"
    );
    assert!(
        skill.contains("run `scripts/main-red-backstop.sh` (no `--send`; it only reads)")
            && skill.contains("`SENT`")
            && skill.contains("`GAVE_UP`"),
        "merge-pr no longer has the owner check the stretch's marks before it gives up"
    );
}
