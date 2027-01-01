//! Issue #2878: a release is published only when every artifact it is meant to
//! carry has been uploaded. `release.yml` uploads to a DRAFT, and its `publish`
//! job calls `release-publish.yml`, whose gate, `scripts/release-publish-gate.sh`,
//! publishes the draft only when it lists every expected asset and each asset
//! has a provenance attestation, unless a person left a desktop platform out.
//!
//! Nothing in CI can run `release.yml`: it fires on a tag, and a bad edit is
//! observable only once a release has gone out wrong. So these tests take the
//! pieces that decide the outcome and run or read them here:
//!
//! - the gate script, under `bash` against a fake `gh` that serves a canned
//!   release listing and attestation lookups: no network, no token;
//! - the list of assets the gate expects, against release.yml's build and
//!   bundle matrices, so a new platform cannot be built without being waited
//!   for;
//! - the job graph: `finalize` creates a draft, nothing in release.yml
//!   publishes it or touches Homebrew, and `publish` waits for every job that
//!   uploads or attests an asset;
//! - release-publish.yml's step order: the gate before the publication, and
//!   the publication before the Homebrew formula and the docs.
//!
//! What they cannot show is GitHub itself: that a draft is invisible to the
//! clients (`src/version.rs` skips drafts; that half is tested there) and that
//! publishing the draft marks it Latest. The PR that added this names the run a
//! maintainer can use to check those on a real release.
//!
//! Unix-only, like `ci_unacquired_runners`: the script is bash, and its caller
//! is an Ubuntu job.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use yaml_rust2::{Yaml, YamlLoader};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    fs::read_to_string(repo_root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn gate() -> PathBuf {
    repo_root().join("scripts/release-publish-gate.sh")
}

/// A stand-in for `gh api`: the release listing comes from `releases.json`
/// (several JSON documents stand for several pages of `--paginate`), and an
/// attestation lookup from `att-<hex>.json`, which `--jq` is applied to with
/// the real `jq`. A missing attestation file is GitHub's 404; a missing
/// listing is an API error. Every URL is appended to `calls`.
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
  */releases\?per_page=100) f="$FAKE_GH_DIR/releases.json" ;;
  */attestations/sha256:*) f="$FAKE_GH_DIR/att-${url##*sha256:}.json" ;;
  *) echo "fake gh: unexpected URL $url" >&2; exit 1 ;;
esac
[ -f "$f" ] || { echo "fake gh: HTTP 404 for $url" >&2; exit 1; }
if [ "$expr" = "." ]; then cat "$f"; else jq -r "$expr" "$f"; fi
"#;

/// A stand-in for `scripts/release-images.sh check`: the three packages from
/// `packages`, or its refusal when there is no such file.
const FAKE_IMAGES: &str = r#"#!/usr/bin/env bash
[ "$*" = "check 1.2.3" ] || { echo "fake check: unexpected $*" >&2; exit 1; }
[ -f "$FAKE_GH_DIR/packages" ] || { echo "release-images: the deck image cannot be read without an account" >&2; exit 1; }
cat "$FAKE_GH_DIR/packages"
"#;

/// What a release publishes to ghcr.io.
const PACKAGES: [&str; 3] = ["deck-image", "agent-image", "chart"];

struct Fake {
    dir: tempfile::TempDir,
}

/// One asset on a fake release: its name and the digest GitHub reports.
fn digest(name: &str) -> String {
    // Any stable 64-hex value per name; byte-identical copies share one by
    // being given the same `content` below.
    let mut h: u64 = 1469598103934665603;
    for b in name.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(1099511628211);
    }
    format!("{h:016x}{h:016x}{h:016x}{h:016x}")
}

/// The asset names `release.yml` publishes when nothing fails, with the
/// content each one's digest is taken from (the `-alpha-` copies are
/// byte-identical to the packages they copy).
fn full_release() -> Vec<(String, String)> {
    let mut assets: Vec<(String, String)> = [
        "dot-agent-deck-linux-amd64",
        "dot-agent-deck-linux-arm64",
        "dot-agent-deck-darwin-amd64",
        "dot-agent-deck-darwin-arm64",
        "dot-agent-deck-collector-linux-amd64",
        "dot-agent-deck-collector-linux-arm64",
        "checksums.txt",
        "dot-agent-deck-desktop-macos-arm64.dmg",
        "dot-agent-deck-desktop-linux-amd64.deb",
        "checksums-desktop.txt",
        "checksums-desktop-alpha.txt",
    ]
    .iter()
    .map(|n| (n.to_string(), n.to_string()))
    .collect();
    for package in [
        "dot-agent-deck-desktop-macos-arm64.dmg",
        "dot-agent-deck-desktop-linux-amd64.deb",
    ] {
        assets.push((
            package.replace("desktop-", "desktop-alpha-"),
            package.to_string(),
        ));
    }
    assets
}

