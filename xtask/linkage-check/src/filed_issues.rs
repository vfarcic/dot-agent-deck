//! Which issues were filed while a pull request was being worked on.
//!
//! PR #2929 was offered for a merge with two issues its agent had filed for
//! problems the PR should have fixed (#2926, #2927). The rule and its
//! exceptions are prose, in `pr-create`'s "Fix what you found in this PR";
//! `.claude/skills/merge-pr/filed-issues.sh` finds the issues whose reasons
//! somebody then reads. What it decides is when the branch began and which
//! issues are linked to the work, so it is driven here against an offline `gh`
//! stand-in, the shape `review_findings.rs` uses, and no test touches the
//! network.
//!
//! The script runs under the `bash` first on `PATH`, which on the macOS runner
//! is Bash 3.2. Where `bash` or `jq` cannot be spawned the tests print `SKIP:`
//! and return.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const FORK: &str = "2026-12-19T16:00:00Z";
const BEFORE_FORK: &str = "2026-12-19T15:59:59Z";
const FILED: &str = "2026-12-19T17:00:00Z";
const COMMITTED: &str = "2026-12-19T18:00:00Z";
/// Where the stand-in keeps the PR's commits: the comparison of its two ends.
const COMMITS: &str = "compare_main1...head1";
const LATER_MAIN: &str = "2026-12-19T19:00:00Z";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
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
    eprintln!("SKIP: bash or jq cannot be spawned; the filed-issues.sh tests need both");
    false
}

/// An offline `gh`: `api repos/{owner}/{repo}/a/b?query` answers from
/// `$FILED_STUB/a_b.json`, through `--jq` when one is given, and fails when
/// that file is missing. The issue list's query is kept in `$FILED_STUB/query`.
const GH_STUB: &str = r#"#!/usr/bin/env bash
case "$1 $2" in
  "pr view") cat "$FILED_STUB/pr.json"; exit ;;
  "api repos/{owner}/{repo}/"*) ;;
  *) echo "gh stand-in: unhandled invocation: $*" >&2; exit 1 ;;
esac
path=${2#"repos/{owner}/{repo}/"}
case "$path" in *\?*) printf '%s' "${path#*\?}" >"$FILED_STUB/query" ;; esac
path=${path%%\?*}
file="$FILED_STUB/$(printf '%s' "$path" | tr / _).json"
[ -f "$file" ] || { echo "HTTP 502" >&2; exit 1; }
if [ "${3:-}" = --jq ]; then jq -r "$4" "$file"; else cat "$file"; fi
"#;

struct Sandbox {
    _dir: tempfile::TempDir,
    bin: PathBuf,
    stub: PathBuf,
}

impl Sandbox {
    /// PR #42 of `o/r`, closing #30, with one commit on a base committed at
    /// `FORK`, and nothing filed.
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("bin");
        let stub = dir.path().join("stub");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&stub).unwrap();
        let gh = bin.join("gh");
        fs::write(&gh, GH_STUB).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let sb = Sandbox {
            _dir: dir,
            bin,
            stub,
        };
        sb.pr("Closes #30", "some-branch");
        sb.commits(&[commit("c1", "fix it", &["base"])]);
        sb.base("base", FORK);
        for empty in [
            "issues_42_comments",
            "pulls_42_comments",
            "pulls_42_reviews",
            "issues",
        ] {
            sb.answer(empty, &json!([]));
        }
        sb.linked_from(42, &[]);
        sb.linked_from(30, &[]);
        sb
    }

    fn answer(&self, surface: &str, body: &Value) {
        fs::write(self.stub.join(format!("{surface}.json")), body.to_string()).unwrap();
    }

    fn pr(&self, body: &str, branch: &str) {
        self.answer(
            "pr",
            &json!({"url": "https://github.com/o/r/pull/42", "title": "fix: a thing",
                    "body": body, "headRefName": branch,
                    "baseRefOid": "main1", "headRefOid": "head1",
                    "closingIssuesReferences": [{"number": 30}]}),
        );
    }

    /// The PR's commits, one to a page of the comparison.
    fn commits(&self, commits: &[Value]) {
        let pages: String = commits
            .iter()
            .map(|c| json!({"total_commits": commits.len(), "commits": [c]}).to_string())
            .collect();
        fs::write(self.stub.join(format!("{COMMITS}.json")), pages).unwrap();
    }

    fn base(&self, sha: &str, at: &str) {
        self.answer(
            &format!("commits_{sha}"),
            &json!({"commit": {"committer": {"date": at}}}),
        );
    }

    /// GitHub's record that each of `from` mentions issue or PR `to`, among an
    /// event of another kind.
    fn linked_from(&self, to: u32, from: &[u32]) {
        let mut events = vec![json!({"event": "labeled"})];
        events.extend(from.iter().map(|n| mention(*n, "o/r")));
        self.answer(&format!("issues_{to}_timeline"), &Value::Array(events));
    }

    fn run(&self) -> Output {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(repo_root().join(".claude/skills/merge-pr/filed-issues.sh"))
            .arg("42")
            .env("PATH", path)
            .env("FILED_STUB", &self.stub)
            .output()
            .expect("spawn bash")
    }

    fn passes(&self) -> String {
        let out = self.run();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "exit {:?}:\n{text}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        text
    }
}

