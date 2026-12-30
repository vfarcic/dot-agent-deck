//! Issue #2790: which Renovate updates automerge and which wait for a person
//! is decided by the ORDER of `renovate.json`'s packageRules, because a later
//! matching rule overrides an earlier one. A broad automerge rule placed after
//! a hold releases that hold, and nothing reports it: the config validator
//! accepts either order, and the first sign is an unreviewed OpenCode major or
//! a lone Tauri npm half on `main`.
//!
//! So this replays the real packageRules, in order, over a table of updates
//! shaped like the ones that motivated each rule, and checks the outcome of
//! each: the worked examples of #2790 (#2776, a vite patch, and #2748, a knip
//! tool pin, automerge; #2715, a major, and #2627, cargo-nextest, do not), every
//! hold #2790 keeps, and #2948's two changes: an OpenCode 2.x minor automerges,
//! and a crate locked with build metadata is updated from one declaration.
//!
//! The replay covers `renovate.json`'s own packageRules only. The presets in
//! `extends` add rules of their own before these, and none of them sets
//! `automerge`. It understands the matchers this file uses, in the forms it
//! uses them, and panics on any other, so a rule written with a new matcher
//! makes this test ask to be taught it rather than pass by ignoring it.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Map, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn real_config() -> Value {
    serde_json::from_str(
        &fs::read_to_string(repo_root().join("renovate.json")).expect("read renovate.json"),
    )
    .expect("parse renovate.json")
}

/// One update Renovate could propose. The package name doubles as the
/// dependency name, which holds for every manager this repository uses
/// (none sets a `packageNameTemplate`).
struct Update<'a> {
    manager: &'a str,
    package: &'a str,
    dep_type: Option<&'a str>,
    file: &'a str,
    update_type: &'a str,
    current: &'a str,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// `enabled: false`: Renovate proposes nothing.
    Disabled,
    /// No automerge: a person merges it.
    Held,
    /// Automerged by Renovate's own merge (`platformAutomerge: false`), which
    /// waits for every check on the head, required or not.
    MergedOnEveryCheck,
    /// Automerged through GitHub's auto-merge, which waits for the required
    /// checks only.
    MergedOnRequiredChecks,
}

/// Does `name` satisfy a Renovate name list: at least one positive pattern
/// (when there is any) and no negated one? Patterns are exact names or
/// `/regex/` with an optional `i` flag, each optionally negated with `!`.
fn names_match(patterns: &Value, name: &str) -> bool {
    let patterns: Vec<&str> = patterns
        .as_array()
        .expect("a name matcher is an array")
        .iter()
        .map(|p| p.as_str().expect("a name pattern is a string"))
        .collect();
    let single = |pattern: &str| -> bool {
        if let Some(body) = pattern.strip_prefix('/') {
            let (re, flags) = body
                .rsplit_once('/')
                .unwrap_or_else(|| panic!("unterminated regex pattern {pattern}"));
            let re = match flags {
                "" => re.to_string(),
                "i" => format!("(?i){re}"),
                other => panic!("regex flags {other:?} in {pattern} are not replayed"),
            };
            return Regex::new(&re).expect("a name regex").is_match(name);
        }
        assert!(
            !pattern.contains(['*', '?', '{', '[']),
            "glob name pattern {pattern} is not replayed; teach names_match"
        );
        pattern == name
    };
    let (negative, positive): (Vec<&str>, Vec<&str>) =
        patterns.iter().partition(|p| p.starts_with('!'));
    (positive.is_empty() || positive.iter().any(|p| single(p)))
        && !negative.iter().any(|p| single(&p[1..]))
}

