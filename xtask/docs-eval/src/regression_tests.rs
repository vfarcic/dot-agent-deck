//! Review regressions for issue #2664. No model or host credential is used.

use super::*;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::fs;
#[cfg(unix)]
use std::time::Instant;

fn question(id: &str) -> questions::Question {
    questions::parse(include_str!("../questions.toml"))
        .unwrap()
        .into_iter()
        .find(|q| q.id == id)
        .unwrap()
}

fn run(answer: &str) -> agent::Run {
    agent::Run {
        stdout: json!({"type":"result", "is_error":false, "result":answer}).to_string(),
        stderr: String::new(),
        duration: Duration::ZERO,
        error: None,
    }
}

fn report_with(correct: bool, error: Option<&str>) -> Report {
    let mut result = grade_run(
        &question("session-management-01"),
        &run("ANSWER: Blocked"),
        Path::new("/site"),
    );
    result.correct = correct;
    result.error = error.map(str::to_string);
    Report::new(
        RunInfo {
            started: "2026-12-06T00:00:00Z".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &["session-management".into()],
        vec![],
        0,
    )
}

/// Scenario: The model is told to provide a delimited, bounded final answer.
#[test]
fn prompt_requests_a_bounded_final_answer() {
    let prompt = agent::prompt("How?", "https://example.test");
    assert!(
        prompt.contains("ANSWER:"),
        "prompt lacks final ANSWER: contract"
    );
    assert!(
        prompt.contains("400"),
        "prompt lacks the 400-character bound"
    );
}

/// Scenario: Correct tokens in reasoning cannot rescue an incorrect final answer.
#[test]
fn grading_uses_only_the_final_answer_block() {
    let q = question("session-management-01");
    assert!(grade::grade(&q, "Reasoning: Running?\nANSWER: Blocked").correct);
    for reply in [
        "The docs mention Blocked.\nANSWER: Running",
        "ANSWER: Blocked\nReconsidering.\nANSWER: Running",
        "Blocked",
    ] {
        assert!(
            !grade::grade(&q, reply).correct,
            "non-final text passed: {reply:?}"
        );
    }
}

/// Scenario: A 400-character final answer fits, but longer final answers fail.
#[test]
fn grading_enforces_the_final_answer_character_bound() {
    let q = question("session-management-01");
    let boundary = format!("Blocked {}", "é".repeat(392));
    assert_eq!(boundary.chars().count(), 400);
    assert!(grade::grade(&q, &format!("ANSWER: {boundary}")).correct);
    assert!(
        !grade::grade(&q, &format!("ANSWER: {boundary}é")).correct,
        "401-character final answer passed"
    );
}

/// Scenario: Dumping the published corpus cannot count as answering any sampled question.
#[test]
fn dumping_the_published_corpus_scores_zero() {
    // Same checkout-reading exception as the existing corpus-presence guard.
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let corpus = published_docs::read(&docs)
        .unwrap()
        .iter()
        .map(|p| fs::read_to_string(published_docs::page_source(&docs, p).unwrap()).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let qs = questions::parse(include_str!("../questions.toml")).unwrap();
    for answer in [corpus.clone(), format!("ANSWER:\n{corpus}")] {
        let passes: Vec<_> = qs
            .iter()
            .filter(|q| grade::grade(q, &answer).correct)
            .map(|q| q.id.as_str())
            .collect();
        assert!(
            passes.is_empty(),
            "corpus dump passed {} questions: {passes:?}",
            passes.len()
        );
    }
}

fn rejects(id: &str, wrong: &str, right: &str) {
    let q = question(id);
    assert!(
        grade::grade(&q, &format!("ANSWER: {right}")).correct,
        "positive control failed for {id}: {right}"
    );
    assert!(
        !grade::grade(&q, &format!("ANSWER: {wrong}")).correct,
        "wrong answer passed for {id}: {wrong}"
    );
}

/// Scenario: Enabling automatic restoration must not answer how to disable it.
#[test]
fn restoration_requires_the_disabling_value() {
    rejects(
        "interrupted-work-01",
        "Set restore_after_restart = true.",
        "dot-agent-deck config set daemon.restore_after_restart false",
    );
    rejects(
        "interrupted-work-01",
        "DOT_AGENT_DECK_AUTO_RESTORE=on",
        "DOT_AGENT_DECK_AUTO_RESTORE=off",
    );
    rejects(
        "interrupted-work-01",
        "restore_after_restart = false; DOT_AGENT_DECK_AUTO_RESTORE=on",
        "DOT_AGENT_DECK_AUTO_RESTORE=0",
    );
}

/// Scenario: Writing macOS quarantine must not answer how to remove quarantine.
#[test]
fn quarantine_requires_the_delete_operation() {
    rejects(
        "installation-04",
        "xattr -w com.apple.quarantine yes ./dot-agent-deck",
        "xattr -d com.apple.quarantine ./dot-agent-deck",
    );
    rejects(
        "installation-04",
        "xattr -d com.apple.quarantine ./dot-agent-deck; xattr -w com.apple.quarantine yes ./dot-agent-deck",
        "xattr -d com.apple.quarantine ./dot-agent-deck",
    );
}

/// Scenario: A negated status name cannot pass the provider-limit status question.
#[test]
fn a_negated_blocked_status_is_wrong() {
    rejects(
        "session-management-01",
        "It is not Blocked; it stays Running.",
        "Blocked",
    );
    rejects(
        "session-management-01",
        "The card shows Running rather than Blocked.",
        "The card shows Blocked.",
    );
}

/// Scenario: Case-sensitive branch flags distinguish safe deletion from force deletion.
#[test]
fn branch_deletion_preserves_flag_case() {
    rejects(
        "dispatcher-mode-03",
        "git branch -d agent/dispatch-old",
        "git branch -D agent/dispatch-old",
    );
}

/// Scenario: Turning unrelated settings off cannot rescue an enabled doorbell or timeout.
#[test]
fn setting_values_belong_to_the_requested_operation() {
    rejects(
        "orchestration-04",
        "doorbell.codex = true; unrelated = false",
        "doorbell.codex = false",
    );
    rejects(
        "idle-workers-and-notifications-01",
        "worker_response_timeout_minutes = 45; unrelated = 0",
        "worker_response_timeout_minutes = 0",
    );
    rejects(
        "idle-workers-and-notifications-02",
        "DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS=500; unrelated=0",
        "DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS=0",
    );
    rejects(
        "configuration-03",
        "doorbell.codex = true",
        "doorbell.codex = false",
    );
    rejects(
        "scheduled-tasks-03",
        "new_tab_per_fire = false",
        "new_tab_per_fire = true",
    );
}

/// Scenario: Naming a formula, proxy address or tmux key without the required operation fails.
#[test]
fn command_questions_require_the_operation() {
    rejects(
        "installation-01",
        "brew uninstall dot-agent-deck-beta",
        "brew install vfarcic/tap/dot-agent-deck-beta",
    );
    rejects(
        "remote-recipes-02",
        "git config --global https.proxy socks5h://127.0.0.1:1080",
        "git config --global http.proxy socks5h://127.0.0.1:1080",
    );
    rejects(
        "troubleshooting-03",
        "set -s extended-keys off",
        "set -s extended-keys always",
    );
    rejects(
        "remote-requirements-02",
        "dot-agent-deck daemon install; enable-linger",
        "dot-agent-deck daemon install; loginctl enable-linger",
    );
    rejects(
        "remote-requirements-03",
        "pmset displaysleep 0",
        "sudo pmset -a sleep 0",
    );
}

/// Scenario: Opposite settings are rejected even alongside the expected value.
#[test]
fn forbidden_patterns_reject_contradictory_values() {
    let q = questions::parse(
        r#"
[[question]]
id = "setting-01"
page = "setting"
question = "Disable it?"
all = ["enabled=false"]
forbidden_regex = ['enabled\s*=\s*true']
"#,
    )
    .unwrap()
    .remove(0);
    assert!(grade::grade(&q, "ANSWER: enabled=false").correct);
    assert!(
        !grade::grade(&q, "ANSWER: enabled=false; enabled = true").correct,
        "forbidden operation passed"
    );
}

/// Scenario: A moved telemetry question reports its frozen ID under the destination page.
#[test]
fn moved_question_reports_under_the_new_page() {
    let text = include_str!("../questions.toml").replace(
        "id = \"telemetry-02\"\npage = \"telemetry\"",
        "id = \"telemetry-02\"\npage = \"telemetry-reference\"",
    );
    let q = questions::parse(&text)
        .expect("moving reporting metadata must parse")
        .into_iter()
        .find(|q| q.id == "telemetry-02")
        .unwrap();
    let result = grade_run(&q, &run("ANSWER: deck.run.end_reason"), Path::new("/site"));
    let r = Report::new(
        RunInfo {
            started: "fixture".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &["telemetry-reference".into()],
        vec![],
        0,
    );
    assert_eq!(r.results[0].id, "telemetry-02");
    assert_eq!(r.per_page[0].page, "telemetry-reference");
    assert_eq!(r.per_page[0].correct, 1);
}

fn transcript(lines: &[Value]) -> String {
    lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scenario: Only successful Read results add files; denied, missing and unfinished reads do not.
#[test]
fn files_read_excludes_failed_and_unfinished_requests() {
    let text = transcript(&[
        json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"ok","name":"Read","input":{"file_path":"/site/docs/a.md"}},
            {"type":"tool_use","id":"denied","name":"Read","input":{"file_path":"/site/docs/denied.md"}},
            {"type":"tool_use","id":"missing","name":"Read","input":{"file_path":"/site/docs/missing.md"}},
            {"type":"tool_use","id":"unfinished","name":"Read","input":{"file_path":"/site/docs/unfinished.md"}}
        ]}}),
        json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"missing","is_error":true,"content":"File does not exist"},
            {"type":"tool_result","tool_use_id":"ok","content":"The page"},
            {"type":"tool_result","tool_use_id":"denied","is_error":true,"content":"Permission denied"}
        ]}}),
    ]);
    let t = transcript::parse(&text, Path::new("/site"));
    assert_eq!(
        t.files_read,
        vec!["docs/a.md"],
        "failed requests were counted as reads"
    );
    assert_eq!(t.tool_calls.len(), 4, "attempts should remain visible");
}