fn commit(sha: &str, message: &str, parents: &[&str]) -> Value {
    json!({
        "sha": sha,
        "commit": {"message": message, "author": {"date": COMMITTED}, "committer": {"date": COMMITTED}},
        "parents": parents.iter().map(|p| json!({"sha": p})).collect::<Vec<_>>(),
    })
}

/// GitHub's record that issue `number` of `repo` mentions the one it is on.
fn mention(number: u32, repo: &str) -> Value {
    json!({"event": "cross-referenced",
           "source": {"issue": {"number": number, "repository": {"full_name": repo}}}})
}

fn issue(number: u32, created_at: &str) -> Value {
    json!({"number": number, "title": format!("title {number}"), "state": "open",
           "created_at": created_at, "user": {"login": "someone"}})
}

fn pull(number: u32, created_at: &str) -> Value {
    let mut pull = issue(number, created_at);
    pull["pull_request"] = json!({"url": "https://example.test"});
    pull
}

#[test]
fn filed_issues_001_the_2929_shape_lists_what_was_filed_before_the_first_commit() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    sb.pr(
        "So #51 tracks measuring it.\n\n## Left for later\n\n#52 tracks it.\n\nCloses #30",
        "agent/dispatch-issue-30",
    );
    sb.linked_from(30, &[51, 52, 42]);
    sb.answer(
        "issues",
        &json!([
            issue(51, FILED),
            issue(52, FILED),
            // the PR closes it, so it is the work and not a follow-up
            issue(30, FILED),
            // created in the window, but nothing links it to this work
            issue(53, FILED),
            pull(42, COMMITTED),
        ]),
    );
    assert_eq!(
        sb.passes(),
        format!(
            "SINCE={FORK}\nWORK=#30 #42\n\
             FILED=#51 open in-body by someone: title 51\n\
             FILED=#52 open in-body by someone: title 52\n\
             FILED_COUNT=2\n"
        )
    );
    let query = fs::read_to_string(sb.stub.join("query")).unwrap();
    assert!(query.contains("state=all"), "{query}");
    assert!(query.contains(&format!("since={FORK}")), "{query}");
}

#[test]
fn filed_issues_002_an_issue_the_pr_never_names_is_found_from_its_own_mention() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    // #51 names the PR, #52 the issue it closes, #53 an issue it only `Refs`,
    // #54 the one in its branch's name; #60 is a pull request, and #61 predates
    // the branch.
    sb.pr("Closes #30. Refs #31.", "agent/dispatch-prd-32-1219");
    sb.linked_from(42, &[51]);
    sb.linked_from(30, &[52, 60, 61]);
    sb.linked_from(31, &[53]);
    sb.linked_from(32, &[54]);
    sb.answer(
        "issues",
        &json!([
            issue(51, FILED),
            issue(52, FILED),
            issue(53, FILED),
            issue(54, FILED),
            pull(60, FILED),
            issue(61, BEFORE_FORK),
        ]),
    );
    let text = sb.passes();
    assert!(text.contains("WORK=#30 #31 #32 #42\n"), "{text}");
    for n in [51, 52, 53, 54] {
        assert!(
            text.contains(&format!("FILED=#{n} open not-in-body ")),
            "{text}"
        );
    }
    assert!(text.ends_with("FILED_COUNT=4\n"), "{text}");
}