fn without(assets: &[(String, String)], gone: &[&str]) -> Vec<(String, String)> {
    assets
        .iter()
        .filter(|(name, _)| !gone.contains(&name.as_str()))
        .cloned()
        .collect()
}

const BODY: &str = "## [1.2.3] - 2026-12-19\n\n### Fixed\n\n- **Something**\n  Fixed.\n";

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        for (name, body) in [("gh", FAKE_GH), ("images-check", FAKE_IMAGES)] {
            let path = dir.path().join("bin").join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let fake = Fake { dir };
        let packages = PACKAGES.map(|name| (name.to_string(), name.to_string()));
        let lines: String = packages
            .iter()
            .map(|(name, content)| format!("{name}:1.2.3 sha256:{}\n", digest(content)))
            .collect();
        fs::write(fake.dir.path().join("packages"), lines).unwrap();
        fake.attest(&packages, &[]);
        fake
    }

    /// The listing holds `releases`, each `(tag, draft, body, assets)`, all on
    /// one page unless `pages` splits them.
    fn releases(&self, pages: &[Vec<serde_json::Value>]) -> &Self {
        let text: String = pages
            .iter()
            .map(|page| serde_json::Value::Array(page.clone()).to_string() + "\n")
            .collect();
        fs::write(self.dir.path().join("releases.json"), text).unwrap();
        self
    }

    fn release(&self, tag: &str, draft: bool, body: &str, assets: &[(String, String)]) -> &Self {
        self.releases(&[vec![
            release_json("v1.2.2", false, "older", &full_release()),
            release_json(tag, draft, body, assets),
        ]])
    }

    /// Every asset in `assets` has an attestation, except those named in
    /// `except` (by content).
    fn attest(&self, assets: &[(String, String)], except: &[&str]) -> &Self {
        for (_, content) in assets {
            if except.contains(&content.as_str()) {
                continue;
            }
            fs::write(
                self.dir
                    .path()
                    .join(format!("att-{}.json", digest(content))),
                r#"{"attestations":[{"bundle":{}}]}"#,
            )
            .unwrap();
        }
        self
    }

    fn body_path(&self) -> PathBuf {
        self.dir.path().join("body.md")
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new("bash");
        cmd.arg(gate())
            .args(args)
            .env("PATH", path)
            .env("FAKE_GH_DIR", self.dir.path())
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env(
                "RELEASE_IMAGES_CHECK",
                self.dir.path().join("bin/images-check"),
            )
            .env("BODY_OUT", self.body_path())
            .env("EVENT_NAME", "push")
            .env("LEFT_OUT_BY", "")
            .env("RUN_URL", "https://github.com/owner/repo/actions/runs/4242");
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().expect("bash runs")
    }

    fn body(&self) -> String {
        fs::read_to_string(self.body_path()).unwrap_or_default()
    }
}

