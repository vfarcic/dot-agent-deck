//! Issue #2081: which automated-review findings on a pull request nobody has
//! answered yet.
//!
//! Over 2026-09-10 → 10-28, 22 of 40 `REQUEST_CHANGES` verdicts from the agent
//! reviewer were a bot finding with no reply and no fix at the head, and at
//! least 13 named an item in Qodo's "Code Review by Qodo" summary comment,
//! which is not an inline thread, so the thread-resolution step in `pr-create`
//! never saw it. `.claude/skills/pr-create/unanswered-findings.sh` lists the
//! findings at the head — Qodo's summary items, every tier, and Greptile's —
//! and says which are answered: fixed by a commit that changes the cited file,
//! answered in their thread, or named in a PR comment by a person.
//!
//! Issue #2980: Qodo's own "✓ Resolved" is not enough. On PR #2919 it marked a
//! security finding resolved by a commit that never touched the cited file,
//! under a reason saying "this would be no_match", and closed the thread
//! itself; tests 013 to 016 hold the script to checking that.
//!
//! What it decides is a parse of the two apps' comment shapes plus a rule
//! about replies, so it is driven here against an offline `gh` stand-in, the
//! shape `review_wait.rs` uses, and no test touches the network. The
//! fixtures are cut down from real comments (PRs #2216, #2218, #2919).
//!
//! Unix-only: the script needs `bash`, `awk` and `jq`; where `bash` or `jq`
//! cannot be spawned the tests print `SKIP:` and return.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const HEAD: &str = "1111111111111111111111111111111111111111";
const OLD: &str = "2222222222222222222222222222222222222222";
/// The file `qodo_resolved_item` cites.
const CITED: &str = "desktop/src/components/ProjectTrustDialog.tsx";
const FINDING_ID: &str = "3055d33c-d094-4567-96f3-f23a5c7ea2a6";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn script() -> PathBuf {
    repo_root().join(".claude/skills/pr-create/unanswered-findings.sh")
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
    eprintln!("SKIP: bash or jq cannot be spawned; the unanswered-findings.sh tests need both");
    false
}

