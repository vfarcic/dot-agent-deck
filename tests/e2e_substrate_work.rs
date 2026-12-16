#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M5b: the project an agent in Substrate works on, against a real
//! daemon on the direct transport: the checkout it starts in, its work coming
//! back to the deck's repository, and what the TUI says about it.
//!
//! Linux only, beside the other direct-host tests that read the host's
//! process table.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::time::Duration;

use dot_agent_deck::daemon_client::{
    DaemonClient, GatedQuery, RestartDaemonRequest, StartAgentOptions,
};
use dot_agent_deck::daemon_protocol::{RestartDaemonReply, RestartSuccessor};
use dot_agent_deck::daemon_stop::WireStopOutcome;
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
    // Its file is over that limit too, so a plain stop says what it loses.
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let kept = rt.block_on(client.stop_agent(&agent)).unwrap_err();
    assert!(kept.to_string().contains("unsaved-work: "), "{kept}");
    rt.block_on(client.stop_agent_discarding_work(&agent, false))
        .unwrap();
}

/// The refs the deck keeps of `pane`'s work in `project`: name after the
/// pane's prefix, and commit. The ref the agent's first save claimed its
/// place with ([`claim`]) is left out.
fn kept(project: &Path, pane: &str) -> Vec<(String, String)> {
    under(project, pane)
        .into_iter()
        .filter(|(name, _)| name != "claimed")
        .collect()
}

/// The commit of the ref that `pane`'s first save claimed its place in
/// `project` with, if there is one.
fn claim(project: &Path, pane: &str) -> Option<String> {
    under(project, pane)
        .into_iter()
        .find(|(name, _)| name == "claimed")
        .map(|(_, commit)| commit)
}

/// Every ref under `pane`'s prefix in `project`: name after the prefix, and
/// commit.
fn under(project: &Path, pane: &str) -> Vec<(String, String)> {
    let prefix = format!("refs/dot-agent-deck/substrate/{pane}/");
    git(
        project,
        &["for-each-ref", "--format=%(refname) %(objectname)", &prefix],
    )
    .lines()
    .filter_map(|line| line.split_once(' '))
    .map(|(name, commit)| (name[prefix.len()..].to_string(), commit.to_string()))
    .collect()
}

/// A shell agent on its project: each line it is typed is run between a
/// report that it works and one that its turn ended. It prints how each line
/// begins when it takes it, which is what [`type_line`] waits for.
const WORKER: &str = r#"stty -echo
report() { "$DOT_AGENT_DECK_EXE" agent-event --type "$1"; }
report finished
printf 'WORKER-READY\n'
while IFS= read -r line; do
    printf 'TOOK %.12s.\n' "$line"
    report running
    eval "$line"
    report finished
done
"#;

