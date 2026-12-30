//! PRD #2662: `scripts/release-images.sh`, which publishes a release's two
//! images and its chart, and the two workflows that run it.
//!
//! No pull request can run release.yml, so the parts that decide what happens
//! are run here under `bash` with stand-ins for `gh`, `cosign` and `curl`, and
//! the wiring is read from the workflows. release-images-check.yml runs the
//! builds themselves. Tests only, and Unix only.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use yaml_rust2::{Yaml, YamlLoader};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn workflow(rel: &str) -> Yaml {
    YamlLoader::load_from_str(&read(rel)).unwrap().remove(0)
}

/// Run the script with `stand_ins` (name, bash body) first on `PATH`.
fn script(dir: &Path, args: &[&str], stand_ins: &[(&str, &str)], env: &[(&str, &str)]) -> Output {
    for (name, body) in stand_ins {
        let path = dir.join(name);
        fs::write(&path, format!("#!/usr/bin/env bash\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    Command::new("bash")
        .arg(root().join("scripts/release-images.sh"))
        .args(args)
        .env("PATH", path)
        .env("DIR", dir)
        .env("RETRY_DELAY", "0")
        .env_remove("RELEASE_REGISTRY")
        .envs(env.iter().copied())
        .output()
        .expect("bash runs")
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn complained(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

/// Scenario: asks whether a version is published while `gh` answers with a
/// published release, with GitHub's 404 (a draft or nothing), and with an
/// error. Only the first is `true`, and an error is a failure, never `false`:
/// the job would then push over a published version.
#[test]
fn release_images_001_only_a_404_means_not_published() {
    let dir = tempfile::tempdir().unwrap();
    let ask = |gh: &str| script(dir.path(), &["published", "1.2.3"], &[("gh", gh)], &[]);
    assert_eq!(said(&ask("echo false")), "true");
    let missing = ask("echo 'gh: Not Found (HTTP 404)' >&2; exit 1");
    assert!(missing.status.success());
    assert_eq!(said(&missing), "false");
    let down = ask("echo 'gh: Server Error (HTTP 502)' >&2; exit 1");
    assert_eq!(down.status.code(), Some(1));
    assert_eq!(said(&down), "");
}

/// An `<out>` directory as `push` leaves it.
fn pushed(dir: &Path) -> PathBuf {
    let out = dir.join("out");
    fs::create_dir(&out).unwrap();
    let (d, a, c) = ("d".repeat(64), "a".repeat(64), "c".repeat(64));
    fs::write(
        out.join("subjects.txt"),
        format!(
            "{d}  ghcr.io/vfarcic/dot-agent-deck/deck\n{a}  ghcr.io/vfarcic/dot-agent-deck/agent\n{c}  ghcr.io/vfarcic/charts/dot-agent-deck\n"
        ),
    )
    .unwrap();
    fs::write(
        out.join("platforms.txt"),
        "deck amd64 ghcr.io/vfarcic/dot-agent-deck/deck@sha256:1\nagent arm64 ghcr.io/vfarcic/dot-agent-deck/agent@sha256:2\n",
    )
    .unwrap();
    out
}

/// Stands in for GNU `timeout`, which macOS lacks and the script's Linux
/// runners have: notes the limit and the command, then runs the command.
const TIMEOUT: &str = r#"echo "$*" >> "$DIR/limits"; shift; exec "$@""#;

/// Scenario: signs with a `cosign` that fails twice and then works, and with
/// one that never works. The first signs all three by digest and attaches
/// every SBOM; the second gives up after five tries and fails. Each try is
/// given a limit of 300 seconds.
#[test]
fn release_images_002_signing_is_retried_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let out = pushed(dir.path());
    let out = out.to_str().unwrap();
    // Every try of the last run, which each went through `timeout 300`.
    let tries = || {
        let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
        let limits = fs::read_to_string(dir.path().join("limits")).unwrap_or_default();
        let limited: String = calls
            .lines()
            .map(|call| format!("300 cosign {call}\n"))
            .collect();
        assert_eq!(limits, limited, "each try is given a limit");
        calls
    };
    let flaky = r#"echo "$*" >> "$DIR/calls"; [ "$(wc -l < "$DIR/calls")" -gt 2 ]"#;
    let done = script(
        dir.path(),
        &["sign", "1.2.3", out],
        &[("cosign", flaky), ("timeout", TIMEOUT)],
        &[],
    );
    assert!(done.status.success(), "{}", complained(&done));
    let calls = tries();
    for (repo, c) in [
        ("dot-agent-deck/deck", "d"),
        ("dot-agent-deck/agent", "a"),
        ("charts/dot-agent-deck", "c"),
    ] {
        let want = format!(
            "sign --yes --recursive ghcr.io/vfarcic/{repo}@sha256:{}",
            c.repeat(64)
        );
        assert!(calls.contains(&want), "{want} is not in\n{calls}");
    }
    assert_eq!(
        calls.matches("attest --yes --type spdxjson").count(),
        3,
        "{calls}"
    );

    for file in ["calls", "limits"] {
        fs::remove_file(dir.path().join(file)).unwrap();
    }
    let down = r#"echo "$*" >> "$DIR/calls"; exit 1"#;
    let failed = script(
        dir.path(),
        &["sign", "1.2.3", out],
        &[("cosign", down), ("timeout", TIMEOUT)],
        &[],
    );
    assert_eq!(failed.status.code(), Some(1));
    let calls = tries();
    assert_eq!(calls.lines().count(), 5, "{calls}");
}

/// ghcr.io as somebody with no account sees it: a token, then each manifest's
/// digest, unless the package's name is in `$PRIVATE`.
const REGISTRY: &str = r#"
for last; do :; done
case "$last" in
  *"/token?"*) [ -n "${PRIVATE:-}" ] && [[ "$last" == *"$PRIVATE"* ]] && exit 22; echo '{"token":"t"}' ;;
  */deck/manifests/*) c=d ;;
  */agent/manifests/*) c=a ;;
  */charts/dot-agent-deck/manifests/*) c=c ;;
  *) exit 22 ;;
esac
[ -z "${c:-}" ] || printf 'HTTP/2 200\r\ndocker-content-digest: sha256:%s\r\n' "$(printf "%064d" 0 | tr 0 $c)"
"#;

/// A chart that installs the deck image above and the agent image `$AGENT`.
const HELM: &str = r#"
[ "$1" = template ] || exit 1
echo "image: ghcr.io/vfarcic/dot-agent-deck/deck@sha256:$(printf "%064d" 0 | tr 0 d)"
echo "agent_image = ghcr.io/vfarcic/dot-agent-deck/agent@sha256:$(printf "%064d" 0 | tr 0 "${AGENT:-a}")"
"#;

/// Scenario: reads a release's three packages back. Complete, it prints each
/// with its digest; with one private or never pushed, or with a chart that
/// installs another build's agent image, it refuses and says which.
#[test]
fn release_images_003_the_check_reads_what_a_user_would() {
    let dir = tempfile::tempdir().unwrap();
    let helm = dir.path().join("helm");
    let check = |env: &[(&str, &str)]| {
        let mut all = vec![("HELM", helm.to_str().unwrap())];
        all.extend_from_slice(env);
        script(
            dir.path(),
            &["check", "1.2.3"],
            &[("curl", REGISTRY), ("helm", HELM)],
            &all,
        )
    };
    let whole = check(&[]);
    assert!(whole.status.success(), "{}", complained(&whole));
    let want = format!(
        "ghcr.io/vfarcic/charts/dot-agent-deck:1.2.3 sha256:{}",
        "c".repeat(64)
    );
    assert_eq!(said(&whole).lines().last(), Some(want.as_str()));
    assert_eq!(said(&whole).lines().count(), 3);

    for private in [
        "dot-agent-deck/deck",
        "dot-agent-deck/agent",
        "charts/dot-agent-deck",
    ] {
        let out = check(&[("PRIVATE", private)]);
        assert_eq!(out.status.code(), Some(1), "{private}");
        assert!(
            complained(&out).contains(&format!(
                "{private}:1.2.3 cannot be read without an account"
            )),
            "{}",
            complained(&out)
        );
    }
    let other = check(&[("AGENT", "b")]);
    assert_eq!(other.status.code(), Some(1));
    assert!(
        complained(&other).contains("does not install"),
        "{}",
        complained(&other)
    );
}

fn permissions(job: &Yaml) -> BTreeMap<String, String> {
    job["permissions"]
        .as_hash()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str().unwrap().into(), v.as_str().unwrap().into()))
        .collect()
}

/// Scenario: reads release.yml. `publish` runs only when `images` succeeded.
/// Only `images` may write packages; it takes the
/// `build` job's binaries, compiles nothing, asks first whether the version is
/// published and skips every later step when it is, attests last, and no value
/// reaches a shell as `${{ }}` text. No tag but the version's is pushed.
#[test]
fn release_images_004_the_release_job_is_the_only_one_that_pushes() {
    let release = workflow(".github/workflows/release.yml");
    for (name, job) in release["jobs"].as_hash().unwrap() {
        let writes = permissions(job).contains_key("packages");
        assert_eq!(
            writes,
            name.as_str() == Some("images"),
            "{name:?} and packages"
        );
    }
    let job = &release["jobs"]["images"];
    let want = [
        ("attestations", "write"),
        ("contents", "read"),
        ("id-token", "write"),
        ("packages", "write"),
    ];
    assert_eq!(
        permissions(job),
        want.map(|(k, v)| (k.to_string(), v.to_string())).into()
    );
    let needs: Vec<_> = job["needs"]
        .as_vec()
        .unwrap()
        .iter()
        .filter_map(Yaml::as_str)
        .collect();
    assert_eq!(needs, ["prepare", "build"]);

    let steps = job["steps"].as_vec().unwrap();
    let asks = steps
        .iter()
        .position(|s| s["id"].as_str() == Some("published"))
        .expect("a step asks whether the version is published");
    for step in &steps[asks + 1..] {
        let when = step["if"].as_str().unwrap_or_default();
        assert!(
            when == "steps.published.outputs.published == 'false'"
                || when == "steps.provenance.outcome == 'failure'",
            "a step after it would run for a published version: {step:?}"
        );
    }
    let last = steps.last().unwrap()["uses"].as_str().unwrap_or_default();
    assert!(
        last.starts_with("actions/attest-build-provenance@"),
        "{last}"
    );
    for step in steps {
        let run = step["run"].as_str().unwrap_or_default();
        assert!(!run.contains("${{"), "{run}");
        assert!(!run.contains("cargo"), "the images job compiles: {run}");
    }
    assert!(!read("scripts/release-images.sh").contains(":latest"));

    let when = release["jobs"]["publish"]["if"].as_str().unwrap();
    for job in ["finalize", "images"] {
        let want = format!("needs.{job}.result == 'success'");
        assert!(when.contains(&want), "publish does not ask for {want}");
    }
}

/// Scenario: reads release-images-check.yml. It can only read the repository,
/// runs only for the paths that go into the images and the chart, is bounded,
/// pushes only to its own registry and signs nothing.
#[test]
fn release_images_005_a_pull_request_rehearses_without_publishing() {
    let check = workflow(".github/workflows/release-images-check.yml");
    assert_eq!(check["permissions"]["contents"].as_str(), Some("read"));
    assert_eq!(check["permissions"].as_hash().unwrap().len(), 1);
    let job = &check["jobs"]["release-images"];
    assert!(job["permissions"].is_badvalue());
    assert_eq!(job["timeout-minutes"].as_i64(), Some(40));
    assert_eq!(
        job["env"]["RELEASE_REGISTRY"].as_str(),
        Some("localhost:5000")
    );
    let paths: Vec<_> = check["on"]["pull_request"]["paths"]
        .as_vec()
        .expect("only some paths start it")
        .iter()
        .filter_map(Yaml::as_str)
        .collect();
    for path in ["images/**", "charts/**", "scripts/release-images.sh"] {
        assert!(paths.contains(&path), "{path}");
    }
    let runs: String = job["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .filter_map(|s| s["run"].as_str())
        .collect();
    for part in [
        "release-images.sh push",
        "release-images.sh check",
        "release-images.sh sbom",
        "Dockerfile.antigravity \\\n  --build-arg BASE=\"$RELEASE_REGISTRY/dot-agent-deck/agent:$VERSION\"",
        "--platform linux/arm64 --target agy-arm64",
    ] {
        assert!(runs.contains(part), "{part}");
    }
    for no in ["release-images.sh sign", "docker login", "cargo ", "${{"] {
        assert!(!runs.contains(no), "{no}");
    }
}

/// Scenario: asks the script and release.yml's first job for a version with
/// build metadata, which no registry tag can hold, so two of them would be
/// published as one. Both refuse and say why, and the script starts nothing.
/// The first job still takes a version without it.
#[test]
fn release_images_006_build_metadata_is_refused_before_anything_is_pushed() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    for arch in ["amd64", "arm64"] {
        fs::write(at(&format!("dot-agent-deck-linux-{arch}")), "x").unwrap();
    }
    let (binaries, out) = (at(""), at("out"));
    let started = r#"echo "$0 $*" >> "$DIR/started"; exit 1"#;
    let refused = script(
        dir.path(),
        &[
            "push",
            "1.2.3+one",
            binaries.to_str().unwrap(),
            out.to_str().unwrap(),
        ],
        &[("docker", started), ("helm", started)],
        &[("HELM", at("helm").to_str().unwrap())],
    );
    assert_eq!(refused.status.code(), Some(1));
    let why = complained(&refused);
    assert!(why.contains("build metadata"), "{why}");
    assert!(!at("started").exists() && !out.exists(), "{why}");

    let release = workflow(".github/workflows/release.yml");
    let steps = release["jobs"]["prepare"]["steps"].as_vec().unwrap();
    let step = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("version"))
        .unwrap();
    let extract = |version: &str| {
        let output = Command::new("bash")
            .args(["-e", "-c", step["run"].as_str().unwrap()])
            .env("EVENT_NAME", "workflow_dispatch")
            .env("INPUT_VERSION", version)
            .env("GITHUB_OUTPUT", at("output"))
            .output()
            .unwrap();
        (output.status.success(), said(&output))
    };
    assert!(extract("1.2.3-rc.1").0);
    let (taken, why) = extract("1.2.3+one");
    assert!(!taken && why.contains("build metadata"), "{why}");
}

/// Scenario: reads what a release builds and lists its images with. BuildKit,
/// Syft and the Dockerfile's frontend are images pinned by digest, Renovate's
/// managers find the two the script names, and no workflow fetches Syft
/// another way.
#[test]
fn release_images_007_the_tools_are_pinned_by_digest() {
    let renovate: serde_json::Value = serde_json::from_str(&read("renovate.json")).unwrap();
    let managers = renovate["customManagers"].as_array().unwrap();
    let script = read("scripts/release-images.sh");
    for image in ["moby/buildkit", "ghcr.io/anchore/syft"] {
        let manager = managers
            .iter()
            .find(|manager| manager["depNameTemplate"] == image)
            .unwrap_or_else(|| panic!("no Renovate manager for {image}"));
        let pin = regex::Regex::new(manager["matchStrings"][0].as_str().unwrap()).unwrap();
        assert_eq!(pin.find_iter(&script).count(), 1, "{image}");
    }
    let frontend = regex::Regex::new(r"^# syntax=docker/dockerfile:[\d.]+@sha256:[0-9a-f]{64}\n");
    assert!(frontend.unwrap().is_match(&read("images/Dockerfile")));
    for file in ["release.yml", "release-images-check.yml"] {
        assert!(!read(&format!(".github/workflows/{file}")).contains("anchore/"));
    }
}
