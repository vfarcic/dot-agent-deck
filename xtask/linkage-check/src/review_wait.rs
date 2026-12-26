//! Issue #1256: knowing when the automated review apps have finished.
//!
//! The skills that drive a pull request (`pr-create`, `issue-queue`,
//! `prd-queue`, `land-prs`, `code-cleanup`) and the orchestrator in
//! `.dot-agent-deck.toml` used to describe the wait per app, and it had gone
//! wrong both ways: keyed on a check-run, which Qodo never creates, so the wait
//! ran out its whole budget; or vague, so an agent read the threads before Qodo
//! had finished. They now call `.claude/skills/pr-create/wait-reviews.sh`, which
//! reads the apps and their completion signals from `reviewers.json` beside it,
//! so replacing a reviewer is one entry rather than an edit to every skill.
//!
//! What the script decides is a runtime property — which comment counts, for
//! which commit, and when the bound runs out — so it is driven here against an
//! offline `gh` stand-in, the shape `prd_skills.rs` uses, and no test touches
//! the network. The real `reviewers.json` is used wherever the test is about
//! Qodo or Greptile, so an edit to it that breaks either signal goes red here.
//!
//! Unix-only: the script needs `bash` and `jq`; where either cannot be spawned
//! the tests print `SKIP:` and return.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const HEAD: &str = "1111111111111111111111111111111111111111";
const OLD: &str = "2222222222222222222222222222222222222222";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn script() -> PathBuf {
    repo_root().join(".claude/skills/pr-create/wait-reviews.sh")
}

fn tools_present() -> bool {
    let present = |tool: &str| {
        Command::new(tool)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    };
    if present("bash") && present("jq") {
        return true;
    }
    eprintln!("SKIP: bash or jq cannot be spawned; the wait-reviews.sh tests need both");
    false
}

/// An offline `gh`. Each surface the script reads fails on its `<call>`th read
/// when `$REVIEW_STUB/<surface>.<call>.fail` exists, and otherwise answers from
/// `<surface>.<call>.json` when that file exists, else from `<surface>.json`,
/// failing when neither does — so a test can change the answer between polls,
/// or make a read fail.
const GH_STUB: &str = r#"#!/usr/bin/env bash
answer() {
  local n
  n=$(( $(cat "$REVIEW_STUB/$1.count" 2>/dev/null || echo 0) + 1 ))
  echo "$n" >"$REVIEW_STUB/$1.count"
  if [ -f "$REVIEW_STUB/$1.$n.fail" ]; then echo "HTTP 502" >&2; exit 1
  elif [ -f "$REVIEW_STUB/$1.$n.json" ]; then cat "$REVIEW_STUB/$1.$n.json"
  elif [ -f "$REVIEW_STUB/$1.json" ]; then cat "$REVIEW_STUB/$1.json"
  else echo "HTTP 502" >&2; exit 1
  fi
}
echo "$*" >>"$REVIEW_STUB/calls.log"
case "$*" in
  "pr view "*) answer pr ;;
  "api repos/{owner}/{repo}/issues/"*"/comments --paginate") answer comments ;;
  "api repos/{owner}/{repo}/commits/"*"/check-runs?per_page=100 --paginate") answer checks ;;
  "api repos/{owner}/{repo}/pulls/"*"/reviews --paginate") answer reviews ;;
  "api repos/{owner}/{repo}/pulls/"*"/comments?per_page=100"*" --paginate") answer inline ;;
  "api repos/{owner}/{repo}/commits/"*" --jq .commit.committer.date") answer commit ;;
  "api repos/{owner}/{repo}/compare/main..."*" -H Accept: application/vnd.github.diff")
    sha=${2##*...}
    answer "compare_$sha" ;;
  *) echo "gh stand-in: unhandled invocation: $*" >&2; exit 1 ;;
esac
"#;

struct Sandbox {
    _dir: tempfile::TempDir,
    bin: PathBuf,
    stub: PathBuf,
    registry: Option<PathBuf>,
}

