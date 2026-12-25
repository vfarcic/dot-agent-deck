#![cfg(all(feature = "e2e", unix))]

//! Upgrading this machine's copy of dot-agent-deck (issue #1635), through the
//! real binary against a fake release server: the TUI's badge, its upgrade
//! dialog and a confirmed upgrade, the periodic re-check, and the `upgrade`
//! subcommand.
//!
//! The binary under test is told, through `e2e`-only seams, that it runs an
//! older version (`DOT_AGENT_DECK_TEST_RUNNING_VERSION`) from a path the test
//! chose (`DOT_AGENT_DECK_TEST_RUNNING_EXE`), and where releases are looked up
//! and downloaded (`DOT_AGENT_DECK_TEST_RELEASES_API_URL`,
//! `DOT_AGENT_DECK_TEST_RELEASES_LIST_API_URL`,
//! `DOT_AGENT_DECK_TEST_RELEASE_DOWNLOAD_BASE`). The "release binary" it
//! downloads is a small script that answers `--version`, and nothing else
//! ([`release_script`]).
//!
//! Every test runs isolated from the machine it runs on ([`sandbox_env`]): a
//! `PATH` holding only a stand-in `dpkg-query` that reports nothing installed,
//! and the system folders where the other copy is looked for
//! (`/Applications`, `/usr/bin`) re-rooted into the test's own folder through
//! the `e2e`-only `DOT_AGENT_DECK_TEST_SYSTEM_ROOT`. So a desktop app, a
//! `gh` or a `.deb` installed on the host cannot change what a test sees.

dot_agent_deck_test_harness::link!();
#[path = "support/fake_releases.rs"]
mod fake_releases;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::TuiDeck;
use fake_releases::{
    FakeReleases, cli_asset, collector_asset, collector_script, release_script,
    release_script_recording, sha256_hex,
};
use spec::spec;

/// What a running copy older than the release reports.
const OLD_VERSION: &str = "0.0.1";
/// The release the fake server offers.
const RELEASE: &str = "9.9.9";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_dot-agent-deck")
}

/// The release binary the fake server offers — a script that answers
/// `--version` as dot-agent-deck [`RELEASE`] — and a checksum manifest that
/// lists it (or a wrong checksum).
fn release(correct_checksum: bool) -> (Vec<u8>, String) {
    release_reporting(RELEASE, correct_checksum)
}

/// As [`release`], but the script answers `--version` as `reported`.
fn release_reporting(reported: &str, correct_checksum: bool) -> (Vec<u8>, String) {
    let asset = release_script(reported);
    let sha = if correct_checksum {
        sha256_hex(&asset)
    } else {
        "0".repeat(64)
    };
    let manifest = format!("{sha}  {}\n", cli_asset());
    (asset, manifest)
}

/// A "downloaded binary" in a folder the user can write: the file the
/// upgrade replaces.
fn writable_install(dir: &Path) -> PathBuf {
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let exe = bin_dir.join("dot-agent-deck");
    std::fs::write(&exe, b"#!/bin/sh\necho old\n").unwrap();
    exe
}