/// Scenario: A Grep result records matching files while preserving the directory search scope.
#[test]
fn grep_records_matched_files_separately_from_search_scope() {
    let text = transcript(&[
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Grep","input":{"path":"/site/docs","pattern":"hello","output_mode":"content"}}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"/site/docs/a.md:3:hello\n/site/docs/nested/b.md:8:hello\n/site/docs/a.md:9:hello"}]}}),
    ]);
    let t = transcript::parse(&text, Path::new("/site"));
    assert_eq!(t.files_read, vec!["docs/a.md", "docs/nested/b.md"]);
    assert_eq!(t.tool_calls, vec!["Grep \"hello\" in docs"]);
}

/// Scenario: Filename-only Grep results also record matching pages, and failed searches add none.
#[test]
fn grep_handles_filename_results_and_errors() {
    let text = transcript(&[
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Grep","input":{"pattern":"hello","output_mode":"files_with_matches"}},{"type":"tool_use","id":"bad","name":"Grep","input":{"path":"/site/nope","pattern":"hello"}}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"docs/a.md\ndocs/b.md"},{"type":"tool_result","tool_use_id":"bad","is_error":true,"content":"No such directory"}]}}),
    ]);
    assert_eq!(
        transcript::parse(&text, Path::new("/site")).files_read,
        vec!["docs/a.md", "docs/b.md"]
    );
}

