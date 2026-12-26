//! A TUI on a deck whose agents run on the direct stand-in for Substrate,
//! for the tests that start an agent from a repository through its New
//! agent form.

#[path = "repository_review.rs"]
pub mod review;

use super::repository::{URL, executable, transport_shim};
use crate::common;

/// A TUI on a deck whose agents run on the direct stand-in for Substrate,
/// its daemon given `env` as well, with an agent started in it from a
/// repository, running `script`.
#[allow(dead_code)]
pub fn tui_with_agent(env: &[(&str, &str)], script: &str) -> (tempfile::TempDir, common::TuiDeck) {
    tui_with_agent_on(env, script, "")
}

/// [`tui_with_agent`], on the repository's `branch` (empty for its own).
#[allow(dead_code)]
pub fn tui_with_agent_on(
    env: &[(&str, &str)],
    script: &str,
    branch: &str,
) -> (tempfile::TempDir, common::TuiDeck) {
    tui_with_agent_as(env, script, branch, "pi")
}

/// [`tui_with_agent_on`], with the agent's command named `name`, which is
/// how the deck tells its kind (`pi`, `opencode`).
pub fn tui_with_agent_as(
    env: &[(&str, &str)],
    script: &str,
    branch: &str,
    name: &str,
) -> (tempfile::TempDir, common::TuiDeck) {
    tui_with_agent_in(env, script, [branch, ""], name)
}

/// [`tui_with_agent_as`], with a branch and a subdirectory typed.
pub fn tui_with_agent_in(
    env: &[(&str, &str)],
    script: &str,
    [branch, subdirectory]: [&str; 2],
    name: &str,
) -> (tempfile::TempDir, common::TuiDeck) {
    let fixture = common::harness_tempdir().unwrap();
    let widgets = fixture.path().join("widgets");
    std::fs::create_dir(&widgets).unwrap();
    let git = |args: &[&str]| {
        let out = common::fixture_git(&widgets, fixture.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let bin = fixture.path().join("bin");
    transport_shim(&bin, &widgets, URL);
    let stand_in = fixture.path().join(name);
    executable(&stand_in, script);
    let mut builder = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    for (key, value) in env {
        builder = builder.with_env(*key, *value);
    }
    let deck = builder.launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Name, Command.
    deck.send_keys(format!("{URL}\t{branch}\t{subdirectory}\t\t\t\t\t").as_bytes());
    deck.send_keys(stand_in.to_string_lossy().as_bytes());
    deck.send_keys(b"\r");
    // A repository that cannot be read has no review: the form says why.
    deck.wait_until_grid("the review, or why there is none", |grid| {
        grid.contains("Review what starts") || grid.contains("could not be read")
    });
    if deck.snapshot_grid().contains("Review what starts") {
        review::start(&deck);
    }
    (fixture, deck)
}