fn release_json(
    tag: &str,
    draft: bool,
    body: &str,
    assets: &[(String, String)],
) -> serde_json::Value {
    let assets: Vec<_> = assets
        .iter()
        .map(|(name, content)| {
            serde_json::json!({ "name": name, "digest": format!("sha256:{}", digest(content)) })
        })
        .collect();
    serde_json::json!({ "tag_name": tag, "draft": draft, "body": body, "assets": assets })
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn verdict(out: &Output) -> String {
    stdout(out).lines().last().unwrap_or_default().to_string()
}

fn tools_present() {
    for tool in ["bash", "jq", "awk"] {
        let ok = Command::new(tool)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(
            ok,
            "{tool} is needed to test scripts/release-publish-gate.sh"
        );
    }
}

const PERSON: &[(&str, &str)] = &[
    ("EVENT_NAME", "workflow_dispatch"),
    ("LEFT_OUT_BY", "vfarcic"),
];

/// Scenario: a draft carrying every CLI binary, desktop package and manifest,
/// each attested, is published, and its body is published as it was.
#[test]
fn release_gate_001_a_complete_attested_draft_is_published() {
    tools_present();
    let fake = Fake::new();
    let assets = full_release();
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &[]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(verdict(&out), "PUBLISH v1.2.3");
    assert_eq!(fake.body().trim_end(), BODY.trim_end());
}

/// Scenario: the v0.52.4 shape. The macOS bundle got no runner, so the draft
/// has no `.dmg` (nor its `-alpha-` copy); the gate refuses, names what is
/// missing, and the release stays a draft. The same for a missing CLI binary
/// and a missing manifest.
#[test]
fn release_gate_002_a_missing_asset_keeps_the_release_a_draft() {
    tools_present();
    for gone in [
        &[
            "dot-agent-deck-desktop-macos-arm64.dmg",
            "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
        ][..],
        &["dot-agent-deck-darwin-amd64"][..],
        &["checksums-desktop.txt"][..],
        &["checksums.txt"][..],
    ] {
        let fake = Fake::new();
        let assets = without(&full_release(), gone);
        fake.release("v1.2.3", true, BODY, &assets)
            .attest(&assets, &[]);
        let out = fake.run(&["1.2.3", ""], &[]);
        assert_eq!(out.status.code(), Some(1), "{gone:?}: {}", stdout(&out));
        let v = verdict(&out);
        assert!(v.starts_with("REFUSE v1.2.3 lacks "), "{v}");
        for name in gone {
            assert!(v.contains(name), "{v} does not name {name}");
        }
    }
}

/// Scenario: a person dispatches the publish with the macOS desktop app left
/// out. The draft without the `.dmg` is published, and its body opens with a
/// note naming the missing package, who left it out and the run, above the
/// notes it already had.
#[test]
fn release_gate_003_a_person_can_publish_without_a_desktop_platform() {
    tools_present();
    let fake = Fake::new();
    let assets = without(
        &full_release(),
        &[
            "dot-agent-deck-desktop-macos-arm64.dmg",
            "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
        ],
    );
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &[]);
    let out = fake.run(&["1.2.3", "desktop-macos-arm64"], PERSON);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert_eq!(verdict(&out), "PUBLISH v1.2.3");
    let body = fake.body();
    assert!(body.starts_with("<!-- left-out -->\n> **Not in this release:** the desktop app for macOS on Apple silicon (`dot-agent-deck-desktop-macos-arm64.dmg`)."), "{body}");
    assert!(
        body.contains("@vfarcic ([the run](https://github.com/owner/repo/actions/runs/4242))"),
        "{body}"
    );
    assert!(body.contains("<!-- /left-out -->\n\n## [1.2.3]"), "{body}");
    assert!(body.trim_end().ends_with(BODY.trim_end()), "{body}");

    // Both platforms out, as release.yml's `skip_desktop` asks: no desktop
    // package and no desktop manifest is expected.
    let fake = Fake::new();
    let assets = without(
        &full_release(),
        &[
            "dot-agent-deck-desktop-macos-arm64.dmg",
            "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
            "dot-agent-deck-desktop-linux-amd64.deb",
            "dot-agent-deck-desktop-alpha-linux-amd64.deb",
            "checksums-desktop.txt",
            "checksums-desktop-alpha.txt",
        ],
    );
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &[]);
    let out = fake.run(
        &["1.2.3", "desktop-macos-arm64,desktop-linux-amd64"],
        PERSON,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert!(fake.body().contains("Apple silicon (`dot-agent-deck-desktop-macos-arm64.dmg`), and the desktop app for Linux on x86_64 (`dot-agent-deck-desktop-linux-amd64.deb`)."), "{}", fake.body());
}