/// An offline `gh`: each surface answers from `$REVIEW_STUB/<surface>.json`,
/// and fails when that file is missing. A commit is `commit_<sha>.json`, or
/// `commit_<sha>.gone` holding the error GitHub answers with instead.
const GH_STUB: &str = r#"#!/usr/bin/env bash
answer() {
  if [ -f "$REVIEW_STUB/$1.json" ]; then cat "$REVIEW_STUB/$1.json"
  else echo "HTTP 502" >&2; exit 1
  fi
}
case "$*" in
  "pr view "*)
    # The second read of the head answers pr_later when a test provides one.
    if [ -f "$REVIEW_STUB/pr.seen" ] && [ -f "$REVIEW_STUB/pr_later.json" ]; then answer pr_later
    else touch "$REVIEW_STUB/pr.seen"; answer pr
    fi ;;
  "api repos/{owner}/{repo}/issues/"*"/comments --paginate") answer comments ;;
  "api graphql --paginate "*) answer threads ;;
  "api repos/{owner}/{repo}/commits/"*" --paginate")
    sha=${2##*/}
    if [ -f "$REVIEW_STUB/commit_$sha.gone" ]; then
      cat "$REVIEW_STUB/commit_$sha.gone" >&2; exit 1
    fi
    answer "commit_$sha" ;;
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
    /// A pull request whose head is `HEAD`, with no comments and no threads.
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
            registry: None,
        };
        sb.answer(
            "pr",
            &json!({"headRefOid": HEAD, "url": "https://github.com/o/r/pull/42"}),
        );
        sb.answer("comments", &json!([]));
        sb.threads(vec![]);
        sb
    }

    fn answer(&self, surface: &str, body: &Value) {
        fs::write(self.stub.join(format!("{surface}.json")), body.to_string()).unwrap();
    }

    fn remove(&self, surface: &str) {
        fs::remove_file(self.stub.join(format!("{surface}.json"))).unwrap();
    }

    /// The files commit `sha` changes, as GitHub lists them.
    fn commit(&self, sha: &str, files: &[&str]) {
        let files: Vec<Value> = files.iter().map(|f| json!({"filename": f})).collect();
        self.answer(
            &format!("commit_{sha}"),
            &json!({"sha": sha, "files": files}),
        );
    }

    /// The review threads, as one page of the GraphQL answer.
    fn threads(&self, nodes: Vec<Value>) {
        self.answer(
            "threads",
            &json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": nodes,
            }}}}}),
        );
    }

    fn with_registry(mut self, registry: &Value) -> Self {
        let p = self.stub.parent().unwrap().join("reviewers.json");
        fs::write(&p, registry.to_string()).unwrap();
        self.registry = Some(p);
        self
    }

    fn run(&self) -> Output {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new("bash");
        cmd.arg(script())
            .arg("42")
            .env("PATH", path)
            .env("REVIEW_STUB", &self.stub);
        match &self.registry {
            Some(p) => cmd.env("REVIEWERS_FILE", p),
            None => cmd.env_remove("REVIEWERS_FILE"),
        };
        cmd.output().expect("spawn bash")
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// One open finding in Qodo's summary, in the shape Qodo writes it.
fn qodo_item(n: u32, badge: &str, title: &str) -> String {
    format!(
        r#"<img src="https://img.shields.io/badge/X-634FD1?style=flat-square" height="20px" alt="{badge}">

<details>
<summary>  {n}.  {title} <code>🐞 Bug</code> <code>⚙ Maintainability</code></summary>

<br/>

> <details open>
><summary>Description</summary>
><pre>
>Something is wrong.
></pre>
></details>

[Dismiss ↗](https://app.qodo.ai/findings/{FINDING_ID}?action=dismiss&origin=git) | [View ↗](https://app.qodo.ai/findings/{FINDING_ID})

<hr/>
</details>
"#
    )
}

/// One finding Qodo has marked resolved by commit `OLD`, citing `CITED`: struck
/// through, "✓ Resolved", its reason, no link.
fn qodo_resolved_item(n: u32, title: &str, reason: &str) -> String {
    format!(
        r#"<details>
<summary>  {n}.  <s>{title}</s> <code>✓ Resolved</code> <code>Bug</code> <code>Security</code></summary>

<br/>

<p><b>Resolving commit:</b> <a href="https://github.com/o/r/commit/{OLD}"><code>2222222</code></a></p>

> <details>
><summary>Resolution reason</summary>
><br/>
>
><pre>
>{reason}
></pre>
></details>

<!-- qodo-finding-reference
<code>↗ {CITED}[R98-100]</code> <code>●●● Strong</code>
-->
> <details>
><summary>Description</summary>
><br/>
>
><pre>
>There is no match for the release of a held press.
></pre>
></details>

<hr/>
</details>
"#
    )
}

/// One finding Qodo closed without a commit: `mark` is "✗ Dismissed" or
/// "⊘ Outdated".
fn qodo_closed_item(n: u32, title: &str, mark: &str) -> String {
    format!(
        "<details>\n<summary>  {n}.  <s>{title}</s> <code>{mark}</code> <code>Bug</code></summary>\n\n\
         <!-- qodo-finding-reference\n<code>↗ {CITED}[R98]</code>\n-->\n</details>\n"
    )
}

/// Qodo's "Code Review by Qodo" comment for `sha`, with `items` as its current
/// review and `previous` inside its "Previous reviews" section.
fn qodo_comment(sha: &str, items: &str, previous: &str) -> Value {
    json!({
        "user": {"login": "qodo-code-review[bot]", "type": "Bot"},
        "updated_at": "2026-11-09T10:00:00Z",
        "body": format!(
            "<h3>Code Review by Qodo</h3>\n<code>🐞 Bugs (1)</code>\n\n{items}\n\
             <!-- https://github.com/o/r/commit/{sha} -->\n\
             <!-- qodo-previous-reviews:start -->\n<details>\n<summary><strong>Previous reviews</strong></summary>\n\
             {previous}\n<!-- qodo-previous-reviews:end -->"
        ),
    })
}

/// Greptile's summary comment with one finding linked to its thread, and a
/// numbered bold point in its Summary section, which is not a finding. `heading`
/// is the line that opens its findings.
fn greptile_comment(heading: &str, title: &str, thread_root: u64) -> Value {
    json!({
        "user": {"login": "greptile-apps[bot]", "type": "Bot"},
        "updated_at": "2026-11-09T09:00:00Z",
        "body": format!(
            "<!-- greptile_summary -->\n<h2>Confidence Score: 4/5</h2>\n{heading}\n\n\
             1. <img alt=\"P1\" src=\"https://greptile-static-assets.s3.amazonaws.com/badges/p1.svg?v=9\" align=\"top\">&nbsp;**{title}** \
             <a href=\"https://github.com/o/r/pull/42#discussion_r{thread_root}\">▶</a>\n\n<h3>Summary</h3>\n1. **Updated tests** for the change."
        ),
    })
}

fn person_comment(body: &str) -> Value {
    json!({"user": {"login": "someone", "type": "User"}, "updated_at": "2026-11-09T11:00:00Z", "body": body})
}

fn comment_node(id: u64, login: &str, typename: &str, body: &str) -> Value {
    json!({"databaseId": id, "url": "https://example.test", "body": body,
           "author": {"__typename": typename, "login": login}})
}

/// A review thread; a resolved one was resolved by a person.
fn thread(resolved: bool, comments: Vec<Value>) -> Value {
    let by = if resolved {
        json!({"login": "vfarcic"})
    } else {
        Value::Null
    };
    json!({"isResolved": resolved, "resolvedBy": by, "comments": {"nodes": comments}})
}

/// A thread Qodo resolved itself. `resolvedBy` keeps the `[bot]` suffix that a
/// comment's `author` drops.
fn thread_resolved_by_qodo(comments: Vec<Value>) -> Value {
    json!({"isResolved": true, "resolvedBy": {"login": "qodo-code-review[bot]"},
           "comments": {"nodes": comments}})
}

/// A thread Qodo opened for its finding `title`, as its inline comment reads.
fn qodo_thread_root(id: u64, title: &str) -> Value {
    comment_node(
        id,
        "qodo-code-review",
        "Bot",
        &format!("<img alt=\"Remediation recommended\">\n\n1\\. {title} <code>🐞 Bug</code>"),
    )
}

/// The real `reviewers.json` with only the named app left in it, so a test
/// about one app is not also told the other never reviewed.
fn registry_with_only(name: &str) -> Value {
    let text = fs::read_to_string(repo_root().join(".claude/skills/pr-create/reviewers.json"))
        .expect("read reviewers.json");
    let mut registry: Value = serde_json::from_str(&text).expect("reviewers.json is JSON");
    registry["reviewers"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["name"] == name);
    assert_eq!(
        registry["reviewers"].as_array().unwrap().len(),
        1,
        "reviewers.json lists {name}"
    );
    registry
}

#[test]
fn review_findings_001_an_informational_qodo_item_with_no_reply_is_unanswered() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    let items = qodo_item(
        1,
        "Informational",
        "Returned-offer event still reports an ack-wait expiry",
    );
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    let out = sb.run();
    let text = stdout(&out);
    assert!(out.status.success(), "exit {:?}:\n{text}", out.status);
    assert!(text.starts_with(&format!("HEAD={HEAD}\n")), "{text}");
    assert!(
        text.contains(
            "UNANSWERED=Qodo 1 Informational: Returned-offer event still reports an ack-wait expiry\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with("UNANSWERED_COUNT=1\nFINDINGS=unanswered\n"),
        "{text}"
    );
}

#[test]
fn review_findings_002_an_item_resolved_by_a_commit_to_its_file_is_answered_and_previous_reviews_are_ignored()
 {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    let current = qodo_resolved_item(1, "Exact PTY pin lacks a reason comment", "Added it.");
    sb.commit(OLD, &["README.md", CITED]);
    // An open item that exists only in an earlier review is not a finding at the head.
    let previous = qodo_item(1, "Action required", "Something from an older push");
    sb.answer(
        "comments",
        &json!([qodo_comment(HEAD, &current, &previous)]),
    );
    let text = stdout(&sb.run());
    assert!(
        text.contains("ANSWERED=Qodo 1 fixed: Exact PTY pin lacks a reason comment\n"),
        "{text}"
    );
    assert!(!text.contains("older push"), "{text}");
    assert!(text.ends_with("FINDINGS=answered\n"), "{text}");
}

#[test]
fn review_findings_003_a_qodo_thread_counts_once_a_person_replies_or_it_is_resolved() {
    if !tools_present() {
        return;
    }
    let title = "Harness edits rebuild slower than before";
    let items = qodo_item(1, "Remediation recommended", title);

    // A bot's reply in the thread is not an answer.
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    sb.threads(vec![thread(
        false,
        vec![
            qodo_thread_root(10, &title.to_lowercase()),
            comment_node(11, "github-actions", "Bot", "Still open."),
        ],
    )]);
    let text = stdout(&sb.run());
    assert!(
        text.contains("UNANSWERED=Qodo 1 Remediation recommended: "),
        "{text}"
    );

    // A person's reply is.
    sb.threads(vec![thread(
        false,
        vec![
            qodo_thread_root(10, &title.to_lowercase()),
            comment_node(
                12,
                "vfarcic",
                "User",
                "Agreed on the facts; left to the maintainer.",
            ),
        ],
    )]);
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("ANSWERED=Qodo 1 thread: {title}\n")),
        "{text}"
    );

    // So is a person resolving the thread.
    sb.threads(vec![thread(true, vec![qodo_thread_root(10, title)])]);
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("ANSWERED=Qodo 1 thread: {title}\n")),
        "{text}"
    );
}