/// A `matchFileNames` glob: `**` crosses directories, `*` does not.
fn glob_matches(glob: &str, path: &str) -> bool {
    let mut re = String::from("^");
    let mut rest = glob;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("**") {
            re.push_str(".*");
            rest = after;
        } else {
            match c {
                '*' => re.push_str("[^/]*"),
                '?' | '[' | '{' => panic!("glob {glob} is not replayed; teach glob_matches"),
                c => re.push_str(&regex::escape(&c.to_string())),
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    re.push('$');
    Regex::new(&re).expect("a glob regex").is_match(path)
}

/// Does `path` satisfy a `matchFileNames` list? Renovate also tries the list
/// against the package file's lock files, which this replay does not model. No
/// glob in use names a lock file, but a negated one (`!Cargo.toml`) is
/// satisfied by `Cargo.lock` and so matches every manifest (issue #2948).
fn files_match(globs: &Value, path: &str) -> bool {
    strings(globs).iter().any(|glob| {
        assert!(
            !glob.starts_with('!'),
            "negated matchFileNames {glob} also matches through the lock file; list the files"
        );
        glob_matches(glob, path)
    })
}

fn version(text: &str) -> (u64, u64, u64) {
    let parts: Vec<u64> = text
        .split('.')
        .map(|p| p.parse().unwrap_or_else(|_| panic!("version {text}")))
        .collect();
    let [major, minor, patch] = parts[..] else {
        panic!("version {text} is not X.Y.Z");
    };
    (major, minor, patch)
}

/// `matchCurrentVersion` in the two forms this file uses.
fn current_version_matches(range: &str, current: &str) -> bool {
    if let Some(floor) = range.strip_prefix(">=") {
        version(current) >= version(floor)
    } else if let Some(ceiling) = range.strip_prefix('<') {
        version(current) < version(ceiling)
    } else {
        panic!("matchCurrentVersion {range:?} is not replayed; teach current_version_matches")
    }
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .expect("a matcher is an array")
        .iter()
        .map(|v| v.as_str().expect("a matcher entry is a string"))
        .collect()
}

/// A matcher's entries, each required to be a plain name. Renovate also
/// accepts patterns here (`!major`, `/regex/`, globs), and a pattern compared
/// as a literal would silently match nothing, so a rule written with one
/// would release or hold updates the replay never sees.
fn literal_names<'a>(key: &str, value: &'a Value) -> Vec<&'a str> {
    let names = strings(value);
    for name in &names {
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'),
            "{key} entry {name:?} is a pattern, which is not replayed; teach rule_matches"
        );
    }
    names
}

fn rule_matches(rule: &Map<String, Value>, update: &Update) -> bool {
    rule.iter()
        .filter(|(key, _)| key.starts_with("match"))
        .all(|(key, value)| match key.as_str() {
            "matchManagers" => literal_names(key, value).contains(&update.manager),
            "matchUpdateTypes" => literal_names(key, value).contains(&update.update_type),
            "matchPackageNames" | "matchDepNames" => names_match(value, update.package),
            "matchDepTypes" => update
                .dep_type
                .is_some_and(|dep_type| strings(value).contains(&dep_type)),
            "matchFileNames" => files_match(value, update.file),
            "matchCurrentVersion" => current_version_matches(
                value.as_str().expect("matchCurrentVersion is a string"),
                update.current,
            ),
            other => panic!("{other} is not replayed; teach rule_matches"),
        })
}

