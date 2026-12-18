#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: a deck installed in a cluster (`daemon serve --cluster`), as far
//! as it goes without one.

dot_agent_deck_test_harness::link!();

use dot_agent_deck::substrate::cluster_deck;
use spec::spec;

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
