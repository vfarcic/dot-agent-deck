#![cfg(all(feature = "e2e", feature = "e2e-live"))]
#![cfg(unix)]

//! PRD #2662 M2: Claude Code, live and interactive, in a Substrate actor on
//! the developer KinD cluster, started and driven through the TUI as a user
//! does. Lane 2: it spends the developer's Anthropic key, which reaches the
//! model only through Substrate's egress gateway — the test puts it into a
//! Kubernetes Secret in the KinD cluster for the run
//! (`scripts/substrate-kind.sh secret`) and deletes it afterwards; the agent
//! in the actor holds a placeholder.

dot_agent_deck_test_harness::link!();

#[path = "support/repository_review.rs"]
mod review;
#[path = "support/substrate_kind.rs"]
mod substrate_kind;

#[path = "support/substrate_secret.rs"]
mod substrate_secret;
use std::process::Command;
use std::time::{Duration, Instant};
use substrate_secret::SecretGuard;

use spec::spec;
use substrate_kind::*;

const PINNED_MODEL: &str = "claude-haiku-4-5-20251001";

/// The first start builds the template's golden snapshot and pulls the
/// agent image onto a worker.
const FIRST_START: Duration = Duration::from_secs(420);

/// One model turn writing one file.
const TURN: Duration = Duration::from_secs(240);

/// How long Claude Code may take to settle at its prompt once it painted.
const SETTLE: Duration = Duration::from_secs(60);

const DELETED: Duration = Duration::from_secs(90);

fn preflight() -> Result<(KindCluster, String), String> {
    let cluster = kind_cluster().ok_or(
        "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
    )?;
    let image = cluster.image.clone().ok_or(
        "the KinD cluster's env file names no agent image (run scripts/substrate-kind.sh image)",
    )?;
    if std::env::var("ANTHROPIC_API_KEY").map_or(true, |k| k.trim().is_empty()) {
        return Err(
            "ANTHROPIC_API_KEY is not set: Claude Code in an actor reaches the model only with a key, through Substrate's gateway".into(),
        );
    }
    Ok((cluster, image))
}

