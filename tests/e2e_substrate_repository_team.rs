#![cfg(all(feature = "e2e", target_os = "linux"))]

//! A team from a repository on a cluster deck, its agents on direct agent
//! hosts and its repository behind a git shim: what is approved, what starts,
//! and what a restart of the deck leaves of it.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/repository_team.rs"]
mod team;

use repository::*;
use serde_json::{Value, json};
use spec::spec;
use std::path::Path;
use team::*;

fn from() -> Value {
    json!({"url":URL,"branch":"feature"})
}

/// Commit `text` as the project file on the fixture's `feature` branch, and
/// say which commit that is.
fn commit(deck: &DeckProcess, text: &str) -> String {
    let repo = deck.root.join("fixture");
    let git = |args: &[&str]| {
        let out = common::fixture_git(&repo, &deck.root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["checkout", "-q", "feature"]);
    std::fs::write(repo.join(".dot-agent-deck.toml"), text).unwrap();
    std::fs::write(repo.join(ROLE), ROLE_SCRIPT).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "the team"]);
    git(&["rev-parse", "HEAD"])
}

fn deck() -> DeckProcess {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    deck
}

fn id(reply: &Value) -> String {
    assert_eq!(reply["ok"], true, "{reply}");
    reply["id"].as_str().unwrap().to_string()
}

fn approved(socket: &Path) -> Value {
    let reply = prepare(socket, &from(), &found(socket, &from()), true);
    assert!(reply["prepared_repository"].is_object(), "{reply}");
    reply["prepared_repository"].clone()
}

fn no_agent(socket: &Path) {
    let listed = request(socket, json!({"op":"list-agents"}));
    assert_eq!(listed["agent_records"], json!([]));
}

/// Scenario: Ask a cluster deck what a repository's team on a non-default branch would start: it is new, so a start that does not approve it is answered with the team to review. A person approves it, and the branch moves on before its roles start: both work at the approved commit, and the lead is given its task. A changed prompt then starts with a notice, an added role asks again, and once the trust is taken back nothing starts, the team already prepared and one approved in a review from before that included.
#[spec("substrate/trust/008")]
#[test]
fn trust_008_a_team_from_a_branch_starts_at_the_commit_a_person_approved() {
    let deck = deck();
    let socket = &deck.socket;
    let first = commit(&deck, &project_file("Write it.", ""));
    let shown = found(socket, &from());
    assert_eq!(shown["commit"], first.as_str());
    assert_eq!(shown["starts"][0]["trust"]["state"], "new", "{shown}");
    let asks = |approve: bool, shown: &Value, state: &str| {
        let reply = prepare(socket, &from(), shown, approve);
        assert!(reply["prepared_repository"].is_null(), "{reply}");
        let now = &reply["resolved_repository"]["starts"][0]["trust"]["state"];
        assert_eq!(now, state, "{reply}");
    };
    asks(false, &shown, "new");
    no_agent(socket);

    let team = approved(socket);
    commit(&deck, &project_file("Write it well.", ""));
    let lead = id(&start(socket, &from(), &team, "lead"));
    let coder = id(&start(socket, &from(), &team, "coder"));
    for agent in [&lead, &coder] {
        Pane::of(socket, agent).shows(&format!("AT:{first}"), LIMIT);
    }
    let told = messages(socket, "lead");
    assert!(
        told.iter()
            .any(|m| m.to_string().contains("Fix the build.")),
        "{told:?}"
    );

    let shown = found(socket, &from());
    let trust = &shown["starts"][0]["trust"];
    assert_eq!(trust["state"], "trusted", "{trust}");
    assert_eq!(trust["news"].as_array().unwrap().len(), 1, "{trust}");
    let again = prepare(socket, &from(), &shown, false);
    assert!(again["prepared_repository"].is_object(), "{again}");

    let role = "[[orchestrations.roles]]\nname = 'tester'\ncommand = 'pi'\n";
    commit(&deck, &project_file("Write it well.", role));
    let shown = found(socket, &from());
    assert_eq!(shown["starts"][0]["trust"]["state"], "changed", "{shown}");
    asks(false, &shown, "changed");

    for agent in [&lead, &coder] {
        request(socket, json!({"op":"stop-agent","id":agent}));
    }
    let revoked = request(socket, json!({"op":"revoke-repository-trust","url":URL}));
    assert_eq!(revoked["trust_revoked"], true, "{revoked}");
    asks(true, &shown, "new");
    let refused = start(socket, &from(), &team, "lead");
    assert_eq!(refused["ok"], false, "{refused}");
    no_agent(socket);
}

