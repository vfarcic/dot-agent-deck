//! PRD #3113: the feature `test-controls` of `dot-agent-deck-phone-net` can
//! leave out its sandbox. That a build without it has no such control is
//! checked by the compiler, in `crates/phone-net/src/lockdown/macos.rs`.
//!
//! Whether a build has the feature is cargo's to say:
//! `scripts/check-release-features.sh` asks it before each release build. The
//! search through the repository's files here is a tripwire. It sees a text
//! that names the feature, or asks for all of them, in the kinds of file it
//! reads, and not what else can bring it in.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

const FEATURE: &str = "test-controls";
const MANIFEST: &str = "crates/phone-net/Cargo.toml";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

/// Whether the text names the feature, or asks for all of them.
fn switches_it_on(text: &str) -> bool {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with('#'))
        .any(|line| line.contains(FEATURE) || line.contains("--all-features"))
}

/// What is wrong with the crate's own manifest.
fn problems(manifest: &str) -> Vec<String> {
    let manifest: DocumentMut = manifest.parse().expect("the manifest is TOML");
    let mut found = Vec::new();
    let features = manifest["features"].as_table_like().expect("[features]");
    if !features.contains_key(FEATURE) {
        found.push(format!("there is no feature {FEATURE}"));
    }
    for (name, enables) in features.iter() {
        if name == "default" || enables.to_string().contains(FEATURE) {
            found.push(format!("the feature {name}"));
        }
    }
    let mut tables: Vec<(String, &Item)> = vec![(String::new(), manifest.as_item())];
    if let Some(targets) = manifest.get("target").and_then(Item::as_table_like) {
        tables.extend(targets.iter().map(|(name, item)| (name.to_owned(), item)));
    }
    for (target, table) in tables {
        // Not `dev-dependencies`: only the crate's own tests are built with them.
        for kind in ["dependencies", "build-dependencies"] {
            if table
                .get(kind)
                .is_some_and(|item| item.to_string().contains(FEATURE))
            {
                found.push(format!("{kind} {target}"));
            }
        }
    }
    found
}

#[test]
fn no_other_file_names_the_controls() {
    let root = repo_root();
    let manifest = std::fs::read_to_string(root.join(MANIFEST)).unwrap();
    assert_eq!(problems(&manifest), Vec::<String>::new());

    let listed = crate::affected_checks::git(&root, &["ls-files", "-z"]).unwrap();
    let mut by = Vec::new();
    let mut manifests = 0;
    for path in crate::affected_checks::parse_nul_list(&listed) {
        let name = path.rsplit('/').next().unwrap();
        let builds = [".toml", ".yml", ".yaml", ".sh", ".nix", ".json", ".ps1"]
            .iter()
            .any(|end| name.ends_with(end))
            || ["Dockerfile", "Makefile", "justfile", "build.rs"].contains(&name);
        // The script is what looks for the feature in a build.
        if !builds || path == MANIFEST || path == "scripts/check-release-features.sh" {
            continue;
        }
        manifests += usize::from(name == "Cargo.toml");
        let text = match std::fs::read(root.join(&path)) {
            Ok(text) => text,
            // A tracked file may be gone from the working tree.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("{path}: {error}"),
        };
        for line in String::from_utf8_lossy(&text).lines() {
            if switches_it_on(line) {
                by.push(format!("{path}: {}", line.trim()));
            }
        }
    }
    assert!(manifests > 5, "only {manifests} manifests were read");
    // The job that runs the crate's tests.
    assert_eq!(
        by,
        [
            ".github/workflows/ci.yml: cargo build -p dot-agent-deck-phone-net --features test-controls"
        ]
    );
}

#[test]
fn a_manifest_that_switches_them_on_is_found() {
    let good = "[features]\ntest-controls = []\n\
        [target.'cfg(unix)'.dev-dependencies]\nme = { path = \".\", features = [\"test-controls\"] }\n";
    assert_eq!(problems(good), Vec::<String>::new());
    for (bad, expected) in [
        (
            good.replace("[features]", "[features]\ndefault = [\"test-controls\"]"),
            "the feature default",
        ),
        (
            good.replace("[features]", "[features]\nother = [\"test-controls\"]"),
            "the feature other",
        ),
        (
            good.replace("dev-dependencies", "dependencies"),
            "dependencies cfg(unix)",
        ),
        (
            format!(
                "{good}[dependencies]\nme = {{ path = \".\", features = [\"test-controls\"] }}\n"
            ),
            "dependencies ",
        ),
    ] {
        assert_eq!(problems(&bad), [expected], "{bad}");
    }
    assert!(switches_it_on(
        "dot-agent-deck-phone-net = { path = \"crates/phone-net\", features = [\"test-controls\"] }"
    ));
    assert!(switches_it_on("cargo build --release --all-features"));
    assert!(!switches_it_on("# never test-controls"));
}

