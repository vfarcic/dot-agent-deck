//! Issue #648: the Rust toolchain and `cargo-nextest` versions are pinned in
//! **two** places — `devbox.json` and, for the Rust toolchain since issue
//! #3123, `rust-official/flake.nix`, which are what a `devbox shell` installs,
//! and `.github/workflows/`, which is what CI installs — and the whole point of
//! pinning them is that `cargo test-fast` locally and `cargo nextest run` in CI
//! are the same claim. Nothing checked that, and on 2026-08-11 they diverged:
//! an automerged Renovate PR moved `devbox.json` to cargo-nextest 0.9.143 while
//! `ci.yml` stayed on 0.9.140 for eleven days.
//!
//! `scripts/check-pin-lockstep.sh` is the check. These tests are what stop it
//! being a no-op:
//!
//! - one runs it against the **real repository**, which is the guard itself —
//!   it is why a drifted pin turns `cargo test-fast` red on a contributor's
//!   machine and in the three required CI build jobs, rather than waiting for
//!   somebody to diff two files by hand;
//! - the rest drive it against synthetic drifted trees, because a guard whose
//!   failure path is never exercised is indistinguishable from `exit 0`. That
//!   is not a hypothetical worry here: CLAUDE.md rule 5 exists because these
//!   very crates' runtime assertions ran in no gate anywhere for months.
//!
//! Unix-only. The script needs a POSIX shell, the pins it guards are consumed
//! by a devbox that has no Windows support, and the check already reaches
//! `build` and `build-macos` plus the `devbox` job — so gating it here costs
//! nothing and avoids making a Git-Bash path translation the difference
//! between a green and a red `build-windows`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use regex::Regex;
use tempfile::TempDir;

/// The workspace root, from this crate's manifest dir rather than the process
/// cwd, so the tests do not depend on how the runner was invoked.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn script() -> PathBuf {
    repo_root().join("scripts/check-pin-lockstep.sh")
}