impl Sandbox {
    /// A pull request whose head is `HEAD`, opened `age_minutes` ago.
    fn new(age_minutes: i64) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("bin");
        let stub = dir.path().join("stub");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&stub).unwrap();
        let gh = bin.join("gh");
        fs::write(&gh, GH_STUB).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let at = iso_minutes_ago(age_minutes);
        let sb = Sandbox {
            _dir: dir,
            bin,
            stub,
            registry: None,
        };
        sb.answer(
            "pr",
            &json!({"headRefOid": HEAD, "createdAt": at, "baseRefName": "main"}),
        );
        sb
    }

    /// The PR as `gh pr view` answers on its `call`th read only, with `head`
    /// as its head commit.
    fn pr_on(&self, call: u32, head: &str) {
        let at = iso_minutes_ago(1);
        self.answer_on(
            "pr",
            call,
            &json!({"headRefOid": head, "createdAt": at, "baseRefName": "main"}),
        );
    }

    /// Make a surface's `call`th read fail.
    fn fail_on(&self, surface: &str, call: u32) {
        fs::write(self.stub.join(format!("{surface}.{call}.fail")), "").unwrap();
    }

    /// How many times the script read a surface.
    fn reads(&self, surface: &str) -> u32 {
        fs::read_to_string(self.stub.join(format!("{surface}.count")))
            .map(|s| s.trim().parse().unwrap_or(0))
            .unwrap_or(0)
    }

    /// What `gh` answers for a surface: `pr`, `comments`, `checks`, `reviews`,
    /// `inline` (the pull request's review comments) or `commit` (the head
    /// commit's committer date, which `--jq` prints as bare text).
    fn answer(&self, surface: &str, body: &Value) {
        fs::write(self.stub.join(format!("{surface}.json")), body.to_string()).unwrap();
    }

    /// What `gh` answers for a surface on its `call`th read only.
    fn answer_on(&self, surface: &str, call: u32, body: &Value) {
        fs::write(
            self.stub.join(format!("{surface}.{call}.json")),
            body.to_string(),
        )
        .unwrap();
    }

    /// Every `gh` invocation the script made, one per line.
    fn calls(&self) -> String {
        fs::read_to_string(self.stub.join("calls.log")).unwrap_or_default()
    }

    /// What `gh` prints, verbatim, for a surface.
    fn answer_text(&self, surface: &str, text: &str) {
        fs::write(self.stub.join(format!("{surface}.json")), text).unwrap();
    }

    fn with_registry(mut self, registry: &Value) -> Self {
        let p = self.stub.parent().unwrap().join("reviewers.json");
        fs::write(&p, registry.to_string()).unwrap();
        self.registry = Some(p);
        self
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new("bash");
        cmd.arg(script())
            .args(args)
            .env("PATH", path)
            .env("REVIEW_STUB", &self.stub)
            .env("REVIEW_WAIT_POLL_SECS", "0");
        match &self.registry {
            Some(p) => cmd.env("REVIEWERS_FILE", p),
            None => cmd.env_remove("REVIEWERS_FILE"),
        };
        cmd.output().expect("spawn bash")
    }
}

fn iso_minutes_ago(minutes: i64) -> String {
    iso_seconds_ago(minutes * 60)
}

fn iso_seconds_ago(seconds: i64) -> String {
    let out = Command::new("date")
        .args(["-u", "+%s"])
        .output()
        .expect("date");
    let now: i64 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    let t = now - seconds;
    let out = Command::new("jq")
        .args(["-nr", &format!("{t} | todate")])
        .output()
        .expect("jq");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Qodo's review comment naming `sha`, created five minutes ago and never
/// edited since: a PR's first review, which Qodo posts in one step.
fn qodo_comment(sha: &str) -> Value {
    let at = iso_minutes_ago(5);
    qodo_comment_at(sha, &at, &at)
}

/// Qodo's review comment naming `sha`, created at `created` and last edited at
/// `updated`.
fn qodo_comment_at(sha: &str, created: &str, updated: &str) -> Value {
    json!({
        "user": {"login": "qodo-code-review[bot]"},
        "html_url": "https://example.test/qodo",
        "created_at": created,
        "updated_at": updated,
        "body": format!("<h3>Code Review by Qodo</h3>\n...\n<!-- https://github.com/o/r/commit/{sha} -->"),
    })
}

/// The comment as Qodo leaves it moments after a push to `sha` (issue #2507):
/// created on an earlier review an hour ago, edited `edited_secs_ago` seconds
/// ago to name `sha`, while that head's review is still running.
fn qodo_comment_edited(sha: &str, edited_secs_ago: i64) -> Value {
    qodo_comment_at(sha, &iso_minutes_ago(60), &iso_seconds_ago(edited_secs_ago))
}

/// An inline review comment by `login` written on `sha`; `reply_to` makes it a
/// reply in an existing thread.
fn inline_comment(login: &str, sha: &str, reply_to: Option<u64>) -> Value {
    json!({
        "user": {"login": login},
        "original_commit_id": sha,
        "commit_id": HEAD,
        "in_reply_to_id": reply_to,
        "html_url": "https://example.test/finding",
    })
}

fn greptile_comment() -> Value {
    json!({
        "user": {"login": "greptile-apps[bot]"},
        "html_url": "https://example.test/greptile",
        "body": "<!-- greptile_summary -->\n<h2>Confidence Score: 5/5</h2>",
    })
}

/// The real `reviewers.json` with every bound cut to nothing, so a test about
/// what does NOT count decides at once instead of waiting out 20 minutes.
fn real_registry_without_bounds() -> Value {
    let mut registry = real_registry();
    for r in registry["reviewers"].as_array_mut().unwrap() {
        r["timeout_minutes"] = json!(0.001);
    }
    registry
}

fn real_registry() -> Value {
    let text = fs::read_to_string(repo_root().join(".claude/skills/pr-create/reviewers.json"))
        .expect("read reviewers.json");
    serde_json::from_str(&text).expect("reviewers.json is JSON")
}

#[test]
fn review_wait_001_both_reviewers_finished_on_the_head_is_complete() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(5);
    sb.answer("comments", &json!([qodo_comment(HEAD), greptile_comment()]));
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "exit {:?}:\n{text}", out.status);
    assert!(text.contains(&format!("HEAD={HEAD}")), "{text}");
    assert!(
        text.contains("DONE=Qodo https://example.test/qodo"),
        "{text}"
    );
    assert!(
        text.contains("DONE=Greptile https://example.test/greptile"),
        "{text}"
    );
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
}