/// Scenario: A team from a repository works as its messages tell it, each command typed into its agents' panes as it is written there. The lead switches to the base branch and pushes a plan; the coder, which starts fresh for every task, fetches the plan as its task says, commits and pushes, and the report has the lead merge the work and delete the coder's branch. The lead then gives a second task, which the same clone does with its first task's uncommitted file still in it, and the command that closing the team shows deletes the run's branches.
#[spec("substrate/branches/007")]
#[test]
fn branches_007_a_team_hands_its_work_over_as_its_messages_say() {
    let deck = deck();
    commit(&deck, &clearing(&project_file("Write it.", "")));
    let team = approved(&deck.socket);
    for role in ["lead", "coder"] {
        id(&start(&deck.socket, &from(), &team, role));
    }
    let repo = deck.root.join("fixture");
    hands_over(&deck.socket, LIMIT, &|args| {
        let out = common::fixture_git(&repo, &deck.root).args(args).output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    });
}

/// Scenario: A repository already has a branch where a run needs a folder for its own. The team's orchestrator reads start failed, with what to do and what git said, and the repository has no branch of the run.
#[spec("substrate/branches/008")]
#[test]
fn branches_008_a_refused_claim_is_the_orchestrators_failed_start() {
    let deck = deck();
    let socket = &deck.socket;
    commit(&deck, &project_file("Write it.", ""));
    let repo = deck.root.join("fixture");
    let git = |args: &[&str]| common::fixture_git(&repo, &deck.root).args(args).output();
    assert!(git(&["branch", "deck"]).unwrap().status.success());
    let team = approved(socket);
    start(socket, &from(), &team, "lead");
    let listed = || request(socket, json!({"op":"list-agents"}));
    let failed = || {
        let why = &listed()["ended_roles"][0]["placement"]["start_error"];
        why.as_str().map(str::to_string)
    };
    assert!(wait(|| failed().is_some()), "{}", listed());
    let why = failed().unwrap();
    assert!(why.contains("Close the team and start it again"), "{why}");
    assert!(why.contains("git said: \""), "{why}");
    let refs = git(&["for-each-ref", "refs/heads/deck/"]).unwrap();
    assert!(refs.stdout.is_empty());
    let asks = json!({"op":"dispatch-worktree-close-preview","pane_ids":["lead"]});
    let left = &request(socket, asks)["left_branches"];
    assert_eq!(left["branches"].as_array().unwrap().len(), 2, "{left}");
}