#[test]
fn review_findings_004_a_pr_comment_by_a_person_naming_the_title_or_finding_id_answers_it() {
    if !tools_present() {
        return;
    }
    let items = qodo_item(
        1,
        "Informational",
        "Ack-wait reader list omits the engine&#x27;s tick cadence",
    );
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));

    // A bot quoting the title does not answer it.
    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            json!({"user": {"login": "github-actions[bot]", "type": "Bot"},
                   "body": "REQUEST_CHANGES: ack-wait reader list omits the engine's tick cadence"}),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(
        text.contains("UNANSWERED=Qodo 1 Informational: Ack-wait reader list omits the engine's tick cadence\n"),
        "the title is printed with its entities decoded:\n{text}"
    );

    // A person's comment naming it, in other case and with real quotes, does.
    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            person_comment("Qodo informational, \"Ack-wait reader list omits the engine's tick cadence\": not changed, because …"),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(text.contains("ANSWERED=Qodo 1 comment: "), "{text}");

    // So does one naming its Qodo finding id.
    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            person_comment(&format!("Declined {FINDING_ID}: by design.")),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(text.contains("ANSWERED=Qodo 1 comment: "), "{text}");
}

#[test]
fn review_findings_005_a_greptile_finding_is_answered_in_the_thread_its_summary_links() {
    if !tools_present() {
        return;
    }
    // Greptile has written the heading bare and, as seen in December 2026, with its
    // "Fix All" link inside it (issue #3018).
    for heading in [
        "<h2>Findings</h2>",
        r#"<h2>Findings<a href="https://app.greptile.com/ide/claude-code?prompt=x"><picture><img alt="Fix All in Claude Code" align="right"></picture></a></h2>"#,
    ] {
        let sb = Sandbox::new().with_registry(&registry_with_only("Greptile"));
        sb.answer(
            "comments",
            &json!([greptile_comment(
                heading,
                "Rollback hides running agents",
                4509841945
            )]),
        );
        let root = comment_node(
            4509841945,
            "greptile-apps",
            "Bot",
            "**Rollback hides running agents**",
        );
        let other = comment_node(99, "greptile-apps", "Bot", "**Something else**");
        // A reply in a different thread does not count for this finding.
        sb.threads(vec![
            thread(false, vec![root.clone()]),
            thread(true, vec![other]),
        ]);
        let text = stdout(&sb.run());
        assert!(
            text.contains("UNANSWERED=Greptile 1 P1: Rollback hides running agents\n"),
            "{heading}\n{text}"
        );
        assert!(
            !text.contains("Updated tests"),
            "a numbered point in the Summary section is not a finding:\n{heading}\n{text}"
        );

        sb.threads(vec![thread(
            false,
            vec![
                root,
                comment_node(100, "vfarcic", "User", "Fixed in abc123."),
            ],
        )]);
        let text = stdout(&sb.run());
        assert!(
            text.contains("ANSWERED=Greptile 1 thread: Rollback hides running agents\n"),
            "{heading}\n{text}"
        );
        assert!(text.ends_with("FINDINGS=answered\n"), "{heading}\n{text}");
    }
}