#[test]
fn review_wait_002_a_qodo_review_of_an_older_commit_does_not_count() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(5).with_registry(&real_registry_without_bounds());
    sb.answer("comments", &json!([qodo_comment(OLD), greptile_comment()]));
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(
        out.status.success(),
        "a timeout is a result, not a failure:\n{text}"
    );
    assert!(text.contains("TIMED_OUT=Qodo"), "{text}");
    assert!(text.contains("DONE=Greptile"), "{text}");
    assert!(text.ends_with("REVIEWS=incomplete\n"), "{text}");
}

#[test]
fn review_wait_003_another_account_cannot_stand_in_for_a_reviewer() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(5).with_registry(&real_registry_without_bounds());
    let mut forged = qodo_comment(HEAD);
    forged["user"]["login"] = json!("someone-else");
    sb.answer("comments", &json!([forged]));
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("TIMED_OUT=Qodo"), "{text}");
    assert!(text.contains("TIMED_OUT=Greptile"), "{text}");
    assert!(!text.contains("DONE="), "{text}");
}

/// Greptile's finding on PR #1882: a bound counted from the head commit's date
/// ran out at once for an old commit pushed late. And Qodo's: a bound counted
/// from the head gave a once-at-open reviewer a fresh wait on every push.
#[test]
fn review_wait_004_each_bound_counts_from_what_that_reviewer_reviews() {
    if !tools_present() {
        return;
    }
    // Opened an hour ago, no review from either app yet.
    let sb = Sandbox::new(60);
    sb.answer("comments", &json!([]));
    let out = sb.run(&["--no-wait", "42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PENDING=Qodo"),
        "Qodo reviews every push, so its bound starts with the wait, however old the PR is:\n{text}"
    );
    assert!(
        text.contains("TIMED_OUT=Greptile 15m"),
        "Greptile reviews once, so its bound counts from the PR opening an hour ago:\n{text}"
    );
    assert!(text.ends_with("REVIEWS=incomplete\n"), "{text}");
}

#[test]
fn review_wait_005_it_waits_until_the_review_lands_and_survives_a_failed_read() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(1);
    // First read fails outright, second has only Greptile, third has Qodo on
    // the head as well.
    sb.answer_on("comments", 2, &json!([greptile_comment()]));
    sb.answer_on(
        "comments",
        3,
        &json!([greptile_comment(), qodo_comment(HEAD)]),
    );
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("DONE=Qodo"), "{text}");
    assert!(text.contains("DONE=Greptile"), "{text}");
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
}

/// Qodo's finding on PR #1882: a push during the wait used to leave the verdict
/// about the head the wait started on.
#[test]
fn review_wait_006_a_push_during_the_wait_moves_the_verdict_to_the_new_head() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(1);
    // The wait starts on OLD, which Qodo has already reviewed; by the time it
    // checks before deciding, HEAD has been pushed. Qodo reviews HEAD on the
    // third read of the comments.
    sb.pr_on(1, OLD);
    sb.answer_on(
        "comments",
        1,
        &json!([qodo_comment(OLD), greptile_comment()]),
    );
    sb.answer_on(
        "comments",
        2,
        &json!([qodo_comment(OLD), greptile_comment()]),
    );
    sb.answer("comments", &json!([qodo_comment(HEAD), greptile_comment()]));
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains(&format!("HEAD={HEAD}")), "{text}");
    assert!(
        !text.contains(OLD),
        "the verdict is about the new head:\n{text}"
    );
    assert!(text.contains("DONE=Qodo"), "{text}");
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
    assert_eq!(
        sb.reads("comments"),
        3,
        "Qodo's review of the old head must not end the wait for the new one"
    );
}

