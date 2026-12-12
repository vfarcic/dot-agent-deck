#![cfg(all(feature = "e2e", feature = "e2e-live", target_os = "linux"))]

//! PRD #2662 M5b: a real interactive Claude Haiku working on a project in
//! Substrate (the direct host stand-in), started and watched in the TUI as a
//! user does. Lane 2: it uses the developer's own Claude login.

dot_agent_deck_test_harness::link!();

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use spec::spec;

const MODEL: &str = "claude-haiku-4-5-20251001";
const SENTINEL: &str = "substrate-work-haiku-2662-9d3f61.txt";
const NONCE: &str = "SUBSTRATE_WORK_HAIKU_9D3F61";
const LIMIT: Duration = Duration::from_secs(60);
const TURN: Duration = Duration::from_secs(240);

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = common::fixture_git(dir, dir.parent().unwrap())
        .args(args)
        .output()
        .unwrap();
    if !out.status.success() {
        return Err(format!("git {args:?}: {out:?}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Scenario: In the TUI, open the New agent form on a git repository with one uncommitted file, choose Run in: Substrate (the direct host stand-in), read that the uncommitted change stays here, and start interactive Claude Haiku. Ask it to write a uniquely named sentinel file and commit it. Its card shows it working and then Idle and says Work saved, and the commit with the sentinel is in the person's repository under the agent's own refs, while the person's branch and files are as they were.
#[spec("substrate/live/004")]
#[test]
fn live_004_haiku_commits_in_its_checkout_and_the_work_comes_back() {
    assert!(
        std::env::var_os("ANTHROPIC_API_KEY").is_none(),
        "run this OAuth-only scenario with ANTHROPIC_API_KEY unset"
    );
    skip_unless!(common::check_claude_available());
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    // The deck's own folder is the project: the form opens on it.
    let project = deck.workdir().to_path_buf();
    let run = |args: &[&str]| git(&project, args).unwrap();
    // The harness made the folder a repository; its branch is named here.
    run(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(project.join("readme.txt"), "hello\n").unwrap();
    run(&["add", "readme.txt"]);
    run(&["commit", "-q", "-m", "first"]);
    let head = run(&["rev-parse", "HEAD"]);

    let gate = project.join("gate/claude");
    std::fs::create_dir(project.join("gate")).unwrap();
    std::fs::write(
        &gate,
        "#!/bin/sh\nstty -echo\necho WORK-SEED-GATE\nread -r gate\nexec claude \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&gate, std::fs::Permissions::from_mode(0o755)).unwrap();

    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("Run in:");
    deck.send_keys(b"\t\t");
    // A stand-in named claude, so the deck takes the command for Claude's. It
    // waits until its private home in the host is seeded and becomes the real
    // one; nothing reaches a model before that.
    let command = format!(
        "{} --model {MODEL} --allowedTools Bash Read Write",
        gate.display()
    );
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\t\x1b[C");
    deck.wait_for_string("Uncommitted changes stay on this machine");
    deck.send_keys(b"\r");
    assert!(
        common::wait_until(LIMIT, || deck.stream_text().contains("WORK-SEED-GATE")),
        "{}",
        deck.snapshot_grid()
    );
    let record = common::agent_records_on(deck.attach_socket_path()).remove(0);
    let pane = record.pane_id_env.clone().expect("the agent's pane");
    let pointer = project.join(format!("state/sd/{pane}.current"));
    let host = PathBuf::from(std::fs::read_to_string(pointer).unwrap().trim());
    let home = host.join("home");
    let checkout = std::fs::read_dir(host.join("work"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("readme.txt").is_file())
        .expect("the agent's checkout");
    let settings = home.join(".claude/settings.json");
    let read = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap()
    };
    let hooks = read()["hooks"].clone();
    common::seed_claude_worker_home(&home, &[checkout.to_string_lossy().into()]).unwrap();
    // The seeding drops hooks; these are the host's own, for its sockets.
    let mut seeded = read();
    seeded["hooks"] = hooks;
    std::fs::write(&settings, serde_json::to_vec(&seeded).unwrap()).unwrap();
    deck.send_keys(b"go\r");
    assert!(
        common::wait_until(LIMIT, || deck.stream_text().contains("Claude Code")),
        "{}",
        deck.snapshot_grid()
    );
    assert!(common::wait_until_panes_settled(
        deck.attach_socket_path(),
        std::slice::from_ref(&record.id),
        Duration::from_millis(1500),
        Duration::from_secs(8),
        LIMIT,
    ));
    let events = deck.subscribe_events();
    let boundary = deck.stream_text().len();
    deck.submit_claude_prompt(
        &events,
        &record.id,
        &format!(
            "Use Bash to write exactly {NONCE} followed by a newline to {SENTINEL} in the current directory, then git add that file and git commit it with the message sentinel. Do not push and do not change any other file. Then reply DONE and end your turn."
        ),
        SENTINEL,
    );

    // As the user sees it: Claude at work, then idle with its work saved. The
    // second is read off the screen, not the stream: a card that already said
    // Work saved is not drawn again.
    assert!(
        common::wait_until(TURN, || {
            let stream = deck.stream_text();
            stream
                .get(boundary..)
                .is_some_and(|since| since.contains("Working"))
        }),
        "{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_until(TURN, || {
            let grid = deck.snapshot_grid();
            grid.contains("● Idle") && grid.contains("Work saved")
        }),
        "{}",
        deck.snapshot_grid()
    );
    let prefix = format!("refs/dot-agent-deck/substrate/{pane}/");
    let kept = format!("{prefix}main:{SENTINEL}");
    assert!(
        common::wait_until(LIMIT, || git(&project, &["show", &kept]).as_deref()
            == Ok(NONCE)),
        "{:?}; refs: {:?}",
        git(&project, &["show", &kept]),
        git(&project, &["for-each-ref", &prefix])
    );
    assert_eq!(git(&project, &["rev-parse", "main"]).unwrap(), head);
    assert!(
        !project.join(SENTINEL).exists(),
        "the person's files are theirs"
    );

    let said = deck.run_deck_cli(deck.workdir(), &["pane", "work", &pane]);
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.contains(&format!("{prefix}main")), "{said}");
}
