#![cfg(feature = "e2e")]

//! `dot-agent-deck whats-new` (PRD #2905), driven through the real binary.
//!
//! The binary is told, through `e2e`-only seams, which version it runs
//! (`DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION`) and which entries it holds
//! (`DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES`, the fixture
//! `tests/fixtures/whats-new-entries.toml`), so the exact-output assertions do
//! not rot when the real `whats-new.toml` changes at a release. The shared
//! seen-state is a per-test file named by `DOT_AGENT_DECK_WHATS_NEW_STATE`.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use spec::spec;

/// The version every fixture-driven test runs as.
const RUNNING: &str = "2.0.0";

fn fixture_entries() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/whats-new-entries.toml")
}

/// Run `dot-agent-deck whats-new <args>` in an isolated HOME, as `running`,
/// with `state` as the shared seen-state file and `entries` (when given) as
/// the entries file instead of the embedded one.
fn run_whats_new(args: &[&str], running: &str, state: &Path, entries: Option<&Path>) -> Output {
    let home = common::harness_tempdir().expect("create isolated CLI home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
    command
        .arg("whats-new")
        .args(args)
        .env_clear()
        .env("HOME", home.path());
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command.env("TERM", "xterm-256color");
    command.env("XDG_CONFIG_HOME", home.path().join(".config"));
    command.env("DOT_AGENT_DECK_SOCKET", home.path().join("hook.sock"));
    command.env(
        "DOT_AGENT_DECK_ATTACH_SOCKET",
        home.path().join("attach.sock"),
    );
    command.env("DOT_AGENT_DECK_STATE_DIR", home.path().join("state"));
    command.env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "10");
    command.env("DOT_AGENT_DECK_WHATS_NEW_STATE", state);
    command.env("DOT_AGENT_DECK_STAR_PROMPT", home.path().join("star.json"));
    command.env("DOT_AGENT_DECK_SESSION", home.path().join("session.toml"));
    command.env("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", running);
    if let Some(entries) = entries {
        command.env("DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES", entries);
    }
    command.stdin(Stdio::null());
    command.output().expect("spawn dot-agent-deck whats-new")
}

fn output_text(output: &Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("whats-new prints UTF-8")
}

/// A state file recording that 1.0.0 ran before the running 2.0.0, and that
/// the list was last dismissed at 1.0.0.
fn upgraded_state(dir: &Path) -> PathBuf {
    let path = dir.join("whats-new-state.json");
    std::fs::write(
        &path,
        r#"{"last_run": "2.0.0", "previous": "1.0.0", "seen_through": "1.0.0"}"#,
    )
    .expect("write the whats-new state");
    path
}

/// Every line that names a release (`v<x.y.z>` alone on its line), in order.
fn release_headers(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            line.strip_prefix('v')
                .is_some_and(|rest| semver::Version::parse(rest).is_ok())
        })
        .map(str::to_string)
        .collect()
}

/// Scenario: The state says 1.0.0 ran before the running 2.0.0. Running
/// `dot-agent-deck whats-new` with no flags prints, newest release first, the
/// 2.0.0 and 1.5.0 entries — in each release a Removed section first, with
/// each removal's replacement, then its new and changed items — each with the
/// `dot-agent-deck docs <page>` command that explains it, and nothing from
/// 1.0.0 or from the newer 3.0.0. When the state's last run is older than the
/// running version, as after an upgrade no client has launched yet, the
/// default range starts after that last run instead.
#[spec("cli/whats-new/001")]
#[test]
fn whats_new_001_default_range_prints_releases_since_the_previous_version() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let output = run_whats_new(&[], RUNNING, &state, Some(&fixture_entries()));
    assert!(
        output.status.success(),
        "`whats-new` failed; {}",
        output_text(&output)
    );
    let expected = "\
What's new in DOT Deck (dot-agent-deck) since v1.0.0