/// Qodo's finding on PR #1882's fix: a failed read just before the verdict was
/// taken as "the head has not moved".
#[test]
fn review_wait_010_a_failed_read_before_the_verdict_is_retried_not_trusted() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(1);
    // The wait starts on OLD, already reviewed. The read before the verdict
    // fails, the retry finds HEAD, and Qodo reviews HEAD on the third read.
    sb.pr_on(1, OLD);
    sb.fail_on("pr", 2);
    sb.answer_on(
        "comments",
        1,
        &json!([qodo_comment(OLD), greptile_comment()]),
    );
    sb.answer_on(
        "comments",
        2,
        &json!([qodo_comment(OLD), greptile_comment()]),
    );
    sb.answer("comments", &json!([qodo_comment(HEAD), greptile_comment()]));
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains(&format!("HEAD={HEAD}")), "{text}");
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
    assert_eq!(sb.reads("comments"), 3, "{text}");
}

#[test]
fn review_wait_011_a_head_that_cannot_be_confirmed_gets_no_verdict() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(1);
    sb.answer("comments", &json!([qodo_comment(HEAD), greptile_comment()]));
    for call in 2..=4 {
        sb.fail_on("pr", call);
    }
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(
        text.contains("ERROR=cannot read pull request #42"),
        "{text}"
    );
    assert!(!text.contains("REVIEWS="), "{text}");
}

/// Greptile's finding on PR #1882: a check-run was matched by name alone.
#[test]
fn review_wait_007_check_run_and_review_signals_key_on_the_head_and_the_app() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(5).with_registry(&json!({"reviewers": [
        {"name": "Checker", "login": "checker[bot]", "timeout_minutes": 0.001,
         "signal": {"kind": "check_run", "name": "Checker Review", "app": "checker"}},
        {"name": "Copycat", "login": "copycat[bot]", "timeout_minutes": 0.001,
         "signal": {"kind": "check_run", "name": "Copycat Review", "app": "copycat"}},
        {"name": "Reviewer", "login": "reviewer[bot]", "timeout_minutes": 0.001,
         "signal": {"kind": "review"}},
        {"name": "Stale", "login": "stale[bot]", "timeout_minutes": 0.001,
         "signal": {"kind": "review"}},
    ]}));
    sb.answer(
        "checks",
        &json!({"check_runs": [
            {"name": "Checker Review", "status": "completed", "app": {"slug": "checker"},
             "html_url": "https://example.test/check"},
            {"name": "Copycat Review", "status": "completed", "app": {"slug": "someone-else"}}
        ]}),
    );
    sb.answer(
        "reviews",
        &json!([
            {"user": {"login": "reviewer[bot]"}, "state": "COMMENTED", "commit_id": HEAD,
             "html_url": "https://example.test/review"},
            {"user": {"login": "stale[bot]"}, "state": "COMMENTED", "commit_id": OLD},
            {"user": {"login": "stale[bot]"}, "state": "PENDING", "commit_id": HEAD},
        ]),
    );
    let text = stdout(&sb.run(&["42"]));
    assert!(
        text.contains("DONE=Checker https://example.test/check"),
        "{text}"
    );
    assert!(
        text.contains("TIMED_OUT=Copycat"),
        "a same-named check from another app is not that app's review:\n{text}"
    );
    assert!(
        text.contains("DONE=Reviewer https://example.test/review"),
        "{text}"
    );
    assert!(
        text.contains("TIMED_OUT=Stale"),
        "an older commit's review and an unsubmitted one are not a review of the head:\n{text}"
    );
}