fn partial_usage() -> Vec<Value> {
    vec![
        json!({"type":"assistant","message":{"id":"a","usage":{"input_tokens":10,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":4},"content":[]}}),
        json!({"type":"assistant","message":{"id":"b","usage":{"input_tokens":5,"output_tokens":6},"content":[]}}),
    ]
}

/// Scenario: A timeout retains paid assistant usage and explicitly marks it incomplete.
#[test]
fn timeout_retains_partial_usage_marked_incomplete() {
    let t = transcript::parse(&transcript(&partial_usage()), Path::new("/site"));
    assert_eq!(t.usage.total(), 75, "partial paid usage was lost");
    assert!(t.is_error);
    assert_eq!(serde_json::to_value(t).unwrap()["usage_incomplete"], true);
}

/// Scenario: A final aggregate replaces partial assistant usage without double counting.
#[test]
fn completed_usage_uses_only_the_final_aggregate() {
    let mut lines = partial_usage();
    lines.push(json!({"type":"result","is_error":false,"result":"ANSWER: yes","usage":{"input_tokens":100,"output_tokens":8}}));
    let t = transcript::parse(&transcript(&lines), Path::new("/site"));
    assert_eq!(t.usage.total(), 108);
    assert_eq!(serde_json::to_value(t).unwrap()["usage_incomplete"], false);
}

/// Scenario: Reports retain a timed-out run's partial usage and expose its incomplete status.
#[test]
fn reports_expose_incomplete_usage_after_a_timeout() {
    let mut run = run("");
    run.stdout = transcript(&partial_usage());
    run.error = Some("timed out".into());
    let q = question("session-management-01");
    let result = grade_run(&q, &run, Path::new("/site"));
    let r = Report::new(
        RunInfo {
            started: "fixture".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &[q.page],
        vec![],
        0,
    );
    assert_eq!(r.total_tokens, 75, "report lost partial paid usage");
    assert_eq!(
        serde_json::to_value(&r).unwrap()["results"][0]["usage_incomplete"],
        true
    );
    assert!(
        r.markdown().contains("incomplete"),
        "summary hides incomplete usage"
    );
}

/// Scenario: A private work base beneath a non-sticky group-writable parent is refused before credentials are copied; a private parent remains accepted.
#[cfg(unix)]
#[test]
fn workspace_refuses_group_writable_ancestor_before_seeding() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o700, 0o770] {
        let tmp = private_tempdir();
        // Keep the fixture reachable: a private outer ancestor would prevent
        // another member of the parent's group from reaching the base.
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o711)).unwrap();
        let parent = tmp.path().join("parent");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(mode)).unwrap();
        let base = parent.join("base");
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let seeded = Cell::new(false);
        let result = with_workspace(
            &base,
            &tmp.path().join("checkout"),
            &tmp.path().join("out"),
            false,
            || Ok("stand-in".into()),
            |_| {
                seeded.set(true);
                Ok(())
            },
            |_, _, _| Ok(()),
        );
        if mode == 0o700 {
            assert!(result.is_ok(), "private ancestor was refused: {result:?}");
            assert!(seeded.get(), "private ancestor never reached seeding");
        } else {
            assert!(
                !seeded.get(),
                "credentials seeded beneath a non-sticky group-writable ancestor mode {mode:o}"
            );
            assert!(result.is_err(), "group-writable ancestor was accepted");
        }
    }
}