/// Same shape as `verify_pr_stream`'s probe: say so loudly rather than failing
/// a contributor's unrelated change on a missing interpreter.
fn bash_present() -> bool {
    Command::new("bash")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_against(root: &Path) -> Output {
    Command::new("bash")
        .arg(script())
        .arg(root)
        .output()
        .expect("run scripts/check-pin-lockstep.sh")
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A synthetic repository holding nothing but the files the script reads.
///
/// Every fixture gets a `rust-official/` at [`RUST`], flake and hashes agreeing;
/// [`Fixture::rust_flake`] rewrites it for the tests that need it to drift.
///
/// Every fixture also gets a `default-pnpm.yml` carrying an agreeing pnpm pin
/// ([`pnpm_workflow`] at [`PNPM`]) unless one of the workflows passed in already
/// names `pnpm/action-setup`. Without it every fixture would also fail the pnpm
/// class (issue #1262), and a test asserting only that the script FAILS — such
/// as `an_unreadable_pin_fails_even_when_every_readable_pin_agrees` — would
/// then pass for the wrong reason.
struct Fixture {
    dir: TempDir,
}

impl Fixture {
    /// `packages` are devbox.json entries verbatim, in the ARRAY form;
    /// `workflows` are `(file name, contents)` pairs written under
    /// `.github/workflows/`.
    fn new(packages: &[&str], workflows: &[(&str, String)]) -> Self {
        let quoted: Vec<String> = packages.iter().map(|p| format!("    \"{p}\"")).collect();
        Self::with_packages(&format!("[\n{}\n  ]", quoted.join(",\n")), workflows)
    }

    /// The same, with the whole `packages` VALUE written verbatim — so a test
    /// can pin the object form devbox itself writes (issue #791), which the
    /// `name@version` strings above cannot express.
    fn with_packages(packages: &str, workflows: &[(&str, String)]) -> Self {
        let dir = tempfile::tempdir().expect("temp dir for the fixture repository");
        fs::write(
            dir.path().join("devbox.json"),
            format!("{{\n  \"packages\": {packages}\n}}\n"),
        )
        .expect("write the fixture devbox.json");

        let wf = dir.path().join(".github/workflows");
        fs::create_dir_all(&wf).expect("create the fixture workflow dir");
        for (name, body) in workflows {
            fs::write(wf.join(name), body).expect("write a fixture workflow");
        }
        // A full-line comment naming the action is not a step, and the
        // scanner ignores it too, so it must not suppress the default.
        if !workflows.iter().any(|(_, body)| {
            body.lines()
                .any(|l| !l.trim_start().starts_with('#') && l.contains("pnpm/action-setup"))
        }) {
            // A name no test passes, so the default can never overwrite a
            // workflow a test supplied (raised by Qodo on #1284).
            assert!(
                workflows
                    .iter()
                    .all(|(name, _)| *name != DEFAULT_PNPM_WORKFLOW),
                "{DEFAULT_PNPM_WORKFLOW} is reserved for the fixture's default pnpm pin"
            );
            fs::write(
                wf.join(DEFAULT_PNPM_WORKFLOW),
                pnpm_workflow(&format!("version: {PNPM}")),
            )
            .expect("write the fixture pnpm workflow");
        }
        let fixture = Self { dir };
        fixture.rust_flake(RUST, RUST);
        fixture
    }

    /// Write `rust-official/`: this repository's own flake and lock, so a test
    /// breaks what ships and not a stand-in, at the version the flake asks for
    /// and the one its hashes are for.
    fn rust_flake(&self, version: &str, hashed: &str) {
        let real = repo_root().join("rust-official");
        let dir = self.dir.path().join("rust-official");
        fs::create_dir_all(&dir).expect("create the fixture Rust flake dir");
        fs::copy(real.join("flake.lock"), dir.join("flake.lock")).expect("copy the Rust lock");
        let flake = fs::read_to_string(real.join("flake.nix")).expect("read the real Rust flake");
        let set = |text: &str, key: &str, value: &str| -> String {
            let line = Regex::new(&format!(r#"(?m)^(\s*){key} = "[0-9.]+";$"#)).expect("a regex");
            assert_eq!(line.find_iter(text).count(), 1, "one `{key}` line");
            line.replace(text, format!(r#"${{1}}{key} = "{value}";"#))
                .into_owned()
        };
        let flake = set(&flake, "rustVersion", version);
        let flake = set(&flake, "version", hashed);
        fs::write(dir.join("flake.nix"), flake).expect("write the fixture Rust flake");
    }

    /// Replace `from`, which must occur, once in a file of `rust-official/`.
    fn edit_rust(&self, file: &str, from: &str, to: &str) {
        let path = self.dir.path().join("rust-official").join(file);
        let text = fs::read_to_string(&path).expect("read the fixture Rust file");
        assert!(text.contains(from), "{file} has no {from:?}");
        fs::write(&path, text.replacen(from, to, 1)).expect("rewrite the fixture Rust file");
    }

    fn run(&self) -> Output {
        run_against(self.dir.path())
    }
}

/// The Rust version the fixtures agree on.
const RUST: &str = "1.97.1";

/// The pnpm version the fixtures agree on.
const PNPM: &str = "11.22.0";

/// Where [`Fixture`] writes its default agreeing pnpm workflow.
const DEFAULT_PNPM_WORKFLOW: &str = "default-pnpm.yml";

/// devbox.json entries that agree with [`workflow`]'s defaults and [`PNPM`].
fn good_packages() -> Vec<&'static str> {
    vec![
        "jq@1.8.2",
        "cargo-nextest@0.9.143",
        "path:rust-official#rust-toolchain",
        "pnpm@11.22.0",
    ]
}

/// A workflow whose one `pnpm/action-setup` step carries `with_lines` verbatim
/// under its `with:` — `version: 11.22.0`, say — followed by a
/// `actions/setup-node` step, which is what follows it in the real files and
/// whose `node-version:` must not be read as a pnpm pin.
fn pnpm_workflow(with_lines: &str) -> String {
    format!(
        "jobs:\n  \
         desktop-web:\n    \
         steps:\n      \
         - uses: pnpm/action-setup@0977fd99725f1db4007ccb2928dbb4e90d06cc86 # v6\n        \
         with:\n          \
         {with_lines}\n      \
         - uses: actions/setup-node@v7\n        \
         with:\n          \
         node-version: 24\n"
    )
}

/// A minimal workflow carrying one of each pin, in the exact spelling the real
/// files and Renovate's customManagers use.
fn workflow(toolchain: &str, nextest: &str) -> String {
    format!(
        "jobs:\n  \
         build:\n    \
         steps:\n      \
         - uses: dtolnay/rust-toolchain@v1\n        \
         with:\n          \
         toolchain: {toolchain}\n      \
         - uses: taiki-e/install-action@v2\n        \
         with:\n          \
         tool: cargo-nextest@{nextest}\n"
    )
}

/// The same two pins in YAML's OTHER spelling. A flow mapping (`with: { … }`)
/// means exactly what the block form means, and renovate.json's unanchored
/// regexes read it — but the toolchain scanner used to anchor at the start of
/// the line, so this whole spelling was invisible to the guard (issue #710).
fn flow_workflow(toolchain: &str, nextest: &str) -> String {
    format!(
        "jobs:\n  \
         build:\n    \
         steps:\n      \
         - uses: dtolnay/rust-toolchain@v1\n        \
         with: {{ toolchain: {toolchain} }}\n      \
         - uses: taiki-e/install-action@v2\n        \
         with: {{tool: cargo-nextest@{nextest}}}\n"
    )
}

fn good_workflows() -> Vec<(&'static str, String)> {
    vec![("ci.yml", workflow("1.97.1", "0.9.143"))]
}

/// THE guard. Everything else in this file exists to prove this assertion can
/// fail; this is the one that runs against what actually ships.
#[test]
fn repository_pins_are_in_lockstep() {
    if !bash_present() {
        eprintln!("SKIP: the pin-lockstep guard needs `bash` on PATH");
        return;
    }
    let out = run_against(&repo_root());
    assert!(
        out.status.success(),
        "devbox.json and .github/workflows/ disagree about a pinned toolchain \
         version — `cargo test-fast` in a devbox shell and `cargo nextest run` \
         in CI would run different builds (issue #648):\n{}",
        combined(&out)
    );
}

/// One renovate.json customManager, compiled: its one file pattern and its one
/// matchString.
struct RenovateManager {
    files: Regex,
    matcher: Regex,
}

/// renovate.json's customManagers that read `dep_name` from the `devbox`
/// datasource, compiled. Found by what they read rather than by position in the
/// array, and required to number exactly `expected`, so adding another manager
/// for the same package goes red here instead of leaving a test comparing the
/// guard against part of what Renovate reads. pnpm has one (issue #1319), and
/// so does cargo-nextest (issue #2800); the Rust toolchain, read as package
/// `rustc`, has three — the workflows, Cargo.toml's `rust-version` (issue
/// #1478) and rust-official/flake.nix (issue #3123).
fn renovate_devbox_managers(dep_name: &str, expected: usize) -> Vec<RenovateManager> {
    let text = fs::read_to_string(repo_root().join("renovate.json")).expect("read renovate.json");
    let config: serde_json::Value =
        serde_json::from_str(&text).expect("renovate.json is not valid JSON");
    let managers: Vec<&serde_json::Value> = config["customManagers"]
        .as_array()
        .expect("renovate.json has a customManagers array")
        .iter()
        .filter(|m| m["depNameTemplate"] == dep_name && m["datasourceTemplate"] == "devbox")
        .collect();
    assert_eq!(
        managers.len(),
        expected,
        "renovate.json must carry exactly {expected} customManager(s) reading {dep_name} \
         from the devbox datasource (issues #1319, #1478, #2800)"
    );
    for manager in &managers {
        if let Err(why) = reads_versions_as_devbox_does(manager) {
            panic!("the {dep_name} customManager: {why}");
        }
    }
    managers
        .into_iter()
        .map(|manager| {
            let only = |key: &str| -> String {
                let values = manager[key]
                    .as_array()
                    .unwrap_or_else(|| panic!("the {dep_name} customManager has no {key} array"));
                assert_eq!(
                    values.len(),
                    1,
                    "each {dep_name} customManager must have exactly one {key}; this test \
                     and scripts/check-pin-lockstep.sh agree on ONE canonical layout"
                );
                values[0]
                    .as_str()
                    .unwrap_or_else(|| panic!("{key} holds a non-string"))
                    .to_string()
            };
            // managerFilePatterns wraps a regex in slashes, JavaScript-style.
            let file_pattern = only("managerFilePatterns");
            let file_pattern = file_pattern
                .strip_prefix('/')
                .and_then(|p| p.strip_suffix('/'))
                .unwrap_or_else(|| panic!("the {dep_name} managerFilePatterns entry is a /regex/"));
            RenovateManager {
                files: Regex::new(file_pattern)
                    .unwrap_or_else(|e| panic!("the {dep_name} managerFilePatterns regex: {e}")),
                matcher: Regex::new(&only("matchStrings"))
                    .unwrap_or_else(|e| panic!("the {dep_name} matchString: {e}")),
            }
        })
        .collect()
}

/// A devbox-datasource customManager must read its bare `X.Y.Z` as the exact
/// version, as the devbox manager reads devbox.json's half of the same pin:
/// it sets no `versioningTemplate`, inheriting the datasource's `devbox`
/// versioning, or sets `devbox` itself. An override such as `cargo` reads
/// `0.9.151` as the range `^0.9.151` (issue #2566), which leaves the extracted
/// sites and the group unchanged while the two halves no longer mean the same
/// version, so neither the site comparisons nor the grouping replay sees it.
///
/// A `(?<versioning>…)` capture in a matchString would set the versioning per
/// match just as an override does, so it is refused too. The other route, a
/// packageRule setting `versioning`, is checked by
/// `renovate_automerge_lanes::each_toolchain_moves_in_one_pr`, which replays
/// the rules for both halves of each pin.
fn reads_versions_as_devbox_does(manager: &serde_json::Value) -> Result<(), String> {
    let captures_versioning = manager["matchStrings"].as_array().is_some_and(|ss| {
        ss.iter()
            .any(|s| s.as_str().is_some_and(|s| s.contains("(?<versioning>")))
    });
    if captures_versioning {
        return Err(
            "captures `versioning` in a matchString, so a match can choose a \
                    versioning other than the devbox one devbox.json's half is read with \
                    (issues #2566, #2800)"
                .to_string(),
        );
    }
    match manager.get("versioningTemplate") {
        None => Ok(()),
        Some(v) if v == "devbox" => Ok(()),
        Some(other) => Err(format!(
            "sets `versioningTemplate: {other}`, so it does not read its pin as the exact \
             version devbox.json's half is read as; drop the override to inherit the devbox \
             datasource's `devbox` versioning (issues #2566, #2800)"
        )),
    }
}

/// Scenario: A devbox-datasource manager that inherits or names `devbox`
/// versioning passes, and one overridden to `cargo` or `semver`, or capturing
/// `versioning` from the file, is refused, so a versioning regression cannot
/// hide behind unchanged sites.
#[test]
fn a_devbox_manager_with_another_versioning_is_refused() {
    let with = |v: serde_json::Value| -> serde_json::Value {
        let mut m =
            serde_json::json!({"datasourceTemplate": "devbox", "depNameTemplate": "cargo-nextest"});
        if !v.is_null() {
            m["versioningTemplate"] = v;
        }
        m
    };
    assert!(reads_versions_as_devbox_does(&with(serde_json::Value::Null)).is_ok());
    assert!(reads_versions_as_devbox_does(&with("devbox".into())).is_ok());
    assert!(reads_versions_as_devbox_does(&with("cargo".into())).is_err());
    assert!(reads_versions_as_devbox_does(&with("semver".into())).is_err());
    let mut capturing = with(serde_json::Value::Null);
    capturing["matchStrings"] = serde_json::json!([
        "tool:\\s*cargo-nextest@(?<currentValue>\\d+\\.\\d+\\.\\d+)(?<versioning>\\S*)"
    ]);
    assert!(reads_versions_as_devbox_does(&capturing).is_err());
}

/// What `managers` extract under `root`, as `<file>:<line> <version>` — the
/// same shape the guard's `--*-sites` modes print, with the line being the one
/// the captured `currentValue` sits on.
///
/// The candidate files are the repository root's own files,
/// `.github/workflows/`'s and `rust-official/`'s, which is every place a manager
/// here points at; each
/// manager's file pattern then picks among them, as Renovate's does among the
/// repository's files.
fn renovate_sites(managers: &[RenovateManager], root: &Path) -> Vec<String> {
    let mut rels: Vec<String> = Vec::new();
    for (dir, prefix) in [
        (root.to_path_buf(), ""),
        (root.join(".github/workflows"), ".github/workflows/"),
        (root.join("rust-official"), "rust-official/"),
    ] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry.expect("read a directory entry");
            if entry.path().is_file() {
                rels.push(format!("{prefix}{}", entry.file_name().to_string_lossy()));
            }
        }
    }
    rels.sort();
    let mut sites = Vec::new();
    for manager in managers {
        for rel in rels.iter().filter(|rel| manager.files.is_match(rel)) {
            let text = fs::read_to_string(root.join(rel)).expect("read a candidate file");
            for caps in manager.matcher.captures_iter(&text) {
                let value = caps
                    .name("currentValue")
                    .expect("the matchString captures currentValue");
                let line = text[..value.start()].matches('\n').count() + 1;
                let version = value.as_str();
                sites.push(format!("{rel}:{line} {version}"));
            }
        }
    }
    sites.sort();
    sites
}

/// What renovate.json's pnpm customManager extracts under `root`.
fn renovate_pnpm_sites(root: &Path) -> Vec<String> {
    renovate_sites(&renovate_devbox_managers("pnpm", 1), root)
}

/// What `scripts/check-pin-lockstep.sh <mode>` reports under `root`, for
/// `--pnpm-sites`, `--toolchain-sites` or `--nextest-sites`: the sites it
/// reads, sorted, and its `!ERR` lines for the ones it rejects.
fn guard_sites(mode: &str, root: &Path) -> (Vec<String>, Vec<String>) {
    let out = Command::new("bash")
        .arg(script())
        .arg(mode)
        .arg(root)
        .output()
        .unwrap_or_else(|e| panic!("run scripts/check-pin-lockstep.sh {mode}: {e}"));
    assert!(out.status.success(), "{mode} failed:\n{}", combined(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let (errors, mut sites): (Vec<String>, Vec<String>) = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .partition(|l| l.starts_with("!ERR "));
    sites.sort();
    (sites, errors)
}

/// Issue #1319, and the other half of THE guard above. The workflows' pnpm pin
/// is read by Renovate through a regex customManager, which matches one layout,
/// while the guard finds a pnpm step by walking the YAML. If the two ever
/// disagree about which sites exist, a pin can be one the guard compares and
/// Renovate never bumps — so the next grouped pnpm PR carries only devbox.json's
/// half and fails the lockstep check. This runs the matchString straight out of
/// renovate.json over the real workflows and requires exactly the sites, lines
/// and versions the guard reads, with nothing rejected.
#[test]
fn renovate_reads_exactly_the_pnpm_sites_the_guard_finds() {
    if !bash_present() {
        eprintln!("SKIP: the pin-lockstep guard needs `bash` on PATH");
        return;
    }
    let root = repo_root();
    let (guard, errors) = guard_sites("--pnpm-sites", &root);
    assert!(
        errors.is_empty(),
        "scripts/check-pin-lockstep.sh rejects a pnpm site in .github/workflows/:\n{}",
        errors.join("\n")
    );
    assert!(
        !guard.is_empty(),
        "the guard found no pnpm/action-setup site at all, so this comparison \
         would pass vacuously"
    );
    assert_eq!(
        renovate_pnpm_sites(&root),
        guard,
        "renovate.json's pnpm customManager and scripts/check-pin-lockstep.sh \
         disagree about which pnpm pins exist in .github/workflows/ (left: what \
         Renovate extracts, right: what the guard reads). A site only the guard \
         reads is one Renovate never bumps (issue #1319)."
    );
}

/// The Rust toolchain's customManagers (issue #1478) — package `rustc` from the
/// devbox datasource — split into the sites they extract under the workflows
/// and the ones they extract anywhere else.
fn renovate_rustc_sites(root: &Path) -> (Vec<String>, Vec<String>) {
    renovate_sites(&renovate_devbox_managers("rustc", 3), root)
        .into_iter()
        .partition(|site| site.starts_with(".github/workflows/"))
}

/// Issue #1478, the Rust toolchain's copy of the pnpm test above. Since #1478
/// Renovate reads the workflows' `toolchain:` pins only through renovate.json's
/// `rustc` regex — the github-actions manager's `uses-with` lane, which parsed
/// the YAML, is disabled for `rust` — so a pin the guard compares and the regex
/// misses is one the grouped Rust PR would leave behind, failing the lockstep
/// check on the PR meant to satisfy it. This runs the matchString out of
/// renovate.json over the real workflows and requires exactly the sites, lines
/// and versions the guard reads, with nothing rejected.
#[test]
fn renovate_reads_exactly_the_toolchain_sites_the_guard_finds() {
    if !bash_present() {
        eprintln!("SKIP: the pin-lockstep guard needs `bash` on PATH");
        return;
    }
    let root = repo_root();
    let (guard, errors) = guard_sites("--toolchain-sites", &root);
    assert!(
        errors.is_empty(),
        "scripts/check-pin-lockstep.sh rejects a Rust toolchain site in .github/workflows/:\n{}",
        errors.join("\n")
    );
    assert!(
        !guard.is_empty(),
        "the guard found no `toolchain:` site at all, so this comparison would \
         pass vacuously"
    );
    let (workflows, _) = renovate_rustc_sites(&root);
    assert_eq!(
        workflows, guard,
        "renovate.json's workflow `rustc` customManager and scripts/check-pin-lockstep.sh \
         disagree about which Rust toolchain pins exist in .github/workflows/ (left: \
         what Renovate extracts, right: what the guard reads). A site only the guard \
         reads is one the grouped Rust PR never bumps (issue #1478)."
    );
}

/// Issue #1478: Cargo.toml's `[workspace.package] rust-version` moves in the
/// grouped Rust PR only because a customManager reads it — Renovate's cargo
/// manager does not — so this requires renovate.json's `rustc` managers to
/// extract exactly one site in Cargo.toml: the declaration
/// `the_declared_msrv_matches_the_pinned_toolchain` reads, at its line and
/// value. Zero would leave the MSRV behind on every Rust PR; two would mean the
/// regex also matches something that is not the declaration.
#[test]
fn renovate_reads_exactly_the_declared_msrv() {
    let (line, declared) = declared_msrv();
    let (_, elsewhere) = renovate_rustc_sites(&repo_root());
    let in_manifest: Vec<String> = elsewhere
        .into_iter()
        .filter(|site| !site.starts_with("rust-official/"))
        .collect();
    assert_eq!(
        in_manifest,
        vec![format!("Cargo.toml:{line} {declared}")],
        "renovate.json's `rustc` customManagers must extract Cargo.toml's \
         `[workspace.package] rust-version` and nothing else outside \
         .github/workflows/ and rust-official/ (issue #1478)"
    );
}

/// Issue #3123: the devbox shell's Rust version moves in the grouped Rust PR
/// only because a customManager reads it out of rust-official/flake.nix, so this
/// requires renovate.json to extract exactly that line there. The line number
/// counts: `pins.version` holds the same version, and a bump of that one would
/// leave the shell on its old toolchain.
#[test]
fn renovate_reads_exactly_the_rust_flakes_version() {
    let root = repo_root();
    let (_, elsewhere) = renovate_rustc_sites(&root);
    let in_flake: Vec<&String> = elsewhere
        .iter()
        .filter(|site| site.starts_with("rust-official/"))
        .collect();
    let flake = fs::read_to_string(root.join("rust-official/flake.nix")).expect("read the flake");
    let site = (1..)
        .zip(flake.lines())
        .find_map(|(number, line)| {
            let version = line.trim().strip_prefix("rustVersion = \"")?;
            let version = version.strip_suffix("\";")?;
            Some(format!("rust-official/flake.nix:{number} {version}"))
        })
        .expect("the flake names its Rust version");
    assert_eq!(
        in_flake,
        [&site],
        "renovate.json must extract `rustVersion` and nothing else from \
         rust-official/flake.nix, or the devbox shell stays behind on the next Rust PR"
    );
}

/// Issue #2051: each real OpenCode CI's lane 1 runs is pinned twice — in
/// `scripts/opencode-pins/<dir>/package.json` with its `package-lock.json`,
/// which `scripts/install-pinned-opencode.sh` installs with `npm ci`, and as
/// `scripts/box/bootstrap.sh`'s `<VAR>=<X.Y.Z>`, which a dev box installs and
/// the same tests find there. One entry per pin: its directory, its npm
/// package and its bootstrap variable.
const OPENCODE_PINS: [(&str, &str, &str); 2] = [
    (
        "scripts/opencode-pins/v1",
        "opencode-ai",
        "OPENCODE_1_VERSION",
    ),
    (
        "scripts/opencode-pins/v2",
        "@opencode/cli",
        "OPENCODE_2_VERSION",
    ),
];

fn read_json(rel: &str) -> serde_json::Value {
    let text =
        fs::read_to_string(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{rel} is not valid JSON: {e}"))
}

/// `bootstrap.sh`'s `<var>=<value>` lines, as `(line, value)`.
fn bootstrap_assignments(var: &str) -> Vec<(usize, String)> {
    let text = fs::read_to_string(repo_root().join("scripts/box/bootstrap.sh"))
        .expect("read scripts/box/bootstrap.sh");
    let prefix = format!("{var}=");
    text.lines()
        .enumerate()
        .filter_map(|(n, line)| line.strip_prefix(&prefix).map(|v| (n + 1, v.to_string())))
        .collect()
}

/// The exact version `dir`'s package.json pins `package` at, after checking
/// that its lockfile records that same version, with an integrity hash, as
/// the root's dependency and as the installed package.
fn opencode_pin(dir: &str, package: &str) -> String {
    let manifest = read_json(&format!("{dir}/package.json"));
    let pinned = manifest["dependencies"][package]
        .as_str()
        .unwrap_or_else(|| panic!("{dir}/package.json must depend on {package}"))
        .to_string();
    assert!(
        Regex::new(r"^\d+\.\d+\.\d+$").unwrap().is_match(&pinned),
        "{dir}/package.json must pin {package} to an exact X.Y.Z, not {pinned:?}"
    );
    let lock = read_json(&format!("{dir}/package-lock.json"));
    assert_eq!(
        lock["packages"][""]["dependencies"][package], pinned,
        "{dir}/package-lock.json's root must name the version package.json pins"
    );
    let installed = &lock["packages"][format!("node_modules/{package}")];
    assert_eq!(
        installed["version"], pinned,
        "{dir}/package-lock.json must lock {package} at {pinned}"
    );
    assert!(
        installed["integrity"]
            .as_str()
            .is_some_and(|i| i.starts_with("sha512-")),
        "{dir}/package-lock.json must record {package}'s integrity hash: {installed}"
    );
    pinned
}

#[test]
fn opencode_pins_agree_with_their_lockfiles_and_the_box_bootstrap() {
    for (dir, package, var) in OPENCODE_PINS {
        let pinned = opencode_pin(dir, package);
        let bootstrap = bootstrap_assignments(var);
        assert_eq!(
            bootstrap
                .iter()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>(),
            vec![pinned.as_str()],
            "scripts/box/bootstrap.sh must assign {var} once, to the {package} version \
             {dir}/package.json pins (issue #2051)"
        );
    }
}

/// The two bootstrap lines are where Renovate's regex managers read them, and
/// as the package each names: a reformatted line would silently stop being
/// bumped while the npm side moved on, which the test above then reports only
/// after the fact.
#[test]
fn renovate_reads_the_box_bootstraps_opencode_pins() {
    let config = read_json("renovate.json");
    let bootstrap = "scripts/box/bootstrap.sh";
    let text = fs::read_to_string(repo_root().join(bootstrap)).expect("read bootstrap.sh");
    let mut sites = Vec::new();
    for manager in config["customManagers"].as_array().expect("customManagers") {
        let reads_bootstrap = manager["managerFilePatterns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str())
            .filter_map(|p| p.strip_prefix('/').and_then(|p| p.strip_suffix('/')))
            .any(|p| {
                Regex::new(p)
                    .expect("a managerFilePatterns regex")
                    .is_match(bootstrap)
            });
        if !reads_bootstrap {
            continue;
        }
        for matcher in manager["matchStrings"].as_array().expect("matchStrings") {
            let matcher = Regex::new(matcher.as_str().expect("a matchString")).expect("a regex");
            for caps in matcher.captures_iter(&text) {
                let value = caps.name("currentValue").expect("captures currentValue");
                let line = text[..value.start()].matches('\n').count() + 1;
                sites.push((
                    manager["depNameTemplate"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    manager["datasourceTemplate"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    line,
                    value.as_str().to_string(),
                ));
            }
        }
    }
    sites.sort();
    let mut expected: Vec<(String, String, usize, String)> = OPENCODE_PINS
        .iter()
        .map(|(dir, package, var)| {
            let [(line, _)] = bootstrap_assignments(var)[..] else {
                panic!("bootstrap.sh must assign {var} exactly once");
            };
            (
                package.to_string(),
                "npm".to_string(),
                line,
                opencode_pin(dir, package),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(
        sites, expected,
        "renovate.json's customManagers must read exactly bootstrap.sh's two OpenCode pins, \
         as npm's opencode-ai and @opencode/cli (issue #2051)"
    );
}

/// Issue #2566: Renovate ages each dependency on its own, so a group whose
/// halves carry different `minimumReleaseAge`s opens with the younger-allowed
/// half alone. PR #2527 moved bootstrap.sh's OpenCode 2.x while the npm lane's
/// three days held scripts/opencode-pins/v2 back. Each OpenCode rule must
/// apply to both managers and carry the npm lane's age.
#[test]
fn renovate_ages_both_halves_of_each_opencode_pin_alike() {
    let config = read_json("renovate.json");
    let rules = config["packageRules"].as_array().expect("packageRules");
    let npm_lane: Vec<&serde_json::Value> = rules
        .iter()
        .filter(|r| r["matchManagers"] == serde_json::json!(["npm"]))
        .filter(|r| r["matchPackageNames"].is_null() && r["matchFileNames"].is_null())
        .filter(|r| r["minimumReleaseAge"].is_string())
        .collect();
    let [npm_lane] = npm_lane[..] else {
        panic!(
            "renovate.json must carry exactly one npm-wide minimumReleaseAge rule, found {}",
            npm_lane.len()
        );
    };
    let age = &npm_lane["minimumReleaseAge"];
    for (_, package, _) in OPENCODE_PINS {
        let own: Vec<&serde_json::Value> = rules
            .iter()
            .filter(|r| r["matchPackageNames"] == serde_json::json!([package]))
            .filter(|r| r["groupName"].is_string())
            .collect();
        let [rule] = own[..] else {
            panic!(
                "renovate.json must carry exactly one group rule for {package}, found {}",
                own.len()
            );
        };
        assert!(
            rule["matchManagers"].is_null(),
            "the {package} rule must apply to the npm and the regex manager alike"
        );
        assert_eq!(
            &rule["minimumReleaseAge"], age,
            "the {package} rule must carry the npm lane's minimumReleaseAge, or its bootstrap \
             half arrives without its npm half (PR #2527)"
        );
    }
}

/// What renovate.json's cargo-nextest customManager extracts under `root`.
fn renovate_nextest_sites(root: &Path) -> Vec<String> {
    renovate_sites(&renovate_devbox_managers("cargo-nextest", 1), root)
}

/// Issue #2800, cargo-nextest's copy of the pnpm and toolchain tests above.
/// The workflows' `tool: cargo-nextest@` pins are read from the devbox
/// datasource and grouped with devbox.json's cargo-nextest, so one PR moves
/// both halves; a pin the guard compares and the regex misses is one that
/// grouped PR would leave behind, failing the lockstep check on the PR meant to
/// satisfy it. This runs the matchString out of renovate.json over the real
/// workflows and requires exactly the sites, lines and versions the guard
/// reads, with nothing rejected. It replaces #2566's check that the manager
/// read crates.io with `semver` versioning: the devbox datasource's own
/// versioning reads the bare pin as the exact version it is.
#[test]
fn renovate_reads_exactly_the_nextest_sites_the_guard_finds() {
    if !bash_present() {
        eprintln!("SKIP: the pin-lockstep guard needs `bash` on PATH");
        return;
    }
    let root = repo_root();
    let (guard, errors) = guard_sites("--nextest-sites", &root);
    assert!(
        errors.is_empty(),
        "scripts/check-pin-lockstep.sh rejects a cargo-nextest site in .github/workflows/:\n{}",
        errors.join("\n")
    );
    assert!(
        !guard.is_empty(),
        "the guard found no `tool: cargo-nextest@` site at all, so this comparison \
         would pass vacuously"
    );
    assert_eq!(
        renovate_nextest_sites(&root),
        guard,
        "renovate.json's cargo-nextest customManager and scripts/check-pin-lockstep.sh \
         disagree about which cargo-nextest pins exist in .github/workflows/ (left: \
         what Renovate extracts, right: what the guard reads). A site only the guard \
         reads is one the grouped cargo-nextest PR never bumps (issue #2800)."
    );
}

/// Issue #2568: the gap #2566 found in the workflows' cargo-nextest manager
/// while it read crates.io, for every custom manager that reads the `crate`
/// datasource (tauri-driver, cross) or takes its datasource from the file it
/// reads, which for cargo-shear and cargo-mutants is `crate`. (cargo-nextest
/// reads the devbox datasource since issue #2800.)
/// Each must read its pin as an exact version, so a manager added later in
/// either shape is held to it too.
#[test]
fn renovate_reads_every_crate_custom_pin_as_an_exact_version() {
    let config = read_json("renovate.json");
    let managers = config["customManagers"].as_array().expect("customManagers");
    let can_read_crate = |m: &serde_json::Value| {
        m["datasourceTemplate"] == "crate"
            || (m.get("datasourceTemplate").is_none()
                && m["matchStrings"].as_array().is_some_and(|ss| {
                    ss.iter()
                        .any(|s| s.as_str().is_some_and(|s| s.contains("(?<datasource>")))
                }))
    };
    let label = |m: &serde_json::Value| {
        m["depNameTemplate"]
            .as_str()
            .map_or_else(|| format!("{}", m["managerFilePatterns"]), str::to_string)
    };
    let crate_managers: Vec<&serde_json::Value> =
        managers.iter().filter(|m| can_read_crate(m)).collect();
    let names: Vec<String> = crate_managers.iter().map(|m| label(m)).collect();
    for expected in ["tauri-driver", "cross"] {
        assert!(
            names.iter().any(|n| n == expected),
            "expected a crate-datasource custom manager for {expected}, found {names:?}; \
             if it moved to another datasource, update this list"
        );
    }
    assert!(
        crate_managers
            .iter()
            .any(|m| m.get("datasourceTemplate").is_none()),
        "expected the comment-driven manager (find-targets.sh's cargo-shear and \
         cargo-mutants) among {names:?}"
    );
    let caret: Vec<String> = crate_managers
        .iter()
        .filter(|m| m["versioningTemplate"] != "semver")
        .map(|m| label(m))
        .collect();
    assert!(
        caret.is_empty(),
        "these custom managers can read the crate datasource without `versioningTemplate: \
         \"semver\"`, so cargo versioning reads each bare X.Y.Z pin as `^X.Y.Z` and Renovate \
         offers no update inside that range (issue #2568): {caret:?}"
    );
}

#[test]
fn agreeing_fixture_passes() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(&good_packages(), &good_workflows()).run();
    assert!(
        out.status.success(),
        "a fixture whose two sides agree must pass, or every failure below \
         proves nothing about drift:\n{}",
        combined(&out)
    );
}

#[test]
fn drifted_nextest_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The exact shape of the reported bug: devbox ahead, workflow behind.
    let out = Fixture::new(
        &good_packages(),
        &[("ci.yml", workflow("1.97.1", "0.9.140"))],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "0.9.143 vs 0.9.140 must fail:\n{text}"
    );
    assert!(
        text.contains("cargo-nextest") && text.contains("0.9.140") && text.contains("0.9.143"),
        "the failure must name the class and BOTH versions, or it cannot be \
         acted on without opening the files:\n{text}"
    );
}

#[test]
fn drifted_toolchain_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The hazard PR #647 is held open to avoid: workflows moved to a Rust
    // nixpkgs does not carry yet, devbox left behind.
    let out = Fixture::new(
        &good_packages(),
        &[("ci.yml", workflow("1.98.0", "0.9.143"))],
    )
    .run();
    let text = combined(&out);
    assert!(!out.status.success(), "1.97.1 vs 1.98.0 must fail:\n{text}");
    assert!(
        text.contains("Rust toolchain") && text.contains("1.98.0"),
        "the failure must name the class and the version:\n{text}"
    );
}

#[test]
fn one_drifted_workflow_among_several_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // Seven `toolchain:` sites live across three files today, so "all but one
    // agree" is the realistic way a half-applied bump looks.
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("release.yml", workflow("1.97.1", "0.9.143")),
            (
                "aarch64-crossbuild-check.yml",
                workflow("1.98.0", "0.9.143"),
            ),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a half-applied bump must fail:\n{text}"
    );
    assert!(
        text.contains("aarch64-crossbuild-check.yml"),
        "the failure must point at the file that was missed:\n{text}"
    );
}

/// The shape every Renovate Rust PR arrives in (issue #3123): all the versions
/// moved and the hashes not, because Renovate cannot run the script that writes
/// them. The failure has to name that script.
#[test]
fn rust_hashes_left_behind_by_a_bump_fail() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let fixture = Fixture::new(
        &good_packages(),
        &[("ci.yml", workflow("1.98.0", "0.9.143"))],
    );
    fixture.rust_flake("1.98.0", "1.97.1");
    let out = fixture.run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "hashes of another Rust version must fail:\n{text}"
    );
    assert!(
        text.contains("scripts/update-rust-hashes.sh")
            && text.contains("1.97.1")
            && text.contains("1.98.0"),
        "the failure must name both versions and the script to run:\n{text}"
    );

    fixture.rust_flake("1.98.0", "1.98.0");
    let out = fixture.run();
    assert!(
        out.status.success(),
        "the same bump with its hashes updated must pass:\n{}",
        combined(&out)
    );
}

/// The devbox shell left on the old version while the workflows moved.
#[test]
fn a_rust_flake_behind_the_workflows_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(
        &good_packages(),
        &[("ci.yml", workflow("1.98.0", "0.9.143"))],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("rust-official/ pins 1.97.1"),
        "a devbox shell behind CI must fail and name the side to fix:\n{text}"
    );
}

/// A `rustVersion` Renovate's regex cannot read would stay behind silently.
#[test]
fn an_unreadable_rust_flake_version_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let fixture = Fixture::new(&good_packages(), &good_workflows());
    fixture.edit_rust("flake.nix", "rustVersion = ", "rustVersion  =  ");
    let out = fixture.run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("silently stops being tracked"),
        "a version line in another shape must fail:\n{text}"
    );
}

/// Run the guard over good fixtures with one edit to `rust-official/`, and
/// require it to fail with `message`.
fn rust_edit_fails(file: &str, from: &str, to: &str, message: &str) {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let fixture = Fixture::new(&good_packages(), &good_workflows());
    let before = fixture.run();
    assert!(before.status.success(), "{}", combined(&before));
    fixture.edit_rust(file, from, to);
    let out = fixture.run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains(message),
        "{from:?} -> {to:?} in {file} must fail with {message:?}:\n{text}"
    );
}

/// The release the updater's `curl` stand-in serves: target, component and a hash
/// no other archive has, so that one in the wrong place shows.
#[cfg(unix)]
fn manifest_hashes() -> Vec<(&'static str, &'static str, String)> {
    let mut hashes = Vec::new();
    for target in [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ] {
        for component in ["rustc", "rust-std", "cargo", "clippy", "rustfmt"] {
            hashes.push((target, component, format!("{:064x}", hashes.len() + 1)));
        }
    }
    hashes
}

/// Run a copy of scripts/update-rust-hashes.sh over the repository's own flake
/// with `edit` applied, and give back its output and the flake before and after.
/// `curl` and `nix-instantiate` are stand-ins: the first serves a manifest with
/// the hashes of [`manifest_hashes`], and only when told first of all to ignore
/// the user's configuration; the second accepts or refuses the result.
#[cfg(unix)]
fn run_hash_updater(
    args: &[&str],
    edit: impl Fn(&str) -> String,
    nix_accepts: bool,
) -> (Output, String, String) {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(&good_packages(), &good_workflows());
    fixture.rust_flake("1.98.0", RUST);
    let root = fixture.dir.path();
    let script = "scripts/update-rust-hashes.sh";
    fs::create_dir(root.join("scripts")).expect("create scripts/");
    fs::copy(repo_root().join(script), root.join(script)).expect("copy the updater");

    let mut manifest = String::from("date = \"2026-01-02\"\n");
    for (target, component, hash) in manifest_hashes() {
        manifest += &format!(
            "xz_url = \"https://static.rust-lang.org/dist/2026-01-02/\
             {component}-1.98.0-{target}.tar.xz\"\nxz_hash = \"{hash}\"\n"
        );
    }
    fs::write(root.join("manifest.toml"), manifest).expect("write the manifest");
    let bin = root.join("bin");
    fs::create_dir(&bin).expect("create bin/");
    let curl = "[ \"$1\" = -q ] || { echo 'curl reads ~/.curlrc' >&2; exit 2; }
while [ \"$1\" != -o ]; do shift; done; cat \"$MANIFEST\" > \"$2\"";
    let nix = if nix_accepts { "exit 0" } else { "exit 1" };
    for (name, body) in [("curl", curl), ("nix-instantiate", nix)] {
        let path = bin.join(name);
        fs::write(&path, format!("#!/usr/bin/env bash\n{body}\n")).expect("write a stand-in");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make it executable");
    }

    let flake = root.join("rust-official/flake.nix");
    let before = edit(&fs::read_to_string(&flake).expect("read the flake"));
    fs::write(&flake, &before).expect("write the edited flake");
    let path = std::env::var("PATH").unwrap_or_default();
    let out = Command::new("bash")
        .arg(root.join(script))
        .args(args)
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("MANIFEST", root.join("manifest.toml"))
        .output()
        .expect("run the updater");
    let after = fs::read_to_string(&flake).expect("read the flake again");
    let files = fs::read_dir(root.join("rust-official")).expect("list rust-official/");
    assert_eq!(files.count(), 2, "the updater left a temporary file behind");
    (out, before, after)
}

/// The updater changes the region between its markers and nothing else, and puts
/// each archive's hash at that archive's place.
#[cfg(unix)]
#[test]
fn the_rust_hash_updater_replaces_its_region_only() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let (out, before, after) = run_hash_updater(&[], str::to_string, true);
    assert!(out.status.success(), "{}", combined(&out));
    let split = |text: &str| -> [String; 3] {
        let (head, rest) = text.split_once("# BEGIN PINS\n").expect("a BEGIN marker");
        let (pins, tail) = rest.split_once("# END PINS\n").expect("an END marker");
        [head, pins, tail].map(str::to_string)
    };
    let ([head, _, tail], [new_head, pins, new_tail]) = (split(&before), split(&after));
    assert_eq!((head, tail), (new_head, new_tail));
    for (target, component, hash) in manifest_hashes() {
        let (_, block) = pins
            .split_once(&format!("{target} = {{\n"))
            .expect("the target");
        let (block, _) = block.split_once("};").expect("the target's end");
        let pin = format!("{component} = \"{hash}\";");
        assert!(
            block.lines().any(|l| l.trim() == pin),
            "{target} {pin}\n{pins}"
        );
    }
    assert!(pins.contains("version = \"1.98.0\";"), "{pins}");
}

/// A flake the updater cannot edit safely stays byte for byte as it was. With
/// the markers in the wrong order it once cut off everything after the first
/// and reported success.
#[cfg(unix)]
#[test]
fn the_rust_hash_updater_leaves_a_flake_it_cannot_edit_alone() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let swapped = |s: &str| {
        s.replace("# BEGIN PINS", "# X PINS")
            .replace("# END PINS", "# BEGIN PINS")
            .replace("# X PINS", "# END PINS")
    };
    let no_end = |s: &str| s.replace("      # END PINS\n", "");
    let twice = |s: &str| s.replace("# END PINS\n", "# END PINS\n      # BEGIN PINS\n");
    let same = |s: &str| s.to_string();
    type Edit<'a> = &'a dyn Fn(&str) -> String;
    let cases: [(&str, Edit, bool, &str); 4] = [
        ("swapped markers", &swapped, true, "it is unchanged"),
        ("no END marker", &no_end, true, "it is unchanged"),
        ("a second BEGIN marker", &twice, true, "it is unchanged"),
        ("a result Nix refuses", &same, false, "not be valid Nix"),
    ];
    for (name, edit, nix_accepts, message) in cases {
        let (out, before, after) = run_hash_updater(&[], edit, nix_accepts);
        let text = combined(&out);
        assert!(
            !out.status.success() && text.contains(message),
            "{name} must fail with {message:?}:\n{text}"
        );
        assert_eq!(before, after, "{name}: the flake changed");
    }
}