#[test]
fn review_wait_008_a_malformed_registry_is_an_error_not_a_verdict() {
    if !tools_present() {
        return;
    }
    for (what, entry) in [
        (
            "an unknown signal",
            json!({"name": "Typo", "login": "typo[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "coment", "contains": "x"}}),
        ),
        (
            "a check-run with no app",
            json!({"name": "Anyone", "login": "anyone[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "check_run", "name": "Review"}}),
        ),
        (
            "a settle period on a comment that does not name the head",
            json!({"name": "Once", "login": "once[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "comment", "contains": "x", "settle_minutes": 5,
                              "first_review_settle_minutes": 1}}),
        ),
        (
            "a settle period with no first-review grace",
            json!({"name": "Half", "login": "half[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "comment", "contains": "x", "names_head": true,
                              "settle_minutes": 5}}),
        ),
        (
            "a summary comment with no settle period",
            json!({"name": "Summary", "login": "summary[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "comment", "contains": "x", "names_head": true,
                              "summary_contains": "y"}}),
        ),
        (
            "a first-review grace with no settle period",
            json!({"name": "Grace", "login": "grace[bot]", "timeout_minutes": 5,
                   "signal": {"kind": "comment", "contains": "x", "names_head": true,
                              "first_review_settle_minutes": 1}}),
        ),
    ] {
        let sb = Sandbox::new(1).with_registry(&json!({ "reviewers": [entry] }));
        let out = sb.run(&["42"]);
        let text = stdout(&out);
        assert_eq!(out.status.code(), Some(2), "{what}:\n{text}");
        assert!(text.contains("ERROR=malformed reviewer"), "{what}:\n{text}");
        assert!(!text.contains("REVIEWS="), "{what}:\n{text}");
    }
}

#[test]
fn review_wait_009_the_real_registry_names_qodo_and_greptile_with_their_signals() {
    let registry = real_registry();
    let entries = registry["reviewers"].as_array().expect("a reviewers list");
    let find = |login: &str| {
        entries
            .iter()
            .find(|r| r["login"] == login)
            .unwrap_or_else(|| panic!("no entry for {login}"))
    };
    let qodo = find("qodo-code-review[bot]");
    assert_eq!(qodo["signal"]["kind"], "comment");
    assert_eq!(
        qodo["signal"]["names_head"], true,
        "Qodo reviews every push, so only a comment naming the head counts"
    );
    // Issue #2507's measurements, in reviewers.json's note: the longest quiet
    // gap between the comment's edits before a head's findings was 664 s, a
    // first review's findings came up to 4 s after the comment, and the
    // findings of a later push up to 714 s after the comment named its head.
    let settle = qodo["signal"]["settle_minutes"]
        .as_f64()
        .expect("Qodo names the head before it has finished, so it needs settle_minutes");
    assert!(
        settle * 60.0 > 664.0,
        "settle_minutes must outlast the longest quiet gap measured before Qodo's findings"
    );
    let grace = qodo["signal"]["first_review_settle_minutes"]
        .as_f64()
        .expect("Qodo needs first_review_settle_minutes");
    assert!(
        grace * 60.0 > 4.0,
        "the first-review grace must outlast the gap between the comment and its findings"
    );
    let bound = qodo["timeout_minutes"].as_f64().expect("a bound");
    assert!(
        bound * 60.0 > settle * 60.0 + 714.0,
        "a bound shorter than the settle period after Qodo's slowest review times out a finished review"
    );
    let greptile = find("greptile-apps[bot]");
    assert_eq!(greptile["signal"]["kind"], "comment");
    assert_ne!(
        greptile["signal"]["names_head"], true,
        "Greptile reviews once, when the PR opens, so its one comment covers the PR"
    );
    for r in entries {
        assert!(
            r["note"].as_str().is_some_and(|n| !n.is_empty()),
            "{} needs a note saying where its signal and bound come from",
            r["name"]
        );
    }
}

/// Issue #2507: a push moves the head named in Qodo's comment within a minute,
/// minutes before that head's review has finished. That comment alone is not a
/// finished review.
#[test]
fn review_wait_012_a_comment_just_edited_to_name_the_head_is_not_a_finished_review() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer("inline", &json!([]));
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "{text}");
    assert!(!text.contains("DONE=Qodo"), "{text}");
    assert!(text.ends_with("REVIEWS=incomplete\n"), "{text}");

    let sb = Sandbox::new(60).with_registry(&real_registry_without_bounds());
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer("inline", &json!([]));
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("TIMED_OUT=Qodo"), "{text}");
}

/// Qodo posts a head's inline findings in one batch, seconds after the edit
/// that finishes its review, so one of them on the head ends the wait.
#[test]
fn review_wait_013_a_qodo_finding_written_on_the_head_finishes_the_review() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer(
        "inline",
        &json!([inline_comment("qodo-code-review[bot]", HEAD, None)]),
    );
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(
        text.contains("DONE=Qodo https://example.test/qodo"),
        "{text}"
    );
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
}

