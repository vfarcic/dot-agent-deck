//! `scripts/ci-unacquired-runners.sh` decides whether a CI or Release attempt
//! failed only because GitHub never gave a job a runner. On that answer
//! `rerun-unacquired.yml` reruns the run, so a wrong `UNACQUIRED_ONLY` would
//! rerun a real red away. These tests run
//! the script under `bash` against a fake `gh` that serves canned API pages
//! from a temporary directory: no network, no token.
//!
//! The last tests read the workflows and the script, and fail when the pieces
//! that must agree drift apart: the rerun bounds, the aggregate jobs naming
//! real jobs, the Release needs map matching release.yml, and the rerun
//! workflow sending no message of its own. They also run the rerun workflow's
//! own loop against a fake `gh` and a fake classifier (issue #2878).
//!
//! Unix-only, like `release_channel_vars`: the script is bash, and its callers
//! are Ubuntu jobs.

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
    repo_root().join("scripts/ci-unacquired-runners.sh")
}

/// A stand-in for `gh api`: it serves `jobs.json` for the attempt's jobs URL
/// and `ann-<id>.json` for a check run's annotations, applying `--jq` with the
/// real `jq` to every JSON document in the file (several documents stand for
/// several pages of `--paginate`). A missing file is an API error. Every URL
/// it is asked for is appended to `calls`.
const FAKE_GH: &str = r#"#!/usr/bin/env bash
url=""; expr="."
while [ $# -gt 0 ]; do
  case "$1" in
    api|--paginate) ;;
    --jq) shift; expr="$1" ;;
    *) url="$1" ;;
  esac
  shift
done
echo "$url" >> "$FAKE_GH_DIR/calls"
case "$url" in
  */attempts/*/jobs\?per_page=100) f="$FAKE_GH_DIR/jobs.json" ;;
  */check-runs/*/annotations) id="${url%/annotations}"; f="$FAKE_GH_DIR/ann-${id##*/}.json" ;;
  *) echo "fake gh: unexpected URL $url" >&2; exit 1 ;;
esac
[ -f "$f" ] || { echo "fake gh: HTTP 502 for $url" >&2; exit 1; }
jq -r "$expr" "$f"
"#;

const NOT_ACQUIRED: &str =
    "The job was not acquired by Runner of type hosted even after multiple attempts";

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        let gh = dir.path().join("bin/gh");
        fs::write(&gh, FAKE_GH).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        Fake { dir }
    }

    /// One page per element of `pages`, each a list of jobs.
    fn jobs(&self, pages: &[Vec<serde_json::Value>]) -> &Self {
        let text: String = pages
            .iter()
            .map(|jobs| {
                serde_json::json!({ "total_count": jobs.len(), "jobs": jobs }).to_string() + "\n"
            })
            .collect();
        fs::write(self.dir.path().join("jobs.json"), text).unwrap();
        self
    }

    fn annotations(&self, id: u64, notes: &[(&str, &str)]) -> &Self {
        let list: Vec<_> = notes
            .iter()
            .map(|(title, message)| serde_json::json!({ "title": title, "message": message }))
            .collect();
        fs::write(
            self.dir.path().join(format!("ann-{id}.json")),
            serde_json::Value::Array(list).to_string(),
        )
        .unwrap();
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
            .output()
            .expect("bash runs")
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default()
    }
}

fn job(
    id: u64,
    name: &str,
    status: &str,
    conclusion: Option<&str>,
    runner: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "status": status,
        "conclusion": conclusion,
        "runner_name": runner,
        "check_run_url": format!("https://api.github.com/repos/owner/repo/check-runs/{id}"),
    })
}

fn passed(id: u64, name: &str) -> serde_json::Value {
    job(id, name, "completed", Some("success"), "GitHub Actions 1")
}

fn unacquired(id: u64, name: &str) -> serde_json::Value {
    job(id, name, "completed", Some("cancelled"), "")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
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
        assert!(
            ok,
            "{tool} is needed to test scripts/ci-unacquired-runners.sh"
        );
    }
}

/// The 2026-11-16 shape: jobs that never got a runner, an aggregate red over
/// one of them, every other job passed or skipped, and a job still running.
#[test]
fn ci_unacquired_001_jobs_that_never_got_a_runner_are_the_only_failure() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![
        passed(1, "changes"),
        unacquired(2, "build-macos"),
        unacquired(3, "test"),
        passed(4, "clippy"),
        job(5, "build", "completed", Some("failure"), "GitHub Actions 2"),
        job(6, "build-windows", "completed", Some("skipped"), ""),
        job(7, "cross-version", "in_progress", None, "GitHub Actions 3"),
    ]])
    .annotations(2, &[("", NOT_ACQUIRED)])
    .annotations(
        3,
        &[("", NOT_ACQUIRED), ("", "Due to capacity constraints, …")],
    );
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(0), "stdout: {}", stdout(&out));
    assert_eq!(stdout(&out), "UNACQUIRED_ONLY build-macos,test");
    assert!(
        fake.calls()
            .contains("repos/owner/repo/actions/runs/123/attempts/1/jobs?per_page=100"),
        "asked for the wrong attempt: {}",
        fake.calls()
    );
}