/// A published release does not change, so the updater refuses a hash that
/// differs from the one already pinned for the same version, unless told to take
/// it. A second run and a component that had no hash yet are not such a change.
#[cfg(unix)]
#[test]
fn the_rust_hash_updater_refuses_a_changed_hash_of_the_same_version() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let (out, _, written) = run_hash_updater(&[], str::to_string, true);
    assert!(out.status.success(), "{}", combined(&out));
    let (_, _, hash) = &manifest_hashes()[13];
    let pin = format!("clippy = \"{hash}\";");
    let changed = written.replace(hash, &"e".repeat(64));
    let missing = written.replace(&format!("          {pin}\n"), "");
    assert!(changed != written && missing != written, "{written}");

    for (name, flake) in [("a second run", &written), ("a missing hash", &missing)] {
        let (out, _, after) = run_hash_updater(&[], |_| flake.clone(), true);
        assert!(out.status.success(), "{name}: {}", combined(&out));
        assert_eq!(after, written, "{name}");
    }

    let (out, before, after) = run_hash_updater(&[], |_| changed.clone(), true);
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("aarch64-apple-darwin clippy \"eeee"),
        "a changed hash must fail and be named:\n{text}"
    );
    assert_eq!(before, after, "the flake changed");

    let accept = ["--accept-changed-hashes"];
    let (out, _, after) = run_hash_updater(&accept, |_| changed.clone(), true);
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(after, written);
}