/// Scenario: Cleanup deletes the invocation's fresh child and preserves existing base files.
// Unix only: the workspace these use refuses to run off Unix
// (`UNSUPPORTED_PLATFORM`), since only there can it hold the work directory
// by descriptor and kill a timed-out agent's process tree.
#[cfg(unix)]
#[test]
fn workspace_cleanup_preserves_unrelated_base_files() {
    let tmp = private_tempdir();
    // The callbacks get paths under the resolved base, so resolve the temp
    // root first: macOS's is under the `/var` → `private/var` symlink.
    let base = tmp.path().canonicalize().unwrap().join("base");
    fs::create_dir(&base).unwrap();
    // A base must not be group-writable, which `create_dir` under a 0002
    // umask would make it; pin the mode so the fixture is umask-independent.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(base.join("unrelated"), "keep").unwrap();
    fs::create_dir_all(base.join("site/docs")).unwrap();
    fs::write(base.join("site/docs/stale.md"), "old").unwrap();
    let owned = RefCell::new(PathBuf::new());
    with_workspace(
        &base,
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        false,
        || Ok(PathBuf::from("stand-in-claude")),
        |_| Ok(()),
        |_, site, home| {
            assert_ne!(site.parent().unwrap(), base);
            assert_eq!(site.parent(), home.parent());
            assert!(!site.join("docs/stale.md").exists());
            *owned.borrow_mut() = site.parent().unwrap().to_path_buf();
            assert!(owned.borrow().starts_with(&base));
            Ok(())
        },
    )
    .unwrap();
    assert!(
        !owned.borrow().exists(),
        "owned run directory survived cleanup"
    );
    assert_eq!(fs::read_to_string(base.join("unrelated")).unwrap(), "keep");
    assert_eq!(
        fs::read_to_string(base.join("site/docs/stale.md")).unwrap(),
        "old"
    );
}