/// Scenario: leaving a platform out is refused on a tag push, from a bot, and
/// for a platform the gate does not know, so a typo cannot quietly publish an
/// incomplete release.
#[test]
fn release_gate_004_leave_out_is_a_dispatching_persons_and_names_a_known_platform() {
    tools_present();
    let fake = Fake::new();
    let assets = without(
        &full_release(),
        &[
            "dot-agent-deck-desktop-macos-arm64.dmg",
            "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
        ],
    );
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &[]);
    for (label, args, env) in [
        (
            "tag push",
            ["1.2.3", "desktop-macos-arm64"],
            vec![("EVENT_NAME", "push"), ("LEFT_OUT_BY", "vfarcic")],
        ),
        (
            "bot",
            ["1.2.3", "desktop-macos-arm64"],
            vec![
                ("EVENT_NAME", "workflow_dispatch"),
                ("LEFT_OUT_BY", "github-actions[bot]"),
            ],
        ),
        ("typo", ["1.2.3", "desktop-macos"], PERSON.to_vec()),
        ("CLI platform", ["1.2.3", "darwin-amd64"], PERSON.to_vec()),
    ] {
        let out = fake.run(&args, &env);
        assert_eq!(out.status.code(), Some(1), "{label}: {}", stdout(&out));
        assert!(verdict(&out).starts_with("REFUSE "), "{label}");
    }
}

/// Scenario: an asset with no attestation, or with no digest to look one up
/// by, stops the release: the body promises provenance for every asset.
#[test]
fn release_gate_005_an_unattested_asset_keeps_the_release_a_draft() {
    tools_present();
    let fake = Fake::new();
    let assets = full_release();
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &["checksums-desktop.txt"]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        verdict(&out).contains("no provenance attestation found for checksums-desktop.txt"),
        "{}",
        verdict(&out)
    );

    let fake = Fake::new();
    let mut listing = release_json("v1.2.3", true, BODY, &assets);
    listing["assets"][0]["digest"] = serde_json::Value::Null;
    fake.releases(&[vec![listing]]).attest(&assets, &[]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(verdict(&out).contains("(no digest)"), "{}", verdict(&out));
}

/// Scenario: rerunning the publish replaces the note an earlier run wrote
/// rather than stacking a second one, removes it once the missing package has
/// arrived, and a platform left out that is on the release after all is not
/// called missing.
#[test]
fn release_gate_006_the_note_is_rewritten_on_every_run() {
    tools_present();
    let partial = without(
        &full_release(),
        &[
            "dot-agent-deck-desktop-macos-arm64.dmg",
            "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
        ],
    );
    let fake = Fake::new();
    fake.release("v1.2.3", true, BODY, &partial)
        .attest(&partial, &[]);
    assert_eq!(
        fake.run(&["1.2.3", "desktop-macos-arm64"], PERSON)
            .status
            .code(),
        Some(0)
    );
    let noted = fake.body();

    // The published body is read back on the rerun.
    fake.release("v1.2.3", false, &noted, &partial);
    assert_eq!(
        fake.run(&["1.2.3", "desktop-macos-arm64"], PERSON)
            .status
            .code(),
        Some(0)
    );
    assert_eq!(fake.body(), noted, "a rerun changed the note");
    assert_eq!(fake.body().matches("<!-- left-out -->").count(), 1);

    // The `.dmg` arrived: the same leave_out now publishes it, with a warning,
    // and the note goes.
    let full = full_release();
    fake.release("v1.2.3", false, &noted, &full)
        .attest(&full, &[]);
    let out = fake.run(&["1.2.3", "desktop-macos-arm64"], PERSON);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert!(stdout(&out).contains(
        "::warning::leave_out names desktop-macos-arm64, but its packages are on the release"
    ));
    assert_eq!(fake.body().trim_end(), BODY.trim_end());
}

/// Scenario: a body with an opening note marker and no closing one is
/// refused, so publishing cannot drop the notes after the marker.
#[test]
fn release_gate_011_an_unmatched_note_marker_is_refused() {
    tools_present();
    let fake = Fake::new();
    let assets = full_release();
    let body = format!("<!-- left-out -->\n{BODY}");
    fake.release("v1.2.3", true, &body, &assets)
        .attest(&assets, &[]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        verdict(&out).contains("no '<!-- /left-out -->' line"),
        "{}",
        verdict(&out)
    );
}