v2.0.0
  Removed
  - The tiled layout is removed.  Instead: Zoom the focused pane with z.  (docs: dot-agent-deck docs keyboard-shortcuts)
  - The legacy session file is no longer read.  (docs: dot-agent-deck docs session-management)
  New and changed
  - Agents can be renamed from their dashboard card.  (docs: dot-agent-deck docs session-management)
  - The orchestration sidebar shows each role's model.  (docs: dot-agent-deck docs orchestration)

v1.5.0
  New and changed
  - Schedules can run on a cron expression.  (docs: dot-agent-deck docs scheduled-tasks)";
    assert_eq!(
        stdout(&output).trim_end(),
        expected,
        "the default range's text; {}",
        output_text(&output)
    );

    // The CLI never records a launch, so right after an upgrade the record
    // still names the version run before: 1.5.0 ran last, and the list starts
    // after it, not after the 1.0.0 that ran before 1.5.0.
    let behind = dir.path().join("behind-whats-new-state.json");
    std::fs::write(
        &behind,
        r#"{"last_run": "1.5.0", "previous": "1.0.0", "seen_through": "1.0.0"}"#,
    )
    .expect("write the whats-new state");
    let output = run_whats_new(&[], RUNNING, &behind, Some(&fixture_entries()));
    assert!(
        output.status.success(),
        "`whats-new` failed; {}",
        output_text(&output)
    );
    let text = stdout(&output);
    assert!(
        text.lines()
            .next()
            .is_some_and(|line| line == "What's new in DOT Deck (dot-agent-deck) since v1.5.0"),
        "a record whose last run is older than the running version starts the range after that last run; {}",
        output_text(&output)
    );
    assert_eq!(
        release_headers(&text),
        ["v2.0.0"],
        "the release that ran last is not listed again; {}",
        output_text(&output)
    );
}

/// Scenario: Run `whats-new --since v1.5.0` and then `whats-new --all` as
/// 2.0.0. The first prints only the 2.0.0 release, headed "since v1.5.0", its
/// removals before its new and changed items; the second prints 2.0.0, 1.5.0 and 1.0.0, newest first, and never the 3.0.0
/// release that is newer than the running version.
#[spec("cli/whats-new/002")]
#[test]
fn whats_new_002_since_and_all_select_the_range_given() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());

    let since = run_whats_new(
        &["--since", "v1.5.0"],
        RUNNING,
        &state,
        Some(&fixture_entries()),
    );
    assert!(
        since.status.success(),
        "`whats-new --since v1.5.0` failed; {}",
        output_text(&since)
    );
    let text = stdout(&since);
    assert!(
        text.lines()
            .next()
            .is_some_and(|line| line == "What's new in DOT Deck (dot-agent-deck) since v1.5.0"),
        "the heading names the --since version; {}",
        output_text(&since)
    );
    assert_eq!(
        release_headers(&text),
        ["v2.0.0"],
        "`--since v1.5.0` lists only the releases after 1.5.0; {}",
        output_text(&since)
    );
    let at = |heading: &str| text.lines().position(|line| line.trim() == heading);
    assert!(
        at("Removed").is_some() && at("Removed") < at("New and changed"),
        "a range asked for lists removals first too; {}",
        output_text(&since)
    );

    let all = run_whats_new(&["--all"], RUNNING, &state, Some(&fixture_entries()));
    assert!(
        all.status.success(),
        "`whats-new --all` failed; {}",
        output_text(&all)
    );
    let text = stdout(&all);
    assert_eq!(
        release_headers(&text),
        ["v2.0.0", "v1.5.0", "v1.0.0"],
        "`--all` lists every release up to the running one, newest first; {}",
        output_text(&all)
    );
    assert!(
        text.contains("The first release with a What's new entry."),
        "`--all` includes the oldest release's entries; {}",
        output_text(&all)
    );
    assert!(
        !text.contains("never shown"),
        "`--all` must not list a release newer than the running version; {}",
        output_text(&all)
    );
}