#[test]
fn ci_unacquired_002_a_real_failure_beside_them_is_other() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![
        unacquired(2, "build-macos"),
        job(
            3,
            "e2e (2)",
            "completed",
            Some("failure"),
            "GitHub Actions 1",
        ),
        job(
            4,
            "e2e-deterministic",
            "completed",
            Some("failure"),
            "GitHub Actions 2",
        ),
    ]])
    .annotations(2, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "OTHER e2e (2)=failure");
}

#[test]
fn ci_unacquired_003_a_job_cancelled_after_a_runner_took_it_is_other() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![job(
        2,
        "build-macos",
        "completed",
        Some("cancelled"),
        "GitHub Actions 9",
    )]])
    .annotations(2, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "OTHER build-macos=cancelled");
}

/// A queued job cancelled for another reason, or a GitHub rewording of the
/// annotation, gives the old behaviour rather than a rerun.
#[test]
fn ci_unacquired_004_no_runner_without_the_annotation_is_other() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![unacquired(2, "build-macos")]])
        .annotations(2, &[("", "The operation was canceled.")]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "OTHER build-macos=cancelled");
}

#[test]
fn ci_unacquired_005_an_unreadable_run_or_annotation_is_exit_2() {
    tools_present();
    let fake = Fake::new();
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(2), "no jobs page: {}", stdout(&out));

    fake.jobs(&[vec![unacquired(2, "build-macos")]]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "no annotations: {}",
        stdout(&out)
    );
    assert!(stdout(&out).starts_with("OTHER "), "{}", stdout(&out));

    let out = fake.run(&["12x", "1"]);
    assert_eq!(out.status.code(), Some(2), "a run id that is not a number");
}

/// A failure on a later page of `--paginate` still counts.
#[test]
fn ci_unacquired_006_every_page_of_jobs_is_read() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[
        vec![unacquired(2, "build-macos"), passed(3, "fmt")],
        vec![job(
            4,
            "security",
            "completed",
            Some("failure"),
            "GitHub Actions 1",
        )],
    ])
    .annotations(2, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "OTHER security=failure");
}

/// Only an aggregate red, or nothing red at all, is not a capacity failure.
/// And `build-windows` and `build-macos` are not aggregates: they build and
/// test, so a red one is a real red.
#[test]
fn ci_unacquired_007_aggregates_alone_and_the_platform_builds_are_other() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![job(
        5,
        "build",
        "completed",
        Some("failure"),
        "GitHub Actions 2",
    )]]);
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1));

    fake.jobs(&[vec![passed(1, "build")]]);
    assert_eq!(fake.run(&["123", "1"]).status.code(), Some(1));

    for platform in ["build-windows", "build-macos"] {
        fake.jobs(&[vec![
            unacquired(2, "fmt"),
            job(
                6,
                platform,
                "completed",
                Some("failure"),
                "GitHub Actions 4",
            ),
        ]])
        .annotations(2, &[("", NOT_ACQUIRED)]);
        let out = fake.run(&["123", "1"]);
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(stdout(&out), format!("OTHER {platform}=failure"));
    }
}