/// Scenario: no release for the tag, two releases for it, and a listing that
/// cannot be read all refuse; an already published release passes again, so
/// rerunning the job after a later step failed is safe.
#[test]
fn release_gate_007_the_release_it_checks_is_exactly_one() {
    tools_present();
    let fake = Fake::new();
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(2), "no listing: {}", stdout(&out));

    let assets = full_release();
    fake.releases(&[vec![release_json("v1.2.2", false, BODY, &assets)]])
        .attest(&assets, &[]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        verdict(&out).contains("has no release"),
        "{}",
        verdict(&out)
    );

    // Two drafts for one tag, on different pages of the listing.
    fake.releases(&[
        vec![release_json("v1.2.3", true, BODY, &assets)],
        vec![release_json("v1.2.3", true, BODY, &assets)],
    ]);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        verdict(&out).contains("more than one release"),
        "{}",
        verdict(&out)
    );

    fake.release("v1.2.3", false, BODY, &assets);
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert!(stdout(&out).contains("draft=false"));

    let out = fake.run(&["1.2.3; rm -rf /", ""], &[]);
    assert_eq!(out.status.code(), Some(1), "a version that is not one");
}

/// Scenario: PRD #2662. The draft carries every asset, but an image cannot be
/// read by a user (never pushed, or its package is private), or the chart has
/// no attestation because the images job stopped before its last step. Each is
/// refused with its reason, for a person leaving the desktop out too.
#[test]
fn release_gate_012_a_missing_image_or_chart_keeps_the_release_a_draft() {
    let assets = full_release();
    let fake = Fake::new();
    fake.release("v1.2.3", true, BODY, &assets)
        .attest(&assets, &[]);
    fs::remove_file(
        fake.dir
            .path()
            .join(format!("att-{}.json", digest("chart"))),
    )
    .unwrap();
    let out = fake.run(&["1.2.3", ""], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        verdict(&out).starts_with("REFUSE no provenance attestation found for chart:1.2.3;"),
        "{}",
        verdict(&out)
    );

    fs::remove_file(fake.dir.path().join("packages")).unwrap();
    for leave_out in ["", "desktop-macos-arm64"] {
        let out = fake.run(&["1.2.3", leave_out], PERSON);
        assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
        assert!(
            verdict(&out).contains("the deck image cannot be read without an account"),
            "{}",
            verdict(&out)
        );
    }
}

// ---- What the gate waits for, against release.yml ----

fn workflow(rel: &str) -> Yaml {
    YamlLoader::load_from_str(&read(rel))
        .unwrap_or_else(|e| panic!("{rel} is not valid YAML: {e}"))
        .remove(0)
}

fn s(y: &Yaml) -> String {
    match y {
        Yaml::String(s) => s.clone(),
        Yaml::Boolean(b) => b.to_string(),
        _ => String::new(),
    }
}

fn legs(release: &Yaml, job: &str) -> Vec<BTreeMap<String, String>> {
    release["jobs"][job]["strategy"]["matrix"]["include"]
        .as_vec()
        .unwrap_or_else(|| panic!("`{job}` has no matrix"))
        .iter()
        .map(|leg| {
            leg.as_hash()
                .expect("a leg is a mapping")
                .iter()
                .map(|(k, v)| (s(k), s(v)))
                .collect()
        })
        .collect()
}

fn expected(leave_out: &str) -> BTreeSet<String> {
    let out = Command::new("bash")
        .arg(gate())
        .args(["--expected", leave_out])
        .output()
        .expect("bash runs");
    assert!(out.status.success(), "{}", stdout(&out));
    stdout(&out).lines().map(str::to_string).collect()
}

