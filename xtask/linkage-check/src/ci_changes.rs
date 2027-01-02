//! `scripts/ci-changes.sh`'s `mobile` and `phone_net` answers, and what
//! `ci.yml` does with them (PRD #3113). A path missing from such a list is
//! silent: the jobs do not start, and the run is green.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use yaml_rust2::{Yaml, YamlLoader};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn mobile(event: &str, files: &str) -> bool {
    answers(event, files, "mobile")
}

fn answers(event: &str, files: &str, key: &str) -> bool {
    let mut child = Command::new("bash")
        .arg(repo_root().join("scripts/ci-changes.sh"))
        .args([event, ""])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run bash");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin.write_all(files.as_bytes()).expect("write the paths");
    drop(stdin);
    let out = child.wait_with_output().expect("wait for bash");
    assert!(out.status.success());
    let out = String::from_utf8(out.stdout).expect("utf-8");
    out.lines().any(|line| line == format!("{key}=true"))
}

fn workflow(name: &str) -> Yaml {
    let text = fs::read_to_string(repo_root().join(".github/workflows").join(name))
        .expect("the workflow is readable");
    YamlLoader::load_from_str(&text)
        .expect("valid YAML")
        .remove(0)
}

#[test]
fn ci_changes_001_what_feeds_the_mobile_app_starts_its_jobs() {
    for event in ["pull_request", "push", "workflow_dispatch"] {
        for path in [
            "mobile/src/App.tsx",
            "mobile/src-tauri/Cargo.lock",
            "crates/phone-contract/src/lib.rs",
            "crates/phone-client/Cargo.toml",
            "assets/brand/logo.svg",
            "desktop/scripts/tauri.sh",
            ".cargo/config.toml",
            "scripts/rustc-gate.sh",
            ".github/workflows/mobile.yml",
        ] {
            assert!(repo_root().join(path).exists(), "{path} has moved");
            assert!(
                mobile(event, &format!("README.md\n{path}")),
                "{event} {path}"
            );
        }
        assert!(!mobile(event, "src/main.rs\ndocs/develop/mobile-app.md"));
        assert!(mobile(event, ""), "{event}: unknown means run");
    }
    assert!(!mobile("merge_group", ""));
}

/// What is under `crates/` is for the daemon to link, so a change there runs
/// the cross-version harness too.
#[test]
fn ci_changes_005_a_shared_crate_feeds_the_binary() {
    for path in [
        "crates/phone-contract/src/lib.rs",
        "crates/phone-net/src/lib.rs",
        "services/phone-relay/src/lib.rs",
        "src/main.rs",
    ] {
        assert!(answers("pull_request", path, "binary"), "{path}");
    }
    assert!(!answers("pull_request", "mobile/src/App.tsx", "binary"));
    // The phone app does not link the network process.
    assert!(!mobile("pull_request", "crates/phone-net/src/lib.rs"));
}

/// A pull request that changes what the macOS lockdown is built from tests it
/// there, and `main` does on every push.
#[test]
fn ci_changes_006_the_macos_lockdown_is_tested_when_it_changes() {
    for path in [
        "crates/phone-net/src/lockdown/macos.rs",
        "crates/phone-net/tests/confinement_macos.rs",
        "crates/phone-client/src/dial.rs",
        "services/phone-relay/src/lib.rs",
        "vendor/crossterm/Cargo.toml",
        "xtask/spec/src/lib.rs",
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
        "scripts/rustc-gate.sh",
    ] {
        assert!(repo_root().join(path).exists(), "{path} has moved");
        let files = format!("README.md\n{path}");
        assert!(answers("pull_request", &files, "phone_net"), "{path}");
    }
    let others = "src/main.rs\ndesktop/src-tauri/src/lib.rs";
    assert!(!answers("pull_request", others, "phone_net"));
    assert!(
        answers("pull_request", "", "phone_net"),
        "unknown means run"
    );
    for event in ["push", "workflow_dispatch", "merge_group"] {
        assert!(answers(event, others, "phone_net"), "{event}");
    }

    let ci = workflow("ci.yml");
    let output = &ci["jobs"]["changes"]["outputs"]["phone_net"];
    assert_eq!(
        output.as_str(),
        Some("${{ steps.detect.outputs.phone_net }}")
    );
    let starts = ci["jobs"]["phone-confinement-macos"]["if"].as_str();
    let starts = starts.expect("the job has a condition");
    assert!(
        starts.starts_with("needs.changes.outputs.phone_net == 'true' &&"),
        "{starts}"
    );
}