/// Each component must have a hash for each system, and CI builds the shell on
/// x86_64 Linux only, so a Mac toolchain without clippy fails nowhere else.
/// `devbox.json` used to list the four packages one by one (issue #3123).
#[test]
fn a_rust_component_missing_for_any_system_fails() {
    let flake = fs::read_to_string(repo_root().join("rust-official/flake.nix")).expect("the flake");
    for target in [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ] {
        let start = flake.find(&format!("{target} = {{")).expect("the target");
        for component in ["rustc", "rust-std", "cargo", "clippy", "rustfmt"] {
            let line = flake[start..]
                .lines()
                .find(|l| l.trim().starts_with(&format!("{component} = ")))
                .expect("the component");
            rust_edit_fails(
                "flake.nix",
                &format!("{line}\n"),
                "",
                &format!("no hash of {component} for {target}"),
            );
        }
    }
}

/// Hashes for a component do nothing when the flake does not install it, or
/// does not offer the system at all.
#[test]
fn a_rust_component_or_system_the_flake_leaves_out_fails() {
    rust_edit_fails(
        "flake.nix",
        "\"cargo\" \"clippy\"",
        "\"cargo\"",
        "does not install clippy",
    );
    rust_edit_fails(
        "flake.nix",
        "        aarch64-darwin = \"aarch64-apple-darwin\";\n",
        "",
        "does not supply aarch64-darwin",
    );
}