#[test]
fn review_wait_014_replies_older_findings_and_other_accounts_do_not_finish_it() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(60).with_registry(&real_registry_without_bounds());
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer(
        "inline",
        &json!([
            // Qodo answering a thread ("Dismissed — deferred") is not a review.
            inline_comment("qodo-code-review[bot]", HEAD, Some(7)),
            // A finding written on an earlier push, re-anchored to the head.
            inline_comment("qodo-code-review[bot]", OLD, None),
            inline_comment("greptile-apps[bot]", HEAD, None),
        ]),
    );
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("TIMED_OUT=Qodo"), "{text}");
    assert!(text.contains("DONE=Greptile"), "{text}");
}

/// A push that brings no finding gets no inline comment at all, so the
/// comment counts once it has sat unedited for the settle period.
#[test]
fn review_wait_015_a_comment_unedited_for_the_settle_period_is_finished() {
    if !tools_present() {
        return;
    }
    let settle = real_registry()["reviewers"][0]["signal"]["settle_minutes"]
        .as_i64()
        .expect("Qodo's settle_minutes is whole minutes");
    for (edited_secs_ago, finished) in [((settle + 1) * 60, true), ((settle - 1) * 60, false)] {
        let sb = Sandbox::new(120);
        sb.answer(
            "comments",
            &json!([
                qodo_comment_edited(HEAD, edited_secs_ago),
                greptile_comment()
            ]),
        );
        sb.answer("inline", &json!([]));
        let text = stdout(&sb.run(&["--no-wait", "42"]));
        assert_eq!(
            text.contains("DONE=Qodo"),
            finished,
            "last edited {edited_secs_ago} s ago, settle {settle} min:\n{text}"
        );
    }
}

/// A PR's first review creates the comment and its findings follow within
/// seconds, so a comment never edited still waits out a short grace.
#[test]
fn review_wait_016_a_first_review_counts_once_its_grace_has_passed() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(1);
    let just_now = iso_seconds_ago(5);
    sb.answer(
        "comments",
        &json!([
            qodo_comment_at(HEAD, &just_now, &just_now),
            greptile_comment()
        ]),
    );
    sb.answer("inline", &json!([]));
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "{text}");

    let sb = Sandbox::new(10);
    sb.answer("comments", &json!([qodo_comment(HEAD), greptile_comment()]));
    sb.answer("inline", &json!([]));
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("DONE=Qodo"), "{text}");
}

/// The wait keeps polling past the edit that names the head, and ends when the
/// findings land.
#[test]
fn review_wait_017_it_waits_past_the_early_edit_for_the_findings() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer_on("inline", 1, &json!([]));
    sb.answer_on("inline", 2, &json!([]));
    sb.answer(
        "inline",
        &json!([inline_comment("qodo-code-review[bot]", HEAD, None)]),
    );
    let out = sb.run(&["42"]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("DONE=Qodo"), "{text}");
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
    assert_eq!(
        sb.reads("inline"),
        3,
        "the comment naming the head must not end the wait before the findings land"
    );
}

