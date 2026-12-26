//! PRD #2662: `daemon serve --cluster` as a shipped build runs it.
#![cfg(all(unix, not(feature = "e2e")))]

dot_agent_deck_test_harness::link!();

/// Scenario: run `daemon serve --cluster` of a build without the `e2e` feature with the variable the KinD tests use naming a directory that exists. It reads the pod's fixed path all the same, says which file is missing there and exits without serving.
#[test]
fn a_shipped_build_reads_only_the_pod_s_own_directory() {
    use dot_agent_deck::substrate::cluster_deck;
    let dir = common::harness_tempdir().unwrap();
    let out = std::process::Command::new(common::contained_deck_binary())
        .args(["daemon", "serve", "--cluster"])
        .env_clear()
        .env("HOME", dir.path())
        .env("DOT_AGENT_DECK_SOCKET", dir.path().join("hook.sock"))
        .env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            dir.path().join("attach.sock"),
        )
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "60")
        .env(cluster_deck::CLUSTER_DIR_ENV, dir.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    let missing = std::path::Path::new(cluster_deck::CLUSTER_DIR).join(cluster_deck::INSTALL_FILE);
    assert!(
        said.contains(&format!("{} is missing", missing.display())),
        "{said}"
    );
    assert!(!dir.path().join("attach.sock").exists());
}