fn type_line(rt: &tokio::runtime::Runtime, deck: &common::TuiDeck, agent: &str, line: &str) {
    static TYPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = TYPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mark = format!(": line-{n:05}");
    let client = DaemonClient::new(deck.attach_socket_path().into());
    rt.block_on(async {
        let mut pane = client.attach(agent).await.unwrap();
        pane.write_input(format!("{mark}; {line}\n").as_bytes())
            .await
            .unwrap();
        let took = format!("TOOK {mark}.");
        let mut seen = String::new();
        while !seen.contains(&took) {
            match tokio::time::timeout(LIMIT, pane.next_output()).await {
                Ok(Ok(Some(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                other => panic!("the agent did not take {line:?}: {other:?}; it printed {seen:?}"),
            }
        }
    });
}

fn record(deck: &common::TuiDeck, agent: &str) -> Option<dot_agent_deck::agent_pty::AgentRecord> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.id == agent)
}

/// Scenario: Start a shell agent in Substrate (the direct host stand-in) on a git repository. It commits a file on its branch and leaves another uncommitted, and its turn ends. Without anyone asking, both are in the person's repository: the commit under the agent's own refs and the uncommitted file as a commit beside it, while the person's branch, files and status are as they were; the agent's placement says when its work was saved, and asking the deck answers the refs. The agent then commits once more and exits: that commit is kept too.
#[spec("substrate/work/002")]
#[test]
fn work_002_an_agents_work_comes_back_when_its_turn_ends() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let project = project(&deck, "widgets");
    let before = git(&project, &["rev-parse", "HEAD"]);
    let status = git(&project, &["status", "--porcelain"]);
    let rt = runtime();
    let agent = start(&rt, &deck, "work-002", &project, WORKER).expect("starts");
    let checkout = host_dir(&deck, "work-002").join("work/widgets");
    assert!(common::wait_for_path(&checkout.join("readme.txt"), LIMIT));
    type_line(
        &rt,
        &deck,
        &agent,
        "echo done > made.txt; git add made.txt; git commit -qm made; echo draft > draft.txt",
    );
    assert!(
        common::wait_until(LIMIT, || kept(&project, "work-002").len() == 2),
        "both came back: {:?}; host log: {}",
        kept(&project, "work-002"),
        std::fs::read_to_string(host_dir(&deck, "work-002").join("host.log")).unwrap_or_default()
    );
    let refs = kept(&project, "work-002");
    let of = |name: &str| {
        refs.iter()
            .find(|(kept, _)| kept.starts_with(name))
            .unwrap_or_else(|| panic!("{name} in {refs:?}"))
            .1
            .clone()
    };
    let (main, wip) = (of("main"), of("wip"));
    // The first save claimed the agent's place with the commit it was sent,
    // not with its own work (audit AQ2-1).
    let claimed = claim(&project, "work-002").expect("the first save claims the place");
    assert_eq!(
        claimed, before,
        "the claim is the commit the agent was sent: {refs:?}"
    );
    assert_eq!(
        git(&project, &["show", &format!("{main}:made.txt")]),
        "done"
    );
    assert_eq!(
        git(&project, &["show", &format!("{wip}:draft.txt")]),
        "draft"
    );
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&project, &["status", "--porcelain"]), status);
    assert!(
        common::wait_until(LIMIT, || record(&deck, &agent)
            .and_then(|r| r.placement)
            .is_some_and(|p| p.work_saved_at.is_some() && p.work_error.is_none())),
        "{:?}",
        record(&deck, &agent)
    );
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let answer = rt
        .block_on(client.fetch_agent_work("work-002", true))
        .unwrap();
    let GatedQuery::Answered(work) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(work.refs.len(), 2, "{work:?}");
    assert_eq!((work.error, work.lost), (None, None));
    let said = deck.run_deck_cli(deck.workdir(), &["pane", "work", "work-002", "--fetch"]);
    assert!(said.status.success(), "{said:?}");
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(
        said.contains("refs/dot-agent-deck/substrate/work-002/main") && said.contains(&main[..12]),
        "{said}"
    );

    type_line(
        &rt,
        &deck,
        &agent,
        "git add -A; git commit -qm last; git rev-parse HEAD > \"$HOME/last\"; exit 0",
    );
    let last = host_dir(&deck, "work-002").join("home/last");
    assert!(common::wait_for_path(&last, LIMIT));
    let last = std::fs::read_to_string(last).unwrap().trim().to_string();
    assert!(
        common::wait_until(LIMIT, || kept(&project, "work-002")
            .iter()
            .any(|(_, commit)| *commit == last)),
        "the commit it made before it exited: {:?}",
        kept(&project, "work-002")
    );
}

/// Scenario: In the TUI, an agent in Substrate (the direct host stand-in) works on a git repository and its first turn's work is saved. Its checkout then breaks, so its next work cannot come back. Press Ctrl+W and choose Close: instead of closing, the dialog comes back, says that the agent's work since a time is not saved and offers Stop anyway. Cancel keeps the agent. Close again and choose Stop anyway: the agent is gone, and the work saved before is still in the repository.
#[spec("substrate/work/003")]
#[test]
fn work_003_the_tui_asks_before_a_close_that_loses_work() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let project = project(&deck, "widgets");
    let rt = runtime();
    let agent = start(&rt, &deck, "work-003", &project, WORKER).expect("starts");
    let checkout = host_dir(&deck, "work-003").join("work/widgets");
    assert!(common::wait_for_path(&checkout.join("readme.txt"), LIMIT));
    type_line(
        &rt,
        &deck,
        &agent,
        "echo done > made.txt; git add made.txt; git commit -qm made",
    );
    assert!(
        common::wait_until(LIMIT, || !kept(&project, "work-003").is_empty()),
        "the first turn's work is saved"
    );
    let saved = kept(&project, "work-003");
    deck.wait_for_string("Work saved");
    type_line(&rt, &deck, &agent, "mv .git .git-broken");
    deck.wait_for_string("Work not saved since");

    let refused = deck.run_deck_cli(deck.workdir(), &["close", "--pane", "work-003"]);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        !refused.status.success() && said.contains("unsaved-work") && said.contains("--force"),
        "{said}"
    );

    let ask_to_close = || {
        deck.send_keys(b"j"); // the one card
        deck.send_keys(b"\x17"); // Ctrl+W
        deck.wait_for_string("Close selected agent?");
        deck.send_keys(b"j\r"); // Close
        deck.wait_for_string("Stop anyway");
        let grid = deck.snapshot_grid();
        assert!(grid.contains("The agent's work since"), "{grid}");
    };
    ask_to_close();
    deck.send_keys(b"\r"); // Cancel is the default
    deck.wait_for_absence("Stop anyway");
    assert!(record(&deck, &agent).is_some(), "Cancel keeps the agent");

    ask_to_close();
    deck.send_keys(b"j\r");
    deck.wait_for_string("No active agents");
    assert!(
        common::wait_until(LIMIT, || record(&deck, &agent).is_none()),
        "Stop anyway stops it"
    );
    assert_eq!(kept(&project, "work-003"), saved);
}