#[test]
fn review_findings_006_no_review_at_the_head_is_reported_not_passed_silently() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    let items = qodo_item(1, "Action required", "Old finding");
    sb.answer("comments", &json!([qodo_comment(OLD, &items, "")]));
    let out = sb.run();
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("NO_REVIEW=Qodo\n"), "{text}");
    assert!(text.contains("NO_REVIEW=Greptile\n"), "{text}");
    assert!(!text.contains("Old finding"), "{text}");
    assert!(
        text.ends_with("UNANSWERED_COUNT=0\nFINDINGS=answered\n"),
        "{text}"
    );
}

#[test]
fn review_findings_007_an_app_with_no_reader_is_named() {
    if !tools_present() {
        return;
    }
    let mut registry = registry_with_only("Qodo");
    registry["reviewers"][0]["name"] = json!("SomeNewApp");
    let sb = Sandbox::new().with_registry(&registry);
    let text = stdout(&sb.run());
    assert!(text.contains("UNPARSED=SomeNewApp\n"), "{text}");
}

#[test]
fn review_findings_008_a_failed_read_is_an_error_not_a_verdict() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    sb.remove("threads");
    let out = sb.run();
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(
        text.contains("ERROR=cannot read pull request #42's review threads"),
        "{text}"
    );
    assert!(!text.contains("FINDINGS="), "{text}");
}