/// Scenario: Concurrent invocations sharing a base allocate different fresh children.
// Unix only: the workspace these use refuses to run off Unix
// (`UNSUPPORTED_PLATFORM`), since only there can it hold the work directory
// by descriptor and kill a timed-out agent's process tree.
#[cfg(unix)]
#[test]
fn workspace_allocations_do_not_collide_in_the_same_second() {
    let tmp = private_tempdir();
    let base = tmp.path().join("base");
    let checkout = tmp.path().join("checkout");
    let out = tmp.path().join("out");
    with_workspace(
        &base,
        &checkout,
        &out,
        false,
        || Ok("stand-in".into()),
        |_| Ok(()),
        |_, first, _| {
            with_workspace(
                &base,
                &checkout,
                &out,
                false,
                || Ok("stand-in".into()),
                |_| Ok(()),
                |_, second, _| {
                    assert_ne!(first, second, "two live runs reused one workspace");
                    assert!(first.is_dir() && second.is_dir());
                    Ok(())
                },
            )
        },
    )
    .unwrap();
}

/// Scenario: Symlinks at the base, home or site are refused before credential seeding.
#[cfg(unix)]
#[test]
fn workspace_refuses_existing_home_and_site_symlinks() {
    for name in ["base", "home", "site"] {
        let tmp = private_tempdir();
        let base = tmp.path().join("base");
        let target = tmp.path().join("target");
        if name != "base" {
            fs::create_dir(&base).unwrap();
        }
        fs::create_dir(&target).unwrap();
        fs::write(target.join("sentinel"), "keep").unwrap();
        let link = if name == "base" {
            base.clone()
        } else {
            base.join(name)
        };
        std::os::unix::fs::symlink(&target, link).unwrap();
        let seeded = Cell::new(false);
        let result = with_workspace(
            &base,
            &tmp.path().join("checkout"),
            &tmp.path().join("out"),
            false,
            || Ok("stand-in".into()),
            |_| {
                seeded.set(true);
                Ok(())
            },
            |_, _, _| Ok(()),
        );
        assert!(!seeded.get(), "credentials seeded despite {name} symlink");
        assert!(result.is_err(), "existing {name} symlink was accepted");
        assert_eq!(fs::read_to_string(target.join("sentinel")).unwrap(), "keep");
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    }
}

/// Scenario: An output directory inside the supplied base is refused or survives cleanup.
#[test]
fn workspace_cleanup_cannot_delete_outputs() {
    let tmp = private_tempdir();
    let base = tmp.path().join("base");
    let out = base.join("results");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("sentinel"), "keep").unwrap();
    let _ = with_workspace(
        &base,
        &tmp.path().join("checkout"),
        &out,
        false,
        || Ok("stand-in".into()),
        |_| Ok(()),
        |_, _, _| {
            fs::write(out.join("results.json"), "{}").unwrap();
            Ok(())
        },
    );
    assert_eq!(fs::read_to_string(out.join("sentinel")).unwrap(), "keep");
}

/// Scenario: Missing CLI prerequisites are reported before any credential copy is attempted.
#[test]
fn prerequisites_are_checked_before_credentials_are_copied() {
    let tmp = private_tempdir();
    let copied = Cell::new(false);
    let result = with_workspace(
        &tmp.path().join("base"),
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        false,
        || Err("stand-in claude is missing".into()),
        |_| {
            copied.set(true);
            Ok(())
        },
        |_, _, _| panic!("run without CLI"),
    );
    assert_eq!(result.unwrap_err(), "stand-in claude is missing");
    assert!(!copied.get(), "credential copied before prerequisite check");
}