/// Scenario: In the TUI, on a deck whose agents run in Substrate, open the New agent form on a git repository with an uncommitted file. The form says that the uncommitted changes stay on this machine. Start a shell there: its checkout has the committed file and not the uncommitted one. The same form on a deck outside a cluster says nothing of it.
#[spec("substrate/work/004")]
#[test]
fn work_004_the_new_agent_form_says_what_stays_behind() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    // The form opens on the deck's own folder.
    let project = deck.workdir();
    git(project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("readme.txt"), "hello\n").unwrap();
    git(project, &["add", "readme.txt"]);
    git(project, &["commit", "-q", "-m", "first"]);
    std::fs::write(project.join("draft-2662.txt"), "draft\n").unwrap();

    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("Uncommitted changes stay on this machine");
    deck.send_keys(b"\t\t");
    deck.send_keys(b"sh");
    deck.send_keys(b"\r");
    deck.wait_for_string("Substrate");
    let agents = || common::agent_records_on(deck.attach_socket_path());
    assert!(common::wait_until(LIMIT, || agents().len() == 1));
    let pane = agents()[0].pane_id_env.clone().expect("the agent's pane");
    let work = host_dir(&deck, &pane).join("work");
    let checkout = || {
        std::fs::read_dir(&work)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.join("readme.txt").is_file())
    };
    assert!(common::wait_until(LIMIT, || checkout().is_some()));
    assert!(!checkout().unwrap().join("draft-2662.txt").exists());

    let machine = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .launch_with_fixture("minimal");
    machine.wait_for_string("No active agents");
    git(machine.workdir(), &["init", "-q", "-b", "main"]);
    std::fs::write(machine.workdir().join("draft-2662.txt"), "draft\n").unwrap();
    machine.send_keys(b"\x0e");
    machine.wait_for_string("Select Directory");
    machine.send_keys(b" ");
    machine.wait_for_string("[Submit]");
    machine.wait_until_grid_then_hold(
        "a deck outside a cluster says nothing of Substrate",
        Duration::from_secs(2),
        |grid| !grid.contains("on this machine") && !grid.contains("sandbox"),
    );
}

