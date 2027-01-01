//! PRD #3113: the feature `test-controls` of `dot-agent-deck-phone-net` can
//! leave out its sandbox. This is about who switches the feature on. That a
//! build without it has no such control is checked by the compiler, in
//! `crates/phone-net/src/lockdown/macos.rs`.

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

/// Whether the text asks for the feature, or for all of them.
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
fn nothing_but_the_crates_own_tests_switches_the_controls_on() {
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
        if !builds || path == MANIFEST {
            continue;
        }
        manifests += usize::from(name == "Cargo.toml");
        // A tracked file may be gone from the working tree.
        let Ok(text) = std::fs::read(root.join(&path)) else {
            continue;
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