/// Qodo's finding on PR #2544: reading every page of a busy PR's review
/// comments on each poll can spend the API quota. Only comments updated since
/// the head commit's date can be a finding on it.
#[test]
fn review_wait_018_inline_comments_are_read_from_the_head_commits_date_on() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer_text("commit", "2026-11-26T11:32:26Z\n");
    sb.answer(
        "inline",
        &json!([inline_comment("qodo-code-review[bot]", HEAD, None)]),
    );
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("DONE=Qodo"), "{text}");
    let calls = sb.calls();
    assert!(
        calls.contains("pulls/42/comments?per_page=100&since=2026-11-26T11:32:26Z --paginate"),
        "{calls}"
    );

    // The date is read once per head, not on every poll.
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer_text("commit", "2026-11-26T11:32:26Z\n");
    sb.answer_on("inline", 1, &json!([]));
    sb.answer_on("inline", 2, &json!([]));
    sb.answer(
        "inline",
        &json!([inline_comment("qodo-code-review[bot]", HEAD, None)]),
    );
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("DONE=Qodo"), "{text}");
    assert_eq!(
        (sb.reads("inline"), sb.reads("commit")),
        (3, 1),
        "{}",
        sb.calls()
    );

    // A date that cannot be read falls back to every page.
    let sb = Sandbox::new(60);
    sb.answer(
        "comments",
        &json!([qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    sb.answer_text("commit", "not a date\n");
    sb.answer(
        "inline",
        &json!([inline_comment("qodo-code-review[bot]", HEAD, None)]),
    );
    let text = stdout(&sb.run(&["42"]));
    assert!(text.contains("DONE=Qodo"), "{text}");
    assert!(
        sb.calls()
            .contains("pulls/42/comments?per_page=100 --paginate"),
        "{}",
        sb.calls()
    );
}

/// Qodo's two comments on PR #2973 as recorded on 2026-12-25, trimmed to the
/// lines that name a commit, with `HEAD` for the rebased head `d0c838a3e` and
/// `OLD` for `342b16ac6`, the commit reviewed before the rebase. The summary
/// was last edited `edited_secs_ago` seconds ago.
fn recorded_pair(edited_secs_ago: i64) -> [Value; 2] {
    let summary = format!(
        "<h3>PR Summary by Qodo</h3>\n\nchore(deps): update dependency knip to v6.58.0\n\n\
         <!-- qodo-describe-risk-start:1798184941.255367041 -->\n\
         <summary>Merge Risk <code>🟢 Low</code></summary>\n\
         <sub>Assessed commit <a href=\"https://github.com/vfarcic/dot-agent-deck/commit/{HEAD}\">d0c838a</a></sub>\n\n\
         <!-- https://github.com/vfarcic/dot-agent-deck/commit/{HEAD} -->\n\
         <!-- /qodo-describe-risk -->\n\n<!-- qodo-describe-head:{OLD} -->"
    );
    let review = format!(
        "\n<h3>Code Review by Qodo</h3>\n<code>🐞 Bugs (0)</code>\n\n\
         <h3>Great, no issues found!</h3>\n\n\
         Review updated until commit <a href=\"https://github.com/vfarcic/dot-agent-deck/commit/{OLD}\">342b16a</a>\n\n\
         <!-- https://github.com/vfarcic/dot-agent-deck/commit/{OLD} -->\n"
    );
    let created = iso_minutes_ago(36 * 60);
    [
        json!({
            "user": {"login": "qodo-code-review[bot]"},
            "html_url": "https://example.test/qodo-summary",
            "created_at": created,
            "updated_at": iso_seconds_ago(edited_secs_ago),
            "body": summary,
        }),
        json!({
            "user": {"login": "qodo-code-review[bot]"},
            "html_url": "https://example.test/qodo",
            "created_at": created,
            "updated_at": created,
            "body": review,
        }),
    ]
}

/// A one-line pull request as GitHub's compare endpoint prints it, with the
/// parts a rebase or a moved edit changes: the blob ids, the hunk position and
/// the context.
fn compare_diff(index: &str, line: u32, context: &str, version: &str) -> String {
    format!(
        "diff --git a/find-targets.sh b/find-targets.sh\nindex {index} 100755\n\
         --- a/find-targets.sh\n+++ b/find-targets.sh\n@@ -{line},2 +{line},2 @@\n {context}\n\
         -KNIP_VERSION=6.57.0\n+KNIP_VERSION={version}\n"
    )
}

/// The #2973 sandbox: a rebase left the pull request's own change as it was.
fn rebased_with_the_same_diff(edited_secs_ago: i64) -> Sandbox {
    let sb = Sandbox::new(36 * 60);
    let [summary, review] = recorded_pair(edited_secs_ago);
    sb.answer("comments", &json!([summary, review, greptile_comment()]));
    sb.answer("inline", &json!([]));
    sb.answer_text(
        &format!("compare_{OLD}"),
        &compare_diff("aaaaaaa..bbbbbbb", 55, "# before", "6.58.0"),
    );
    sb.answer_text(
        &format!("compare_{HEAD}"),
        &compare_diff("ccccccc..ddddddd", 71, "# before", "6.58.0"),
    );
    sb
}

/// Issue #3000: a rebase left the diff unchanged, so Qodo named the new head in
/// its summary comment alone and posted no new code review. The wait used to
/// run out its whole 40 minutes for a review that was not coming.
#[test]
fn review_wait_019_a_summary_naming_the_head_counts_when_the_reviewed_diff_is_unchanged() {
    if !tools_present() {
        return;
    }
    let text = stdout(&rebased_with_the_same_diff(16 * 60).run(&["--no-wait", "42"]));
    assert!(
        text.contains("DONE=Qodo https://example.test/qodo-summary\n"),
        "{text}"
    );
    assert!(text.ends_with("REVIEWS=complete\n"), "{text}");
}

/// GitHub abbreviates the same blob ids to nine characters in one compare and
/// ten in the next (measured on #2909), for a text file and a binary one alike.
#[test]
fn review_wait_024_blob_ids_abbreviated_to_different_lengths_are_the_same_blobs() {
    if !tools_present() {
        return;
    }
    let sb = rebased_with_the_same_diff(16 * 60);
    for (sha, tail) in [(OLD, ""), (HEAD, "0")] {
        let text = compare_diff(
            &format!("aaaaaaa11{tail}..bbbbbbb22{tail}"),
            55,
            "# before",
            "6.58.0",
        );
        sb.answer_text(
            &format!("compare_{sha}"),
            &format!(
                "{text}diff --git a/i.png b/i.png\nindex ccccccc33{tail}..ddddddd44{tail} 100644\n\
                 Binary files a/i.png and b/i.png differ\n"
            ),
        );
    }
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("DONE=Qodo"), "{text}");
}

/// Issue #2507's settle rule holds for the summary too: it can name a head
/// before the code review does.
#[test]
fn review_wait_020_a_summary_still_within_the_settle_period_does_not_count() {
    if !tools_present() {
        return;
    }
    let sb = rebased_with_the_same_diff(14 * 60);
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "{text}");
    assert!(!sb.calls().contains("/compare/"), "{}", sb.calls());
}