#[test]
fn filed_issues_003_every_place_the_pr_can_name_an_issue_counts_and_lookalikes_do_not() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    // other/repo#57, an HTML entity and a colour are not issues of this repository.
    sb.pr(
        "See other/repo#57, it&#58;s <b style=\"color:#59abcd\">. Closes #30",
        "some-branch",
    );
    sb.commits(&[commit("c1", "fix it\n\nthe rest is #51", &["base"])]);
    sb.answer("issues_42_comments", &json!([{"body": "filed o/r#52"}]));
    sb.answer(
        "pulls_42_comments",
        &json!([{"body": "tracked in https://github.com/o/r/issues/53"}]),
    );
    sb.answer(
        "pulls_42_reviews",
        &json!([{"body": "and #54"}, {"body": null}]),
    );
    sb.answer(
        "issues",
        &Value::Array([51, 52, 53, 54, 57, 58, 59].map(|n| issue(n, FILED)).into()),
    );
    let text = sb.passes();
    for n in [51, 52, 53, 54] {
        assert!(
            text.contains(&format!("FILED=#{n} open not-in-body ")),
            "{text}"
        );
    }
    assert!(text.ends_with("FILED_COUNT=4\n"), "{text}");
}

#[test]
fn filed_issues_004_merging_main_into_the_branch_does_not_move_when_it_began() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    sb.commits(&[
        commit("c1", "fix it", &["base"]),
        commit("c2", "Merge main", &["c1", "newer"]),
    ]);
    sb.base("newer", LATER_MAIN);
    sb.linked_from(30, &[51]);
    sb.answer("issues", &json!([issue(51, FILED)]));
    let text = sb.passes();
    assert!(text.contains(&format!("SINCE={FORK}\n")), "{text}");
    assert!(text.ends_with("FILED_COUNT=1\n"), "{text}");
}

#[test]
fn filed_issues_005_a_failed_read_is_an_error_not_an_empty_list() {
    if !tools_present() {
        return;
    }
    for surface in [
        "pr",
        COMMITS,
        "commits_base",
        "issues_42_comments",
        "pulls_42_comments",
        "pulls_42_reviews",
        "issues_30_timeline",
        "issues",
    ] {
        let sb = Sandbox::new();
        fs::remove_file(sb.stub.join(format!("{surface}.json"))).unwrap();
        let out = sb.run();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(2), "{surface}: {text}");
        assert!(text.contains("ERROR=cannot read "), "{surface}: {text}");
        assert!(!text.contains("FILED_COUNT="), "{surface}: {text}");
    }
}

/// Both review apps raised these two on the script's first version.
#[test]
fn filed_issues_006_a_foreign_mention_and_a_truncated_history_are_not_taken_at_face_value() {
    if !tools_present() {
        return;
    }
    // other/repo#51 mentions the work; this repository's own #51 does not.
    let sb = Sandbox::new();
    sb.answer(
        "issues_30_timeline",
        &json!([mention(51, "other/repo"), mention(52, "o/r")]),
    );
    sb.answer("issues", &json!([issue(51, FILED), issue(52, FILED)]));
    let text = sb.passes();
    assert!(text.contains("FILED=#52 "), "{text}");
    assert!(text.ends_with("FILED_COUNT=1\n"), "{text}");

    sb.answer(
        COMMITS,
        &json!({"total_commits": 2, "commits": [commit("c1", "fix it", &["base"])]}),
    );
    let out = sb.run();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(!text.contains("FILED_COUNT="), "{text}");
}

/// The rule is written once and the other skills link to its heading, and to
/// the heading of the check. A renamed heading would leave those links pointing
/// at nothing, with no error anywhere.
#[test]
fn filed_issues_007_the_skills_that_point_at_the_rule_and_the_check_resolve() {
    let read = |skill: &str| {
        let path = repo_root().join(format!(".claude/skills/{skill}/SKILL.md"));
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    };
    let rule = "pr-create/SKILL.md#fix-what-you-found-in-this-pr";
    let check = "merge-pr/SKILL.md#the-issues-filed-from-this-work";
    assert!(read("pr-create").contains("\n## Fix what you found in this PR\n"));
    assert!(read("merge-pr").contains("\n## The issues filed from this work\n"));
    assert!(read("merge-pr").contains(".claude/skills/merge-pr/filed-issues.sh <n>"));
    for (skill, target) in [
        ("merge-pr", rule),
        ("verify-pr", rule),
        ("issue-queue", rule),
        ("prd-queue", rule),
        ("pr-create", check),
        ("verify-pr", check),
        ("issue-queue", check),
        ("prd-queue", check),
        ("land-prs", check),
    ] {
        assert!(
            read(skill).contains(target),
            "{skill}/SKILL.md no longer links to {target}"
        );
    }
}
