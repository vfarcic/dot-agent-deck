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
    deck_with(None)
}

/// [`deck`], whose cluster has no room while the file `full` is in its root.
fn deck_with(full: Option<&str>) -> DeckProcess {
    let mut deck = DeckProcess::new();
    if let Some(full) = full {
        let full = deck.root.join(full).display().to_string();
        deck.with_env("DOT_AGENT_DECK_E2E_DIRECT_NO_ROOM_FILE", &full);
    }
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

/// The deck's one role whose agent did not start, once it lists it.
fn did_not_start(socket: &Path) -> Value {
    let ended = || request(socket, json!({"op":"list-agents"}))["ended_roles"].clone();
    assert!(wait(|| ended()[0]["placement"]["start_error"].is_string()));
    ended()[0].clone()
}

fn listed(socket: &Path) -> Vec<String> {
    let reply = request(socket, json!({"op":"list-agents"}));
    let live = reply["agent_records"].as_array().unwrap().iter();
    let ended = reply["ended_roles"].as_array().into_iter().flatten();
    let ids = live.map(|a| &a["id"]).chain(ended.map(|a| &a["agent_id"]));
    ids.map(|id| id.as_str().unwrap().to_string()).collect()
}

/// Scenario: A team's coder runs and its orchestrator did not start, as a branch of the repository is in the way. The deck is killed and started again, and still offers to start the team again: a person is given what they had typed, an agent is refused. The person removes the branch, and the repository has a newer commit that asks again: neither its review nor its preparation closes anything, and with the failed team closed the prepared one starts at the newer commit.
#[spec("substrate/start/022")]
#[test]
fn start_022_a_team_that_did_not_start_is_started_again() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    let socket = socket.as_path();
    commit(&deck, &project_file("Write it.", ""));
    let repo = deck.root.join("fixture");
    let git = |args: &[&str]| {
        let out = common::fixture_git(&repo, &deck.root).args(args).output();
        assert!(out.unwrap().status.success(), "git {args:?}");
    };
    git(&["branch", "deck"]);
    let team = approved(socket);
    let coder = id(&start(socket, &from(), &team, "coder"));
    let lead = id(&start(socket, &from(), &team, "lead"));
    assert_eq!(did_not_start(socket)["agent_id"], lead.as_str());

    git(&["branch", "-D", "deck"]);
    deck.replace(libc::SIGKILL, false);
    let failed = did_not_start(socket);
    assert_eq!(failed["placement"]["start_again"], true, "{failed}");
    let ask = json!({"op":"read-start","agent_id":lead});
    let was = request(socket, ask.clone())["start_again"].clone();
    assert_eq!(was["repository"], from(), "{was}");
    assert_eq!(was["orchestration"], "feature");
    assert_eq!(was["task"], "Fix the build.");
    let mut by_agent = ask;
    by_agent["from_agent_pane"] = json!(true);
    let refused = request(socket, by_agent);
    assert_eq!(refused["ok"], false, "{refused}");
    let not_failed = request(socket, json!({"op":"read-start","agent_id":coder}));
    assert_eq!(not_failed["ok"], false, "{not_failed}");

    let role = "[[orchestrations.roles]]\nname = 'tester'\ncommand = 'pi'\n";
    let newest = commit(&deck, &project_file("Write it.", role));
    let shown = found(socket, &from());
    let prepare = |approve: bool| {
        let one = &shown["starts"][0];
        let approve = approve.then_some(&one["revision"]);
        reading(
            socket,
            json!({"op":"prepare-repository-orchestration","repository":from(),
                "commit":shown["commit"],"digest":one["digest"],"orchestration":"feature",
                "task":was["task"],"approve":approve}),
        )
    };
    let mut old = vec![coder.clone(), lead.clone()];
    old.sort();
    let still_there = |why: &str| {
        let mut both = listed(socket);
        both.sort();
        assert_eq!(both, old, "{why}");
    };
    assert!(prepare(false)["resolved_repository"].is_object());
    still_there("a review closes nothing");
    let prepared = prepare(true);
    assert!(prepared["prepared_repository"].is_object(), "{prepared}");
    still_there("nor does the preparation");
    for agent in [&coder, &lead] {
        let closed = request(socket, json!({"op":"stop-agent","id":agent}));
        assert_eq!(closed["ok"], true, "{closed}");
    }
    assert_eq!(listed(socket), Vec::<String>::new());
    let lead = id(&start(
        socket,
        &from(),
        &prepared["prepared_repository"],
        "lead",
    ));
    Pane::of(socket, &lead).shows(&format!("AT:{newest}"), LIMIT);
    assert_eq!(listed(socket), [lead]);
}