/// devbox compares a local flake's `flake.nix` alone when it decides whether a
/// shell is up to date, so a toolchain input in another file could change under
/// an existing shell without refreshing it.
#[test]
fn a_rust_toolchain_input_outside_flake_nix_fails() {
    let flake = fs::read_to_string(repo_root().join("rust-official/flake.nix")).expect("the flake");
    let rev = flake
        .split("github:NixOS/nixpkgs/")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the nixpkgs revision");
    let other = "0".repeat(40);
    rust_edit_fails(
        "flake.nix",
        rev,
        "nixos-unstable",
        "must name nixpkgs by its full revision",
    );
    rust_edit_fails("flake.lock", rev, &other, "flake.lock is not at");
    rust_edit_fails("flake.nix", rev, &other, "flake.lock is not at");
    rust_edit_fails(
        "flake.nix",
        "      pins = {",
        "      more = builtins.readFile ./more.json;\n      pins = {",
        "reads another file",
    );
}

/// The guard's searches stop at their first match, and a writer piping into one
/// can then die of SIGPIPE, which `pipefail` reports as "no match". On the real
/// flake that happened now and then. Text longer than a pipe's buffer after the
/// match makes it happen every time.
#[test]
fn a_match_early_in_a_long_rust_flake_is_still_found() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let fixture = Fixture::new(&good_packages(), &good_workflows());
    let hash = "0".repeat(64);
    let mut long: String = (0..6000)
        .map(|i| format!("      pad{i} = {{\n        rustc = \"{hash}\";\n      }};\n"))
        .collect();
    long.push_str("      targets = {");
    fixture.edit_rust("flake.nix", "      targets = {", &long);
    let good = fixture.run();
    assert!(
        good.status.success(),
        "every component is still there:\n{}",
        combined(&good)
    );

    fixture.edit_rust(
        "flake.nix",
        "      pins = {",
        "      more = builtins.readFile ./more.json;\n      pins = {",
    );
    let bad = fixture.run();
    let text = combined(&bad);
    assert!(
        !bad.status.success() && text.contains("reads another file"),
        "the early `readFile` must be found:\n{text}"
    );
}

/// A nixpkgs Rust package listed beside the official toolchain would put two
/// compilers in one shell, with nothing comparing the second's version.
#[test]
fn a_nixpkgs_rust_package_beside_the_flake_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let mut packages = good_packages();
    packages.push("clippy@1.97.1");
    let out = Fixture::new(&packages, &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("lists clippy"),
        "a second source of a Rust tool must fail and be named:\n{text}"
    );
}

#[test]
fn reformatted_toolchain_pin_fails_instead_of_vanishing() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The silent-rot class PR #641 named: Renovate finds these pins with a
    // regex over a bare X.Y.Z, so a value it cannot parse stops being tracked
    // without anything going red. Here it goes red. Note what this fixture
    // does NOT cover — `1.97.x` is not a version in any spelling, so it would
    // fail even if the quotes were ignored. The quoting itself is covered by
    // `a_quoted_but_otherwise_valid_toolchain_pin_fails` below.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: \"1.97.x\"\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest@0.9.143\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a pin Renovate's regex cannot read must fail loudly, not silently \
         stop being a pin:\n{text}"
    );
    assert!(
        text.contains("unreadable"),
        "the failure must say the pin is unreadable rather than merely \
         mismatched:\n{text}"
    );
}

#[test]
fn a_quoted_but_otherwise_valid_toolchain_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The dangerous half of the case above, and the one a YAML formatter
    // actually produces: the quoted value is a PERFECTLY GOOD version, and
    // agrees with devbox.json. YAML gives `"1.97.1"` and `1.97.1` the same
    // meaning, so nothing looks wrong — but renovate.json matches a bare
    // X.Y.Z, so the quotes end the tracking silently. The script used to strip
    // one layer of quotes before testing the value, which normalised this into
    // a pass; the sibling test above only failed because `1.97.x` is not a
    // version in any spelling, so it never covered this.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: \"1.97.1\"\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest@0.9.143\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a quoted toolchain pin is invisible to Renovate and must fail even \
         though its value agrees with devbox.json:\n{text}"
    );
    assert!(
        text.contains("unreadable"),
        "the failure must name the pin as unreadable:\n{text}"
    );
}

