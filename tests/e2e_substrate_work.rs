#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M5b: the project an agent in Substrate works on, against a real
//! daemon on the direct transport: what its New agent form asks for, and what
//! closing it deletes.
//!
//! Linux only, beside the other direct-host tests that read the host's
//! process table.

dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use std::path::{Path, PathBuf};
use std::time::Duration;

use spec::spec;

const LIMIT: Duration = Duration::from_secs(30);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = common::fixture_git(dir, dir.parent().unwrap())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A repository `name` in `parent`: one commit on `main`, and one uncommitted
/// file.
fn project(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("readme.txt"), "hello\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    std::fs::write(dir.join("secret.env"), "KEY=1\n").unwrap();
    dir
}

/// Start `script` in a clone of the fixture repository as `pane`, placed in
/// Substrate.
fn start(deck: &common::TuiDeck, pane: &str, script: &str) -> String {
    let file = deck.workdir().join(format!("{pane}.sh"));
    std::fs::write(&file, script).unwrap();
    let command = format!("sh {}", shlex::try_quote(&file.to_string_lossy()).unwrap());
    let mut body = repository::start_request(&command, pane, repository::URL);
    body["repository"] = serde_json::json!({"url":repository::URL});
    let reply = repository::approve_and_start(deck.attach_socket_path(), body);
    assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
    reply["id"].as_str().unwrap().into()
}

/// The pane's direct host's directory.
fn host_dir(deck: &common::TuiDeck, pane: &str) -> PathBuf {
    let pointer = deck.workdir().join(format!("state/sd/{pane}.current"));
    assert!(common::wait_for_path(&pointer, LIMIT), "host pointer");
    PathBuf::from(std::fs::read_to_string(&pointer).unwrap().trim())
}

/// Scenario: In the TUI, an agent in Substrate (the direct host stand-in) works on a git repository and leaves a file in its clone. Press Ctrl+W: the dialog says that the agent's sandbox and everything in it will be deleted, and offers Cancel and Close, with no worktree choice. Cancel keeps the agent. Press Ctrl+W again and choose Close: the agent and its sandbox are gone at once, and the person's repository is as it was.
#[spec("substrate/work/003")]
#[test]
fn work_003_the_tui_says_that_closing_deletes_the_sandbox() {
    let fixture = common::harness_tempdir().unwrap();
    let project = project(fixture.path(), "widgets");
    let bin = fixture.path().join("bin");
    repository::transport_shim(&bin, &project, repository::URL);
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let state = || {
        (
            git(&project, &["for-each-ref"]),
            git(&project, &["status", "--porcelain"]),
        )
    };
    let before = state();
    let agent = start(&deck, "work-003", "echo made > made-here; exec cat");
    let host = host_dir(&deck, "work-003");
    assert!(common::wait_for_path(
        &host.join("work/widgets/made-here"),
        LIMIT
    ));
    let running = || {
        common::agent_records_on(deck.attach_socket_path())
            .iter()
            .any(|record| record.id == agent)
    };

    let ask_to_close = || {
        deck.send_keys(b"j"); // the one card
        deck.send_keys(b"\x17"); // Ctrl+W
        // All of the dialog, to its last line: a frame arrives in
        // pieces, so its title is no sign that its last line is drawn.
        deck.wait_until_grid("the whole close question", |grid| {
            [
                "Close selected agent?",
                "The agent's sandbox and everything in it will be deleted.",
                "Esc: cancel",
            ]
            .iter()
            .all(|shown| grid.contains(shown))
        });
        let grid = deck.snapshot_grid();
        assert!(!grid.contains("keep worktree"), "{grid}");
    };
    ask_to_close();
    deck.send_keys(b"\r"); // Cancel is the default
    deck.wait_for_absence("Close selected agent?");
    assert!(running(), "Cancel keeps the agent");

    ask_to_close();
    deck.send_keys(b"j\r"); // Close
    deck.wait_for_string("No active agents");
    assert!(common::wait_until(LIMIT, || !running()), "it is stopped");
    assert!(
        common::wait_until(LIMIT, || !host.join("work").exists()),
        "its sandbox is gone"
    );
    assert_eq!(state(), before);
}

/// Scenario: Open New agent on a cluster deck: it asks for Repository, Branch, Subdirectory and a size with its source, one agent or a team, and says that Review shows what would run before anything starts. Type a branch, subdirectory and memory size, and check that all entered values appear completely. Open New agent on a machine deck as a control: it keeps the directory picker and directory form.
#[spec("substrate/work/004")]
#[test]
fn work_004_new_agent_uses_repository_on_a_cluster_and_directory_on_a_machine() {
    common::dummy_credentials_only();
    let machine = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .launch_with_fixture("minimal");
    machine.wait_for_string("No active agents");
    machine.send_keys(b"\x0e");
    machine.wait_for_string("Select Directory");
    machine.send_keys(b" ");
    machine.wait_for_string("[Submit]");
    let local = machine.snapshot_grid();
    assert!(!local.contains("Repository"), "{local}");

    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    // All of the form: a frame arrives in pieces, so one label is no sign
    // that the rest is drawn.
    deck.wait_until_grid(
        "every field of the cluster form, and what Review does",
        |grid| {
            [
                "Repository",
                "Branch",
                "Subdirectory",
                "CPU",
                "Memory",
                "default",
                "Start",
            ]
            .iter()
            .all(|label| grid.contains(label))
                && grid.contains("Review shows what would run, before anything starts.")
        },
    );
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("Select Directory"), "{grid}");
    deck.send_keys(b"https://github.com/acme/widgets\tfeature\tpackages/app\t\t1\t2Gi");
    // The CPU row already says "set here" before the later memory keys
    // have been painted. Wait for the complete values the person entered.
    deck.wait_until_grid("the form retains every complete entered value", |grid| {
        ["feature", "packages/app", "2Gi", "set here"]
            .iter()
            .all(|value| grid.contains(value))
    });
}