/// Scenario: with the developer's key in a KinD Secret, point a TUI deck at the cluster, open the New agent form, review a small public repository and start Claude Code on Haiku in it. The pane shows Claude's interface live from the actor with the Substrate badge; a typed directive makes Claude write a uniquely named sentinel file, the card shows its real status through to Idle, and Claude Code's own shell (`!`) reads the file back from the actor. Closing the agent deletes the actor and the Secret is removed.
#[spec("substrate/live/001")]
#[test]
fn live_001_claude_in_an_actor_writes_a_sentinel_through_the_tui() {
    // Leave 120 seconds below nextest's 900-second limit for the harness's
    // own boot, prompt submission and teardown bounds. Cluster setup also
    // consumes this shared budget; the daemon's explicit cap is 900 seconds.
    let deadline = Instant::now() + Duration::from_secs(780);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let mut cluster_image = None;
    skip_unless!(preflight().map(|found| {
        cluster_image = Some(found);
    }));
    let (cluster, image) = cluster_image.expect("preflight passed");

    let cluster_name = read_env(&cluster.env_file)
        .into_iter()
        .find(|(k, _)| k == "DAD_SUBSTRATE_KIND_CLUSTER")
        .map(|(_, v)| v)
        .expect("the cluster's name");
    let _secret = SecretGuard::create(|program| {
        let mut command = if program == "script" {
            Command::new(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/substrate-kind.sh"),
            )
        } else {
            let kubectl = cluster.env_file.parent().unwrap().join("bin").join(program);
            let mut command = Command::new(if kubectl.is_file() {
                kubectl.into_os_string()
            } else {
                program.into()
            });
            command.args(["--context", &cluster.context]);
            command
        };
        command
            .env("KUBECONFIG", &cluster.kubeconfig)
            .env("DAD_SUBSTRATE_KIND_DIR", cluster.env_file.parent().unwrap())
            .env("DAD_SUBSTRATE_KIND_CLUSTER", &cluster_name)
            .env("DAD_SUBSTRATE_ATESPACE", &cluster.atespace);
        command
    })
    .expect("temporary live-test credentials");
    let secret_ref = read_env(&cluster.env_file)
        .into_iter()
        .find(|(k, _)| k == "DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET")
        .map(|(_, v)| v)
        .expect("the script records the Secret's name");

    let log = DaemonLog::new("live-001");
    let mut builder = common::TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "900");
    for (key, value) in log.env() {
        builder = builder.with_env(key, value);
    }
    cluster.install_credentials(&[("anthropic", secret_ref)]);
    let (dir, at) = cluster.deck_env();
    builder = builder.with_env(dir, at).with_cluster_daemon();
    let deck = builder.launch_with_fixture("minimal");
    let _cleanup = cluster.cleanup_deck(deck.attach_socket_path());
    deck.wait_for_string("No active agents");
    let settings = settings(&image);
    for (key, value) in &settings {
        let set = deck.run_deck_cli(deck.workdir(), &["substrate", "set", key, value]);
        assert!(
            set.status.success(),
            "set {key}: {}",
            String::from_utf8_lossy(&set.stderr)
        );
    }

    // The New agent form, as a user fills it in: a small public repository,
    // then Command, which replaces the one the form proposes.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    deck.send_keys(b"https://github.com/octocat/Hello-World\t\t\t\t\t\t\t\x15");
    deck.send_keys(
        format!("claude --model {PINNED_MODEL} --allowedTools Write Read Bash").as_bytes(),
    );
    deck.send_keys(b"\r");
    assert!(
        common::wait_until(remaining(FIRST_START), || deck
            .snapshot_grid()
            .contains("Review what starts")),
        "the deck did not read the repository:\n{}",
        deck.snapshot_grid()
    );
    review::start(&deck);
    deck.wait_for_string("Substrate");

    // Claude Code's own interface, painted from inside the actor.
    assert!(
        common::wait_until(remaining(FIRST_START), || deck
            .stream_text()
            .contains("Claude Code")),
        "Claude Code did not start in the actor within {}s:\n{}",
        FIRST_START.as_secs(),
        deck.snapshot_grid()
    );
    let records = common::agent_records_on(deck.attach_socket_path());
    let record = records.first().expect("the agent is listed");
    assert!(record.placement.is_some(), "a Substrate placement");
    let pane = record.pane_id_env.as_deref().expect("a pane");
    let actor = actor_of(&cluster, deck.attach_socket_path(), pane).expect("its actor");
    // Let Claude Code settle at its prompt before typing.
    let agent = record.id.clone();
    assert!(
        common::wait_until_panes_settled(
            deck.attach_socket_path(),
            std::slice::from_ref(&agent),
            Duration::from_millis(1500),
            Duration::from_secs(8),
            remaining(SETTLE),
        ),
        "Claude Code did not settle at its prompt:\n{}",
        deck.snapshot_grid()
    );
    let events = deck.subscribe_events();

    let nonce = format!(
        "subliveok{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            % 0xffff_ffff
    )
    .chars()
    .map(|c| {
        if c.is_ascii_digit() {
            (b'a' + (c as u8 - b'0')) as char
        } else {
            c
        }
    })
    .collect::<String>();
    let sentinel = format!("substrate_live_sentinel_{nonce}.txt");
    let start = deck.stream_text().len();
    // Typed, then Enter until Claude Code's own UserPromptSubmit hook says
    // the prompt landed: the hook reaches the deck from inside the actor.
    deck.submit_claude_prompt(
        &events,
        &agent,
        &format!(
            "Use the Write tool to create the file /deck/work/{sentinel} whose entire content is the single word {nonce}. Do nothing else. Then reply DONE and end your turn."
        ),
        &nonce,
    );
    // Ctrl+D: back to the dashboard, where the card shows the agent's status.
    deck.send_keys(b"\x04");
    wait_mode(&deck, " COMMAND ");
    assert!(
        common::wait_until(remaining(TURN), || {
            let stream = deck.stream_text();
            let turn = stream.get(start..).unwrap_or_default();
            common::match_needles_in_order(turn.as_bytes(), &["Thinking", "Idle"]) == 2
                && turn.contains("DONE")
        }),
        "the card did not show Claude's turn through to Idle:\n{}",
        deck.snapshot_grid()
    );

    // Claude Code's `!` runs a shell command where Claude runs: in the
    // actor. The upper-cased word appears only if the file is there.
    // Ctrl+D again: back into the pane.
    deck.send_keys(b"\x04");
    wait_mode(&deck, " TYPING ");
    let check = deck.stream_text().len();
    deck.send_keys(b"!");
    deck.wait_until_grid("Claude Code's shell mode", |grid| {
        grid.contains("! for shell mode")
    });
    let command = format!("tr a-z A-Z < /deck/work/{sentinel}");
    deck.send_keys(command.as_bytes());
    deck.wait_until_grid("the typed shell command", |grid| grid.contains(&command));
    deck.send_keys(b"\r");
    let upper = nonce.to_ascii_uppercase();
    assert!(
        common::wait_until(remaining(Duration::from_secs(60)), || {
            deck.stream_text()
                .get(check..)
                .is_some_and(|s| s.contains(&upper))
        }),
        "the sentinel file {sentinel} is not in the actor:\n{}",
        deck.snapshot_grid()
    );

    // Close the agent as a user does; its actor goes with it.
    deck.send_keys(b"\x04");
    wait_mode(&deck, " COMMAND ");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
    wait_deleted(&cluster, &actor, remaining(DELETED));
}

/// Wait for the deck's mode line to read `mode` (` TYPING ` or ` COMMAND `).
fn wait_mode(deck: &common::TuiDeck, mode: &str) {
    deck.wait_until_grid(mode.trim(), |grid| {
        grid.lines().any(|line| line.starts_with(mode))
    });
}