/// What an orchestrator was told of workers that did not start.
fn told_of_failures(socket: &Path) -> Vec<Value> {
    let mail = messages(socket, "lead").into_iter();
    mail.filter(|m| m["text"].to_string().contains("did not start"))
        .collect()
}

/// Scenario: A team's orchestrator runs, and its coder does not start, as the repository went away meanwhile. The orchestrator gets one message that the coder did not start, with why framed as text from outside the deck. Its deck is killed and started again before the orchestrator read it, and the same message waits for it again. Once it confirmed the message, another restart of the deck brings no second one.
#[spec("substrate/start/023")]
#[test]
fn start_023_the_orchestrator_is_told_of_a_worker_that_did_not_start() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    commit(&deck, &project_file("Write it.", ""));
    let team = approved(&socket);
    let lead = id(&start(&socket, &from(), &team, "lead"));
    Pane::of(&socket, &lead).shows("AT:", LIMIT);
    std::fs::rename(deck.root.join("fixture"), deck.root.join("away")).unwrap();
    let coder = id(&start(&socket, &from(), &team, "coder"));
    let failed = did_not_start(&socket);
    assert_eq!(failed["agent_id"], coder.as_str());
    assert!(failed["placement"]["start_again"].is_null(), "{failed}");
    let why = failed["placement"]["start_error"].as_str().unwrap();
    let told = || told_of_failures(&socket);
    assert!(wait(|| !told().is_empty()), "the orchestrator was not told");
    let first = told();
    assert_eq!(first.len(), 1, "{first:?}");
    let said = first[0]["text"].as_str().unwrap();
    assert!(said.contains("coder"), "{said}");
    let framed = dot_agent_deck::untrusted_text::mark_substrate_text(why);
    assert!(said.contains(&framed), "{framed}: {said}");

    deck.replace(libc::SIGKILL, false);
    assert_eq!(did_not_start(&socket)["agent_id"], coder.as_str());
    assert!(wait(|| !told().is_empty()), "it was lost");
    let again = told();
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0]["id"], first[0]["id"]);
    let run = |line: &str, mark: &str| {
        let line = format!("\"$DOT_AGENT_DECK_EXE\" {line}");
        Pane::of(&socket, &lead).runs(&line, mark);
    };
    run("inbox fetch", "TAKEN");
    run(&format!("ack {}", again[0]["id"].as_str().unwrap()), "READ");

    deck.replace(libc::SIGKILL, false);
    assert_eq!(did_not_start(&socket)["agent_id"], coder.as_str());
    run("inbox list", "LISTED");
    let unread = told().into_iter().filter(|m| m["id"] != first[0]["id"]);
    assert_eq!(unread.collect::<Vec<_>>(), Vec::<Value>::new());
}