/// Scenario: Run `whats-new` twice, once against a recorded state and once
/// with no state file at all. The recorded state's bytes are unchanged
/// afterwards, so its `seen_through` still says 1.0.0, and no state file is
/// created where there was none: listing does not mark anything seen.
#[spec("cli/whats-new/003")]
#[test]
fn whats_new_003_listing_does_not_mark_anything_seen() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let before = std::fs::read(&state).expect("read the state");
    let output = run_whats_new(&[], RUNNING, &state, Some(&fixture_entries()));
    assert!(
        output.status.success(),
        "`whats-new` failed; {}",
        output_text(&output)
    );
    assert!(
        stdout(&output).contains("v2.0.0"),
        "the run listed something; {}",
        output_text(&output)
    );
    assert_eq!(
        std::fs::read(&state).expect("read the state again"),
        before,
        "`whats-new` rewrote the shared state; it must leave `seen_through` alone"
    );

    let absent = dir.path().join("absent-whats-new-state.json");
    let output = run_whats_new(&[], RUNNING, &absent, Some(&fixture_entries()));
    assert!(
        output.status.success(),
        "`whats-new` with no state failed; {}",
        output_text(&output)
    );
    assert!(
        !absent.exists(),
        "`whats-new` created the state file {}; listing must record nothing",
        absent.display()
    );
}

/// Scenario: Run `whats-new --since 2.0.0` as 2.0.0, where nothing is newer:
/// it prints the one line "Nothing new since v2.0.0." and exits 0; with no
/// record a release with no entries prints "Nothing new in v2.5.0.", and
/// `--all` over an entries file with none prints "No What's new entries yet.".
/// `--since not-a-version` fails with exit 2 naming the value, and
/// `--since 1.0.0 --all` fails because the two flags conflict.
#[spec("cli/whats-new/004")]
#[test]
fn whats_new_004_empty_range_says_so_and_a_bad_range_fails() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());

    let empty = run_whats_new(
        &["--since", "2.0.0"],
        RUNNING,
        &state,
        Some(&fixture_entries()),
    );
    assert!(
        empty.status.success(),
        "an empty range is not an error; {}",
        output_text(&empty)
    );
    assert_eq!(
        stdout(&empty).trim_end(),
        "Nothing new since v2.0.0.",
        "an empty range prints one line; {}",
        output_text(&empty)
    );

    let absent = dir.path().join("absent-whats-new-state.json");
    let running_only = run_whats_new(&[], "2.5.0", &absent, Some(&fixture_entries()));
    assert!(
        running_only.status.success(),
        "an empty running-version range is not an error; {}",
        output_text(&running_only)
    );
    assert_eq!(
        stdout(&running_only).trim_end(),
        "Nothing new in v2.5.0.",
        "with no record the range is the running version's, and its empty state names it; {}",
        output_text(&running_only)
    );

    let no_entries = dir.path().join("no-entries.toml");
    std::fs::write(&no_entries, "# no [[release]] sections yet\n").expect("write empty entries");
    let none_at_all = run_whats_new(&["--all"], RUNNING, &state, Some(&no_entries));
    assert!(
        none_at_all.status.success(),
        "`--all` with no entries is not an error; {}",
        output_text(&none_at_all)
    );
    assert_eq!(
        stdout(&none_at_all).trim_end(),
        "No What's new entries yet.",
        "`--all` over a file with no entries says so; {}",
        output_text(&none_at_all)
    );

    let bad = run_whats_new(
        &["--since", "not-a-version"],
        RUNNING,
        &state,
        Some(&fixture_entries()),
    );
    assert_eq!(
        bad.status.code(),
        Some(2),
        "an invalid --since exits 2; {}",
        output_text(&bad)
    );
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("not-a-version"),
        "the error names the invalid version; {}",
        output_text(&bad)
    );

    let both = run_whats_new(
        &["--since", "1.0.0", "--all"],
        RUNNING,
        &state,
        Some(&fixture_entries()),
    );
    assert!(
        !both.status.success(),
        "--since and --all conflict; {}",
        output_text(&both)
    );
}