#[test]
fn review_findings_009_each_qodo_item_keeps_its_own_tier() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    let items = format!(
        "{}{}",
        qodo_item(1, "Action required", "Workers can be lost"),
        qodo_item(2, "Informational", "A comment is stale")
    );
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    let text = stdout(&sb.run());
    assert!(
        text.contains("UNANSWERED=Qodo 1 Action required: Workers can be lost\n"),
        "{text}"
    );
    assert!(
        text.contains("UNANSWERED=Qodo 2 Informational: A comment is stale\n"),
        "{text}"
    );
}

#[test]
fn review_findings_010_an_author_that_is_not_an_identifiable_person_answers_nothing() {
    if !tools_present() {
        return;
    }
    let title = "Workers can be lost";
    let items = qodo_item(1, "Remediation recommended", title);
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    // A deleted account: no author on the thread reply, no user on the comment.
    let mut ghost = comment_node(12, "", "User", "Fixed.");
    ghost["author"] = Value::Null;
    sb.threads(vec![thread(
        false,
        vec![qodo_thread_root(10, title), ghost],
    )]);
    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            json!({"user": null, "body": format!("{title}: fixed")}),
            json!({"user": {"login": "x"}, "body": format!("{title}: fixed")}),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!(
            "UNANSWERED=Qodo 1 Remediation recommended: {title}\n"
        )),
        "{text}"
    );
}

#[test]
fn review_findings_011_answering_a_longer_title_does_not_answer_a_shorter_one_inside_it() {
    if !tools_present() {
        return;
    }
    let short = "Workers can be lost";
    let long = "Workers can be lost on restart";
    let items = format!(
        "{}{}",
        qodo_item(1, "Informational", long),
        qodo_item(2, "Informational", short)
    );
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    // A thread for the longer title is not the shorter one's thread either.
    sb.threads(vec![thread(true, vec![qodo_thread_root(10, long)])]);
    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            person_comment(&format!("\"{long}\": fixed in abc123.")),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("ANSWERED=Qodo 1 thread: {long}\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!("UNANSWERED=Qodo 2 Informational: {short}\n")),
        "{text}"
    );

    sb.answer(
        "comments",
        &json!([
            qodo_comment(HEAD, &items, ""),
            person_comment(&format!("\"{long}\": fixed. \"{short}\": by design.")),
        ]),
    );
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("ANSWERED=Qodo 2 comment: {short}\n")),
        "{text}"
    );
}