fn read(rel: &str) -> String {
    fs::read_to_string(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// The bound and the aggregates have to match across the workflows and the
/// script, and the rerun workflow sends no message: since issue #2897 a red it
/// does not clear reaches the maintainer through `main-red-backstop.yml`, once
/// per red stretch, rather than as an alert on every attempt.
#[test]
fn ci_unacquired_009_the_workflows_and_the_script_agree() {
    let rerun = read(".github/workflows/rerun-unacquired.yml");
    let ci = read(".github/workflows/ci.yml");
    let sh = read("scripts/ci-unacquired-runners.sh");

    assert!(
        rerun.contains("github.event.workflow_run.run_attempt == 1"),
        "rerun-unacquired.yml no longer starts from attempt 1 alone"
    );
    assert!(
        rerun.contains("CI) reruns=1 ;;") && rerun.contains("Release) reruns=3 ;;"),
        "rerun-unacquired.yml lost its bounds: one rerun for CI, three for a release"
    );
    assert!(
        rerun.contains("scripts/ci-unacquired-runners.sh \"$RUN_ID\" \"$attempt\" \"$WORKFLOW\""),
        "rerun-unacquired.yml no longer asks the script"
    );
    assert!(
        rerun.contains("workflows: [CI, Release]"),
        "rerun-unacquired.yml no longer follows both CI and Release runs"
    );
    for (name, text) in [("rerun-unacquired.yml", &rerun), ("ci.yml", &ci)] {
        let code: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("notify.sh") && !code.contains("TELEGRAM_"),
            "{name} sends a Telegram message again; a red main reaches the maintainer \
             through main-red-backstop.yml (issue #2897)"
        );
    }
    let aggregates = sh
        .lines()
        .find_map(|l| {
            l.strip_prefix("AGGREGATES='")
                .and_then(|r| r.strip_suffix('\''))
        })
        .expect("the script defines AGGREGATES");
    let aggregates: Vec<String> =
        serde_json::from_str(aggregates).expect("AGGREGATES is a JSON list");
    for name in aggregates {
        let block = job_block(&ci, &name)
            .unwrap_or_else(|| panic!("AGGREGATES names `{name}`, which is not a job in ci.yml"));
        let code: Vec<&str> = block
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect();
        let runs = code
            .iter()
            .filter(|l| l.trim_start().starts_with("run:") || l.trim_start().starts_with("- run:"))
            .count();
        assert!(
            runs == 1
                && code
                    .iter()
                    .any(|l| l.contains("NEEDS_JSON: ${{ toJSON(needs) }}"))
                && !code
                    .iter()
                    .any(|l| l.contains("uses:") || l.contains("cargo")),
            "`{name}` is in AGGREGATES but is no longer a job whose one step only reads `needs`"
        );
    }
}

/// The lines of one top-level job in ci.yml, up to the next job.
fn job_block(ci: &str, name: &str) -> Option<String> {
    let header = format!("  {name}:");
    let mut lines = ci.lines().skip_while(|l| *l != header);
    lines.next()?;
    let is_job = |l: &&str| {
        l.len() > 2 && l.starts_with("  ") && !l[2..].starts_with([' ', '#']) && l.ends_with(':')
    };
    Some(
        lines
            .take_while(|l| !is_job(l))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

// ---- Release runs (issue #2878) ----

fn release_job(id: u64, name: &str, conclusion: &str) -> serde_json::Value {
    let runner = if conclusion == "skipped" {
        ""
    } else {
        "GitHub Actions 7"
    };
    job(id, name, "completed", Some(conclusion), runner)
}

/// v0.52.4's run 50098338984, attempt 1: a CLI build and the macOS bundle leg
/// never got a runner, and `desktop-sign`, which needs that leg, failed for
/// want of an app. The CI rule calls that OTHER; the Release rule reruns it.
#[test]
fn ci_unacquired_010_a_release_job_that_needs_an_unacquired_one_is_rerun_with_it() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![
        passed(1, "prepare"),
        passed(
            2,
            "build (x86_64-unknown-linux-gnu, ubuntu-latest, linux-amd64, false)",
        ),
        unacquired(
            3,
            "build (x86_64-apple-darwin, macos-latest, darwin-amd64, false)",
        ),
        unacquired(
            4,
            "desktop-bundle (aarch64-apple-darwin, macos-latest, macos-arm64, app)",
        ),
        passed(
            5,
            "desktop-bundle (x86_64-unknown-linux-gnu, ubuntu-latest, linux-amd64, deb)",
        ),
        release_job(6, "desktop-sign", "failure"),
        release_job(7, "finalize", "skipped"),
        release_job(8, "desktop-publish", "skipped"),
        release_job(9, "attest", "skipped"),
        release_job(10, "publish", "skipped"),
    ]])
    .annotations(3, &[("", NOT_ACQUIRED)])
    .annotations(4, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "1", "Release"]);
    assert_eq!(out.status.code(), Some(0), "stdout: {}", stdout(&out));
    assert_eq!(
        stdout(&out),
        "UNACQUIRED_ONLY build (x86_64-apple-darwin, macos-latest, darwin-amd64, false),\
         desktop-bundle (aarch64-apple-darwin, macos-latest, macos-arm64, app) \
         (downstream: desktop-sign)"
    );
    let out = fake.run(&["123", "1"]);
    assert_eq!(out.status.code(), Some(1), "the CI rule: {}", stdout(&out));
}

