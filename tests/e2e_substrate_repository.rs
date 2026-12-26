#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Repository starts and fail-closed persistence, through isolated binaries.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use dot_agent_deck::daemon_client::{DaemonClient, StartAgentOptions};
use dot_agent_deck::substrate::repository::RepositorySource;
use repository::*;
use serde_json::json;
use spec::spec;

/// Scenario: Start a Pi stand-in from a fixture repository's non-default branch and subdirectory through the direct provisioner. Its attached terminal must read the sentinel committed only on that branch, report the chosen directory and branch, and keep its work out of the source repository. A second one, started through the client with a command of two lines, must run both.
#[spec("substrate/work/001")]
#[test]
fn work_001_repository_branch_and_subdirectory_reach_the_agent() {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    std::fs::write(deck.root.join("agent.sh"), "stty -echo\nprintf 'BRANCH:'; git branch --show-current\nprintf 'DIRECTORY:'; pwd\nprintf 'SENTINEL:'; cat repository-sentinel-2662.txt\ntouch made-in-agent\nexec cat\n").unwrap();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    let id = started(&deck.socket, "pi", "repository-clone", URL);
    let rt = runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let mut pane = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(async {
        tokio::time::timeout(LIMIT, async {
            while !seen.contains("SENTINEL:REPOSITORY_SENTINEL_2662_F7A9") {
                match pane.next_output().await.unwrap() {
                    Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    None => panic!("repository agent ended without its sentinel:\n{seen}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("the agent did not clone the requested branch/subdirectory:\n{seen}")
        });
    });
    assert!(seen.contains("BRANCH:feature"), "{seen}");
    assert!(
        seen.lines().any(
            |line| line.starts_with("DIRECTORY:") && line.trim_end().ends_with("/packages/app")
        ),
        "{seen}"
    );
    assert!(
        !deck
            .root
            .join("fixture/packages/app/made-in-agent")
            .exists()
    );
    rt.block_on(client.stop_agent(&id)).unwrap();

    // The deck shows a command with its line breaks written out: the client
    // has to give back the one a person typed.
    let two_lines = StartAgentOptions {
        command: Some("env sh -c 'printf LINE-ONE:\nprintf LINE-TWO; exec cat'".into()),
        repository: Some(RepositorySource {
            url: URL.into(),
            branch: Some("feature".into()),
            ..Default::default()
        }),
        agent_type: Some(dot_agent_deck::event::AgentType::Pi),
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "two-lines".into())],
        rows: 24,
        cols: 80,
        ..Default::default()
    };
    let second = rt
        .block_on(client.start_form_agent(two_lines))
        .expect("a command of two lines starts")
        .agent_id;
    let mut pane = rt.block_on(client.attach(&second)).unwrap();
    let mut seen = String::new();
    rt.block_on(async {
        tokio::time::timeout(LIMIT, async {
            while !seen.contains("LINE-ONE:LINE-TWO") {
                match pane.next_output().await.unwrap() {
                    Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    None => panic!("the agent ended before its second line:\n{seen}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the agent did not run both lines:\n{seen}"));
    });
    rt.block_on(client.stop_agent(&second)).unwrap();
}

/// Scenario: On a cluster deck ask to start a shell, then to start an agent from a directory instead of a repository. Each request must explain its refusal and leave the dashboard's agent list empty.
#[spec("substrate/start/001")]
#[test]
fn start_001_cluster_decks_refuse_shells_and_directory_starts() {
    let mut deck = DeckProcess::new();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    for (name, body, reason) in [
        (
            "shell",
            json!({"op":"start-agent","command":"sh","repository":{"url":URL}}),
            "shell",
        ),
        (
            "directory",
            json!({"op":"start-agent","command":"cat","agent_type":"pi","cwd":deck.root}),
            "repository",
        ),
    ] {
        let reply = request(&deck.socket, body);
        assert_eq!(
            reply["ok"], false,
            "a cluster deck must refuse a {name} start: {reply}"
        );
        assert!(
            reply["error"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .contains(reason),
            "the {name} refusal must explain why: {reply}"
        );
        assert_eq!(
            request(&deck.socket, json!({"op":"list-agents"}))["agent_records"],
            json!([]),
            "a refused {name} start must leave no agent"
        );
    }
}

fn unchanged_files(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    fn walk(root: &std::path::Path, files: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
        for entry in std::fs::read_dir(root).unwrap().map(Result::unwrap) {
            let path = entry.path();
            // Direct hosts emulate separate actors under this directory;
            // their live status is not the daemon's saved volume.
            if entry.file_name() == "sd" {
                continue;
            }
            if path.is_dir() {
                walk(&path, files);
            } else if path.is_file() {
                files.push((path.clone(), std::fs::read(path).unwrap()));
            }
        }
    }
    let mut files = vec![];
    walk(root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn refuses_saved_state(file: &str, future: bool, reason: &str) {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    std::fs::write(deck.root.join("agent.sh"), "exec cat\n").unwrap();
    let state = deck.root.join("state");
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    let _agent = started(&deck.socket, "pi", "saved-state-agent", URL);
    let path = state.join(file);
    assert!(
        common::wait_for_path(&path, LIMIT),
        "a cluster daemon must first persist its own {file}"
    );
    deck.terminate(libc::SIGTERM);
    let mut bytes = std::fs::read(&path).unwrap();
    if future {
        let mut saved: serde_json::Value =
            serde_json::from_slice(&bytes).expect("the daemon's saved format");
        if saved.is_object() {
            saved["format"] = json!(u32::MAX);
        } else {
            saved = json!(u32::MAX);
        }
        bytes = serde_json::to_vec(&saved).unwrap();
    } else {
        assert!(!bytes.is_empty(), "the daemon wrote a nonempty actor map");
        bytes.truncate(bytes.len() / 2);
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::write(state.join("do-not-delete"), "existing agent state\n").unwrap();
    let before = unchanged_files(&state);
    deck.spawn(false);
    assert!(
        wait(|| deck.exited().is_some()),
        "the daemon must refuse {file} before accepting a client; log:\n{}",
        deck.log()
    );
    assert!(
        !deck.exited().unwrap().success(),
        "refusing unreadable/newer state must be an error"
    );
    assert!(
        deck.log().contains(reason),
        "startup must explain {reason:?}: {}",
        deck.log()
    );
    assert_eq!(
        unchanged_files(&state),
        before,
        "refusing saved state must preserve existing bytes and create/delete no state files"
    );
    assert!(
        !deck.socket.exists(),
        "invalid saved state must not accept clients"
    );
}

/// Scenario: Start a cluster daemon on a saved volume whose format number comes from a newer release. Startup must stop with the upgrade instruction before accepting clients or changing the saved volume.
#[spec("substrate/restart/001")]
#[test]
fn restart_001_future_format_stops_before_writing_saved_state() {
    refuses_saved_state(
        "cluster-state-format",
        true,
        "This deck's saved state was written by a newer DOT Deck. Upgrade the deck again.",
    );
}

/// Scenario: Start a cluster daemon with a truncated actor map beside existing saved files. Startup must report the unreadable actor map and leave the bytes and file list intact instead of treating it as an empty deck.
#[spec("substrate/restart/002")]
#[test]
fn restart_002_unreadable_actor_map_stops_before_writing_saved_state() {
    refuses_saved_state("actor-map.json", false, "actor map");
}

/// Scenario: start a cluster deck whose settings file holds another setting and has a second hard link, so the deck cannot save its default size whole. The daemon stays up, `substrate show` names the unsaved size as a problem, a new agent's start is refused saying the size is not saved and nothing was started, and the settings file keeps its bytes.
#[spec("substrate/settings/009")]
#[test]
fn settings_009_a_deck_that_cannot_save_its_size_stays_up_and_starts_nothing() {
    let mut deck = DeckProcess::new();
    let conf = deck.root.join("conf");
    std::fs::create_dir(&conf).unwrap();
    let settings = conf.join("substrate.toml");
    std::fs::write(&settings, "sleep_after = \"10m\"\n").unwrap();
    std::fs::hard_link(&settings, conf.join("second-name.toml")).unwrap();
    let before = std::fs::read(&settings).unwrap();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.with_env(
        "DOT_AGENT_DECK_CONFIG",
        conf.join("config.toml").to_str().unwrap(),
    );
    deck.spawn(false);
    deck.wait_ready();

    let shown = deck.cli(&["substrate", "show", "--json"]);
    assert!(shown.status.success(), "{shown:?}");
    let view: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(view["file"], settings.to_str().unwrap(), "{view:#}");
    let problems = view["problems"].to_string();
    assert!(
        problems.contains("default size is not saved") && problems.contains("not saved whole"),
        "{view:#}"
    );

    let reply = approve_and_start(&deck.socket, start_request("pi", "seed-refused", URL));
    assert_eq!(reply["ok"], false, "{reply}");
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("default size is not saved") && error.contains("Nothing was started"),
        "{reply}"
    );
    assert_eq!(
        request(&deck.socket, json!({"op":"list-agents"}))["agent_records"],
        json!([])
    );
    assert!(
        deck.exited().is_none(),
        "the daemon must stay up: {}",
        deck.log()
    );
    assert_eq!(std::fs::read(&settings).unwrap(), before);
}