#[test]
fn review_findings_012_a_head_that_moves_during_the_reads_is_an_error() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new();
    sb.answer(
        "pr_later",
        &json!({"headRefOid": "b".repeat(40), "url": "https://github.com/o/r/pull/42"}),
    );
    let out = sb.run();
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("during the reads; run again"), "{text}");
    assert!(!text.contains("FINDINGS="), "{text}");
}

const HELD_PRESS: &str = "A held press can approve an unread review";

#[test]
fn review_findings_013_a_qodo_resolution_whose_commit_misses_the_cited_file_is_unanswered() {
    if !tools_present() {
        return;
    }
    // PR #2919: Qodo marks the item resolved, closes its thread, nobody replies.
    let items = qodo_resolved_item(1, HELD_PRESS, "The dialog now tracks the press.");
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    sb.threads(vec![thread_resolved_by_qodo(vec![qodo_thread_root(
        10, HELD_PRESS,
    )])]);
    sb.commit(OLD, &["src/composer_probe/keymap.rs", "tests/CATALOG.md"]);
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("UNANSWERED=Qodo 1 unrated: {HELD_PRESS}\n")),
        "{text}"
    );
    assert!(
        text.ends_with("UNANSWERED_COUNT=1\nFINDINGS=unanswered\n"),
        "{text}"
    );

    // Control: the same entry, its commit changing the cited file.
    sb.commit(OLD, &[CITED]);
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("ANSWERED=Qodo 1 fixed: {HELD_PRESS}\n")),
        "{text}"
    );

    // A file the commit renamed is a file it changed.
    sb.answer(
        &format!("commit_{OLD}"),
        &json!({"files": [{"filename": "desktop/src/New.tsx", "previous_filename": CITED}]}),
    );
    let text = stdout(&sb.run());
    assert!(text.contains("ANSWERED=Qodo 1 fixed: "), "{text}");
}

#[test]
fn review_findings_014_a_resolution_whose_reason_reports_no_match_is_unanswered() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    sb.commit(OLD, &[CITED]);
    for reason in [
        "so the held-press problem still appears to exist; this would be no_match. Verdict below\n>reflects that.",
        "The commit is <b><i>No match</i></b> for this finding.",
        "Compared with the finding there is no\n>match.",
    ] {
        let items = qodo_resolved_item(1, HELD_PRESS, reason);
        sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
        let text = stdout(&sb.run());
        assert!(
            text.contains(&format!("UNANSWERED=Qodo 1 unrated: {HELD_PRESS}\n")),
            "{reason}:\n{text}"
        );
    }

    // "No matching …" describes the code, not Qodo's verdict.
    let items = qodo_resolved_item(1, HELD_PRESS, "It now errors when no matching row exists.");
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    let text = stdout(&sb.run());
    assert!(text.contains("ANSWERED=Qodo 1 fixed: "), "{text}");
}