/// On #2732 and #2919 the code review of a push that changed the diff named its
/// head 15 to 44 minutes after the summary's last edit, so a settled summary
/// says nothing about a diff Qodo has not reviewed.
#[test]
fn review_wait_021_a_summary_does_not_count_when_the_diff_changed_or_cannot_be_read() {
    if !tools_present() {
        return;
    }
    let sb = rebased_with_the_same_diff(60 * 60);
    sb.answer_text(
        &format!("compare_{HEAD}"),
        &compare_diff("ccccccc..ddddddd", 55, "# before", "6.59.0"),
    );
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "changed diff:\n{text}");

    let sb = rebased_with_the_same_diff(60 * 60);
    fs::remove_file(sb.stub.join(format!("compare_{OLD}.json"))).unwrap();
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "unreadable diff:\n{text}");

    // The same edit moved next to other code (Greptile and Qodo on PR #3009).
    let sb = rebased_with_the_same_diff(60 * 60);
    sb.answer_text(
        &format!("compare_{HEAD}"),
        &compare_diff("ccccccc..ddddddd", 71, "# elsewhere", "6.58.0"),
    );
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "moved edit:\n{text}");

    // Moved between two places that read alike, in a file whose base version
    // did not change: only the resulting blob tells the two apart.
    let sb = rebased_with_the_same_diff(60 * 60);
    sb.answer_text(
        &format!("compare_{HEAD}"),
        &compare_diff("aaaaaaa00..ddddddd00", 71, "# before", "6.58.0"),
    );
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "repeated text:\n{text}");

    // A changed binary file differs in its blob ids alone.
    let sb = rebased_with_the_same_diff(60 * 60);
    for (sha, blob) in [(OLD, "bbbbbbb"), (HEAD, "ddddddd")] {
        sb.answer_text(
            &format!("compare_{sha}"),
            &format!(
                "diff --git a/i.png b/i.png\nindex aaaaaaa..{blob} 100644\n\
                 Binary files a/i.png and b/i.png differ\n"
            ),
        );
    }
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "changed binary:\n{text}");

    // Two empty diffs are equal and prove nothing was reviewed.
    let sb = rebased_with_the_same_diff(60 * 60);
    sb.answer_text(&format!("compare_{OLD}"), "");
    sb.answer_text(&format!("compare_{HEAD}"), "");
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "empty diffs:\n{text}");
}

/// On #2938 Qodo's code review comment was an error that named no commit, while
/// its summary named the head; and a new PR's summary lands before its review.
#[test]
fn review_wait_022_a_summary_does_not_count_without_a_finished_code_review() {
    if !tools_present() {
        return;
    }
    for failed_review in [true, false] {
        let sb = rebased_with_the_same_diff(60 * 60);
        let [summary, mut review] = recorded_pair(60 * 60);
        review["body"] = json!(
            "<h3>Code Review by Qodo</h3>\n<h3>Sorry, something went wrong</h3>\n\
             We weren't able to complete the code review on our side."
        );
        let mut comments = vec![summary, greptile_comment()];
        if failed_review {
            comments.push(review);
        }
        sb.answer("comments", &json!(comments));
        let text = stdout(&sb.run(&["--no-wait", "42"]));
        assert!(
            text.contains("PENDING=Qodo"),
            "failed review present: {failed_review}\n{text}"
        );
    }
}

/// Once the code review names the head, it decides, not the summary.
#[test]
fn review_wait_023_a_code_review_in_progress_on_the_head_outranks_a_settled_summary() {
    if !tools_present() {
        return;
    }
    let sb = rebased_with_the_same_diff(60 * 60);
    let [summary, _] = recorded_pair(60 * 60);
    sb.answer(
        "comments",
        &json!([summary, qodo_comment_edited(HEAD, 30), greptile_comment()]),
    );
    let text = stdout(&sb.run(&["--no-wait", "42"]));
    assert!(text.contains("PENDING=Qodo"), "{text}");
}