/// Two shell agents in Substrate, each on a repository of its own and in the
/// middle of a turn: `work-kept` had its work saved, and then a program it
/// runs wrote a file without printing anything, which nobody saved yet; the
/// checkout of `work-lost` is broken, so its work cannot come back. The two
/// repositories.
fn two_agents_mid_turn(rt: &tokio::runtime::Runtime, deck: &common::TuiDeck) -> (PathBuf, PathBuf) {
    let [fine, broken] = [("work-kept", "draft"), ("work-lost", "broken")].map(|(pane, name)| {
        let project = project(deck, name);
        let agent = start(rt, deck, pane, &project, WORKER).expect("starts");
        let host = host_dir(deck, pane);
        assert!(common::wait_for_path(
            &host.join("work").join(name).join("readme.txt"),
            LIMIT
        ));
        let line = match name {
            // Audit A23-1: written once the saved work is, by a program that
            // prints nothing, so the link sees nothing happen.
            "draft" => {
                "echo early > early.txt; (while [ ! -e \"$HOME/go\" ]; do sleep 0.1; done; echo draft > draft.txt; touch \"$HOME/quiet\") </dev/null >/dev/null 2>&1 & :"
            }
            _ => "mv .git .git-broken",
        };
        let line = format!("{line}; touch \"$HOME/mid-turn\"; sleep 600");
        type_line(rt, deck, &agent, &line);
        assert!(common::wait_for_path(&host.join("home/mid-turn"), LIMIT));
        project
    });
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let saved = rt.block_on(client.fetch_agent_work("work-kept", true));
    assert!(saved.is_ok(), "{saved:?}");
    let refs = kept(&fine, "work-kept");
    let (_, wip) = refs
        .iter()
        .find(|(name, _)| name.starts_with("wip"))
        .unwrap_or_else(|| panic!("saved: {refs:?}"));
    assert_eq!(git(&fine, &["show", &format!("{wip}:early.txt")]), "early");
    let home = host_dir(deck, "work-kept").join("home");
    std::fs::write(home.join("go"), "").unwrap();
    assert!(common::wait_for_path(&home.join("quiet"), LIMIT));
    let files = git(&fine, &["ls-tree", "--name-only", wip]);
    assert!(
        files.contains("early.txt") && !files.contains("draft.txt"),
        "its quiet file is not saved yet: {files}"
    );
    (fine, broken)
}

/// The uncommitted file of `work-kept` is in its repository.
fn assert_the_draft_is_kept(project: &Path) {
    let refs = kept(project, "work-kept");
    let wip = refs.iter().find(|(name, _)| name.starts_with("wip"));
    let (_, commit) = wip.unwrap_or_else(|| panic!("saved before the stop: {refs:?}"));
    assert_eq!(
        git(project, &["show", &format!("{commit}:draft.txt")]),
        "draft"
    );
}

/// Scenario: Two agents in Substrate (the direct host stand-in) are in the middle of a turn, one whose work was saved before a program it runs quietly wrote a file nobody saved yet, and one whose checkout is broken. Stop the daemon over its socket with force, as the desktop app's forced Stop does. The daemon stops, the first agent's file is in its repository, and the answer names the second one, and only it, with the work that was lost.
#[spec("substrate/work/005")]
#[test]
fn work_005_stopping_the_daemon_saves_its_agents_work_first() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let rt = runtime();
    let (fine, _) = two_agents_mid_turn(&rt, &deck);
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let stopped = rt.block_on(client.stop_daemon(true)).unwrap();
    let WireStopOutcome::LostWork { lost, .. } = &stopped else {
        panic!("{stopped:?}");
    };
    assert_eq!(lost.len(), 1, "{lost:?}");
    assert!(lost[0].contains("was lost"), "{lost:?}");
    assert_the_draft_is_kept(&fine);
}

/// Scenario: Two agents in Substrate (the direct host stand-in) are in the middle of a turn, one whose work was saved before a program it runs quietly wrote a file nobody saved yet, and one whose checkout is broken. Ask the daemon to restart, and confirm the agents it names. It accepts, the first agent's file is in its repository, and of the agents it stops only the second is said to lose work.
#[spec("substrate/work/006")]
#[test]
fn work_006_restarting_the_daemon_saves_its_agents_work_first() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let rt = runtime();
    let (fine, _) = two_agents_mid_turn(&rt, &deck);
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let restart = |confirm| {
        let request = RestartDaemonRequest {
            confirm,
            expected_version: None,
            successor: RestartSuccessor::ClientSpawns,
        };
        match rt.block_on(client.restart_daemon(request)).unwrap() {
            GatedQuery::Answered(reply) => reply,
            other => panic!("{other:?}"),
        }
    };
    let asked = restart(None);
    let RestartDaemonReply::NeedsConfirmation { at_stake, .. } = asked else {
        panic!("{asked:?}");
    };
    assert!(at_stake.agents.iter().all(|a| a.lost_work.is_none()));
    let accepted = restart(Some(at_stake));
    let RestartDaemonReply::Accepted { stopping, .. } = &accepted else {
        panic!("{accepted:?}");
    };
    let losing: Vec<_> = stopping
        .agents
        .iter()
        .filter(|agent| agent.lost_work.is_some())
        .map(|agent| agent.pane_id.as_deref())
        .collect();
    assert_eq!(losing, [Some("work-lost")], "{accepted:?}");
    assert_the_draft_is_kept(&fine);
}