/// Scenario: Run `whats-new --json` against the recorded state. The output is
/// one JSON document naming the running version, the range's kind and the
/// version it starts after, and each release newest first with its removals
/// first; `--since`, `--all` and a run with no record name their ranges.
#[spec("cli/whats-new/005")]
#[test]
fn whats_new_005_json_output_is_machine_readable() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let output = run_whats_new(&["--json"], RUNNING, &state, Some(&fixture_entries()));
    assert!(
        output.status.success(),
        "`whats-new --json` failed; {}",
        output_text(&output)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("not JSON ({error}); {}", output_text(&output)));
    assert_eq!(json["running"], "2.0.0", "{json:#}");
    assert_eq!(json["since"], "1.0.0", "{json:#}");
    assert_eq!(
        json["range"], "since",
        "the default range after a version; {json:#}"
    );
    let versions: Vec<_> = json["releases"]
        .as_array()
        .unwrap_or_else(|| panic!("`releases` is an array: {json:#}"))
        .iter()
        .map(|release| release["version"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(versions, ["2.0.0", "1.5.0"], "{json:#}");
    assert_eq!(
        json["releases"][0]["entries"][0],
        serde_json::json!({
            "kind": "removed",
            "text": "The tiled layout is removed.",
            "page": "keyboard-shortcuts",
            "instead": "Zoom the focused pane with z."
        }),
        "a release's removals come first, and an entry carries every field; {json:#}"
    );
    let kinds: Vec<_> = json["releases"][0]["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("`entries` is an array: {json:#}"))
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        kinds,
        ["removed", "removed", "new", "changed"],
        "the text list's order; {json:#}"
    );
    assert_eq!(
        json["releases"][0]["entries"][2]["instead"],
        serde_json::Value::Null,
        "an entry with no replacement says null; {json:#}"
    );

    let json_of = |args: &[&str], state: &Path| -> serde_json::Value {
        let output = run_whats_new(args, RUNNING, state, Some(&fixture_entries()));
        assert!(
            output.status.success(),
            "`whats-new {}` failed; {}",
            args.join(" "),
            output_text(&output)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("not JSON ({error}); {}", output_text(&output)))
    };
    let since = json_of(&["--json", "--since", "1.5.0"], &state);
    assert_eq!(since["range"], "since", "{since:#}");
    assert_eq!(since["since"], "1.5.0", "{since:#}");

    let all = json_of(&["--json", "--all"], &state);
    assert_eq!(all["range"], "all", "{all:#}");
    assert_eq!(all["since"], serde_json::Value::Null, "{all:#}");

    let running = json_of(&["--json"], &dir.path().join("absent-whats-new-state.json"));
    assert_eq!(
        running["range"], "running",
        "with no record the range is the running version's alone; {running:#}"
    );
    assert_eq!(running["since"], serde_json::Value::Null, "{running:#}");
    let versions: Vec<_> = running["releases"]
        .as_array()
        .unwrap_or_else(|| panic!("`releases` is an array: {running:#}"))
        .iter()
        .map(|release| release["version"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(versions, ["2.0.0"], "{running:#}");
}

/// Scenario: Run `whats-new --since 0.52.4` as a far newer version against the
/// entries built into the binary, not a fixture. The first embedded entry, a
/// removal from the desktop app (PRD #2875), is listed with its
/// `dot-agent-deck docs desktop/settings` command.
#[spec("cli/whats-new/006")]
#[test]
fn whats_new_006_the_embedded_entries_are_listed() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = dir.path().join("whats-new-state.json");
    let output = run_whats_new(&["--since", "0.52.4"], "99.0.0", &state, None);
    assert!(
        output.status.success(),
        "`whats-new --since 0.52.4` failed; {}",
        output_text(&output)
    );
    let text = stdout(&output);
    assert!(
        text.contains("is removed from the desktop app"),
        "the embedded desktop app removal is listed; {}",
        output_text(&output)
    );
    assert!(
        text.contains("dot-agent-deck docs desktop/settings"),
        "the removal names its docs page; {}",
        output_text(&output)
    );
}