#[test]
fn a_quoted_but_otherwise_valid_nextest_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // Same silent-rot class on the other pin. renovate.json wants
    // `tool:` followed DIRECTLY by a bare `cargo-nextest@X.Y.Z`, so quoting the
    // whole scalar stops it being tracked while leaving the version readable to
    // any YAML parser — and to an earlier version of this script, which scanned
    // the line for the token rather than checking Renovate could reach it.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: 1.97.1\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: \"cargo-nextest@0.9.143\"\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a quoted cargo-nextest pin is invisible to Renovate and must fail \
         even though its value agrees with devbox.json:\n{text}"
    );
    assert!(
        text.contains("cannot read"),
        "the failure must say renovate.json cannot read the pin:\n{text}"
    );
}

#[test]
fn an_unreadable_pin_fails_even_when_every_readable_pin_agrees() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // Regression: the scanners run inside `$(...)`, so a subshell setting the
    // failure flag loses it. Caught while writing these tests — the script
    // printed DRIFT for the unreadable pin and then exited 0, because the ONE
    // readable toolchain site agreed with devbox.json and nothing carried the
    // subshell's finding back. A guard that reports a problem and exits clean
    // is worse than no guard: CI stays green and the message scrolls past.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: \"1.97.x\"\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest@0.9.143\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", body.to_string()),
            ("release.yml", workflow("1.97.1", "0.9.143")),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "an unreadable pin must set the exit code, not merely print:\n{text}"
    );
}

#[test]
fn unpinned_nextest_tool_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // `taiki-e/install-action` accepts a bare tool name and floats to latest —
    // which is what ci.yml deliberately moved away from on 2026-08-06.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: 1.97.1\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(!out.status.success(), "a floating tool must fail:\n{text}");
    assert!(
        text.contains("no version"),
        "the failure must say the pin is missing:\n{text}"
    );
}

/// Without its entry in devbox.json the flake's version still agrees with the
/// workflows, and the shell has no Rust toolchain from it at all.
#[test]
fn a_devbox_without_the_rust_flake_entry_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let packages: Vec<&str> = good_packages()
        .into_iter()
        .filter(|p| !p.starts_with("path:rust-official"))
        .collect();
    let out = Fixture::new(&packages, &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("has no \"path:rust-official#rust-toolchain\""),
        "a devbox.json that does not use the flake must fail and name the entry:\n{text}"
    );
}

#[test]
fn a_side_with_no_pins_at_all_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The vacuous-pass guard. If a rename ever made both regexes match nothing,
    // "the versions agree" would be true and worthless.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with:\n          toolchain: 1.97.1\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a class pinned in devbox.json but in no workflow must fail rather \
         than pass by absence:\n{text}"
    );
    assert!(
        text.contains("no workflow pins this class"),
        "the failure must name absence as the cause:\n{text}"
    );
}

#[test]
fn shell_expansions_and_comments_are_not_pins() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // Both live in the real ci.yml: `windows-cross-check` echoes a resolved
    // rustup directory as `toolchain: $…` (diagnostics, not a version), and the
    // `devbox` job's header quotes `tool: cargo-nextest@` in prose. Renovate's
    // regexes skip the first and match the second only where a version follows,
    // so a false positive on either would make this check unusable on the very
    // file it exists for.
    //
    // This became load-bearing for the TOOLCHAIN half only in #710. Until the
    // scanner stopped anchoring at the start of the line, neither the `echo`
    // nor the comment could reach it — both put the token mid-line — so the
    // `$`-expansion skip and the comment exclusion were exercised on the
    // nextest side alone. Un-anchoring is precisely what puts these two lines
    // in front of the toolchain scanner, and they are the reason #710 was not
    // a one-line regex swap.
    let body = "jobs:\n  build:\n    steps:\n      \
                # the pins below are tracked by renovate.json's customManagers, which\n      \
                # match on `toolchain:` and `tool: cargo-nextest@` under .github/workflows\n      \
                - uses: dtolnay/rust-toolchain@v1\n        with:\n          toolchain: 1.97.1\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest@0.9.143\n      \
                - run: |\n          echo \"toolchain: $RESOLVED_TOOLCHAIN_DIR\"\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    assert!(
        out.status.success(),
        "a shell expansion and a prose mention must not be read as pins:\n{}",
        combined(&out)
    );
}

#[test]
fn yaml_extension_and_nested_dirs_match_renovates_file_set() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // renovate.json's managerFilePatterns are `.github/workflows/<name>.ya?ml`
    // — top level, either extension. This check must read the same set: a pin
    // it reads that Renovate does not, or the reverse, is a lockstep between
    // the wrong two things.
    let fixture = Fixture::new(
        &good_packages(),
        &[("ci.yaml", workflow("1.98.0", "0.9.143"))],
    );
    let out = fixture.run();
    assert!(
        !out.status.success(),
        "a `.yaml` workflow is in Renovate's set and must be in this one:\n{}",
        combined(&out)
    );

    let nested = fixture.dir.path().join(".github/workflows/nested");
    fs::create_dir_all(&nested).expect("create a nested workflow dir");
    fs::write(nested.join("ci.yml"), workflow("1.90.0", "0.9.1"))
        .expect("write the nested workflow");
    fs::write(
        fixture.dir.path().join(".github/workflows/ci.yaml"),
        workflow("1.97.1", "0.9.143"),
    )
    .expect("rewrite the top-level workflow");
    let out = fixture.run();
    assert!(
        out.status.success(),
        "a file one level down is outside Renovate's set, so reading it here \
         would fail on pins no bot maintains:\n{}",
        combined(&out)
    );
}

#[test]
fn a_drifted_flow_style_toolchain_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // Issue #710, in the exact shape that made it a hole rather than a wart:
    // one block-style site agreeing with devbox.json, one flow-style site that
    // has drifted. The scanner anchored its grep at `^[[:space:]]*toolchain:`,
    // so the flow site was not a site at all — the class compared the one pin
    // it could see, found it agreeing, and printed `ok` while a pin Renovate
    // tracks and bumps sat a whole minor release away. Verified against the
    // pre-fix script: it exited 0.
    let drifted = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                   with: { toolchain: 1.98.0 }\n      \
                   - uses: taiki-e/install-action@v2\n        with:\n          \
                   tool: cargo-nextest@0.9.143\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("release.yml", drifted.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a flow-style `with: {{ toolchain: X.Y.Z }}` is a pin Renovate bumps, \
         so its drift must fail here rather than pass unseen:\n{text}"
    );
    assert!(
        text.contains("release.yml") && text.contains("1.98.0"),
        "the failure must point at the flow-style file and name its version:\n{text}"
    );
    assert!(
        !text.contains("unreadable"),
        "flow style is ACCEPTED, not reported: calling a perfectly readable \
         pin unreadable would be the opposite false positive:\n{text}"
    );
}

#[test]
fn a_drifted_flow_style_nextest_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The sibling scanner reached the line — it already matched its token
    // anywhere on a non-comment line — but not the VALUE: its token class
    // ran to the closing brace, so `{tool: cargo-nextest@0.9.140}` yielded
    // `0.9.140}`, failed the semver test, and was reported as an unreadable
    // pin. Same class of wrong answer as the toolchain half, arrived at from
    // the other side, and fixed in the same change so the two stay consistent.
    let drifted = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                   with:\n          toolchain: 1.97.1\n      \
                   - uses: taiki-e/install-action@v2\n        \
                   with: {tool: cargo-nextest@0.9.140}\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("release.yml", drifted.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a flow-style cargo-nextest pin that has drifted must fail:\n{text}"
    );
    assert!(
        text.contains("release.yml") && text.contains("0.9.140"),
        "the failure must point at the flow-style file and name its version:\n{text}"
    );
    assert!(
        !text.contains("unreadable"),
        "the drift must be reported as a drift, not mistaken for an \
         unparseable value:\n{text}"
    );
}

#[test]
fn agreeing_flow_style_pins_pass() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // The deliberate decision recorded in the script: a flow-style pin is
    // ACCEPTED and compared rather than reported as unreadable. It has to be —
    // Renovate reads it, so it is tracked, so it can drift, and a guard that
    // refuses to read what Renovate reads is a lockstep between the wrong two
    // things. This is the half that would go red if someone "fixed" the value
    // extraction by widening it back to the rest of the line: `1.97.1 }` is
    // not a version.
    let out = Fixture::new(
        &good_packages(),
        &[("ci.yml", flow_workflow("1.97.1", "0.9.143"))],
    )
    .run();
    assert!(
        out.status.success(),
        "flow style is the same mapping as block style and agrees with \
         devbox.json here, so it must pass:\n{}",
        combined(&out)
    );
}

#[test]
fn a_quoted_flow_style_toolchain_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    // #707's rule survives the #710 rework in the spelling that could most
    // easily have broken it. Reading flow style means stopping the value at a
    // `,` or a `}`, and a careless stop would also swallow the quotes and hand
    // back a valid-looking 1.97.1 — turning the silent-rot case back into a
    // pass. The quotes have to reach the semver test intact here exactly as
    // they do in block style, so the extra key after the comma is deliberate.
    let body = "jobs:\n  build:\n    steps:\n      - uses: dtolnay/rust-toolchain@v1\n        \
                with: { toolchain: \"1.97.1\", components: clippy }\n      \
                - uses: taiki-e/install-action@v2\n        with:\n          \
                tool: cargo-nextest@0.9.143\n";
    let out = Fixture::new(&good_packages(), &[("ci.yml", body.to_string())]).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a quoted pin is invisible to Renovate in either YAML spelling:\n{text}"
    );
    assert!(
        text.contains("unreadable"),
        "the failure must name the pin as unreadable, not merely absent:\n{text}"
    );
}

/// devbox.json's `packages` in the OBJECT form, with `cargo-nextest` carrying
/// per-package options — the exact shape `devbox add … --disable-plugin` leaves
/// behind, applied to a name this guard actually scans.
fn object_packages(nextest: &str, pnpm: &str) -> String {
    format!(
        "{{\n    \
         \"jq\": \"1.8.2\",\n    \
         \"cargo-nextest\": {{\n      \
         \"version\": \"{nextest}\",\n      \
         \"disable_plugin\": true\n    \
         }},\n    \
         \"path:rust-official#rust-toolchain\": \"\",\n    \
         \"pnpm\": \"{pnpm}\",\n    \
         \"path:tauri-deps#tauri-deps\": \"\"\n  \
         }}"
    )
}