/// Scenario: The lead of a team from a repository delegates a task to its coder, who confirms it. The deck's daemon is killed and started again. The coder, still running, reports the task and the lead gets the report once; the deck is killed again before the lead read it, and the lead gets the same report again under its own id. Then the lead gives the coder a second task, as before the restarts.
#[spec("substrate/restart/073")]
#[test]
fn restart_073_a_team_from_a_repository_goes_on_after_the_deck_restarts() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    commit(&deck, &project_file("Write it.", ""));
    let team = approved(&socket);
    let lead = id(&start(&socket, &from(), &team, "lead"));
    let coder = id(&start(&socket, &from(), &team, "coder"));
    let run = |agent: &str, line: &str, mark: &str| {
        let line = format!("\"$DOT_AGENT_DECK_EXE\" {line}");
        Pane::of(&socket, agent).runs(&line, mark);
    };
    let task_saying = |text: &str| {
        let mail = messages(&socket, "coder");
        let task = mail.iter().find(|m| m.to_string().contains(text));
        task.map(|m| m["id"].as_str().unwrap().to_string())
    };
    run(&lead, "delegate --to coder --task 'NUMBER-ONE'", "GIVEN");
    assert!(wait(|| task_saying("NUMBER-ONE").is_some()));
    let task = task_saying("NUMBER-ONE").unwrap();
    run(&coder, "inbox fetch", "TAKEN");
    run(&coder, &format!("ack {task}"), "CONFIRMED");
    let saved = deck.root.join("state/team-work.json");
    let confirmed = || {
        let saved = std::fs::read_to_string(&saved);
        saved.is_ok_and(|saved| saved.contains("\"confirmed\": true"))
    };
    assert!(wait(confirmed), "the confirmed task is on the volume");

    deck.replace(libc::SIGKILL, false);
    let reports = || {
        let mail = messages(&socket, "lead").into_iter();
        let about = mail.filter(|m| m["provenance"]["task_id"] == task.as_str());
        about.map(|m| m["id"].clone()).collect::<Vec<_>>()
    };
    let report = format!("work-done --task-id {task} --task 'It is written.'");
    run(&coder, &report, "REPORTED");
    let first = reports();
    assert_eq!(first.len(), 1, "{:?}", messages(&socket, "lead"));

    deck.replace(libc::SIGKILL, false);
    assert_eq!(reports(), first, "the same report, once");
    let told = messages(&socket, "lead");
    assert!(
        !told
            .iter()
            .any(|m| m["subject"] == "a task may not have arrived"),
        "{told:?}"
    );
    run(&lead, "delegate --to coder --task 'NUMBER-TWO'", "AGAIN");
    assert!(
        wait(|| task_saying("NUMBER-TWO").is_some()),
        "{:?}",
        messages(&socket, "coder")
    );
}

/// Scenario: The orchestrator of an on-demand team delegates to its coder with a size, and the command says that the new worker's sandbox has it. A second delegate that names that worker with a size, and one that names it beside a new one, are refused with what to do, and neither starts nor tells anyone anything.
#[spec("substrate/sizes/005")]
#[test]
fn sizes_005_a_delegate_sizes_the_worker_it_starts() {
    let deck = deck();
    let socket = &deck.socket;
    let team = project_file("Write it.", "");
    let team = team.replace("name = \"feature\"", "name = \"feature\"\non_demand = true");
    commit(&deck, &team);
    let team = approved(socket);
    let lead = id(&start(socket, &from(), &team, "lead"));
    let mut lead = Pane::of(socket, &lead);
    lead.shows("AT:", LIMIT);
    let deck_says = |line: &str, fails: &str, part: &str| {
        format!(
            "{fails} \"$DOT_AGENT_DECK_EXE\" {line} > said 2>&1; cat said; grep -qF '{part}' said"
        )
    };
    lead.runs(
        &deck_says(
            "delegate --to coder --task ONE-2662 --cpu 1 --memory 2Gi",
            "",
            "`coder-1` has 1 CPU, 2Gi memory",
        ),
        "SIZED",
    );
    let agents = || {
        let listed = request(socket, json!({"op":"list-agents"}));
        listed["agent_records"].as_array().unwrap().clone()
    };
    let running = agents();
    assert_eq!(running.len(), 2, "{running:?}");
    let coder = running.iter().find(|r| r["display_name"] == "coder-1");
    let coder = coder.expect("the coder").clone();
    let size = &coder["placement"]["size"];
    assert_eq!(size["cpu"]["value"], "1", "{coder}");
    let pane = coder["pane_id_env"].as_str().unwrap();
    assert!(wait(|| !messages(socket, pane).is_empty()));
    for (mark, to) in [("AGAIN", "coder-1"), ("BOTH", "coder --to coder-1")] {
        let line = format!("delegate --to {to} --task TWO-2662 --cpu 1");
        let why = "`coder-1` already runs, and a delegate does not change its size.";
        lead.runs(&deck_says(&line, "!", why), mark);
    }
    assert_eq!(agents().len(), 2);
    let mail = messages(socket, pane);
    assert!(
        !mail.iter().any(|m| m.to_string().contains("TWO-2662")),
        "{mail:?}"
    );
}