/// Scenario: A team's coder is started first and does not start, before the team has an orchestrator. The orchestrator then starts, and gets a message that the coder did not start. Once more with the deck killed between the two: the orchestrator that starts on the new one is told as well.
#[spec("substrate/start/029")]
#[test]
fn start_029_an_orchestrator_is_told_of_a_worker_that_failed_before_it_was_there() {
    for restart in [false, true] {
        let mut deck = deck();
        let socket = deck.socket.clone();
        commit(&deck, &project_file("Write it.", ""));
        let team = approved(&socket);
        let (there, away) = (deck.root.join("fixture"), deck.root.join("away"));
        std::fs::rename(&there, &away).unwrap();
        id(&start(&socket, &from(), &team, "coder"));
        did_not_start(&socket);
        std::fs::rename(&away, &there).unwrap();
        if restart {
            deck.replace(libc::SIGKILL, false);
            did_not_start(&socket);
        }
        id(&start(&socket, &from(), &team, "lead"));
        let told = || told_of_failures(&socket);
        assert!(wait(|| !told().is_empty()), "not told; restart: {restart}");
        let twice = || told().len() > 1;
        let moment = std::time::Duration::from_millis(500);
        assert!(!common::wait_until(moment, twice), "{:?}", told());
    }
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
        let why = "`coder-1` already runs, and a delegate does not change its size or its image.";
        lead.runs(&deck_says(&line, "!", why), mark);
    }
    assert_eq!(agents().len(), 2);
    let mail = messages(socket, pane);
    assert!(
        !mail.iter().any(|m| m.to_string().contains("TWO-2662")),
        "{mail:?}"
    );
}

fn image(name: &str) -> String {
    let digest = "1a2b3c4d".repeat(8);
    format!("registry.example.com/acme/{name}@sha256:{digest}")
}

/// Scenario: A person approved an on-demand team whose coder has an image of its own. Its orchestrator delegates to the coder with an image nobody chose, and is refused with the ones it may name; nothing starts or is told anything. With the coder's own image the worker starts, and the command says which image it has and who named it.
#[spec("substrate/sizes/010")]
#[test]
fn sizes_010_a_delegate_names_only_an_image_a_person_approved() {
    let deck = deck();
    let socket = &deck.socket;
    let team = project_file("Write it.", &format!("image = \"{}\"\n", image("tools")));
    let team = team.replace("name = \"feature\"", "name = \"feature\"\non_demand = true");
    commit(&deck, &team);
    let team = approved(socket);
    let lead = id(&start(socket, &from(), &team, "lead"));
    let mut lead = Pane::of(socket, &lead);
    lead.shows("AT:", LIMIT);
    let agents = || {
        let listed = request(socket, json!({"op":"list-agents"}));
        listed["agent_records"].as_array().unwrap().clone()
    };
    for (name, fails, part, mark, running) in [
        (
            "mine",
            "!",
            format!("`{}`. Leave `--image` out", image("tools")),
            "REFUSED",
            1,
        ),
        (
            "tools",
            "",
            "the image tools@sha256:1a2b3c4d1a2b… (from its orchestrator)".into(),
            "TAKEN",
            2,
        ),
    ] {
        let line = format!(
            "delegate --to coder --task ONE-2662 --image {}",
            image(name)
        );
        lead.runs(
            &format!(
                "{fails} \"$DOT_AGENT_DECK_EXE\" {line} > said 2>&1; cat said; grep -qF '{part}' said"
            ),
            mark,
        );
        assert_eq!(agents().len(), running, "{:?}", agents());
    }
    let running = agents();
    let coder = running.iter().find(|r| r["display_name"] == "coder-1");
    let coder = coder.expect("the coder");
    let of = &coder["placement"]["size"]["image"];
    assert_eq!(of["value"], image("tools"), "{coder}");
}