/// Issue #791: the object form is READ, in both its spellings.
///
/// This is not a hypothetical shape. `devbox add nodejs@24.12.0
/// --disable-plugin` rewrites the WHOLE `packages` block from the array form to
/// this one — every entry, not just the one that gained an option — so the day
/// any package needs a per-package option, every pin in the file changes
/// spelling at once. Renovate reads both forms (its devbox manager parses
/// `packages` as an array-or-record union), so both are pins it tracks and
/// bumps, and a guard that reads only one of them is a lockstep between the
/// wrong two things — the same hole as reading only block-style YAML (#710).
#[test]
fn object_form_packages_are_read() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::with_packages(&object_packages("0.9.143", PNPM), &good_workflows()).run();
    assert!(
        out.status.success(),
        "an agreeing object-form devbox.json must pass, or the two drift tests \
         below prove nothing:\n{}",
        combined(&out)
    );
}

/// The half that matters: drift is still caught through the object form. If it
/// were not, the conversion would have silently turned the guard off — which is
/// exactly what the array-only scanner did on the day devbox rewrote the file.
#[test]
fn drifted_object_form_pnpm_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out =
        Fixture::with_packages(&object_packages("0.9.143", "11.24.0"), &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "11.24.0 vs {PNPM} must fail in the object form too:\n{text}"
    );
    assert!(
        text.contains("pnpm") && text.contains("11.24.0") && text.contains(PNPM),
        "the failure must name the class and BOTH versions:\n{text}"
    );
}

/// A version living inside a per-package object is a pin like any other. This
/// is the one entry shape the array form cannot express at all, so without it
/// the `nodejs` entry that #791 created would be readable by nobody — and the
/// day someone puts `disable_plugin` on a scanned package, the guard would go
/// from comparing that pin to reporting it absent.
#[test]
fn a_version_nested_in_a_package_object_is_read() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::with_packages(&object_packages("0.9.140", PNPM), &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a nested `version` that disagrees must be compared, not skipped:\n{text}"
    );
    assert!(
        text.contains("cargo-nextest") && text.contains("0.9.140") && text.contains("0.9.143"),
        "the nested pin must be read as cargo-nextest's version:\n{text}"
    );
}

/// The absence check survives the form change: an object-form devbox.json that
/// lost the Rust flake's entry must fail, not agree by silence.
#[test]
fn a_devbox_without_the_rust_flake_entry_fails_in_object_form() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let packages = object_packages("0.9.143", PNPM)
        .lines()
        .filter(|l| !l.contains("path:rust-official"))
        .collect::<Vec<_>>()
        .join("\n");
    let out = Fixture::with_packages(&packages, &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("has no \"path:rust-official#rust-toolchain\""),
        "an object-form devbox.json without the Rust flake must fail:\n{text}"
    );
}

/// A package object may hold options and no `version`. It is an entry all the
/// same: the flake's satisfies the check, and a second source of a Rust tool
/// fails it.
#[test]
fn a_package_object_without_a_version_is_an_entry() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let entry = "\"path:rust-official#rust-toolchain\": ";
    let packages = object_packages("0.9.143", PNPM);
    let options = packages.replace(
        &format!("{entry}\"\""),
        &format!("{entry}{{ \"disable_plugin\": true }}"),
    );
    assert_ne!(packages, options);
    let out = Fixture::with_packages(&options, &good_workflows()).run();
    assert!(out.status.success(), "{}", combined(&out));

    let second = options.replace(entry, &format!("\"clippy\": {{}},\n    {entry}"));
    let out = Fixture::with_packages(&second, &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("lists clippy"),
        "a Rust package with options only must be seen:\n{text}"
    );
}

/// The scan is scoped to the `packages` block, so a `shell.scripts` entry that
/// happens to share a package's name is not read as that package's pin.
///
/// Only reachable once object entries are read at all: `"cargo": "cargo build"`
/// is the same `"key": "value"` shape as a package, and the old array-form grep
/// could not have matched it. Getting this wrong fails LOUDLY (a script body is
/// not a version), but it would fail on a file whose pins are perfectly fine,
/// which makes the guard the problem.
#[test]
fn a_script_named_after_a_package_is_not_a_pin() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let fixture = Fixture::with_packages(&object_packages("0.9.143", PNPM), &good_workflows());
    let devbox = fixture.dir.path().join("devbox.json");
    let with_scripts = fs::read_to_string(&devbox)
        .expect("read the fixture devbox.json")
        .replace(
            "\n}\n",
            "\n,\n  \"shell\": {\n    \"scripts\": {\n      \
             \"cargo\": \"cargo build --release\",\n      \
             \"cargo-nextest\": \"cargo nextest run\"\n    }\n  }\n}\n",
        );
    fs::write(&devbox, with_scripts).expect("rewrite the fixture devbox.json");
    let out = fixture.run();
    assert!(
        out.status.success(),
        "a devbox SCRIPT named after a package must not be read as that package's \
         pin — the pins here agree and nothing should be reported:\n{}",
        combined(&out)
    );
}

/// Issue #1262, in the exact shape that shipped: a bare major. `pnpm/action-setup`
/// accepts `version: 12` and installs whatever 12.x is newest at run time, so
/// 12.6.0 reached `desktop-browser` with no commit here and hung it. The
/// fixture's devbox side is deliberately the SAME major, so this fails on
/// exactness and not merely because 12 differs from 11.22.0.
#[test]
fn a_major_only_pnpm_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let mut packages = good_packages();
    packages.retain(|p| !p.starts_with("pnpm@"));
    packages.push("pnpm@12.5.1");
    let out = Fixture::new(
        &packages,
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: 12")),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "`version: 12` floats across every 12.x release and must fail:\n{text}"
    );
    assert!(
        text.contains("not an exact X.Y.Z") && text.contains("desktop.yml"),
        "the failure must say the pin is not exact and point at the file:\n{text}"
    );
}

#[test]
fn drifted_pnpm_pin_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: 11.21.0")),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "11.22.0 vs 11.21.0 must fail:\n{text}"
    );
    assert!(
        text.contains("pnpm") && text.contains("11.21.0") && text.contains("11.22.0"),
        "the failure must name the class and BOTH versions:\n{text}"
    );
}

/// The half-applied bump: `desktop-web`, `desktop-browser` and the release's
/// desktop bundle each carry their own `pnpm/action-setup` step, so "all but
/// one moved" is the realistic way this pin goes wrong.
#[test]
fn one_drifted_pnpm_site_among_several_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: 11.22.0")),
            ("release.yml", pnpm_workflow("version: 11.27.1")),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "one pnpm site left behind must fail:\n{text}"
    );
    assert!(
        text.contains("internally inconsistent") && text.contains("release.yml"),
        "the failure must say the workflows disagree and point at the odd one:\n{text}"
    );
}

#[test]
fn a_pnpm_step_with_no_version_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("run_install: false")),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a pnpm/action-setup step with no version pins nothing and must fail:\n{text}"
    );
    assert!(
        text.contains("no version: input"),
        "the failure must say the version input is missing:\n{text}"
    );
}

/// The toolchain and nextest pins' rule, now applied to pnpm too (issue #1319).
/// Until then the pin was read by Renovate's github-actions known-actions
/// registry, which YAML-parses the step, so a quoted version was tracked and
/// this test asserted it passed. That lane is disabled for pnpm, and the regex
/// customManager that replaced it wants a BARE X.Y.Z — so a quoted pin, even one
/// that agrees, is a pin Renovate cannot bump and must fail as unreadable. A
/// quoted pin that also drifted must still be reported, not skipped.
#[test]
fn a_quoted_pnpm_pin_fails_as_unreadable_by_renovate() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let agreeing = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: \"11.22.0\"")),
            ("release.yml", pnpm_workflow("version: '11.22.0'")),
        ],
    );
    let out = agreeing.run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a quoted pnpm pin is one renovate.json cannot read, even when it agrees:\n{text}"
    );
    for file in ["desktop.yml:6", "release.yml:6"] {
        assert!(
            text.contains(&format!(
                "{file} has a pnpm/action-setup version renovate.json cannot read"
            )),
            "{file}'s quoted pin must be reported as unreadable by renovate.json:\n{text}"
        );
    }
    assert!(
        !text.contains("not an exact"),
        "the version is exact; only its spelling is wrong:\n{text}"
    );
    assert!(
        renovate_pnpm_sites(agreeing.dir.path()).is_empty(),
        "the premise: renovate.json's regex must not read a quoted pin"
    );

    let drifted = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: \"11.21.0\"")),
        ],
    )
    .run();
    let text = combined(&drifted);
    assert!(
        !drifted.status.success()
            && text.contains(
                "desktop.yml:6 has a pnpm/action-setup version renovate.json cannot read"
            ),
        "a quoted pin that drifted must still be reported:\n{text}"
    );
}

/// Greptile's third form on #1320: another input written before `version:` in
/// the same block `with:`, and — the same defect on the line above — a comment
/// on the `with:` line. Both are valid YAML the old known-actions lane read, and
/// both put a line the regex cannot cross between `uses:` and `version:`.
#[test]
fn a_pnpm_pin_off_the_canonical_lines_fails_as_unreadable_by_renovate() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let commented = "jobs:\n  desktop-web:\n    steps:\n      \
                     - uses: pnpm/action-setup@v6\n        \
                     with: # the desktop toolchain\n          \
                     version: 11.22.0\n";
    let fixture = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            (
                "desktop.yml",
                pnpm_workflow("run_install: false\n          version: 11.22.0"),
            ),
            ("release.yml", commented.to_string()),
        ],
    );
    let out = fixture.run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a pin off the canonical lines is one renovate.json cannot read:\n{text}"
    );
    for file in ["desktop.yml:7", "release.yml:6"] {
        assert!(
            text.contains(&format!(
                "{file} has a pnpm/action-setup version renovate.json cannot read"
            )),
            "{file} must be reported as unreadable by renovate.json:\n{text}"
        );
    }
    assert!(
        renovate_pnpm_sites(fixture.dir.path()).is_empty(),
        "the premise: renovate.json's regex must read neither site"
    );
}

