#![cfg(all(feature = "e2e", feature = "e2e-live", target_os = "linux"))]

//! PRD #2662 M5b: a real interactive Claude Haiku working on a project in
//! Substrate (the direct host stand-in), started and watched in the TUI as a
//! user does. Lane 2: it uses the developer's own Claude login.

dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/repository_review.rs"]
mod review;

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

/// Scenario: Open New agent on a cluster deck using the direct provisioner, enter a fixture repository and read the one-start approval, then start real interactive Claude Haiku. Ask it to read a uniquely named file that came from the clone, copy its contents to a new file and commit it; the pane shows its real turn and Idle, and the source repository stays unchanged.
#[spec("substrate/live/004")]
#[test]
fn live_004_haiku_commits_in_its_own_checkout() {
    assert!(
        std::env::var_os("ANTHROPIC_API_KEY").is_none(),
        "run this OAuth-only scenario with ANTHROPIC_API_KEY unset"
    );
    skip_unless!(common::check_claude_available());
    let fixture = common::harness_tempdir().unwrap();
    let project = fixture.path().join("widgets");
    std::fs::create_dir(&project).unwrap();
    repository::transport_shim(&fixture.path().join("bin"), &project, repository::URL);
    let path = format!(
        "{}:{}",
        fixture.path().join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", path)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let run = |args: &[&str]| git(&project, args).unwrap();
    run(&["init", "-q", "-b", "main"]);
    std::fs::write(project.join("readme.txt"), "hello\n").unwrap();
    std::fs::write(project.join(SENTINEL), format!("{NONCE}\n")).unwrap();
    run(&["add", "readme.txt", SENTINEL]);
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
    deck.wait_for_string("Repository");
    deck.wait_for_string("Review shows what would run");
    deck.send_keys(repository::URL.as_bytes());
    deck.send_keys(b"\tmain\t\t\t1\t2Gi\t\t\x15");
    // A stand-in named claude, so the deck takes the command for Claude's. It
    // waits until its private home in the host is seeded and becomes the real
    // one; nothing reaches a model before that.
    let command = format!(
        "{} --model {MODEL} --allowedTools Bash Read Write",
        gate.display()
    );
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r");
    review::start(&deck);
    assert!(
        common::wait_until(LIMIT, || deck.stream_text().contains("WORK-SEED-GATE")),
        "{}",
        deck.snapshot_grid()
    );
    let record = common::agent_records_on(deck.attach_socket_path()).remove(0);
    let pane = record.pane_id_env.clone().expect("the agent's pane");
    let pointer = deck.workdir().join(format!("state/sd/{pane}.current"));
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
            "Read {SENTINEL} in the current directory. Use Bash to copy its exact contents to seen-{SENTINEL}, git add the new file and git commit it with the message sentinel. Include the contents you read in your reply. Do not push and do not change any other file. Then reply DONE and end your turn."
        ),
        SENTINEL,
    );

    // As the user sees it: Claude at work, then idle.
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
        common::wait_until(TURN, || deck.snapshot_grid().contains("● Idle")),
        "{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.stream_text()
            .get(boundary..)
            .unwrap_or_default()
            .contains(NONCE),
        "Haiku must discover the nonce in the cloned file:\n{}",
        deck.snapshot_grid()
    );
    let made = format!("main:seen-{SENTINEL}");
    assert!(
        common::wait_until(LIMIT, || git(&checkout, &["show", &made]).as_deref()
            == Ok(NONCE)),
        "{:?}",
        git(&checkout, &["show", &made])
    );
    assert_eq!(git(&project, &["rev-parse", "main"]).unwrap(), head);
    assert!(
        !project.join(format!("seen-{SENTINEL}")).exists(),
        "the person's files are theirs"
    );
}