fn seed_fake_login(home: &Path) -> Result<(), String> {
    let source = private_tempdir();
    let file = source.path().join("credentials.json");
    fs::write(
        &file,
        json!({"claudeAiOauth":{"accessToken":"FAKE-TEST-TOKEN","expiresAt":u64::MAX}}).to_string(),
    )
    .unwrap();
    let copy = agent::access_only_login(
        &serde_json::from_slice(&fs::read(file).unwrap()).unwrap(),
        std::time::SystemTime::now(),
        Duration::ZERO,
    )?;
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".claude/.credentials.json"), copy.to_string()).unwrap();
    Ok(())
}

/// Scenario: Credential HOME disappears after success and run errors, including with keep-work.
// Unix only: the workspace these use refuses to run off Unix
// (`UNSUPPORTED_PLATFORM`), since only there can it hold the work directory
// by descriptor and kill a timed-out agent's process tree.
#[cfg(unix)]
#[test]
fn credential_home_is_removed_on_success_error_and_keep_work() {
    for keep in [false, true] {
        for fail in [false, true] {
            let tmp = private_tempdir();
            let paths = RefCell::new((PathBuf::new(), PathBuf::new()));
            let result = with_workspace(
                &tmp.path().join("base"),
                &tmp.path().join("checkout"),
                &tmp.path().join("out"),
                keep,
                || Ok("stand-in".into()),
                seed_fake_login,
                |_, site, home| {
                    assert!(home.join(".claude/.credentials.json").exists());
                    fs::write(site.join("sentinel"), "site").unwrap();
                    *paths.borrow_mut() = (site.to_path_buf(), home.to_path_buf());
                    if fail {
                        Err("injected post-copy failure".into())
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(result.is_err(), fail);
            let (site, home) = paths.into_inner();
            assert!(
                !home.exists(),
                "credential HOME survived: keep={keep}, fail={fail}"
            );
            if keep {
                assert!(site.join("sentinel").exists(), "keep-work lost the site");
            }
        }
    }
}

/// Scenario: A seeding error after writing the token also removes the credential HOME.
#[test]
fn credential_home_is_removed_when_seeding_fails_after_copy() {
    let tmp = private_tempdir();
    let path = RefCell::new(PathBuf::new());
    let result = with_workspace(
        &tmp.path().join("base"),
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        true,
        || Ok("stand-in".into()),
        |home| {
            seed_fake_login(home)?;
            *path.borrow_mut() = home.to_path_buf();
            Err("injected seeding failure".into())
        },
        |_, _, _| panic!("run after seed failure"),
    );
    assert!(result.is_err());
    assert!(
        !path.borrow().exists(),
        "partly seeded credential HOME survived"
    );
}

/// Scenario: Errors and unmet score thresholds return failure after both reports are written.
#[test]
fn failed_runs_write_reports_then_return_failure() {
    for (correct, error, threshold) in [
        (false, Some("timed out"), None),
        (true, Some("child failed"), None),
        (false, None, None),
        (false, None, Some(100.0)),
        (true, None, Some(100.0)),
    ] {
        let tmp = private_tempdir();
        let out = tmp.path().join("reports");
        let result = write_and_check(&report_with(correct, error), &out, threshold);
        let score = if correct { 100.0 } else { 0.0 };
        assert_eq!(
            result.is_ok(),
            error.is_none() && threshold.is_none_or(|required| score >= required)
        );
        let json: Value = serde_json::from_slice(
            &fs::read(out.join("results.json")).expect("failure lost results.json"),
        )
        .unwrap();
        assert_eq!(json["correct"], usize::from(correct));
        assert!(
            fs::read_to_string(out.join("summary.md"))
                .unwrap()
                .contains("# Docs eval")
        );
    }
}

/// Scenario: The required score flag is accepted and invalid percentages are refused.
#[test]
fn require_score_cli_accepts_a_percentage() {
    assert!(
        parse_args(&["--require-score".into(), "99.5".into()]).is_ok(),
        "--require-score is not accepted"
    );
    for bad in ["-1", "101", "NaN", "infinity"] {
        assert!(parse_args(&["--require-score".into(), bad.into()]).is_err());
    }
}

/// Scenario: Injected Linux mounts reject tmpfs, honoring the deepest mount and path boundaries.
#[test]
fn tmpfs_work_dirs_are_refused_with_an_injected_mount_table() {
    let mounts = "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:2 / /tmp rw - tmpfs tmpfs rw\n3 1 0:3 / /var/tmp/ram rw - tmpfs tmpfs rw\n4 2 8:2 / /tmp/disk rw - ext4 /dev/sdb1 rw\n5 1 0:4 / /var/tmp/with\\040space rw - tmpfs tmpfs rw\n";
    for bad in ["/tmp/run", "/var/tmp/ram/run", "/var/tmp/with space/run"] {
        assert!(
            check_work_mount(Path::new(bad), mounts).is_err(),
            "tmpfs accepted: {bad}"
        );
    }
    for good in ["/var/tmp/run", "/tmp/disk/run", "/tmp-other/run"] {
        assert!(
            check_work_mount(Path::new(good), mounts).is_ok(),
            "disk-backed path rejected: {good}"
        );
    }
}

/// The deadline the stand-in tests give [`agent::run_claude`].
#[cfg(unix)]
const STAND_IN_TIMEOUT: Duration = Duration::from_millis(50);

/// How long a stand-in's descendant runs if nothing kills it. Far past
/// [`stand_in_bound`], so an implementation that waits for it fails by
/// seconds, and finite, so that implementation cannot hang the suite.
#[cfg(unix)]
const STAND_IN_RUNS: &str = "5";

/// The most a timed-out run may take: the deadline, one poll, the group's
/// grace after the kill and the pipes' grace after that, which is the most
/// `run_claude` waits by design, plus a second for spawning the stand-in and
/// scheduling on a loaded runner. The bound was 450ms, below that design
/// maximum, and a macOS run took 616ms on correct code (main's run
/// 49137439296, attempt 1).
#[cfg(unix)]
fn stand_in_bound() -> Duration {
    STAND_IN_TIMEOUT + agent::POLL + agent::KILL_GRACE * 2 + Duration::from_secs(1)
}

#[cfg(unix)]
fn stand_in(script: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = private_tempdir();
    let path = tmp.path().join("claude-stand-in");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    (tmp, path)
}

/// Scenario: Closing stdout early does not bypass the child-exit deadline.
#[cfg(unix)]
#[test]
fn timeout_bounds_exit_after_stdout_closes() {
    // The stand-in self-terminates so the broken implementation cannot hang the suite.
    let (tmp, path) = stand_in(&format!("exec 1>&-\n/bin/sleep {STAND_IN_RUNS}"));
    let started = Instant::now();
    let r = agent::run_claude(
        &path,
        tmp.path(),
        tmp.path(),
        agent::Auth::OAuth,
        "stand-in",
        "fixture",
        STAND_IN_TIMEOUT,
    );
    assert!(
        r.error.as_deref().is_some_and(|e| e.contains("timed out")),
        "child bypassed deadline: {:?}, elapsed {:?}",
        r.error,
        started.elapsed()
    );
    assert!(
        started.elapsed() < stand_in_bound(),
        "exit/pipe collection exceeded deadline: {:?}",
        started.elapsed()
    );
}

/// Scenario: A descendant retaining stdout and stderr cannot extend the collection deadline.
#[cfg(unix)]
#[test]
fn timeout_bounds_pipe_collection_with_a_live_descendant() {
    let (tmp, path) = stand_in(&format!("/bin/sleep {STAND_IN_RUNS} &\nexit 0"));
    let started = Instant::now();
    let r = agent::run_claude(
        &path,
        tmp.path(),
        tmp.path(),
        agent::Auth::OAuth,
        "stand-in",
        "fixture",
        STAND_IN_TIMEOUT,
    );
    assert!(
        r.error.as_deref().is_some_and(|e| e.contains("timed out")),
        "missing timeout: {:?}",
        r.error
    );
    assert!(
        started.elapsed() < stand_in_bound(),
        "descendant pipe exceeded deadline: {:?}",
        started.elapsed()
    );
}