#[test]
fn review_findings_015_a_person_still_answers_what_qodo_resolved_wrongly() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    sb.commit(OLD, &["README.md"]);
    let resolved = qodo_resolved_item(1, HELD_PRESS, "This would be no_match.");
    let dismissed = qodo_closed_item(1, HELD_PRESS, "✗ Dismissed");
    let outdated = qodo_closed_item(1, HELD_PRESS, "⊘ Outdated");
    let root = || qodo_thread_root(10, HELD_PRESS);
    for items in [resolved, dismissed, outdated] {
        // Qodo's word alone, its reply in the thread included, is no answer.
        sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
        sb.threads(vec![thread_resolved_by_qodo(vec![
            root(),
            comment_node(11, "qodo-code-review", "Bot", "Dismissed."),
        ])]);
        let text = stdout(&sb.run());
        assert!(text.contains("UNANSWERED=Qodo 1 "), "{items}\n{text}");

        // A person's reply is, in a thread Qodo then closed itself, also once
        // Qodo has struck the thread's heading through, as a dismissal does.
        let mut struck = root();
        struck["body"] = json!(format!(
            "<img alt=\"Remediation recommended\">\n\n<s>1\\. {HELD_PRESS}</s> <code>🐞 Bug</code>"
        ));
        for root in [root(), struck] {
            sb.threads(vec![thread_resolved_by_qodo(vec![
                root,
                comment_node(12, "vfarcic", "User", "By design."),
            ])]);
            let text = stdout(&sb.run());
            assert!(text.contains("ANSWERED=Qodo 1 thread: "), "{items}\n{text}");
        }

        // So is a person's PR comment quoting the title.
        sb.threads(vec![]);
        sb.answer(
            "comments",
            &json!([
                qodo_comment(HEAD, &items, ""),
                person_comment(&format!("\"{HELD_PRESS}\": by design.")),
            ]),
        );
        let text = stdout(&sb.run());
        assert!(
            text.contains("ANSWERED=Qodo 1 comment: "),
            "{items}\n{text}"
        );
    }
}

#[test]
fn review_findings_016_a_resolving_commit_that_cannot_be_read_is_an_error_and_a_missing_one_no_fix()
{
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    let items = qodo_resolved_item(1, HELD_PRESS, "Fixed.");
    sb.answer("comments", &json!([qodo_comment(HEAD, &items, "")]));
    let out = sb.run();
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(
        text.contains(&format!("ERROR=cannot read resolving commit {OLD}")),
        "{text}"
    );
    assert!(!text.contains("FINDINGS="), "{text}");

    let refuse = |error: &str| {
        fs::write(sb.stub.join(format!("commit_{OLD}.gone")), error).unwrap();
        sb.run()
    };
    // A 422 is also how GitHub refuses a request it is too busy for.
    let out = refuse("gh: Validation Failed, or the endpoint has been spammed. (HTTP 422)");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(!text.contains("FINDINGS="), "{text}");

    let out = refuse(&format!("gh: No commit found for SHA: {OLD} (HTTP 422)"));
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("UNANSWERED=Qodo 1 "), "{text}");
}

/// Issue #3000: after a push that left the diff unchanged, Qodo names the head
/// in its summary comment alone. The findings of the review it did post still
/// stand, so they are listed rather than passed over as NO_REVIEW.
#[test]
fn review_findings_017_a_head_only_the_summary_names_is_read_from_the_older_review() {
    if !tools_present() {
        return;
    }
    let sb = Sandbox::new().with_registry(&registry_with_only("Qodo"));
    let items = qodo_item(1, "Informational", "Open since the last review");
    let summary = json!({
        "user": {"login": "qodo-code-review[bot]", "type": "Bot"},
        "updated_at": "2026-11-09T12:00:00Z",
        "body": format!(
            "<h3>PR Summary by Qodo</h3>\n<!-- https://github.com/o/r/commit/{HEAD} -->"
        ),
    });
    sb.answer("comments", &json!([summary, qodo_comment(OLD, &items, "")]));
    let text = stdout(&sb.run());
    assert!(
        text.contains(&format!("OLDER_REVIEW=Qodo {OLD}\n")),
        "{text}"
    );
    assert!(!text.contains("NO_REVIEW="), "{text}");
    assert!(
        text.contains("UNANSWERED=Qodo 1 Informational: Open since the last review\n"),
        "{text}"
    );
    assert!(
        text.ends_with("UNANSWERED_COUNT=1\nFINDINGS=unanswered\n"),
        "{text}"
    );

    // A review that failed names no commit, so there is no review to read.
    let failed = json!({
        "user": {"login": "qodo-code-review[bot]", "type": "Bot"},
        "updated_at": "2026-11-09T10:00:00Z",
        "body": "<h3>Code Review by Qodo</h3>\nSorry, something went wrong",
    });
    sb.answer("comments", &json!([summary, failed]));
    let text = stdout(&sb.run());
    assert!(text.contains("NO_REVIEW=Qodo\n"), "{text}");
}