/// Apply every matching rule in order, each overriding what came before, and
/// return the settings that result.
fn merged(config: &Value, update: &Update) -> Map<String, Value> {
    let mut merged = Map::new();
    for rule in config["packageRules"].as_array().expect("packageRules") {
        let rule = rule.as_object().expect("a packageRule is an object");
        if rule_matches(rule, update) {
            for (key, value) in rule {
                if !key.starts_with("match") && key != "description" {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }
    }
    merged
}

fn resolve(config: &Value, update: &Update) -> Outcome {
    let merged = merged(config, update);
    if merged.get("enabled") == Some(&Value::Bool(false)) {
        return Outcome::Disabled;
    }
    if merged.get("automerge") != Some(&Value::Bool(true)) {
        return Outcome::Held;
    }
    assert_eq!(
        merged.get("automergeType"),
        Some(&Value::from("pr")),
        "{} automerges without `automergeType: \"pr\"`",
        update.package
    );
    if merged.get("platformAutomerge") == Some(&Value::Bool(false)) {
        Outcome::MergedOnEveryCheck
    } else {
        Outcome::MergedOnRequiredChecks
    }
}

const fn update(
    manager: &'static str,
    package: &'static str,
    dep_type: Option<&'static str>,
    file: &'static str,
    update_type: &'static str,
    current: &'static str,
) -> Update<'static> {
    Update {
        manager,
        package,
        dep_type,
        file,
        update_type,
        current,
    }
}

const WORKFLOW: &str = ".github/workflows/ci.yml";
const FIND_TARGETS: &str = ".claude/skills/code-cleanup/find-targets.sh";
const BOOTSTRAP: &str = "scripts/box/bootstrap.sh";
const DESKTOP: &str = "desktop/package.json";
const AGENT_IMAGE: &str = "images/agents/package.json";

/// Each update, with the outcome `renovate.json` must give it and why. Kept
/// one case per line, so the table reads as a table.
#[rustfmt::skip]
fn cases() -> Vec<(&'static str, Update<'static>, Outcome)> {
    use Outcome::*;
    let dev = Some("devDependencies");
    let deps = Some("dependencies");
    vec![
        // Issue #2790's new lanes, each merged only once every check is green.
        ("#2776: an npm patch", update("npm", "vite", dev, DESKTOP, "patch", "8.4.1"), MergedOnEveryCheck),
        ("an npm minor", update("npm", "lucide-react", deps, DESKTOP, "minor", "1.30.0"), MergedOnEveryCheck),
        ("#2748: a tool pin's minor", update("custom.regex", "knip", None, FIND_TARGETS, "minor", "6.53.0"), MergedOnEveryCheck),
        ("a tool pin's patch", update("custom.regex", "cargo-shear", None, FIND_TARGETS, "patch", "1.14.1"), MergedOnEveryCheck),
        ("cross's minor", update("custom.regex", "cross", None, ".github/workflows/release.yml", "minor", "0.2.5"), MergedOnEveryCheck),
        ("OpenCode 2.x patch, npm half", update("npm", "@opencode/cli", deps, "scripts/opencode-pins/v2/package.json", "patch", "2.4.5"), MergedOnEveryCheck),
        ("OpenCode 2.x patch, bootstrap half", update("custom.regex", "@opencode/cli", None, BOOTSTRAP, "patch", "2.4.5"), MergedOnEveryCheck),
        // Issue #2948: its minors too.
        ("OpenCode 2.x minor, npm half", update("npm", "@opencode/cli", deps, "scripts/opencode-pins/v2/package.json", "minor", "2.4.5"), MergedOnEveryCheck),
        ("OpenCode 2.x minor, bootstrap half", update("custom.regex", "@opencode/cli", None, BOOTSTRAP, "minor", "2.4.5"), MergedOnEveryCheck),
        // Holds #2790 keeps.
        ("#2715: a major", update("devbox", "ripgrep", None, "devbox.json", "major", "15.1.0"), Held),
        ("an npm major", update("npm", "vite", dev, DESKTOP, "major", "8.4.1"), Held),
        ("a tool pin's major", update("custom.regex", "knip", None, FIND_TARGETS, "major", "6.53.0"), Held),
        ("#2627: cargo-nextest in the workflows", update("custom.regex", "cargo-nextest", None, WORKFLOW, "patch", "0.9.151"), Held),
        ("cargo-nextest in devbox", update("devbox", "cargo-nextest", None, "devbox.json", "patch", "0.9.151"), Held),
        ("the Rust toolchain in the workflows", update("custom.regex", "rustc", None, WORKFLOW, "patch", "1.99.1"), Held),
        ("the Rust toolchain's rust-version", update("custom.regex", "rustc", None, "Cargo.toml", "minor", "1.99.1"), Held),
        ("the Rust toolchain in devbox", update("devbox", "rustc", None, "devbox.json", "minor", "1.99.1"), Held),
        ("tauri-driver's minor", update("custom.regex", "tauri-driver", None, WORKFLOW, "minor", "2.2.0"), MergedOnEveryCheck),
        ("pnpm in the workflows", update("custom.regex", "pnpm", None, WORKFLOW, "patch", "12.9.0"), Held),
        ("pnpm in devbox", update("devbox", "pnpm", None, "devbox.json", "minor", "12.9.0"), Held),
        ("OpenCode 2.x major", update("npm", "@opencode/cli", deps, "scripts/opencode-pins/v2/package.json", "major", "2.4.5"), Held),
        ("OpenCode 1.x patch, npm half", update("npm", "opencode-ai", deps, "scripts/opencode-pins/v1/package.json", "patch", "1.19.6"), Held),
        ("OpenCode 1.x patch, bootstrap half", update("custom.regex", "opencode-ai", None, BOOTSTRAP, "patch", "1.19.6"), Held),
        // PRD #2662: what the agent image holds, each a person's decision.
        ("the image's OpenCode 2.x patch", update("npm", "@opencode/cli", deps, AGENT_IMAGE, "patch", "2.6.7"), Held),
        ("the image's Codex minor", update("npm", "@openai/codex", deps, AGENT_IMAGE, "minor", "1.180.0"), Held),
        ("Antigravity's patch", update("custom.regex", "google-antigravity/antigravity-cli", None, "images/Dockerfile.antigravity", "patch", "1.6.5"), Held),
        ("Tauri's npm api", update("npm", "@tauri-apps/api", deps, DESKTOP, "minor", "2.13.0"), Held),
        ("Tauri's npm cli", update("npm", "@tauri-apps/cli", dev, DESKTOP, "patch", "2.13.0"), Held),
        ("a Tauri crate", update("cargo", "tauri", Some("dependencies"), "desktop/src-tauri/Cargo.toml", "patch", "2.12.0"), Held),
        ("a cargo 0.x minor", update("cargo", "ratatui", Some("dependencies"), "Cargo.toml", "minor", "0.29.0"), Held),
        ("an exact cargo pin", update("cargo", "crossterm", Some("dependencies"), "Cargo.toml", "patch", "0.28.1"), Held),
        ("a github-actions input", update("github-actions", "node", Some("uses-with"), WORKFLOW, "minor", "26.0.0"), Held),
        ("a github-actions container", update("github-actions", "node", Some("container"), WORKFLOW, "minor", "26.0.0"), Held),
        ("typebox", update("npm", "typebox", dev, "pi-extension/package.json", "patch", "1.3.27"), Disabled),
        ("portable-pty", update("cargo", "portable-pty", Some("dependencies"), "Cargo.toml", "patch", "0.9.0"), Disabled),
        // The github-actions manager's `uses-with` lane reads each toolchain's
        // workflow half a second time, from a datasource that offers a release
        // before devbox does, so every PR it opens fails the lockstep check.
        // The custom.regex lane reads that half from devbox instead.
        ("#1319: pnpm's uses-with lane", update("github-actions", "pnpm", Some("uses-with"), WORKFLOW, "minor", "12.9.0"), Disabled),
        ("#1478: the Rust toolchain's uses-with lane", update("github-actions", "rust", Some("uses-with"), WORKFLOW, "patch", "1.99.1"), Disabled),
        ("#2844: cargo-nextest's uses-with lane", update("github-actions", "cargo-nextest", Some("uses-with"), WORKFLOW, "patch", "0.9.151"), Disabled),
        // Lanes #2790 leaves as they were.
        ("a cargo patch", update("cargo", "serde", Some("dependencies"), "Cargo.toml", "patch", "1.0.200"), MergedOnRequiredChecks),
        ("a cargo 1.x minor", update("cargo", "serde", Some("dependencies"), "Cargo.toml", "minor", "1.0.200"), MergedOnRequiredChecks),
        ("an ordinary devbox package", update("devbox", "jq", None, "devbox.json", "minor", "1.7.1"), MergedOnRequiredChecks),
        ("an action ref", update("github-actions", "actions/checkout", Some("action"), WORKFLOW, "minor", "7.0.0"), MergedOnRequiredChecks),
    ]
}

/// The cases whose outcome `config` gets wrong, as one line each.
fn mismatches(config: &Value) -> Vec<String> {
    cases()
        .into_iter()
        .filter_map(|(name, update, expected)| {
            let got = resolve(config, &update);
            (got != expected).then(|| format!("{name}: expected {expected:?}, got {got:?}"))
        })
        .collect()
}

/// Scenario: Replaying the real renovate.json's packageRules in order, each
/// update in the table automerges or waits for a person as #2790 decided.
#[test]
fn each_update_lands_in_its_decided_lane() {
    let wrong = mismatches(&real_config());
    assert!(
        wrong.is_empty(),
        "renovate.json's packageRules give these updates the wrong outcome \
         (later rules override earlier ones, so check where each rule sits):\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Each misplaced or missing rule that would let a hold be released,
/// or a lane merge on the required checks alone, fails the table above, so the
/// replay cannot pass however the rules are arranged.
#[test]
fn each_unsafe_arrangement_is_caught() {
    let position = |config: &Value, pred: &dyn Fn(&Value) -> bool| -> usize {
        config["packageRules"]
            .as_array()
            .unwrap()
            .iter()
            .position(pred)
            .expect("the real config has the rule")
    };
    let npm_automerge =
        |r: &Value| r["matchManagers"] == serde_json::json!(["npm"]) && r["automerge"] == true;
    let regex_automerge = |r: &Value| {
        r["matchManagers"] == serde_json::json!(["custom.regex"]) && r["automerge"] == true
    };
    let opencode_automerge = |r: &Value| {
        r["matchPackageNames"] == serde_json::json!(["@opencode/cli"]) && r["automerge"] == true
    };
    let tauri_npm_hold = |r: &Value| {
        r["matchManagers"] == serde_json::json!(["npm"])
            && r["matchPackageNames"] == serde_json::json!(["/^@tauri-apps\\//"])
    };

    let moved = |pred: &dyn Fn(&Value) -> bool, to_end: bool| -> Value {
        let mut config = real_config();
        let at = position(&config, pred);
        let rules = config["packageRules"].as_array_mut().unwrap();
        let rule = rules.remove(at);
        if to_end {
            rules.push(rule);
        } else {
            rules.insert(0, rule);
        }
        config
    };
    let without = |pred: &dyn Fn(&Value) -> bool| -> Value {
        let mut config = real_config();
        let at = position(&config, pred);
        config["packageRules"].as_array_mut().unwrap().remove(at);
        config
    };
    let platform = |pred: &dyn Fn(&Value) -> bool| -> Value {
        let mut config = real_config();
        let at = position(&config, pred);
        config["packageRules"][at]
            .as_object_mut()
            .unwrap()
            .remove("platformAutomerge");
        config
    };

    let arrangements: Vec<(&str, Value)> = vec![
        (
            "the npm automerge rule after the holds",
            moved(&npm_automerge, true),
        ),
        (
            "the custom.regex automerge rule after the holds",
            moved(&regex_automerge, true),
        ),
        (
            "the OpenCode 2.x automerge rule before its hold",
            moved(&opencode_automerge, false),
        ),
        ("no Tauri npm hold", without(&tauri_npm_hold)),
        (
            "the npm lane on GitHub's auto-merge",
            platform(&npm_automerge),
        ),
        (
            "the custom.regex lane on GitHub's auto-merge",
            platform(&regex_automerge),
        ),
        // Not the OpenCode 2.x automerge rule's own `platformAutomerge`: both of
        // its halves inherit `false` from the npm and custom.regex rules
        // before it, so removing that copy changes no outcome. It stays on
        // the rule so the rule does not lean on theirs.
    ];
    for (name, config) in arrangements {
        assert!(
            !mismatches(&config).is_empty(),
            "{name} must fail the table, or the replay does not guard it"
        );
    }
}

/// The toolchain pins duplicated between devbox.json and the workflows (and,
/// for the Rust toolchain, Cargo.toml's `rust-version`): for each, the halves
/// that must land in one PR, as updates of one type.
#[rustfmt::skip]
fn toolchain_halves(update_type: &'static str) -> Vec<(&'static str, Vec<Update<'static>>)> {
    vec![
        ("pnpm", vec![
            update("custom.regex", "pnpm", None, WORKFLOW, update_type, "12.9.0"),
            update("devbox", "pnpm", None, "devbox.json", update_type, "12.9.0"),
        ]),
        ("the Rust toolchain", vec![
            update("custom.regex", "rustc", None, WORKFLOW, update_type, "1.99.1"),
            update("custom.regex", "rustc", None, "Cargo.toml", update_type, "1.99.1"),
            update("devbox", "rustc", None, "devbox.json", update_type, "1.99.1"),
            update("devbox", "cargo", None, "devbox.json", update_type, "1.99.1"),
            update("devbox", "clippy", None, "devbox.json", update_type, "1.99.1"),
            update("devbox", "rustfmt", None, "devbox.json", update_type, "1.99.1"),
        ]),
        ("cargo-nextest", vec![
            update("custom.regex", "cargo-nextest", None, WORKFLOW, update_type, "0.9.151"),
            update("devbox", "cargo-nextest", None, "devbox.json", update_type, "0.9.151"),
        ]),
    ]
}

/// The toolchains whose halves `config` does not put in one named group, as
/// one line each.
fn split_toolchains(config: &Value) -> Vec<String> {
    let mut split = Vec::new();
    for update_type in ["patch", "minor"] {
        for (name, halves) in toolchain_halves(update_type) {
            let settings: Vec<Map<String, Value>> =
                halves.iter().map(|half| merged(config, half)).collect();
            let groups: Vec<Option<&Value>> = settings.iter().map(|s| s.get("groupName")).collect();
            let one_group =
                groups[0].is_some_and(Value::is_string) && groups.iter().all(|g| g == &groups[0]);
            if !one_group {
                split.push(format!("{name} ({update_type}): {groups:?}"));
            }
            // Every half is read from the devbox datasource with its `devbox`
            // versioning; a rule setting another `versioning` on one half
            // would leave the group intact while the halves meant different
            // versions (`cargo` reads a bare X.Y.Z as `^X.Y.Z`, issue #2566).
            let versionings: Vec<Option<&Value>> =
                settings.iter().map(|s| s.get("versioning")).collect();
            if versionings.iter().any(|v| v.is_some_and(|v| v != "devbox")) {
                split.push(format!(
                    "{name} ({update_type}): versioning {versionings:?}"
                ));
            }
        }
    }
    split
}

/// Scenario: Replaying the real renovate.json's packageRules, every half of
/// each toolchain pin duplicated between devbox.json and the workflows (pnpm,
/// the Rust toolchain, cargo-nextest) resolves to one named group and to no
/// versioning but devbox's, so one PR moves them all and the lockstep check
/// passes it; without the cargo-nextest group rule, or with a rule giving one
/// half `cargo` versioning, the test fails.
#[test]
fn each_toolchain_moves_in_one_pr() {
    let config = real_config();
    let split = split_toolchains(&config);
    assert!(
        split.is_empty(),
        "these toolchain pins resolve to different Renovate groups, so their halves \
         arrive as separate PRs that scripts/check-pin-lockstep.sh fails (issues #1319, \
         #1478, #2800):\n{}",
        split.join("\n")
    );

    let mut without_nextest_group = config;
    let rules = without_nextest_group["packageRules"]
        .as_array_mut()
        .expect("packageRules");
    let at = rules
        .iter()
        .position(|r| r["groupName"] == "cargo-nextest (devbox and workflows)")
        .expect("the real config has the cargo-nextest group rule");
    rules.remove(at);
    assert!(
        split_toolchains(&without_nextest_group)
            .iter()
            .any(|line| line.starts_with("cargo-nextest")),
        "removing the cargo-nextest group rule must split nextest's halves, or this \
         test does not guard it"
    );

    let mut cargo_versioning = real_config();
    cargo_versioning["packageRules"]
        .as_array_mut()
        .expect("packageRules")
        .push(serde_json::json!({
            "matchManagers": ["custom.regex"],
            "matchDepNames": ["cargo-nextest"],
            "versioning": "cargo"
        }));
    assert!(
        split_toolchains(&cargo_versioning)
            .iter()
            .any(|line| line.starts_with("cargo-nextest") && line.contains("versioning")),
        "a rule giving the workflow cargo-nextest half `cargo` versioning must fail this \
         test, or a versioning regression hides behind an intact group"
    );
}

/// Scenario: The replay's own matchers read a name, glob and version range
/// the way Renovate's documentation describes.
#[test]
fn the_replay_reads_matchers_as_renovate_does() {
    let names = |list: Value, name: &str| names_match(&list, name);
    assert!(names(serde_json::json!(["vite"]), "vite"));
    assert!(!names(serde_json::json!(["vite"]), "vitest"));
    assert!(names(serde_json::json!(["/^tauri(-.+)?$/"]), "tauri-build"));
    assert!(!names(
        serde_json::json!(["/^tauri(-.+)?$/"]),
        "@tauri-apps/api"
    ));
    assert!(names(
        serde_json::json!(["/^@tauri-apps\\//"]),
        "@tauri-apps/api"
    ));
    assert!(!names(serde_json::json!(["/^@tauri-apps\\//"]), "tauri"));
    assert!(names(serde_json::json!(["!vite"]), "react"));
    assert!(!names(serde_json::json!(["!vite"]), "vite"));
    assert!(glob_matches(
        ".github/workflows/*.lock.yml",
        ".github/workflows/a.lock.yml"
    ));
    assert!(!glob_matches(
        ".github/workflows/*.lock.yml",
        ".github/workflows/x/a.lock.yml"
    ));
    assert!(glob_matches(
        "pi-extension/package.json",
        "pi-extension/package.json"
    ));
    assert!(current_version_matches(">=1.0.0", "1.0.0"));
    assert!(!current_version_matches(">=1.0.0", "0.29.0"));
    assert!(current_version_matches("<1.0.0", "0.29.0"));
    assert!(current_version_matches("<0.2.3", "0.2.2"));
}

/// Scenario: The version ceilings that keep a known-bad release out of an
/// automerging lane survive in the settings each update resolves to:
/// unicode-width below 0.2.3 in the cargo patch lane, OpenCode 1.x below 2.
#[test]
fn version_ceilings_reach_their_updates() {
    let config = real_config();
    let ceilings = [
        (
            update(
                "cargo",
                "unicode-width",
                Some("dependencies"),
                "Cargo.toml",
                "patch",
                "0.2.2",
            ),
            "<0.2.3",
        ),
        (
            update(
                "npm",
                "opencode-ai",
                Some("dependencies"),
                "scripts/opencode-pins/v1/package.json",
                "patch",
                "1.19.6",
            ),
            "<2",
        ),
    ];
    for (update, ceiling) in ceilings {
        assert_eq!(
            merged(&config, &update).get("allowedVersions"),
            Some(&Value::from(ceiling)),
            "{} must resolve to `allowedVersions: {ceiling}`",
            update.package
        );
    }
}

/// Scenario: A rule whose update-type matcher is a pattern, such as
/// `!major`, is refused rather than read as a literal that matches nothing.
#[test]
#[should_panic(expected = "is a pattern, which is not replayed")]
fn an_update_type_pattern_is_refused() {
    let mut config = real_config();
    config["packageRules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"matchUpdateTypes": ["!major"], "automerge": true}));
    let _ = mismatches(&config);
}

/// One declaration of a crate in a Cargo.toml that Renovate reads.
struct Declaration {
    krate: String,
    dep_type: &'static str,
    file: String,
}

/// Every crate declaration in the workspace's Cargo.toml files, except those
/// under `tests/`, which `config:recommended` puts in Renovate's ignorePaths.
fn declarations() -> Vec<Declaration> {
    let read = |file: &str| -> toml_edit::DocumentMut {
        fs::read_to_string(repo_root().join(file))
            .unwrap_or_else(|e| panic!("read {file}: {e}"))
            .parse()
            .unwrap_or_else(|e| panic!("parse {file}: {e}"))
    };
    let root = read("Cargo.toml");
    let members = root["workspace"]["members"]
        .as_array()
        .expect("workspace members");
    let mut found = Vec::new();
    for member in members {
        let member = member.as_str().expect("a member is a string");
        if member.starts_with("tests/") {
            continue;
        }
        let file = match member {
            "." => "Cargo.toml".to_string(),
            member => format!("{member}/Cargo.toml"),
        };
        let manifest = read(&file);
        let mut tables: Vec<&dyn toml_edit::TableLike> = vec![manifest.as_table()];
        if let Some(targets) = manifest.get("target").and_then(|t| t.as_table_like()) {
            tables.extend(targets.iter().filter_map(|(_, t)| t.as_table_like()));
        }
        for table in tables {
            for dep_type in ["dependencies", "dev-dependencies", "build-dependencies"] {
                let Some(deps) = table.get(dep_type).and_then(|d| d.as_table_like()) else {
                    continue;
                };
                for (name, spec) in deps.iter() {
                    let krate = spec
                        .as_table_like()
                        .and_then(|t| t.get("package"))
                        .and_then(|p| p.as_str())
                        .unwrap_or(name);
                    found.push(Declaration {
                        krate: krate.to_string(),
                        dep_type,
                        file: file.clone(),
                    });
                }
            }
        }
    }
    found
}

/// The crates Cargo.lock holds at a version with build metadata, such as
/// `0.25.22+spec-1.1.0`, each with the version Renovate reads (without it).
fn locked_with_build_metadata() -> Vec<(String, String)> {
    let lock: toml_edit::DocumentMut = fs::read_to_string(repo_root().join("Cargo.lock"))
        .expect("read Cargo.lock")
        .parse()
        .expect("parse Cargo.lock");
    lock["package"]
        .as_array_of_tables()
        .expect("Cargo.lock packages")
        .iter()
        .filter_map(|p| {
            let (version, _) = p["version"].as_str()?.split_once('+')?;
            Some((p["name"].as_str()?.to_string(), version.to_string()))
        })
        .collect()
}

/// What is wrong with how `config` updates the crates locked with build
/// metadata: each in-range update must come from exactly one declaration and
/// outside any group, or Renovate's Cargo.lock update fails (issue #2948).
fn build_metadata_problems(config: &Value) -> Vec<String> {
    let declarations = declarations();
    let mut problems = Vec::new();
    for (krate, current) in locked_with_build_metadata() {
        let declared: Vec<&Declaration> =
            declarations.iter().filter(|d| d.krate == krate).collect();
        // A 0.x minor is out of range: it edits every Cargo.toml instead.
        let in_range: &[&'static str] = if version(&current).0 >= 1 {
            &["patch", "minor"]
        } else {
            &["patch"]
        };
        for &update_type in in_range.iter().filter(|_| !declared.is_empty()) {
            let proposed: Vec<(&Declaration, Map<String, Value>)> = declared
                .iter()
                .map(|d| {
                    let settings = merged(
                        config,
                        &Update {
                            manager: "cargo",
                            package: &krate,
                            dep_type: Some(d.dep_type),
                            file: &d.file,
                            update_type,
                            current: &current,
                        },
                    );
                    (*d, settings)
                })
                .filter(|(_, s)| s.get("enabled") != Some(&Value::Bool(false)))
                .collect();
            if proposed.len() != 1 {
                let places: Vec<String> = proposed
                    .iter()
                    .map(|(d, _)| format!("{} [{}]", d.file, d.dep_type))
                    .collect();
                problems.push(format!(
                    "{krate} {update_type}: proposed from {} declarations, not 1: {places:?}",
                    proposed.len()
                ));
            }
            if proposed
                .iter()
                .any(|(_, s)| s.get("groupName").is_some_and(|g| !g.is_null()))
            {
                problems.push(format!("{krate} {update_type}: proposed inside a group"));
            }
        }
    }
    problems
}

/// Scenario: For each crate Cargo.lock holds at a version with build metadata,
/// the real renovate.json proposes an in-range update from one declaration and
/// in a PR of its own, so Renovate's Cargo.lock update can succeed.
#[test]
fn a_crate_with_build_metadata_is_updated_from_one_declaration() {
    let problems = build_metadata_problems(&real_config());
    assert!(
        problems.is_empty(),
        "Renovate cannot update Cargo.lock for these crates, so their PRs carry a red \
         `renovate/artifacts` status and wait for a person (issue #2948); extend the TOML \
         crates rules in renovate.json:\n{}",
        problems.join("\n")
    );
}

/// Scenario: Removing any one of the TOML crates rules from renovate.json
/// makes the check above report a problem, so each rule is needed.
#[test]
fn each_build_metadata_rule_is_needed() {
    let mut checked = 0;
    let rules = real_config()["packageRules"].as_array().unwrap().len();
    for at in 0..rules {
        let mut config = real_config();
        let removed = config["packageRules"].as_array_mut().unwrap().remove(at);
        let names = removed.get("matchPackageNames").map(strings);
        if names.is_some_and(|n| n.contains(&"toml") || n.contains(&"toml_edit")) {
            checked += 1;
            assert!(
                !build_metadata_problems(&config).is_empty(),
                "removing this rule must be reported: {removed}"
            );
        }
    }
    assert!(checked > 0, "renovate.json has no TOML crates rule");
}