/// The environment that keeps a test from seeing the host's installs: `PATH`
/// is one folder under `dir` holding only a `dpkg-query` that reports nothing
/// installed, and the system folders the other copy is looked for in are
/// re-rooted under `dir`, where the test puts nothing.
fn sandbox_env(dir: &Path) -> Vec<(String, String)> {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("sandbox-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dpkg_query = bin.join("dpkg-query");
    std::fs::write(
        &dpkg_query,
        "#!/bin/sh\necho 'dpkg-query: no packages found matching' \"$@\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&dpkg_query, std::fs::Permissions::from_mode(0o755)).unwrap();
    let system = dir.join("system");
    std::fs::create_dir_all(&system).unwrap();
    vec![
        ("PATH".into(), bin.to_str().expect("UTF-8 path").into()),
        (
            "DOT_AGENT_DECK_TEST_SYSTEM_ROOT".into(),
            system.to_str().expect("UTF-8 path").into(),
        ),
    ]
}

fn wait_for_file(path: &Path, want: &[u8], timeout: Duration) -> bool {
    common::wait_until(timeout, || {
        std::fs::read(path).is_ok_and(|bytes| bytes == want)
    })
}

/// The TUI as a copy at `exe`, against `server`, isolated by [`sandbox_env`]
/// under `sandbox`.
fn deck(server: &FakeReleases, exe: &Path, sandbox: &Path, extra: &[(&str, &str)]) -> TuiDeck {
    deck_as(server, exe, sandbox, extra, OLD_VERSION)
}

/// [`deck`] as a copy that reports `running_version`.
fn deck_as(
    server: &FakeReleases,
    exe: &Path,
    sandbox: &Path,
    extra: &[(&str, &str)],
    running_version: &str,
) -> TuiDeck {
    let mut builder = TuiDeck::builder().with_pty_size(200, 50);
    for (key, value) in sandbox_env(sandbox) {
        builder = builder.with_env(key, value);
    }
    for (key, value) in server.env(exe, running_version) {
        builder = builder.with_env(key, value);
    }
    for (key, value) in extra {
        builder = builder.with_env(*key, *value);
    }
    builder.launch_with_fixture("minimal")
}

/// Run `dot-agent-deck upgrade <args>` against `server`, as a copy at `exe`,
/// with `home` as its HOME and isolated by [`sandbox_env`] under it.
fn run_upgrade(server: &FakeReleases, exe: &Path, home: &Path, args: &[&str]) -> Output {
    run_upgrade_as(server, exe, home, args, OLD_VERSION)
}

/// [`run_upgrade`] as a copy that reports `running_version`.
fn run_upgrade_as(
    server: &FakeReleases,
    exe: &Path,
    home: &Path,
    args: &[&str],
    running_version: &str,
) -> Output {
    let mut command = Command::new(bin());
    command.arg("upgrade").args(args).env_clear();
    command.envs(sandbox_env(home));
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DOT_AGENT_DECK_STATE_DIR", home.join("state"))
        .env("DOT_AGENT_DECK_SOCKET", home.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", home.join("attach.sock"));
    for (key, value) in server.env(exe, running_version) {
        command.env(key, value);
    }
    command.output().expect("run dot-agent-deck upgrade")
}

/// Scenario: Start the TUI as an old copy installed in a writable folder, with a fake release server offering a newer release. The footer badge names the CLI, the release and the key; pressing `u` opens the dialog with the core's in-place plan, which says provenance will not be checked and that upgrading does not restart the running daemon; choosing Upgrade replaces the file with the served release, runs `hooks refresh --json` from it, and the dialog shows the result, the refresh's report and says to restart the TUI.
#[spec("upgrade/tui-upgrade/001")]
#[test]
fn tui_upgrade_001_badge_key_confirm_replaces_the_binary() {
    let version = RELEASE;
    let dir = common::harness_tempdir().expect("tempdir");
    let log = dir.path().join("release-invocations.log");
    let (asset, manifest) = recording_release(&log);
    let server = FakeReleases::start(version, asset.clone(), manifest);
    let exe = writable_install(dir.path());
    let old = std::fs::read(&exe).unwrap();

    let deck = deck(&server, &exe, dir.path(), &[]);
    deck.wait_for_string(&format!(
        "dot-agent-deck CLI: update available: v{version} (current: v{OLD_VERSION})"
    ));
    deck.wait_for_string("u to upgrade");

    deck.send_keys(b"u");
    deck.wait_for_string(&format!("Upgrade to v{version}"));
    deck.wait_for_string("Downloaded binary at");
    // Issue #1753: the CLI is the daemon's binary, so the plan says what
    // upgrading it does to the running daemon.
    deck.wait_for_string("Upgrading does not restart the daemon on this machine");
    deck.wait_for_string("Build provenance will NOT be checked");
    deck.wait_for_string(&format!("Upgrade dot-agent-deck CLI to v{version}?"));
    deck.wait_for_string("> Cancel");
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        old,
        "nothing changes before the user confirms"
    );

    deck.send_keys(b"\x1b[B");
    deck.wait_for_string("> Upgrade");
    deck.send_keys(b"\r");
    assert!(
        wait_for_file(&exe, &asset, Duration::from_secs(60)),
        "the confirmed upgrade must replace {} with the served release",
        exe.display()
    );
    deck.wait_for_string("Upgraded ");
    deck.wait_for_string("Build provenance was not checked");
    // PRD #1666 part 3, R-3: the installed file refreshed the hooks.
    deck.wait_for_string("hooks now run this copy (v9.9.9)");
    deck.wait_for_string("start it again");
    let ran = invocations(&log);
    assert_eq!(
        ran.last().map(String::as_str),
        Some("hooks refresh --json"),
        "{ran:?}"
    );

    deck.send_keys(b"\x1b");
    deck.wait_for_absence(&format!("Upgrade to v{version}"));
}

/// Scenario: Start the TUI as an old copy with a newer release on offer, after an upgrade whose What's new list nobody has seen (PRD #2905). The footer shows both the What's new hint and the update badge; `u` still opens the upgrade dialog, and once it is closed the hint is still there and `W` opens the list.
#[spec("whats-new/hint/004")]
#[test]
fn whats_new_hint_004_the_hint_and_the_upgrade_badge_show_together() {
    let dir = common::harness_tempdir().expect("tempdir");
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(RELEASE, asset, manifest);
    let exe = writable_install(dir.path());
    let state = dir.path().join("whats-new-state.json");
    std::fs::write(&state, r#"{"last_run": "1.0.0", "seen_through": "1.0.0"}"#).unwrap();
    let entries =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/whats-new-entries.toml");
    let state_env = state.to_string_lossy().into_owned();
    let entries_env = entries.to_string_lossy().into_owned();
    let hint = "What's new in DOT Deck v2.0.0 since v1.0.0.";
    let badge =
        format!("dot-agent-deck CLI: update available: v{RELEASE} (current: v{OLD_VERSION})");

    let deck = deck(
        &server,
        &exe,
        dir.path(),
        &[
            ("DOT_AGENT_DECK_WHATS_NEW_STATE", &state_env),
            ("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", "2.0.0"),
            ("DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES", &entries_env),
        ],
    );
    deck.wait_for_string(hint);
    deck.wait_for_string(&badge);
    deck.wait_for_string("u to upgrade");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains(hint) && grid.contains(&badge) && grid.contains("[What's new W]"),
        "the hint and the badge share the footer:\n{grid}"
    );

    deck.send_keys(b"u");
    deck.wait_for_string(&format!("Upgrade to v{RELEASE}"));
    deck.send_keys(b"\x1b");
    deck.wait_for_absence(&format!("Upgrade to v{RELEASE}"));
    deck.wait_for_string(hint);
    deck.wait_for_string(&badge);

    deck.send_keys(b"W");
    deck.wait_for_string("Agents can be renamed from their dashboard card.");
}

/// Scenario: Start the TUI as an old copy installed with Nix, with a fake release server offering a newer release, and press `u`. The dialog says the copy is not changed from here and what to run instead, offers only Close and no confirmation, and Enter closes it.
#[spec("upgrade/tui-upgrade/002")]
#[test]
fn tui_upgrade_002_nix_copy_is_notify_only() {
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(version, asset, manifest);
    let exe = PathBuf::from("/nix/store/0000000000000000-dot-agent-deck-0.0.1/bin/dot-agent-deck");
    let dir = common::harness_tempdir().expect("tempdir");

    let deck = deck(&server, &exe, dir.path(), &[]);
    deck.wait_for_string(&format!("update available: v{version}"));
    deck.send_keys(b"u");
    deck.wait_for_string("Installed with Nix");
    deck.wait_for_string("> Close");
    let screen = deck.snapshot_grid();
    assert!(
        !screen.contains("Upgrade dot-agent-deck CLI to"),
        "a Nix copy is never offered an upgrade\n{screen}"
    );
    assert!(!screen.contains("Cancel"), "{screen}");

    deck.send_keys(b"\r");
    deck.wait_for_absence("Installed with Nix");
}

/// Scenario: Start the TUI with a re-check interval of one second and a fake release server whose newest release is the version the TUI runs, so no badge shows; then publish a newer release on the server. The badge appears without restarting the TUI.
#[spec("upgrade/tui-upgrade/003")]
#[test]
fn tui_upgrade_003_periodic_recheck_notices_a_new_release() {
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(OLD_VERSION, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());

    let deck = deck(
        &server,
        &exe,
        dir.path(),
        &[("DOT_AGENT_DECK_TEST_UPDATE_RECHECK_SECS", "1")],
    );
    deck.wait_for_string("No active agents");
    // Several re-checks run in these three seconds; none may show a badge.
    let badge_shown = common::wait_until(Duration::from_secs(3), || {
        deck.snapshot_grid().contains("update available")
    });
    assert!(!badge_shown, "{}", deck.snapshot_grid());

    server.set_latest(version);
    assert!(
        deck.wait_for_grid_string_within(
            &format!("update available: v{version}"),
            Duration::from_secs(30)
        ),
        "the TUI must notice a release published while it runs\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Start the TUI with the six-hour re-check interval, a focus re-check floor of zero, and a fake release server whose newest release is the version the TUI runs, so no badge shows; then publish a newer release and have the terminal report focus-in, as it does when the user comes back to the window after the laptop slept. The badge appears without waiting for the interval.
#[spec("upgrade/tui-upgrade/005")]
#[test]
fn tui_upgrade_005_focus_in_rechecks_for_a_new_release() {
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(OLD_VERSION, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());

    let deck = deck(
        &server,
        &exe,
        dir.path(),
        &[("DOT_AGENT_DECK_TEST_FOCUS_RECHECK_FLOOR_SECS", "0")],
    );
    deck.wait_for_string("No active agents");
    let badge_shown = common::wait_until(Duration::from_secs(2), || {
        deck.snapshot_grid().contains("update available")
    });
    assert!(!badge_shown, "{}", deck.snapshot_grid());

    server.set_latest(version);
    // What a terminal sends on focus-in once focus reporting is enabled.
    deck.send_bytes(b"\x1b[I");
    assert!(
        deck.wait_for_grid_string_within(
            &format!("update available: v{version}"),
            Duration::from_secs(30)
        ),
        "a focus-in must check again once the floor has passed\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Run `dot-agent-deck upgrade --check` as an old copy in a writable folder against a fake release server. It prints the plan — the headline, the in-place replacement and that provenance will not be checked — and changes nothing.
#[spec("upgrade/cli-upgrade/001")]
#[test]
fn cli_upgrade_001_check_prints_the_plan_and_changes_nothing() {
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(version, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let old = std::fs::read(&exe).unwrap();

    let out = run_upgrade(&server, &exe, dir.path(), &["--check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains(&format!(
            "dot-agent-deck CLI: update available: v{version} (current: v{OLD_VERSION})"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("Downloaded binary at {}.", exe.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "Build provenance will NOT be checked: the GitHub CLI (`gh`) is not installed."
        ),
        "the sandbox PATH holds no gh, whatever the host has\n{stdout}"
    );
    assert!(
        !stdout.contains("DOT Deck (desktop app)"),
        "no desktop app is found outside the sandbox\n{stdout}"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), old, "--check changes nothing");
}

/// What the recording release's `hooks refresh --json` reports.
const REFRESHED: &str = "Claude Code hooks now run this copy (v9.9.9). Restart agents that were already running so they use them.";

/// [`release`], recording each invocation of the release binary in `log`
/// ([`release_script_recording`]).
fn recording_release(log: &Path) -> (Vec<u8>, String) {
    let asset = release_script_recording(RELEASE, log, REFRESHED);
    let manifest = format!("{}  {}\n", sha256_hex(&asset), cli_asset());
    (asset, manifest)
}

/// What the release binary was run with, one invocation a line.
fn invocations(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a writable folder against a fake release server. It downloads the release, checks it against the checksum manifest, replaces the file and says so. Then it runs `hooks refresh --json` from the file it installed and prints that report.
#[spec("upgrade/cli-upgrade/002")]
#[test]
fn cli_upgrade_002_yes_replaces_the_binary() {
    let version = RELEASE;
    let dir = common::harness_tempdir().expect("tempdir");
    let log = dir.path().join("release-invocations.log");
    let (asset, manifest) = recording_release(&log);
    let server = FakeReleases::start(version, asset.clone(), manifest);
    let exe = writable_install(dir.path());

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains(&format!("Upgraded {} to v{version}.", exe.display())),
        "{stdout}"
    );
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        asset,
        "the file is the served release"
    );
    // PRD #1666 part 3, R-3: the installed copy refreshed the agents' hooks,
    // after its version check, and the CLI printed its report.
    let ran = invocations(&log);
    assert_eq!(
        ran.last().map(String::as_str),
        Some("hooks refresh --json"),
        "{ran:?}"
    );
    assert_eq!(
        ran.iter().filter(|line| line.starts_with("hooks")).count(),
        1,
        "{ran:?}"
    );
    assert!(stdout.contains(REFRESHED), "{stdout}");
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a folder the user cannot write, against a fake release server. The download is checked and left staged with the command that installs it, nothing runs `hooks refresh` from it, and the output says the hooks were not updated and gives the `hooks refresh` command for the installed path.
#[spec("upgrade/cli-upgrade/008")]
#[test]
fn cli_upgrade_008_a_staged_download_refreshes_no_hooks() {
    use std::os::unix::fs::PermissionsExt;
    if common::effective_uid() == 0 {
        println!("SKIP: root can write any folder, so nothing is staged");
        return;
    }
    let dir = common::harness_tempdir().expect("tempdir");
    let log = dir.path().join("release-invocations.log");
    let (asset, manifest) = recording_release(&log);
    let server = FakeReleases::start(RELEASE, asset, manifest);
    let exe = writable_install(dir.path());
    let old = std::fs::read(&exe).unwrap();
    let bin = exe.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(std::fs::read(&exe).unwrap(), old, "{stdout}\n{stderr}");
    let ran = invocations(&log);
    assert!(
        ran.iter().any(|line| line == "--version"),
        "the download was checked: {ran:?}\n{stdout}\n{stderr}"
    );
    assert!(
        !ran.iter().any(|line| line.starts_with("hooks")),
        "nothing refreshed from the staged file: {ran:?}"
    );
    assert!(
        stdout.contains(dot_agent_deck::self_upgrade::agent_hooks::NOT_INSTALLED),
        "{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(&format!("  {} hooks refresh", exe.display())),
        "{stdout}\n{stderr}"
    );
    assert!(!stdout.contains(REFRESHED), "{stdout}");
}

/// Scenario: Run `dot-agent-deck upgrade --yes` against a fake release server whose checksum manifest does not match the download. The upgrade aborts with the core's mismatch message, exits non-zero, and leaves the old file in place.
#[spec("upgrade/cli-upgrade/003")]
#[test]
fn cli_upgrade_003_checksum_mismatch_leaves_the_old_binary() {
    let version = RELEASE;
    let (asset, manifest) = release(false);
    let server = FakeReleases::start(version, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let old = std::fs::read(&exe).unwrap();

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "a mismatch must fail\n{stdout}");
    assert!(
        stdout.contains(&format!("{} does not match checksums.txt", cli_asset())),
        "{stdout}"
    );
    assert!(stdout.contains("Nothing was changed."), "{stdout}");
    assert_eq!(std::fs::read(&exe).unwrap(), old, "the old binary stays");
}

/// Scenario: Run `dot-agent-deck upgrade --yes` against a fake release server whose download has the right checksum but answers `--version` with a different version than the release. The upgrade fails with the core's version-mismatch message, exits non-zero, and leaves the old file byte for byte.
#[spec("upgrade/cli-upgrade/004")]
#[test]
fn cli_upgrade_004_a_download_reporting_the_wrong_version_leaves_the_old_binary() {
    let version = RELEASE;
    let wrong = "1.2.3";
    let (asset, manifest) = release_reporting(wrong, true);
    let server = FakeReleases::start(version, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let old = std::fs::read(&exe).unwrap();

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a wrong version must fail\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(&format!(
            "The downloaded binary reports v{wrong} instead of dot-agent-deck {version}. Nothing was changed."
        )),
        "{stdout}\n{stderr}"
    );
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        old,
        "the old binary stays byte for byte"
    );
}

/// Scenario: Run `dot-agent-deck upgrade --check` on Linux amd64 with a desktop `.deb` "installed" inside the test's own re-rooted system folder: a bundled CLI at `<root>/usr/bin/dot-agent-deck` that answers `--version`, and a sandbox `dpkg-query` that reports the package installed and owning it. The plan shows a second section for the desktop app, found there and nowhere else.
#[spec("upgrade/cli-upgrade/005")]
#[test]
fn cli_upgrade_005_the_other_copy_is_looked_for_inside_the_sandbox() {
    use std::os::unix::fs::PermissionsExt;
    if fake_releases::platform() != Some(dot_agent_deck::self_upgrade::Platform::LinuxAmd64) {
        eprintln!("SKIP: the desktop .deb ships for Linux amd64 only");
        return;
    }
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(version, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());

    // `sandbox_env` writes its `dpkg-query`; this one replaces it after.
    let env = sandbox_env(dir.path());
    let bundled = dir.path().join("system/usr/bin/dot-agent-deck");
    std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    std::fs::write(&bundled, release_script(OLD_VERSION)).unwrap();
    std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dpkg_query = dir.path().join("sandbox-bin/dpkg-query");
    std::fs::write(
        &dpkg_query,
        "#!/bin/sh\ncase \"$1\" in\n  -W) printf 'ii ' ;;\n  -S) echo \"agent-deck: $2\" ;;\n  *) exit 1 ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&dpkg_query, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut command = Command::new(bin());
    command
        .args(["upgrade", "--check"])
        .env_clear()
        .envs(env)
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join(".config"))
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"));
    for (key, value) in server.env(&exe, OLD_VERSION) {
        command.env(key, value);
    }
    let out = command.output().expect("run dot-agent-deck upgrade");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains(&format!(
            "DOT Deck (desktop app): update available: v{version} (current: v{OLD_VERSION})"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains("Installed from the DOT Deck `.deb`"),
        "{stdout}"
    );
}

/// Whether `pid` is gone: no process holds it, or only a zombie does.
fn gone(pid: i32) -> bool {
    // SAFETY: signal 0 checks only that the pid exists; nothing is sent.
    let missing = unsafe { libc::kill(pid, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    missing
        || std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                let (_, rest) = stat.rsplit_once(')')?;
                rest.split_whitespace().next().map(|state| state == "Z")
            })
            .unwrap_or(false)
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy installed by Homebrew, with a stand-in `brew` whose `upgrade` starts a long `sleep` and waits on it. Once the stand-in is running, the CLI is sent `SIGINT`, as Ctrl+C on its terminal sends it. The CLI stops the stand-in and what it started, says the command was cancelled, and exits non-zero, rather than dying and leaving `brew` running.
#[spec("upgrade/cli-upgrade/006")]
#[test]
fn cli_upgrade_006_ctrl_c_stops_the_running_command_and_says_cancelled() {
    use std::os::unix::fs::PermissionsExt;
    let version = RELEASE;
    let (asset, manifest) = release(true);
    let server = FakeReleases::start(version, asset, manifest);
    let dir = common::harness_tempdir().expect("tempdir");
    let home = dir.path();

    let prefix = home.join("homebrew");
    let exe = prefix.join(format!(
        "Cellar/dot-agent-deck/{OLD_VERSION}/bin/dot-agent-deck"
    ));
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, release_script(OLD_VERSION)).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let brew_pid = home.join("brew.pid");
    let sleep_pid = home.join("sleep.pid");
    let brew = prefix.join("bin/brew");
    std::fs::create_dir_all(brew.parent().unwrap()).unwrap();
    std::fs::write(
        &brew,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  --prefix) echo '{prefix}' ;;\n  upgrade) /bin/sleep 60 & echo $! > '{sleep}'; echo $$ > '{brew}'; wait ;;\n  *) exit 1 ;;\nesac\n",
            prefix = prefix.display(),
            sleep = sleep_pid.display(),
            brew = brew_pid.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&brew, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = sandbox_env(home);
    let path = env.iter_mut().find(|(key, _)| key == "PATH").unwrap();
    path.1 = format!("{}:{}", path.1, brew.parent().unwrap().display());
    let mut command = Command::new(bin());
    command
        .args(["upgrade", "--yes"])
        .env_clear()
        .envs(env)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DOT_AGENT_DECK_STATE_DIR", home.join("state"))
        .env("DOT_AGENT_DECK_SOCKET", home.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", home.join("attach.sock"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in server.env(&exe, OLD_VERSION) {
        command.env(key, value);
    }
    let cli = command.spawn().expect("run dot-agent-deck upgrade");
    let pid_of = |file: &Path| -> Option<i32> {
        std::fs::read_to_string(file)
            .ok()
            .filter(|s| s.ends_with('\n'))
            .and_then(|s| s.trim().parse().ok())
    };
    let started = common::wait_until(Duration::from_secs(60), || pid_of(&brew_pid).is_some());
    let cli_pid = i32::try_from(cli.id()).unwrap();
    if started {
        // SAFETY: the pid is the CLI this test spawned and has not reaped.
        unsafe { libc::kill(cli_pid, libc::SIGINT) };
    } else {
        // SAFETY: as above; the stand-in never ran, so end the CLI.
        unsafe { libc::kill(cli_pid, libc::SIGKILL) };
    }
    let out = cli.wait_with_output().expect("wait for the CLI");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(started, "the stand-in brew never ran\n{stdout}\n{stderr}");
    let (brew, sleep) = (pid_of(&brew_pid).unwrap(), pid_of(&sleep_pid).unwrap());
    let all_gone = common::wait_until(Duration::from_secs(10), || gone(brew) && gone(sleep));
    for pid in [brew, sleep] {
        if !gone(pid) {
            // SAFETY: the pid was just read from the stand-in itself.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
    assert!(
        all_gone,
        "the stand-in brew or its sleep kept running after Ctrl+C\n{stdout}\n{stderr}"
    );
    assert!(
        !out.status.success(),
        "a cancelled upgrade exits non-zero\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("failed: it was cancelled and stopped"),
        "{stdout}\n{stderr}"
    );
    assert!(
        stdout.trim_end().ends_with("Cancelled."),
        "{stdout}\n{stderr}"
    );
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a writable folder, against a fake release server whose release binary answers `--version` correctly and exits, but leaves a descendant holding its output open for about a second. In that second, after the check's command has exited and while its output is still read, the CLI is sent `SIGINT`. The check counts as cancelled: the installed file is left byte for byte as it was, nothing runs the release binary again, and the CLI ends with `Cancelled.` and exits non-zero.
#[spec("upgrade/cli-upgrade/007")]
#[test]
fn cli_upgrade_007_ctrl_c_after_the_version_check_exits_leaves_the_binary() {
    let version = RELEASE;
    let dir = common::harness_tempdir().expect("tempdir");
    let home = dir.path();
    let ran = home.join("release-ran.log");
    let exited = home.join("version-check-exited");
    let asset = format!(
        "#!/bin/sh\necho \"$*\" >> '{ran}'\nif [ \"$#\" -eq 1 ] && [ \"$1\" = \"--version\" ]; then\n  echo 'dot-agent-deck {version}'\n  /bin/sleep 1 &\n  echo $$ > '{exited}'\n  exit 0\nfi\nexit 64\n",
        ran = ran.display(),
        exited = exited.display(),
    )
    .into_bytes();
    let manifest = format!("{}  {}\n", sha256_hex(&asset), cli_asset());
    let server = FakeReleases::start(version, asset, manifest);
    let exe = writable_install(home);
    let before = std::fs::read(&exe).unwrap();

    let mut command = Command::new(bin());
    command
        .args(["upgrade", "--yes"])
        .env_clear()
        .envs(sandbox_env(home))
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DOT_AGENT_DECK_STATE_DIR", home.join("state"))
        .env("DOT_AGENT_DECK_SOCKET", home.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", home.join("attach.sock"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in server.env(&exe, OLD_VERSION) {
        command.env(key, value);
    }
    let cli = command.spawn().expect("run dot-agent-deck upgrade");
    let cli_pid = i32::try_from(cli.id()).unwrap();
    let check_pid = || -> Option<i32> {
        std::fs::read_to_string(&exited)
            .ok()
            .filter(|s| s.ends_with('\n'))
            .and_then(|s| s.trim().parse().ok())
    };
    // The check's command has exited once its pid is gone (or a zombie);
    // its descendant holds the output open for about a second more, while
    // the CLI still reads it.
    let checked = common::wait_until(Duration::from_secs(60), || check_pid().is_some_and(gone));
    if checked {
        // SAFETY: the pid is the CLI this test spawned and has not reaped.
        unsafe { libc::kill(cli_pid, libc::SIGINT) };
    } else {
        // SAFETY: as above; the check never ran, so end the CLI.
        unsafe { libc::kill(cli_pid, libc::SIGKILL) };
    }
    let out = cli.wait_with_output().expect("wait for the CLI");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        checked,
        "the release's version check never ran\n{stdout}\n{stderr}"
    );
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        before,
        "the installed file changed although the check was cancelled\n{stdout}\n{stderr}"
    );
    let leftovers: Vec<_> = std::fs::read_dir(exe.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name != "dot-agent-deck")
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}\n{stdout}\n{stderr}");
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap(),
        "--version\n",
        "the release binary ran again after the cancelled check\n{stdout}\n{stderr}"
    );
    assert!(!stdout.contains("Upgraded"), "{stdout}\n{stderr}");
    let failed = stdout
        .lines()
        .find(|line| line.contains("--version` failed: it"))
        .unwrap_or_else(|| panic!("no failed version check\n{stdout}\n{stderr}"));
    assert!(failed.contains("cancelled"), "{stdout}\n{stderr}");
    assert!(
        !out.status.success(),
        "a cancelled upgrade exits non-zero\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.trim_end().ends_with("Cancelled."),
        "{stdout}\n{stderr}"
    );
}

/// The collector's systemd user service, as the stand-in `systemctl` names it.
const COLLECTOR_SERVICE: &str = "dot-agent-deck-collector.service";

/// A server offering [`RELEASE`] with the CLI's release script and the
/// collector's ([`collector_script`]), both listed in its `checksums.txt`, and
/// the collector's served bytes. `None` on a platform with no collector asset
/// (macOS), where the collector tests print `SKIP:`.
fn release_with_collector() -> Option<(FakeReleases, Vec<u8>)> {
    let Some(collector_name) = collector_asset() else {
        println!("SKIP: the collector ships for Linux only");
        return None;
    };
    let asset = release_script(RELEASE);
    let collector = collector_script(RELEASE);
    let manifest = format!(
        "{}  {}\n{}  {collector_name}\n",
        sha256_hex(&asset),
        cli_asset(),
        sha256_hex(&collector)
    );
    let server = FakeReleases::start_with(
        RELEASE,
        asset,
        vec![(collector_name.to_string(), collector.clone())],
        manifest,
    );
    Some((server, collector))
}

/// An old release collector at `path`.
fn old_collector(path: &Path) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    let old = collector_script(OLD_VERSION);
    std::fs::write(path, &old).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    old
}

/// A stand-in `systemctl` in the sandbox's `PATH` ([`sandbox_env`]) that
/// reports the collector's user service as running `runs`, accepts a
/// `try-restart` of it, and records every invocation in `log`. Never the
/// machine's own: the sandbox `PATH` holds nothing else.
fn stand_in_systemctl(dir: &Path, runs: &Path, log: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("sandbox-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (runs, log) = (
        runs.to_str().expect("UTF-8 path"),
        log.to_str().expect("UTF-8 path"),
    );
    assert!(!runs.contains('\'') && !log.contains('\''));
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$*\" in\n  '--user show {COLLECTOR_SERVICE} '*) printf 'LoadState=loaded\\nActiveState=active\\nExecStart={{ path={runs} ; argv[]={runs} ; }}\\n' ;;\n  '--user try-restart {COLLECTOR_SERVICE}') exit 0 ;;\n  *) exit 1 ;;\nesac\n"
    );
    let systemctl = bin.join("systemctl");
    std::fs::write(&systemctl, script).unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a writable folder that also holds an old release `dot-agent-deck-collector`, with a stand-in `systemctl` reporting the collector's user service running that file. The plan says the collector moves too; the upgrade replaces the collector with the served one after checking it, restarts the service with `systemctl --user try-restart`, and says both.
#[spec("upgrade/cli-upgrade/009")]
#[test]
fn cli_upgrade_009_a_collector_beside_the_cli_is_upgraded_and_its_service_restarted() {
    let Some((server, collector)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let beside = exe.with_file_name("dot-agent-deck-collector");
    old_collector(&beside);
    let log = dir.path().join("systemctl.log");
    stand_in_systemctl(dir.path(), &beside, &log);

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("A resource collector (dot-agent-deck-collector) from a release in the same folder is upgraded to v9.9.9 too"),
        "the plan said so before confirming\n{stdout}"
    );
    assert_eq!(std::fs::read(&beside).unwrap(), collector, "{stdout}");
    assert!(
        stdout.contains(&format!(
            "Upgraded the resource collector at {} from v{OLD_VERSION} to v{RELEASE}, checked the same way.",
            beside.display()
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "Restarted the {COLLECTOR_SERVICE} user service, so it now runs v{RELEASE}."
        )),
        "{stdout}"
    );
    let ran = invocations(&log);
    assert_eq!(
        ran.last().map(String::as_str),
        Some(format!("--user try-restart {COLLECTOR_SERVICE}").as_str()),
        "{ran:?}"
    );
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a writable folder with no collector in it and none on PATH. The CLI is upgraded, no collector is created, and the output says there was none to upgrade.
#[spec("upgrade/cli-upgrade/010")]
#[test]
fn cli_upgrade_010_no_collector_beside_the_cli_installs_none() {
    let Some((server, _)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let beside = exe.with_file_name("dot-agent-deck-collector");

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(
        stdout.contains(&format!("Upgraded {} to v{RELEASE}.", exe.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "No resource collector (dot-agent-deck-collector) is in {}, so none was upgraded.",
            exe.parent().unwrap().display()
        )),
        "{stdout}"
    );
    assert!(!beside.exists(), "the upgrade must not install a collector");
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a writable folder, with an old collector in another folder that is on PATH and none beside the CLI. The CLI is upgraded; the other collector is named, left byte for byte as it was, and the output says to upgrade it the way it was installed.
#[spec("upgrade/cli-upgrade/011")]
#[test]
fn cli_upgrade_011_a_collector_elsewhere_on_path_is_left_alone() {
    let Some((server, _)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let bin = dir.path().join("sandbox-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let elsewhere = bin.join("dot-agent-deck-collector");
    let old = old_collector(&elsewhere);

    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "The resource collector first on your PATH, {}, v{OLD_VERSION}, is not in the upgraded CLI's folder, so it was left as it is.",
            elsewhere.display()
        )),
        "{stdout}"
    );
    assert_eq!(std::fs::read(&elsewhere).unwrap(), old, "left alone");
    assert!(!exe.with_file_name("dot-agent-deck-collector").exists());
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy in a folder the user cannot write, which also holds an old release collector. Both downloads are checked and staged, the collector is left as it was, and the output gives the command that installs the staged collector over it and says a running collector keeps its old version until restarted.
#[spec("upgrade/cli-upgrade/012")]
#[test]
fn cli_upgrade_012_a_collector_in_a_read_only_folder_is_staged_with_its_command() {
    use std::os::unix::fs::PermissionsExt;
    if common::effective_uid() == 0 {
        println!("SKIP: root can write any folder, so nothing is staged");
        return;
    }
    let Some((server, _)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let beside = exe.with_file_name("dot-agent-deck-collector");
    let old = old_collector(&beside);
    let bin = exe.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = run_upgrade(&server, &exe, dir.path(), &["--yes"]);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert_eq!(std::fs::read(&beside).unwrap(), old, "{stdout}");
    assert!(
        stdout.contains(&format!(
            "Downloaded and checked v{RELEASE} of the resource collector at {}, which you cannot write to.",
            beside.display()
        )),
        "{stdout}"
    );
    let install = stdout
        .lines()
        .find(|line| {
            line.contains("sudo install -m 0755")
                && line.ends_with(&format!(" {}", beside.display()))
        })
        .unwrap_or_else(|| panic!("the collector's install command\n{stdout}"));
    assert!(install.contains("sha256sum -c -"), "{install}");
    assert!(
        stdout.contains(
            "Once it is installed, a collector that was already running from it keeps running"
        ),
        "{stdout}"
    );
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as a copy that already runs the latest release, in a writable folder that also holds an old release `dot-agent-deck-collector` (left behind by an upgrade from a deck without the collector step, or by a collector step that failed). The collector is offered on its own and replaced with the served one after checking it, and the CLI is left as it is.
#[spec("upgrade/cli-upgrade/013")]
#[test]
fn cli_upgrade_013_a_collector_behind_a_current_cli_is_offered_and_upgraded() {
    let Some((server, collector)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let cli = std::fs::read(&exe).unwrap();
    let beside = exe.with_file_name("dot-agent-deck-collector");
    old_collector(&beside);

    let out = run_upgrade_as(&server, &exe, dir.path(), &["--yes"], RELEASE);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert_eq!(
        std::fs::read(&beside).unwrap(),
        collector,
        "the collector behind the current CLI must be upgraded\n{stdout}"
    );
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        cli,
        "the current CLI is left as it is"
    );
    assert!(
        stdout.contains(&format!(
            "Resource collector (dot-agent-deck-collector): update available: v{RELEASE} (current: v{OLD_VERSION})"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "Upgrade the resource collector (dot-agent-deck-collector) to v{RELEASE}? yes (--yes)"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "Upgraded the resource collector at {} from v{OLD_VERSION} to v{RELEASE}.",
            beside.display()
        )),
        "{stdout}"
    );
    assert!(
        !stdout.contains("Upgrading does not restart the daemon"),
        "the daemon's binary does not move\n{stdout}"
    );
}

/// Scenario: Run `dot-agent-deck upgrade --yes` as an old copy beside an old release collector, against a release whose collector download does not match its `checksums.txt`. The CLI is upgraded, the collector stays as it was, and the output says to fix the reason and upgrade again rather than to replace it by hand. Run `upgrade --yes` again, now as the current copy, against a release whose collector matches: the collector is offered on its own and upgraded.
#[spec("upgrade/cli-upgrade/014")]
#[test]
fn cli_upgrade_014_a_collector_step_that_failed_is_retried_by_the_next_upgrade() {
    let Some(collector_name) = collector_asset() else {
        println!("SKIP: the collector ships for Linux only");
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let beside = exe.with_file_name("dot-agent-deck-collector");
    let old = old_collector(&beside);

    let asset = release_script(RELEASE);
    let collector = collector_script(RELEASE);
    let mismatched = FakeReleases::start_with(
        RELEASE,
        asset.clone(),
        vec![(collector_name.to_string(), collector.clone())],
        format!(
            "{}  {}\n{}  {collector_name}\n",
            sha256_hex(&asset),
            cli_asset(),
            "0".repeat(64)
        ),
    );
    let out = run_upgrade(&mismatched, &exe, dir.path(), &["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "a failed collector step fails the run\n{stdout}"
    );
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        asset,
        "the CLI is upgraded\n{stdout}"
    );
    assert_eq!(std::fs::read(&beside).unwrap(), old, "{stdout}");
    assert!(
        stdout.contains(&format!(
            "The resource collector at {} was not upgraded and stays on v{OLD_VERSION}:",
            beside.display()
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains("Fix the reason and upgrade again"),
        "{stdout}"
    );
    assert!(!stdout.contains("Replace it by hand"), "{stdout}");

    let Some((server, collector)) = release_with_collector() else {
        return;
    };
    let out = run_upgrade_as(&server, &exe, dir.path(), &["--yes"], RELEASE);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert_eq!(std::fs::read(&beside).unwrap(), collector, "{stdout}");
    assert!(
        stdout.contains(&format!(
            "Upgraded the resource collector at {} from v{OLD_VERSION} to v{RELEASE}.",
            beside.display()
        )),
        "{stdout}"
    );
}

/// Scenario: Start the TUI as an old copy in a writable folder that also holds an old release collector, with a stand-in `systemctl` reporting the collector's service running it. The dialog's plan says the collector moves too; choosing Upgrade replaces the CLI and the collector with the served release, and the dialog says the collector was upgraded and its service restarted.
#[spec("upgrade/tui-upgrade/004")]
#[test]
fn tui_upgrade_004_the_dialog_upgrades_the_collector_beside_the_cli() {
    let Some((server, collector)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let beside = exe.with_file_name("dot-agent-deck-collector");
    old_collector(&beside);
    let log = dir.path().join("systemctl.log");
    stand_in_systemctl(dir.path(), &beside, &log);

    let deck = deck(&server, &exe, dir.path(), &[]);
    deck.wait_for_string("u to upgrade");
    deck.send_keys(b"u");
    deck.wait_for_string(&format!("Upgrade to v{RELEASE}"));
    deck.wait_for_string("A resource collector (dot-agent-deck-collector)");
    deck.send_keys(b"\x1b[B");
    deck.wait_for_string("> Upgrade");
    deck.send_keys(b"\r");
    assert!(
        wait_for_file(&beside, &collector, Duration::from_secs(60)),
        "the confirmed upgrade must replace {} with the served collector\n{}",
        beside.display(),
        deck.snapshot_grid()
    );
    deck.wait_for_string("Upgraded the resource collector");
    deck.wait_for_string("Restarted the dot-agent-deck-collector.service");
    let ran = invocations(&log);
    assert!(
        ran.iter()
            .any(|line| line == &format!("--user try-restart {COLLECTOR_SERVICE}")),
        "{ran:?}"
    );
}

/// Scenario: Start the TUI as a copy that already runs the latest release, in a writable folder that also holds an old release collector. The footer's badge names the collector, the release and its old version; `u` opens the dialog with the collector's own plan and question; choosing Upgrade replaces the collector with the served one, leaves the CLI as it is, and the dialog says the collector was upgraded without asking to restart the TUI.
#[spec("upgrade/tui-upgrade/006")]
#[test]
fn tui_upgrade_006_the_badge_offers_a_collector_behind_a_current_cli() {
    let Some((server, collector)) = release_with_collector() else {
        return;
    };
    let dir = common::harness_tempdir().expect("tempdir");
    let exe = writable_install(dir.path());
    let cli = std::fs::read(&exe).unwrap();
    let beside = exe.with_file_name("dot-agent-deck-collector");
    old_collector(&beside);

    let deck = deck_as(&server, &exe, dir.path(), &[], RELEASE);
    deck.wait_for_string(&format!(
        "Resource collector (dot-agent-deck-collector): update available: v{RELEASE} (current: v{OLD_VERSION}) · u to upgrade"
    ));
    deck.send_keys(b"u");
    deck.wait_for_string(&format!(
        "Upgrade the resource collector (dot-agent-deck-collector) to v{RELEASE}?"
    ));
    deck.send_keys(b"\x1b[B");
    deck.wait_for_string("> Upgrade");
    deck.send_keys(b"\r");
    assert!(
        wait_for_file(&beside, &collector, Duration::from_secs(60)),
        "the confirmed upgrade must replace {} with the served collector\n{}",
        beside.display(),
        deck.snapshot_grid()
    );
    deck.wait_for_string("Upgraded the resource collector");
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        cli,
        "the current CLI is left as it is"
    );
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("Quit the TUI and start it again"),
        "the TUI's own copy did not change\n{grid}"
    );
}