/// `desktop-sign` failing beside an unacquired CLI build failed on its own:
/// it does not need the build, so its red is a real one. And the gate in a
/// called workflow, named `publish / publish`, counts through `publish`'s
/// needs.
#[test]
fn ci_unacquired_011_a_release_job_that_does_not_need_it_stays_other() {
    tools_present();
    let fake = Fake::new();
    fake.jobs(&[vec![
        unacquired(
            3,
            "build (x86_64-apple-darwin, macos-latest, darwin-amd64, false)",
        ),
        passed(
            4,
            "desktop-bundle (aarch64-apple-darwin, macos-latest, macos-arm64, app)",
        ),
        release_job(6, "desktop-sign", "failure"),
    ]])
    .annotations(3, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "1", "Release"]);
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    assert_eq!(stdout(&out), "OTHER desktop-sign=failure");

    // v0.52.4 attempt 3's shape under the new graph: `desktop-sign` got no
    // runner, `desktop-publish` uploaded the `.deb`, and the gate refused the
    // draft for want of the `.dmg`.
    fake.jobs(&[vec![
        unacquired(6, "desktop-sign"),
        passed(7, "desktop-publish"),
        passed(8, "attest"),
        release_job(9, "publish / publish", "failure"),
        release_job(10, "publish / docs", "skipped"),
    ]])
    .annotations(6, &[("", NOT_ACQUIRED)]);
    let out = fake.run(&["123", "3", "Release"]);
    assert_eq!(out.status.code(), Some(0), "stdout: {}", stdout(&out));
    assert_eq!(
        stdout(&out),
        "UNACQUIRED_ONLY desktop-sign (downstream: publish / publish)"
    );

    // A failed job with no unacquired job anywhere is OTHER, as for CI.
    fake.jobs(&[vec![release_job(9, "publish / publish", "failure")]]);
    assert_eq!(fake.run(&["123", "1", "Release"]).status.code(), Some(1));

    let out = fake.run(&["123", "1", "Deploy"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an unknown workflow: {}",
        stdout(&out)
    );
}

/// Scenario: reads release.yml's `needs:` for every job and checks the
/// script's RELEASE_NEEDS says the same, so a job added or rewired in the
/// release cannot be judged by a stale graph.
#[test]
fn ci_unacquired_012_release_needs_match_the_workflow() {
    use yaml_rust2::{Yaml, YamlLoader};
    let release = YamlLoader::load_from_str(&read(".github/workflows/release.yml"))
        .expect("release.yml is valid YAML")
        .remove(0);
    let text = |y: &Yaml| y.as_str().unwrap_or_default().to_string();
    let workflow: std::collections::BTreeMap<String, Vec<String>> = release["jobs"]
        .as_hash()
        .expect("jobs")
        .iter()
        .map(|(name, job)| {
            let needs = match &job["needs"] {
                Yaml::Array(list) => list.iter().map(text).collect(),
                Yaml::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            (text(name), needs)
        })
        .collect();
    let sh = read("scripts/ci-unacquired-runners.sh");
    let map = sh
        .lines()
        .find_map(|l| {
            l.strip_prefix("RELEASE_NEEDS='")
                .and_then(|r| r.strip_suffix('\''))
        })
        .expect("the script defines RELEASE_NEEDS");
    let script: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(map).expect("RELEASE_NEEDS is a JSON object of lists");
    assert_eq!(
        script, workflow,
        "scripts/ci-unacquired-runners.sh's RELEASE_NEEDS (left) and release.yml's needs \
         (right) differ"
    );
}

// ---- The rerun workflow's own loop ----

/// The `run:` of rerun-unacquired.yml's one step that reruns.
fn rerun_step() -> String {
    use yaml_rust2::YamlLoader;
    let wf = YamlLoader::load_from_str(&read(".github/workflows/rerun-unacquired.yml"))
        .expect("rerun-unacquired.yml is valid YAML")
        .remove(0);
    wf["jobs"]["rerun"]["steps"]
        .as_vec()
        .expect("steps")
        .iter()
        .find_map(|step| {
            let run = step["run"].as_str()?;
            run.contains("gh run rerun").then(|| run.to_string())
        })
        .expect("a step runs `gh run rerun`")
}

/// Stands in for the classifier: attempt N answers `verdict-N` with exit code
/// `rc-N` (UNACQUIRED_ONLY and 0 when absent).
const FAKE_CLASSIFIER: &str = r#"#!/usr/bin/env bash
echo "classify $*" >> "$FAKE_DIR/calls"
cat "$FAKE_DIR/verdict-$2" 2>/dev/null || echo "UNACQUIRED_ONLY build-macos"
exit "$(cat "$FAKE_DIR/rc-$2" 2>/dev/null || echo 0)"
"#;

/// `gh run rerun` starts the next attempt; `gh api …/runs/<id>` reports the
/// current attempt completed with `conclusion-N` (failure when absent).
const FAKE_RUN_GH: &str = r#"#!/usr/bin/env bash
n="$(cat "$FAKE_DIR/attempt")"
case "$1 $2" in
  "run rerun") echo "rerun $3 $4" >> "$FAKE_DIR/calls"; echo $((n + 1)) > "$FAKE_DIR/attempt" ;;
  api\ *) echo "poll" >> "$FAKE_DIR/calls"; echo "$n completed $(cat "$FAKE_DIR/conclusion-$n" 2>/dev/null || echo failure)" ;;
  *) echo "fake gh: unexpected $*" >&2; exit 1 ;;
