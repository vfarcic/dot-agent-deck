#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: a deck installed in a cluster (`daemon serve --cluster`), as far
//! as it goes without one.

dot_agent_deck_test_harness::link!();

#[path = "../src/substrate/cluster_deck_files.rs"]
mod cluster_deck_files;

use dot_agent_deck::substrate::{cluster_deck, cluster_state};
use spec::spec;
use std::path::{Path, PathBuf};

/// Scenario: run `daemon serve --cluster` with a directory in place of its pod's mounts that holds the install file and none of the credentials. It prints the missing file's path and that the deck was not started, exits with an error, and no attach socket appears.
#[spec("substrate/deck/001")]
#[test]
fn deck_001_a_missing_file_refuses_the_deck_by_name() {
    let dir = common::race_safe_tempdir();
    let mounts = dir.path().join("mounts");
    std::fs::create_dir(&mounts).unwrap();
    std::fs::write(
        mounts.join(cluster_deck::INSTALL_FILE),
        "control_api = \"api.ate-system.svc:443\"\nrouter = \"atenet-router.ate-system.svc:8444\"\natespace = \"deck-1\"\nagent_image = \"r.example/agent@sha256:0000000000000000000000000000000000000000000000000000000000000000\"\ndefault_size = { cpu = \"2\", memory = \"4Gi\" }\n",
    )
    .unwrap();
    let attach = dir.path().join("attach.sock");
    let mut command = std::process::Command::new(common::contained_deck_binary());
    command
        .args(["daemon", "serve", "--cluster"])
        .env_clear()
        .envs(common::config_containment_env())
        .env("HOME", dir.path())
        .env("DOT_AGENT_DECK_SOCKET", dir.path().join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "60")
        .env(cluster_deck::CLUSTER_DIR_ENV, &mounts);
    let out = command.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    let missing = mounts.join(cluster_deck::SUBSTRATE_CA_FILE);
    assert!(
        said.contains(&format!("{} is missing", missing.display()))
            && said.contains("It was not started."),
        "{said}"
    );
    assert!(!attach.exists(), "{said}");
}

/// Every file under `root`, with its bytes, and every directory, sorted.
fn everything_under(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn walk(dir: &Path, found: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                found.push((path.clone(), None));
                walk(&path, found);
            } else {
                found.push((path.clone(), Some(std::fs::read(&path).unwrap_or_default())));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Run `daemon serve --cluster` on a complete set of mounts, with `home` and
/// `state` as its volume, and answer its exit and what it printed.
fn serve_on_volume(dir: &Path) -> std::process::Output {
    let mounts = dir.join("mounts");
    cluster_deck_files::write(
        &mounts,
        &format!(
            "control_api = \"127.0.0.1:9\"\nrouter = \"127.0.0.1:9\"\natespace = \"deck-1\"\nkubernetes_api = \"https://127.0.0.1:9\"\n{}",
            cluster_deck_files::INSTALL_TAIL
        ),
    );
    let mut command = std::process::Command::new(common::contained_deck_binary());
    command
        .args(["daemon", "serve", "--cluster"])
        .env_clear()
        .envs(common::config_containment_env())
        .env("HOME", dir.join("volume/home"))
        .env("DOT_AGENT_DECK_SOCKET", dir.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", dir.join("attach.sock"))
        .env("DOT_AGENT_DECK_STATE_DIR", dir.join("volume/state"))
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "60")
        .env(cluster_deck::CLUSTER_DIR_ENV, &mounts);
    command.output().unwrap()
}

/// A volume as a deck leaves it: an empty home, and a state directory,
/// owner-only, holding `format` as its saved-state format.
fn volume(dir: &Path, format: u64) -> PathBuf {
    let volume = dir.join("volume");
    std::fs::create_dir_all(volume.join("home")).unwrap();
    let state = volume.join("state");
    std::fs::create_dir_all(&state).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        state.join(cluster_state::FORMAT_FILE),
        format!("{{\"format\":{format}}}"),
    )
    .unwrap();
    volume
}

/// Scenario: start `daemon serve --cluster` on a volume whose saved state comes from a newer release and whose settings file does not exist yet. The daemon stops with the upgrade instruction, and the volume is byte for byte as it was: no settings file, no lock and no other new file.
#[spec("substrate/deck/002")]
#[test]
fn deck_002_a_newer_volume_is_refused_before_anything_is_written() {
    let dir = common::race_safe_tempdir();
    let volume = volume(dir.path(), u64::from(u32::MAX));
    let before = everything_under(&volume);
    let out = serve_on_volume(dir.path());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("written by a newer DOT Deck"), "{said}");
    assert_eq!(
        everything_under(&volume),
        before,
        "the volume changed: {said}"
    );
}

/// Scenario: hold the lock of a deck's volume from another process and start `daemon serve --cluster` on it, with no settings file yet. The daemon gives up waiting and stops, and the volume is byte for byte as it was: no settings file, no settings lock and no other new file.
#[spec("substrate/deck/003")]
#[test]
fn deck_003_a_volume_another_deck_holds_is_refused_before_anything_is_written() {
    let dir = common::race_safe_tempdir();
    let volume = volume(dir.path(), 1);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(volume.join("state").join(cluster_state::LOCK_FILE))
        .unwrap();
    held.try_lock().unwrap();
    let before = everything_under(&volume);
    let out = serve_on_volume(dir.path());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("It was not started."), "{said}");
    assert_eq!(
        everything_under(&volume),
        before,
        "the volume changed: {said}"
    );
    drop(held);
}