/// What makes a `version:` a pnpm pin is the step it sits in, so the scanner
/// walks the step rather than grepping for the key. Here the inputs are written
/// BEFORE `uses:`, in flow style — valid YAML, and a layout renovate.json's
/// regex cannot read (issue #1319), so the site must be FOUND and rejected,
/// even though its value agrees: a walk that missed it would report nothing
/// and the step would silently stop being bumped. The `version:` on the NEXT
/// step belongs to another action and must not be read; it has drifted, so
/// reading it would show up as a drift on line 7.
#[test]
fn a_pnpm_pin_is_found_by_its_step_not_by_its_key() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let body = "jobs:\n  desktop-web:\n    steps:\n      \
                - with: { version: 11.22.0, run_install: false }\n        \
                uses: pnpm/action-setup@v6\n      \
                - uses: some/other-action@v1\n        \
                with:\n          \
                version: 11.21.0\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", body.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "the flow-style pin ahead of `uses:` must be found and rejected:\n{text}"
    );
    assert!(
        text.contains("desktop.yml:4 has a pnpm/action-setup version renovate.json cannot read")
            && !text.contains("desktop.yml:7"),
        "exactly the pnpm step's version must be read, and the other action's \
         `version:` must not be:\n{text}"
    );
}

#[test]
fn devbox_without_pnpm_fails() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let packages: Vec<&str> = good_packages()
        .into_iter()
        .filter(|p| !p.starts_with("pnpm@"))
        .collect();
    let out = Fixture::new(&packages, &good_workflows()).run();
    let text = combined(&out);
    assert!(
        !out.status.success(),
        "a workflow pnpm pin with nothing on the devbox side must fail:\n{text}"
    );
    assert!(
        text.contains("pins no pnpm"),
        "the failure must name the missing package:\n{text}"
    );
}

/// Raised by Qodo on #1284. Renovate YAML-parses `uses:` as it does `version:`,
/// so a quoted `uses: "pnpm/action-setup@…"` is the same tracked step. The
/// scanner used to match only the bare spelling, so a quoted site that drifted
/// was silently dropped and the class compared the survivors.
#[test]
fn a_quoted_pnpm_action_reference_is_still_a_site() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let body = "jobs:\n  desktop-web:\n    steps:\n      \
                - uses: \"pnpm/action-setup@v6\"\n        \
                with:\n          \
                version: 11.21.0\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", pnpm_workflow("version: 11.22.0")),
            ("release.yml", body.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("release.yml:6 11.21.0"),
        "the drifted pin behind a quoted `uses:` must be read and reported:\n{text}"
    );
}

/// Raised by Qodo on #1284. A trailing comment that mentions `version:` is not
/// an input, and reading it as one failed the guard on a file whose pin is
/// fine — the false positive that makes a guard the problem.
#[test]
fn a_version_in_a_trailing_comment_is_not_a_pnpm_pin() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            (
                "desktop.yml",
                pnpm_workflow(
                    "version: 11.22.0 # exact\n          run_install: false # was version: 12",
                ),
            ),
        ],
    )
    .run();
    assert!(
        out.status.success(),
        "a `version:` inside a trailing comment must not be read as a pin:\n{}",
        combined(&out)
    );
}

/// Raised by Greptile on #1284. Only the step's `with:` mapping carries the
/// action's input, so a `version:` elsewhere in the step — here an `env:` —
/// must not be read as the pin. It used to be, which let a step with NO pnpm
/// version pass the missing-pin check on an unrelated key's agreeing value.
#[test]
fn a_version_outside_the_with_mapping_is_not_a_pnpm_pin() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let body = "jobs:\n  desktop-web:\n    steps:\n      \
                - uses: pnpm/action-setup@v6\n        \
                env: { version: 11.22.0 }\n        \
                with:\n          \
                run_install: false\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", body.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success() && text.contains("no version: input"),
        "an `env:` version is not the action's input, so this step is unpinned:\n{text}"
    );
}

/// Raised by Qodo on #1284. A flow mapping may span lines — `with: {` on one,
/// the keys on the next. The scanner read a flow mapping only on the `with:`
/// line itself, so this spelling reported a correctly pinned step as having no
/// version. The quoted `${{ … }}` before the pin is the follow-up Qodo raised: a
/// brace inside a quoted value must not read as the mapping closing. Since issue
/// #1319 the pin is found and then REJECTED, because renovate.json's regex
/// cannot read a flow mapping — so it must be reported on its own line, as
/// unreadable, and never as a step with no version.
#[test]
fn a_multiline_flow_with_mapping_is_found_and_rejected() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let body = "jobs:\n  desktop-web:\n    steps:\n      \
                - uses: pnpm/action-setup@v6\n        \
                with: {\n          \
                package_json_file: \"${{ matrix.file }}\",\n          \
                version: 11.22.0,\n          \
                run_install: false }\n      \
                - uses: actions/setup-node@v7\n        \
                with:\n          \
                node-version: 24\n";
    let fixture = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", body.to_string()),
        ],
    );
    let out = fixture.run();
    let text = combined(&out);
    assert!(
        !out.status.success()
            && text.contains(
                "desktop.yml:7 has a pnpm/action-setup version renovate.json cannot read"
            ),
        "the version inside a multi-line flow mapping must be found and rejected:\n{text}"
    );
    assert!(
        !text.contains("no version: input"),
        "a multi-line flow mapping carries the input, so the step is pinned:\n{text}"
    );
    assert!(
        renovate_pnpm_sites(fixture.dir.path()).is_empty(),
        "the premise: renovate.json's regex must not read a flow mapping"
    );
}

/// Raised by Qodo on #1284. A double-quoted scalar may span lines, so the
/// quote state has to survive the line break: here the `}` on the scalar's
/// second line is inside the quotes and must not close the mapping, which
/// would hide the `version:` after it and report the step as unpinned. The
/// next step's drifted `version:` belongs to another action and must not be
/// read.
#[test]
fn a_quoted_scalar_spanning_lines_does_not_close_the_flow_mapping() {
    if !bash_present() {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let body = "jobs:\n  desktop-web:\n    steps:\n      \
                - uses: pnpm/action-setup@v6\n        \
                with: {\n          \
                package_json_file: \"first half\n            \
                second } half\",\n          \
                version: 11.22.0 }\n      \
                - uses: some/other-action@v1\n        \
                with:\n          \
                version: 11.21.0\n";
    let out = Fixture::new(
        &good_packages(),
        &[
            ("ci.yml", workflow("1.97.1", "0.9.143")),
            ("desktop.yml", body.to_string()),
        ],
    )
    .run();
    let text = combined(&out);
    assert!(
        !out.status.success()
            && text.contains(
                "desktop.yml:8 has a pnpm/action-setup version renovate.json cannot read"
            )
            && !text.contains("no version: input"),
        "the pin after a multi-line quoted scalar must be found (and, being in a \
         flow mapping, rejected as unreadable by renovate.json):\n{text}"
    );
    assert!(
        !text.contains("desktop.yml:11"),
        "the next action's `version:` must never be read as this step's pin:\n{text}"
    );
}

/// Cargo.toml's `[workspace.package] rust-version`: the 1-based line it sits on
/// and the version it declares.
fn declared_msrv() -> (usize, String) {
    let manifest = std::fs::read_to_string(repo_root().join("Cargo.toml"))
        .expect("the workspace manifest is readable");
    manifest
        .lines()
        .enumerate()
        .find_map(|(i, l)| {
            let rest = l.trim().strip_prefix("rust-version")?.trim_start();
            let value = rest.strip_prefix('=')?.trim().trim_matches('"');
            (!value.is_empty()).then(|| (i + 1, value.to_string()))
        })
        .expect(
            "Cargo.toml declares `[workspace.package] rust-version` (issue #451). If it was \
             removed deliberately, the tests that read it go with it — but read the doc \
             comment on `the_declared_msrv_matches_the_pinned_toolchain` first: the point \
             of the declaration is that it agrees with what CI installs.",
        )
}

/// Issue #451: the declared MSRV is a **third** copy of the pinned toolchain,
/// and it drifts for the same reason the other two did.
///
/// `Cargo.toml`'s `[workspace.package] rust-version` says what rustc this
/// project supports. It is set to the toolchain the project actually tests —
/// the one the devbox shell installs and every workflow job asks
/// `dtolnay/rust-toolchain` for — because that is the only number anything
/// here verifies. A floor measured once and then left alone is a claim nothing
/// re-checks: no job builds on it, so the real minimum moves under it silently.
///
/// Which makes the declaration worth exactly as much as its agreement with the
/// pins, so this compares them. It reads the workflow side rather than
/// `devbox.json` deliberately: the workflow pins are a plain `toolchain: X.Y.Z`
/// this can parse in a few lines, and `repository_pins_are_in_lockstep` above
/// already ties those to devbox — so agreeing with one is agreeing with both,
/// without a second copy of `devbox_pins`' two-spelling parser.
///
/// Skips the `$VAR` sites for the same reason `scan_workflow_toolchain` does:
/// `windows-cross-check` echoes a resolved rustup directory, which is
/// diagnostics rather than a pin.
#[test]
fn the_declared_msrv_matches_the_pinned_toolchain() {
    let (_, declared) = declared_msrv();

    let mut sites: Vec<(String, String)> = Vec::new();
    let workflows = repo_root().join(".github/workflows");
    for entry in std::fs::read_dir(&workflows).expect("the workflow directory is readable") {
        let path = entry.expect("a readable directory entry").path();
        let is_yaml = path.extension().is_some_and(|e| e == "yml" || e == "yaml");
        if !is_yaml {
            continue;
        }
        let body = std::fs::read_to_string(&path).expect("a readable workflow file");
        for line in body.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                continue;
            }
            let Some((_, after)) = trimmed.split_once("toolchain:") else {
                continue;
            };
            let value = after
                .trim()
                .split([' ', ',', '}'])
                .next()
                .unwrap_or_default()
                .to_string();
            if value.contains('$') || value.is_empty() {
                continue;
            }
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            sites.push((name, value));
        }
    }

    assert!(
        !sites.is_empty(),
        "no `toolchain:` pin was found under .github/workflows/, so this check would pass \
         vacuously. Either the jobs stopped pinning a toolchain, or the spelling changed \
         (fix this test).",
    );

    let drifted: Vec<&(String, String)> = sites.iter().filter(|(_, v)| *v != declared).collect();
    assert!(
        drifted.is_empty(),
        "Cargo.toml declares rust-version = \"{declared}\" but {} workflow site(s) pin a \
         different toolchain: {}. The declared MSRV is the toolchain this project tests, so \
         the two move together — bump both, or the floor is a number nothing verifies \
         (issue #451).",
        drifted.len(),
        drifted
            .iter()
            .map(|(f, v)| format!("{f} => {v}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
}