/// Runs the script with cargo offline: what it needs was there to build this.
#[cfg(unix)]
fn release_features(arguments: &str) -> std::process::Output {
    std::process::Command::new("bash")
        .arg(repo_root().join("scripts/check-release-features.sh"))
        .args(arguments.split(' '))
        .current_dir(repo_root())
        .env("CARGO_NET_OFFLINE", "true")
        // As the workflows have it.
        .env("CARGO_TERM_COLOR", "always")
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn cargo_says_whether_a_build_has_the_controls() {
    for (arguments, clean) in [
        ("--release", true),
        ("--release -p dot-agent-deck-phone-net", true),
        ("--release -p dot-agent-deck-phone-net --all-targets", false),
        (
            "--release -p dot-agent-deck-phone-net --features test-controls",
            false,
        ),
        (
            "--release -p dot-agent-deck-phone-net --all-features",
            false,
        ),
        ("--release -p no-such-package", false),
    ] {
        let output = release_features(arguments);
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        assert_eq!(output.status.success(), clean, "{arguments}: {text}");
        if !clean && !arguments.contains("no-such") {
            assert!(text.contains("[test-controls]"), "{arguments}: {text}");
        }
    }
}

/// Runs the script with programs of our own in the place of cargo's, and of
/// `grep`'s where there is one.
#[cfg(unix)]
fn with_stand_ins(cargo: &str, grep: Option<&str>) -> (bool, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [("cargo", Some(cargo)), ("grep", grep)] {
        if let Some(body) = body {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        }
    }
    let path = std::env::var("PATH").unwrap();
    let output = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/check-release-features.sh"))
        .arg("--release")
        .env("PATH", format!("{}:{path}", dir.path().display()))
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// Only an answer that the script can read, and that has no controls in it,
/// lets a build go on.
#[cfg(unix)]
#[test]
fn an_answer_it_cannot_read_stops_the_build() {
    const DECK: &str = "dot-agent-deck v0.1.0 (/a (b)/c) []";
    const NET: &str = "dot-agent-deck-phone-net v0.0.0 (/a/crates/phone-net)";
    let says = |lines: &[&str]| format!("cat <<'END'\n{}\nEND", lines.join("\n"));
    let without = says(&[
        DECK,
        &format!("{NET} []"),
        "serde v1.0.0 [default,std] (*)",
        "",
        "quote v1.0.0+a.b (proc-macro) [std]",
    ]);
    let unknown = "in a form that this script does not know";
    for (what, cargo, grep, expected) in [
        ("without", &*without, None, None),
        (
            "with",
            &says(&[DECK, &format!("{NET} [a,test-controls] (*)")]),
            None,
            Some("would contain the test controls"),
        ),
        ("cargo fails", &format!("{without}\nexit 3"), None, Some("")),
        ("nothing", "exit 0", None, Some("named no package")),
        ("blank", "echo ' '", None, Some("named no package")),
        (
            "another order",
            &says(&[DECK, &format!("{NET} test-controls")]),
            None,
            Some(unknown),
        ),
        (
            "a tree",
            &says(&[DECK, &format!("├── {NET} [test-controls]")]),
            None,
            Some(unknown),
        ),
        (
            "other words",
            &says(&["warning: nothing to print"]),
            None,
            Some("named no package"),
        ),
        (
            "the search fails",
            &without,
            Some("exit 2"),
            Some("the search through cargo's answer failed"),
        ),
    ] {
        let (success, text) = with_stand_ins(cargo, grep);
        assert_eq!(success, expected.is_none(), "{what}: {text}");
        assert!(
            text.contains(expected.unwrap_or("No test controls")),
            "{what}: {text}"
        );
    }
}

/// Each step that builds a release asks first, with the same arguments.
#[test]
fn each_release_build_asks_cargo_first() {
    let root = repo_root();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    for (path, build, ask) in [
        (
            ".github/workflows/release.yml",
            "run: cargo build --release --target \"$MATRIX_TARGET\"",
            "run: scripts/check-release-features.sh --release --target \"$MATRIX_TARGET\"",
        ),
        (
            ".github/workflows/release.yml",
            "pnpm tauri build \"$@\"",
            "run: scripts/check-release-features.sh --manifest-path desktop/src-tauri/Cargo.toml --target \"$MATRIX_TARGET\"",
        ),
        (
            ".github/actions/cross-build/action.yml",
            "run: cross build --release --target \"$TARGET\"",
            "run: scripts/check-release-features.sh --release --target \"$TARGET\"",
        ),
        (
            ".github/workflows/ci.yml",
            "- run: cargo build --release\n",
            "- run: scripts/check-release-features.sh --release\n",
        ),
    ] {
        let text = read(path);
        assert_eq!(text.matches(build).count(), 1, "{path}: {build}");
        assert_eq!(text.matches(ask).count(), 1, "{path}: {ask}");
        assert!(text.find(ask) < text.find(build), "{path}: {ask}");
    }
}
