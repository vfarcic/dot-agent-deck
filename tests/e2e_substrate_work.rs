#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M5b: the project an agent in Substrate works on, against a real
//! daemon on the direct transport: the checkout it starts in, what the TUI
//! says stays behind, and what closing it deletes.
//!
//! Linux only, beside the other direct-host tests that read the host's
//! process table.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::time::Duration;

use dot_agent_deck::daemon_client::{DaemonClient, StartAgentOptions};
use dot_agent_deck::event::AgentType;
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

/// A repository `name` in the deck's work directory: one commit on `main`,
/// and one uncommitted file.
fn project(deck: &common::TuiDeck, name: &str) -> PathBuf {
    let dir = deck.workdir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("readme.txt"), "hello\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    std::fs::write(dir.join("secret.env"), "KEY=1\n").unwrap();
    dir
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// Start `script` in `project` as `pane`, placed in Substrate.
fn start(
    rt: &tokio::runtime::Runtime,
    deck: &common::TuiDeck,
    pane: &str,
    project: &Path,
    script: &str,
) -> Result<String, String> {
    let file = deck.workdir().join(format!("{pane}.sh"));
    std::fs::write(&file, script).unwrap();
    rt.block_on(
        DaemonClient::new(deck.attach_socket_path().into()).start_agent(StartAgentOptions {
            command: Some(format!(
                "sh {}",
                shlex::try_quote(&file.to_string_lossy()).unwrap()
            )),
            cwd: Some(project.to_string_lossy().into()),
            agent_type: Some(AgentType::Pi),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.into())],
            ..Default::default()
        }),
    )
    .map_err(|e| e.to_string())
}

/// The pane's direct host's directory.
fn host_dir(deck: &common::TuiDeck, pane: &str) -> PathBuf {
    let pointer = deck.workdir().join(format!("state/sd/{pane}.current"));
    assert!(common::wait_for_path(&pointer, LIMIT), "host pointer");
    PathBuf::from(std::fs::read_to_string(&pointer).unwrap().trim())
}

/// Scenario: Start a shell agent in Substrate (the direct host stand-in) on a git repository with one uncommitted file. It runs in the host's own checkout of the repository, on the same branch, without the uncommitted file, and what it writes there does not appear in the person's folder. With the deck's limit on unpushed commits set to a few bytes, starting another one is refused, naming the setting, and starts nothing.
#[spec("substrate/work/001")]
#[test]
fn work_001_the_deck_starts_an_agent_in_a_checkout_of_its_project() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let project = project(&deck, "widgets");
    let rt = runtime();
    let script =
        "{ pwd; git branch --show-current; ls; } > \"$HOME/seen\"; touch made-here; exec cat";
    let agent = start(&rt, &deck, "work-001", &project, script).expect("starts");
    let host = host_dir(&deck, "work-001");
    let checkout = host.join("work/widgets");
    assert!(
        common::wait_for_path(&checkout.join("made-here"), LIMIT),
        "the agent runs in {}; host log: {}",
        checkout.display(),
        std::fs::read_to_string(host.join("host.log")).unwrap_or_default()
    );
    let seen = std::fs::read_to_string(host.join("home/seen")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(lines[1..], ["main", "readme.txt"], "{seen}");
    assert!(lines[0].ends_with("/work/widgets"), "{seen}");
    assert!(!project.join("made-here").exists());

    let set = deck.run_deck_cli(
        deck.workdir(),
        &["substrate", "set", "checkout.max_bundle", "10"],
    );
    assert!(set.status.success(), "{set:?}");
    let refused = start(&rt, &deck, "work-001-big", &project, "exec cat").unwrap_err();
    assert!(
        refused.contains("checkout.max_bundle") && refused.contains("Nothing was started"),
        "{refused}"
    );
    assert!(
        !deck
            .workdir()
            .join("state/sd/work-001-big.current")
            .exists()
    );
    let client = DaemonClient::new(deck.attach_socket_path().into());
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// Scenario: In the TUI, an agent in Substrate (the direct host stand-in) works on a git repository and leaves a file in its checkout. Press Ctrl+W: the dialog says that the agent's sandbox and everything in it will be deleted, and offers Cancel and Close, with no worktree choice. Cancel keeps the agent. Press Ctrl+W again and choose Close: the agent and its sandbox are gone at once, and the person's repository is as it was.
#[spec("substrate/work/003")]
#[test]
fn work_003_the_tui_says_that_closing_deletes_the_sandbox() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let project = project(&deck, "widgets");
    let state = || {
        (
            git(&project, &["for-each-ref"]),
            git(&project, &["status", "--porcelain"]),
        )
    };
    let before = state();
    let rt = runtime();
    let agent = start(
        &rt,
        &deck,
        "work-003",
        &project,
        "echo made > made-here; exec cat",
    )
    .expect("starts");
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
        deck.wait_for_string("Close selected agent?");
        let grid = deck.snapshot_grid();
        assert!(
            grid.contains("The agent's sandbox and everything in it will be deleted."),
            "{grid}"
        );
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
