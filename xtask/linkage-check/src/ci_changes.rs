//! `scripts/ci-changes.sh`'s `mobile` answer, and what `ci.yml` does with it
//! (PRD #3113). A path missing from that list is silent: the mobile jobs do not
//! start, and the run is green.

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
    out.lines().any(|line| line == "mobile=true")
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