esac
"#;

struct Loop {
    dir: tempfile::TempDir,
}

impl Loop {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for (rel, text) in [
            ("bin/gh", FAKE_RUN_GH),
            ("bin/sleep", "#!/usr/bin/env bash\nexit 0\n"),
            ("scripts/ci-unacquired-runners.sh", FAKE_CLASSIFIER),
        ] {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(dir.path().join("attempt"), "1\n").unwrap();
        fs::write(dir.path().join("step.sh"), rerun_step()).unwrap();
        Loop { dir }
    }

    fn set(&self, file: &str, value: &str) -> &Self {
        fs::write(self.dir.path().join(file), value).unwrap();
        self
    }

    fn run(&self, workflow: &str) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg("-e")
            .arg(self.dir.path().join("step.sh"))
            .current_dir(self.dir.path())
            .env("PATH", path)
            .env("FAKE_DIR", self.dir.path())
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("GITHUB_STEP_SUMMARY", self.dir.path().join("summary"))
            .env("GH_TOKEN", "unused")
            .env("RUN_ID", "77")
            .env("ATTEMPT", "1")
            .env("RUN_URL", "https://github.com/owner/repo/actions/runs/77")
            .env("WORKFLOW", workflow)
            .output()
            .expect("bash runs")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn reruns(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.starts_with("rerun "))
            .count()
    }

    fn summary(&self) -> String {
        fs::read_to_string(self.dir.path().join("summary")).unwrap_or_default()
    }
}

/// Scenario: a Release run whose first three attempts each lose a job to a
/// missing runner, and whose fourth succeeds, is rerun three times by one run
/// of the step, which waits for each attempt and ends green. The v0.52.4 run
/// took those three reruns by hand.
#[test]
fn ci_unacquired_013_a_release_is_rerun_until_it_is_green_within_three() {
    let l = Loop::new();
    l.set("conclusion-4", "success");
    let out = l.run("Release");
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(l.reruns(), 3, "{:?}", l.calls());
    assert!(
        l.summary().contains("attempt 4 succeeded"),
        "{}",
        l.summary()
    );
    for attempt in 1..=3 {
        assert!(
            l.calls()
                .contains(&format!("classify 77 {attempt} Release")),
            "{:?}",
            l.calls()
        );
    }
}

/// Scenario: a fourth attempt that still lacks a runner is not rerun again:
/// the step fails with an error naming the run, and the release stays a draft
/// for a person.
#[test]
fn ci_unacquired_014_a_release_out_of_reruns_fails_loudly() {
    let l = Loop::new();
    let out = l.run("Release");
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(l.reruns(), 3);
    assert!(
        stdout(&out).contains(
            "::error title=out of reruns::Release run https://github.com/owner/repo/actions/runs/77"
        ),
        "{}",
        stdout(&out)
    );
}

/// Scenario: a rerun attempt that fails for another reason is left as it is,
/// a CI run gets its one rerun without the step waiting for it, and a first
/// attempt that is not a capacity failure is never rerun.
#[test]
fn ci_unacquired_015_other_reds_and_ci_keep_their_old_behaviour() {
    let l = Loop::new();
    l.set("verdict-2", "OTHER desktop-sign=failure\n")
        .set("rc-2", "1");
    let out = l.run("Release");
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(l.reruns(), 1);
    assert!(l.summary().contains("### Not rerun"), "{}", l.summary());

    let l = Loop::new();
    let out = l.run("CI");
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(l.reruns(), 1);
    assert!(
        !l.calls().iter().any(|c| c == "poll"),
        "the CI rerun is not waited for: {:?}",
        l.calls()
    );

    for workflow in ["CI", "Release"] {
        let l = Loop::new();
        l.set("verdict-1", "OTHER test=failure\n").set("rc-1", "1");
        assert_eq!(l.run(workflow).status.code(), Some(0));
        assert_eq!(l.reruns(), 0, "{workflow}");
    }
}