/// Scenario: A team's coder has an image of its own and falls asleep. The deck is killed while it sleeps and started again: the deck still says which image the coder runs and that the project file named it.
#[spec("substrate/restart/088")]
#[test]
fn restart_088_a_sleeping_agent_keeps_its_image() {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    for (key, value) in [
        ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
        ("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1"),
        ("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "1500"),
        ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
    ] {
        deck.with_env(key, value);
    }
    deck.spawn(false);
    deck.wait_ready();
    let socket = deck.socket.clone();
    let named = format!("image = \"{}\"\n", image("tools"));
    commit(&deck, &project_file("Write it.", &named));
    let team = approved(&socket);
    let coder = id(&start(&socket, &from(), &team, "coder"));
    let mut pane = Pane::of(&socket, &coder);
    pane.shows("AT:", LIMIT);
    pane.runs(
        "\"$DOT_AGENT_DECK_EXE\" agent-event --type finished",
        "IDLE-NOW",
    );
    drop(pane);
    let placement = || {
        let listed = request(&socket, json!({"op":"list-agents"}));
        let all = listed["agent_records"].as_array().unwrap();
        let one = all.iter().find(|a| a["id"] == coder.as_str());
        one.map(|a| a["placement"].clone()).unwrap_or_default()
    };
    let asleep = || wait(|| placement()["link"] == "asleep");
    assert!(asleep(), "{}", placement());
    let image = json!({"value":image("tools"),"by":"project"});
    assert_eq!(placement()["size"]["image"], image);
    deck.replace(libc::SIGKILL, false);
    // The stand-in cannot tell a new deck that it is asleep, so not its link.
    assert!(wait(|| placement()["link"].is_string()), "{}", placement());
    assert_eq!(placement()["size"]["image"], image);
    // A sleeping host is stopped and would outlive the test.
    let closed = request(&socket, json!({"op":"stop-agent","id":coder}));
    assert_eq!(closed["ok"], true, "{closed}");
}

/// Scenario: A person starts a team with an image of their own for its agents. A branch of the repository is in the way, so its orchestrator does not start. Start again is offered with that image and no size, which the person did not give.
#[spec("substrate/start/036")]
#[test]
fn start_036_start_again_has_the_image_a_person_gave() {
    let deck = deck();
    let socket = deck.socket.as_path();
    commit(&deck, &project_file("Write it.", ""));
    let repo = deck.root.join("fixture");
    let blocked = common::fixture_git(&repo, &deck.root)
        .args(["branch", "deck"])
        .output();
    assert!(blocked.unwrap().status.success());
    let shown = found(socket, &from());
    let one = &shown["starts"][0];
    let reply = reading(
        socket,
        json!({"op":"prepare-repository-orchestration","repository":from(),
            "commit":shown["commit"],"digest":one["digest"],"orchestration":"feature",
            "size":{"image":image("mine")},"approve":one["revision"]}),
    );
    let team = &reply["prepared_repository"];
    assert!(team.is_object(), "{reply}");
    let lead = id(&start(socket, &from(), team, "lead"));
    did_not_start(socket);
    let was = request(socket, json!({"op":"read-start","agent_id":lead}));
    assert_eq!(
        was["start_again"]["size"],
        json!({"image":image("mine")}),
        "{was}"
    );
}

/// Scenario: On a cluster deck a team's lead runs and its coder did not start. A person connects with the TUI, which shows the team's tab with why the coder did not start, and closes the tab: the deck lists neither any more. The same with a team of which no role started.
#[spec("substrate/start/030")]
#[test]
fn start_030_the_tui_closes_the_roles_that_did_not_start() {
    let deck = deck();
    let socket = deck.socket.as_path();
    commit(&deck, &project_file("Write it.", ""));
    let (there, away) = (deck.root.join("fixture"), deck.root.join("away"));
    let at = |name: &str| deck.root.join(name).to_string_lossy().into_owned();
    for (team, not_started) in [("o-1", 1), ("o-2", 2)] {
        let prepared = approved(socket);
        let role = |role: &str| id(&start_as(socket, &from(), &prepared, role, team));
        if not_started == 1 {
            Pane::of(socket, &role("lead")).shows("AT:", LIMIT);
        }
        std::fs::rename(&there, &away).unwrap();
        if not_started == 2 {
            role("lead");
        }
        role("coder");
        let ended = || request(socket, json!({"op":"list-agents"}))["ended_roles"].clone();
        let failures = || ended().as_array().map_or(0, Vec::len);
        assert!(wait(|| failures() == not_started), "{}", ended());
        std::fs::rename(&away, &there).unwrap();

        let tui = common::TuiDeck::builder()
            .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", at("a.sock"))
            .with_env("DOT_AGENT_DECK_SOCKET", at("h.sock"))
            .with_env("DOT_AGENT_DECK_STATE_DIR", at("state"))
            .launch_with_fixture("minimal");
        tui.wait_for_string("Did not start");
        tui.send_keys(b"\x17");
        tui.wait_for_string("Close this tab and all its agents?");
        tui.wait_for_string(dot_agent_deck::agent_pty::closing_deletes(true));
        tui.send_keys(b"\x1b[B");
        tui.send_keys(b"\r");
        assert!(wait(|| listed(socket).is_empty()), "{:?}", listed(socket));
    }
}

/// Scenario: The cluster has no room when the orchestrator of an on-demand team delegates to its coder. The orchestrator gets one message about the task: that the worker did not start and why, with Substrate's words marked as from outside the deck, that nothing of the task was done, and that it may delegate it again itself. The deck is killed and started again before the orchestrator read it, and the same message waits; once it confirmed the message, another restart brings no second one. With room again it runs the same command, with no person, and a new worker gets the task.
#[spec("substrate/start/033")]
#[test]
fn start_033_an_orchestrator_starts_again_itself_a_worker_that_had_no_room() {
    let (words, file) = ("no worker has 4 free CPU after a second", "no-room");
    let mut deck = deck_with(Some(file));
    let socket = &deck.socket.clone();
    let team = project_file("Write it.", "");
    let team = team.replace("name = \"feature\"", "name = \"feature\"\non_demand = true");
    commit(&deck, &team);
    let team = approved(socket);
    let lead_id = id(&start(socket, &from(), &team, "lead"));
    let mut lead = Pane::of(socket, &lead_id);
    lead.shows("AT:", LIMIT);
    std::fs::write(deck.root.join(file), words).unwrap();
    let delegate = "\"$DOT_AGENT_DECK_EXE\" delegate --to coder --task ONE-2662";
    lead.runs(delegate, "SENT");
    let about_it = || {
        let mail = messages(socket, "lead").into_iter();
        mail.filter(|m| {
            let text = m["text"].as_str().unwrap_or_default();
            text.contains("coder-1") && !text.contains("## Instances")
        })
        .collect::<Vec<_>>()
    };
    assert!(wait(|| !about_it().is_empty()), "{}", deck.log());
    let first = about_it().remove(0);
    let said = first["text"].as_str().unwrap();
    for part in [
        "did not start",
        dot_agent_deck::untrusted_text::mark_substrate_text(&format!(
            "the cluster has no room for the agent: {words}"
        ))
        .as_str(),
        "nothing of the task was done",
        "start a new one yourself",
        "once another agent has finished or was closed",
        "smaller",
    ] {
        assert!(said.contains(part), "{part:?} in {said}");
    }
    let twice = || about_it().len() > 1;
    let moment = std::time::Duration::from_millis(500);
    assert!(!common::wait_until(moment, twice), "{:?}", about_it());

    deck.replace(libc::SIGKILL, false);
    assert!(wait(|| !about_it().is_empty()), "it was lost");
    assert!(!common::wait_until(moment, twice), "{:?}", about_it());
    assert_eq!(about_it()[0]["id"], first["id"]);
    lead = Pane::of(socket, &lead_id);
    lead.runs("\"$DOT_AGENT_DECK_EXE\" inbox fetch", "TAKEN");
    let ack = format!("ack {}", first["id"].as_str().unwrap());
    lead.runs(&format!("\"$DOT_AGENT_DECK_EXE\" {ack}"), "READ");
    deck.replace(libc::SIGKILL, false);
    lead = Pane::of(socket, &lead_id);
    lead.runs("\"$DOT_AGENT_DECK_EXE\" inbox list", "LISTED");
    let again = || about_it().iter().any(|m| m["id"] != first["id"]);
    assert!(!common::wait_until(moment, again), "{:?}", about_it());

    std::fs::remove_file(deck.root.join(file)).unwrap();
    lead.runs(delegate, "AGAIN");
    let second = || {
        let listed = request(socket, json!({"op":"list-agents"}));
        let all = listed["agent_records"].as_array().unwrap().clone();
        all.into_iter().find(|r| r["display_name"] == "coder-2")
    };
    assert!(wait(|| second().is_some()), "{}", deck.log());
    let pane = second().unwrap()["pane_id_env"]
        .as_str()
        .unwrap()
        .to_string();
    let has_it = || {
        let mail = messages(socket, &pane);
        mail.iter().any(|m| m.to_string().contains("ONE-2662"))
    };
    assert!(wait(has_it), "{}", deck.log());
}