/// Scenario: reads release.yml's CLI matrix and desktop bundle matrix and
/// checks the gate waits for exactly what they publish: each CLI binary, each
/// Linux leg's collector, `checksums.txt`, each desktop package (the macOS
/// leg's `.app` becomes a `.dmg` in `desktop-sign`) with its `-alpha-` copy,
/// and the two desktop manifests; and that each desktop leg can be left out
/// by its own name, taking exactly its own two packages with it.
#[test]
fn release_gate_008_the_gate_waits_for_what_the_matrices_publish() {
    let release = workflow(".github/workflows/release.yml");
    let mut want = BTreeSet::new();
    for leg in legs(&release, "build") {
        want.insert(format!(
            "dot-agent-deck-{}{}",
            leg["artifact_suffix"], leg["binary_ext"]
        ));
        if leg["target"].contains("-linux-") {
            want.insert(format!(
                "dot-agent-deck-collector-{}",
                leg["artifact_suffix"]
            ));
        }
    }
    want.insert("checksums.txt".into());
    let cli = want.clone();
    let mut platforms = Vec::new();
    for leg in legs(&release, "desktop-bundle") {
        let ext = match leg["bundles"].as_str() {
            "app" => "dmg",
            "deb" => "deb",
            other => panic!("a desktop leg bundles `{other}`; teach this test its asset"),
        };
        let suffix = &leg["asset_suffix"];
        let pair = [
            format!("dot-agent-deck-desktop-{suffix}.{ext}"),
            format!("dot-agent-deck-desktop-alpha-{suffix}.{ext}"),
        ];
        want.extend(pair.iter().cloned());
        platforms.push((format!("desktop-{suffix}"), pair));
    }
    want.insert("checksums-desktop.txt".into());
    want.insert("checksums-desktop-alpha.txt".into());

    assert_eq!(
        expected(""),
        want,
        "scripts/release-publish-gate.sh (left) and release.yml's matrices (right) \
         disagree on what a release carries"
    );
    for (platform, pair) in &platforms {
        let mut less = want.clone();
        for name in pair {
            less.remove(name);
        }
        assert_eq!(expected(platform), less, "leaving out {platform}");
    }
    let every: Vec<&str> = platforms.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        expected(&every.join(",")),
        cli,
        "with every desktop platform out, no desktop package or manifest is expected"
    );
}