#[test]
fn ci_changes_002_no_other_job_waits_for_the_mobile_jobs() {
    let ci = workflow("ci.yml");
    let jobs = ci["jobs"].as_hash().expect("jobs");
    let mobile = &ci["jobs"]["mobile"];
    assert_eq!(
        mobile["uses"].as_str(),
        Some("./.github/workflows/mobile.yml")
    );
    assert_eq!(
        mobile["if"].as_str(),
        Some("needs.changes.outputs.mobile == 'true'")
    );
    for (name, job) in jobs {
        let needs = &job["needs"];
        let waits = needs.as_str() == Some("mobile")
            || needs
                .as_vec()
                .is_some_and(|all| all.iter().any(|n| n.as_str() == Some("mobile")));
        assert!(!waits, "{name:?} waits for the mobile jobs");
    }
}

/// `mobile` as the `changes` job of `ci.yml` answers it: runs that step's own
/// script with a `gh` that serves `response`, or fails when there is none.
fn mobile_from_the_changes_job(event: &str, response: Option<&str>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let gh = dir.path().join("gh");
    fs::write(
        &gh,
        "#!/usr/bin/env bash\nwhile [ \"$1\" != --jq ]; do shift; done\n\
         [ -f \"$RESPONSE\" ] && jq -r \"$2\" \"$RESPONSE\"\n",
    )
    .expect("write gh");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).expect("chmod");
    let served = dir.path().join("response.json");
    if let Some(response) = response {
        fs::write(&served, response).expect("write the response");
    }
    let ci = workflow("ci.yml");
    let step = ci["jobs"]["changes"]["steps"]
        .as_vec()
        .expect("steps")
        .iter()
        .find(|step| step["id"].as_str() == Some("detect"))
        .expect("the `detect` step");
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("bash")
        .args(["-c", step["run"].as_str().expect("a script")])
        .current_dir(repo_root())
        .env("PATH", path)
        .env("RESPONSE", &served)
        .env("GITHUB_OUTPUT", dir.path().join("output"))
        .envs([("REPO", "o/r"), ("PR_NUMBER", "1"), ("PR_AUTHOR", "")])
        .envs([("EVENT", event), ("BASE", "main"), ("HEAD", "abc")])
        .output()
        .expect("run bash");
    assert!(out.status.success(), "{out:?}");
    let out = String::from_utf8(out.stdout).expect("utf-8");
    assert!(out.contains("mobile="), "{out}");
    out.lines().any(|line| line == "mobile=true")
}

/// A manual run of a branch equal to `main` compares to no files, and that is an
/// answer: it must not take an Android and a macOS runner. A list that could not
/// be read, or that the API cut, is not one.
#[test]
fn ci_changes_004_an_empty_comparison_is_not_an_unknown_one() {
    let files = |n: usize| {
        let list = vec![r#"{"filename":"README.md"}"#; n].join(",");
        format!(r#"{{"files":[{list}]}}"#)
    };
    for event in ["push", "workflow_dispatch"] {
        assert!(!mobile_from_the_changes_job(event, Some(&files(0))));
        assert!(!mobile_from_the_changes_job(event, Some(&files(299))));
        assert!(mobile_from_the_changes_job(event, Some(&files(300))));
        assert!(mobile_from_the_changes_job(event, Some("{}")));
        assert!(mobile_from_the_changes_job(event, None));
        assert!(mobile_from_the_changes_job(
            event,
            Some(r#"{"files":[{"filename":"a","previous_filename":"mobile/a"}]}"#)
        ));
    }
    assert!(mobile_from_the_changes_job("pull_request", None));
}

/// The crate embeds an icon and the page when it compiles, and a clean checkout
/// has neither.
#[test]
fn ci_changes_003_android_has_the_icons_and_the_page_before_it_compiles() {
    let steps = &workflow("mobile.yml")["jobs"]["mobile-android"]["steps"];
    let at = |command: &str| {
        steps
            .as_vec()
            .expect("steps")
            .iter()
            .position(|step| step["run"].as_str().is_some_and(|r| r.contains(command)))
            .unwrap_or_else(|| panic!("no step runs `{command}`"))
    };
    let clippy = at("cargo clippy");
    assert!(at("pnpm tauri icon") < clippy);
    assert!(at("pnpm build") < clippy);
}