/// `needs:` of each job in a parsed workflow.
fn needs_of(wf: &Yaml) -> BTreeMap<String, Vec<String>> {
    wf["jobs"]
        .as_hash()
        .expect("jobs")
        .iter()
        .map(|(name, job)| {
            let needs = match &job["needs"] {
                Yaml::Array(list) => list.iter().map(s).collect(),
                Yaml::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            (s(name), needs)
        })
        .collect()
}

fn upstream(needs: &BTreeMap<String, Vec<String>>, job: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = needs.get(job).cloned().unwrap_or_default();
    while let Some(next) = todo.pop() {
        if seen.insert(next.clone()) {
            todo.extend(needs.get(&next).cloned().unwrap_or_default());
        }
    }
    seen
}

/// Every `run:` and `uses:` of a job's steps, and the job's own `uses:`.
fn job_code(job: &Yaml) -> String {
    let mut code = s(&job["uses"]);
    for step in job["steps"].as_vec().into_iter().flatten() {
        code.push('\n');
        code.push_str(&s(&step["run"]));
        code.push('\n');
        code.push_str(&s(&step["uses"]));
    }
    code
}

/// Scenario: reads release.yml and checks `finalize` creates the release as a
/// draft; that no job in it publishes the draft, runs a Homebrew task or
/// deploys the docs; and that `publish`, the job that calls
/// release-publish.yml, waits, directly or through others, for every job that
/// uploads to the release or attests an asset, and runs when a desktop leg
/// failed so its gate can say what is missing.
#[test]
fn release_gate_009_nothing_is_published_before_every_upload_and_attestation() {
    let release = workflow(".github/workflows/release.yml");
    let jobs = release["jobs"].as_hash().expect("jobs");

    let create = release["jobs"]["finalize"]["steps"]
        .as_vec()
        .expect("finalize has steps")
        .iter()
        .find(|step| s(&step["uses"]).starts_with("softprops/action-gh-release@"))
        .expect("finalize creates the release with softprops/action-gh-release");
    assert_eq!(
        s(&create["with"]["draft"]),
        "true",
        "finalize must create the release as a draft (issue #2878)"
    );

    for (name, job) in jobs {
        let name = s(name);
        let code = job_code(job);
        for forbidden in ["homebrew-", "--draft=false", "docs-publish.yml"] {
            assert!(
                !code.contains(forbidden),
                "release.yml's `{name}` runs `{forbidden}`; only release-publish.yml \
                 publishes, after its gate"
            );
        }
    }

    let needs = needs_of(&release);
    let publish = &release["jobs"]["publish"];
    assert_eq!(
        s(&publish["uses"]),
        "./.github/workflows/release-publish.yml"
    );
    let waits_for = upstream(&needs, "publish");
    for (name, job) in jobs {
        let name = s(name);
        let code = job_code(job);
        let uploads = code.contains("gh release upload")
            || code.contains("softprops/action-gh-release@")
            || code.contains("attest-build-provenance@");
        if uploads && name != "publish" {
            assert!(
                waits_for.contains(&name),
                "`{name}` uploads to the release or attests an asset, and `publish` does \
                 not wait for it: {waits_for:?}"
            );
        }
    }
    assert_eq!(
        s(&publish["if"]),
        "${{ !cancelled() && needs.finalize.result == 'success' && needs.images.result == 'success' }}",
        "`publish` must run whenever the draft exists and the images were pushed, so a failed \
         desktop leg ends in the gate's REFUSE line rather than a skipped job"
    );
    assert!(
        publish["secrets"].as_hash().is_some(),
        "`publish` must pass its secrets by name, never `secrets: inherit`"
    );
    assert_eq!(
        s(&publish["with"]["leave_out"]),
        "${{ inputs.skip_desktop && 'desktop-macos-arm64,desktop-linux-amd64' || '' }}",
        "release.yml leaves a platform out only when a person dispatched it with skip_desktop"
    );
}

/// Scenario: reads release-publish.yml and checks its `publish` job runs the
/// gate, then publishes the draft with its body in one `gh release edit`,
/// then the Homebrew formula; that the docs deploy needs that job; that every
/// value a person types reaches the gate through `env:`; and that no secret is
/// inherited.
#[test]
fn release_gate_010_release_publish_runs_the_gate_before_anything_goes_out() {
    let wf = workflow(".github/workflows/release-publish.yml");
    let steps = wf["jobs"]["publish"]["steps"]
        .as_vec()
        .expect("publish has steps");
    let at = |what: &str, pred: &dyn Fn(&Yaml) -> bool| -> usize {
        let found: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| pred(step))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected one step that {what}, found {found:?}"
        );
        found[0]
    };
    let gate = at("runs the gate", &|st| {
        s(&st["run"]).contains("scripts/release-publish-gate.sh \"$VERSION\" \"$LEAVE_OUT\"")
    });
    let publish = at("publishes the draft", &|st| {
        s(&st["run"]).contains("--draft=false")
    });
    let formula = at("generates the formula", &|st| {
        s(&st["run"]).contains("task homebrew-formula")
    });
    let tap = at("publishes the formula", &|st| {
        s(&st["run"]).contains("task homebrew-publish")
    });
    assert!(
        gate < publish && publish < formula && formula < tap,
        "release-publish.yml's publish job runs the gate at {gate}, publishes at {publish}, \
         and Homebrew at {formula} and {tap}"
    );
    let edit = s(&steps[publish]["run"]);
    assert!(
        edit.contains("gh release edit") && edit.contains("--notes-file"),
        "the body and the publication must be one call, so the release never appears \
         without its note: {edit}"
    );

    let env = &steps[gate]["env"];
    for (key, value) in [
        ("VERSION", "${{ inputs.version }}"),
        ("LEAVE_OUT", "${{ inputs.leave_out }}"),
        ("EVENT_NAME", "${{ github.event_name }}"),
        ("LEFT_OUT_BY", "${{ github.triggering_actor }}"),
    ] {
        assert_eq!(s(&env[key]), value, "the gate's `{key}`");
    }
    for step in steps {
        assert!(
            !s(&step["run"]).contains("${{"),
            "a `run:` in release-publish.yml interpolates a context value: {}",
            s(&step["run"])
        );
    }

    let docs = &wf["jobs"]["docs"];
    assert_eq!(s(&docs["uses"]), "./.github/workflows/docs-publish.yml");
    assert_eq!(needs_of(&wf)["docs"], vec!["publish".to_string()]);
    let text = read(".github/workflows/release-publish.yml");
    assert!(
        !text
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .any(|l| l.contains("secrets: inherit")),
        "release-publish.yml inherits secrets (#514)"
    );
    // Called: never the caller's group, or it waits on its own caller.
    // Dispatched: release.yml's group, so it cannot publish while a release
    // run is still replacing assets (Greptile's P1 on PR #2912).
    let release_group = s(&workflow(".github/workflows/release.yml")["concurrency"]["group"]);
    assert_eq!(release_group, "release");
    assert_eq!(
        s(&wf["concurrency"]["group"]),
        "${{ github.workflow == 'Release Publish' && 'release' || 'release-publish' }}",
        "release-publish.yml must queue behind release.yml when dispatched, and stay out of \
         its group when called from it"
    );
    assert_eq!(
        s(&wf["name"]),
        "Release Publish",
        "the concurrency expression names it"
    );
}
