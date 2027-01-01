#![cfg(all(feature = "e2e", target_os = "linux"))]

//! `dispatch` on a cluster deck: an agent there starts a unit from a
//! repository, a person approves what it runs, and its work comes back. The
//! agents are shells on direct agent hosts that use the deck's real CLI.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/repository_team.rs"]
#[allow(dead_code)]
mod team;

use repository::*;
use serde_json::{Value, json};
use spec::spec;
use team::*;

const FROM: &str = "--repo https://example.test/team/widgets.git --branch feature";

/// While this file is in the deck's root, the cluster has no room.
const FULL: &str = "no-room";

/// What a deck says of `text`, Substrate's words for having no room.
fn framed(text: &str) -> String {
    let text = format!("the cluster has no room for the agent: {text}");
    dot_agent_deck::untrusted_text::mark_substrate_text(&text)
}

fn git(deck: &DeckProcess, args: &[&str]) -> String {
    let repo = deck.root.join("fixture");
    let out = common::fixture_git(&repo, &deck.root)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A deck whose repository has the roles' script and `project`, with an agent
/// a person started from it in the pane `boss`.
fn deck_with_a_boss(project: Option<&str>) -> (DeckProcess, String) {
    deck_with(project, None)
}

/// [`deck_with_a_boss`], one started as `kind`.
fn deck_with(project: Option<&str>, kind: Option<&str>) -> (DeckProcess, String) {
    let mut deck = DeckProcess::new();
    let full = deck.root.join(FULL).display().to_string();
    deck.with_env("DOT_AGENT_DECK_E2E_DIRECT_NO_ROOM_FILE", &full);
    deck.fixture_repository();
    let repo = deck.root.join("fixture");
    git(&deck, &["checkout", "-q", "feature"]);
    std::fs::write(repo.join(ROLE), ROLE_SCRIPT).unwrap();
    if let Some(project) = project {
        std::fs::write(repo.join(".dot-agent-deck.toml"), project).unwrap();
    }
    git(&deck, &["add", "."]);
    git(&deck, &["commit", "-q", "-m", "roles"]);
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    let mut body = start_request(&format!("sh {ROLE}"), "boss", URL);
    let source = body["repository"].as_object_mut().unwrap();
    source.remove("subdirectory");
    body.as_object_mut().unwrap().remove("size");
    body["authoring_kind"] = kind.into();
    let reply = approve_and_start(&deck.socket, body);
    assert_eq!(reply["ok"], true, "{reply}");
    let boss = reply["id"].as_str().unwrap().to_string();
    Pane::of(&deck.socket, &boss).shows("AT:", LIMIT);
    (deck, boss)
}

fn cli(deck: &DeckProcess, agent: &str, line: &str, mark: &str) {
    Pane::of(&deck.socket, agent).runs(&format!("\"$DOT_AGENT_DECK_EXE\" {line}"), mark);
}

/// The text of a message in `pane` that has `part` in it, once it is there.
fn told(deck: &DeckProcess, pane: &str, part: &str) -> String {
    let text = || {
        let mail = messages(&deck.socket, pane).into_iter();
        let mut texts = mail.map(|m| m["text"].as_str().unwrap_or_default().to_string());
        texts.find(|text| text.contains(part))
    };
    assert!(
        wait(|| text().is_some()),
        "{pane} was never told {part:?}: {:?}\n{}",
        messages(&deck.socket, pane),
        deck.log()
    );
    text().unwrap()
}

fn records(deck: &DeckProcess) -> Vec<Value> {
    let listed = request(&deck.socket, json!({"op":"list-agents"}));
    listed["agent_records"].as_array().unwrap().clone()
}

/// The one running agent that is not `not`.
fn unit(deck: &DeckProcess, not: &str) -> (String, String) {
    let found = || {
        let all = records(deck).into_iter();
        let mut all = all.filter(|record| record["id"] != not);
        all.next()
    };
    assert!(wait(|| found().is_some()), "{}", deck.log());
    let record = found().unwrap();
    let of = |key: &str| record[key].as_str().unwrap().to_string();
    (of("id"), of("pane_id_env"))
}

/// The branch `text` names for a unit.
fn branch(text: &str, unit: &str) -> String {
    let at = text.find(&format!("deck/{unit}/")).expect("a branch");
    let rest = &text[at..];
    let end = rest.find(|c: char| !(c.is_alphanumeric() || "/-_".contains(c)));
    rest[..end.unwrap_or(rest.len())].to_string()
}

/// Scenario: An agent of a cluster deck dispatches one agent from the repository it was started from, with a size. The answer names the repository, the size and the branch, the new agent is given the task with the same branch, and it commits, pushes and reports. The report reaches the dispatcher, and closing the unit names the branch that may still be there.
#[spec("substrate/dispatch/001")]
#[test]
fn dispatch_001_one_agent_from_a_repository_pushes_and_reports() {
    let (deck, boss) = deck_with_a_boss(None);
    let line = format!("dispatch widget {FROM} --single --task 'FIX-2662' --cpu 1 --memory 2Gi");
    cli(&deck, &boss, &line, "SENT");
    let said = told(&deck, "boss", "dispatch: spawned isolated");
    for part in [
        "agent for 'widget'",
        URL,
        "of feature",
        "1 CPU",
        "2Gi memory",
    ] {
        assert!(said.contains(part), "{part:?} in {said}");
    }
    let own = branch(&said, "widget");
    let (agent, pane) = unit(&deck, &boss);
    Pane::of(&deck.socket, &agent).shows("AT:", LIMIT);
    let task = told(&deck, &pane, "FIX-2662");
    assert!(
        task.contains(&format!("git push -u origin {own}")),
        "{task}"
    );
    assert!(task.contains("4,000 characters"), "{task}");
    let work = format!(
        "git switch -q -c {own} && echo done > work && git add work && git commit -qm work && \
         git push -qu origin {own}"
    );
    Pane::of(&deck.socket, &agent).runs(&work, "PUSHED");
    assert_eq!(git(&deck, &["show", &format!("{own}:work")]), "done");
    cli(
        &deck,
        &agent,
        "work-done --done --task 'WIDGET-DONE'",
        "REPORTED",
    );
    told(&deck, "boss", "WIDGET-DONE");

    let asks = json!({"op":"dispatch-worktree-close-preview","pane_ids":[pane]});
    let left = request(&deck.socket, asks);
    assert_eq!(left["left_branches"]["branches"], json!([own]), "{left}");
    Pane::of(&deck.socket, &boss).runs(
        "\"$DOT_AGENT_DECK_EXE\" close widget > closed 2>&1; cat closed; grep -q -e --delete closed",
        "CLOSED",
    );
    assert!(wait(|| records(&deck).len() == 1), "{:?}", records(&deck));
}

/// Scenario: An agent of a cluster deck lists what a repository offers and the list arrives in its inbox. It then dispatches the repository's team, which no person has approved: nothing starts, and the answer says that a person has to. A person approves it, the same dispatch starts the team, and its orchestrator gets the task and the branches.
#[spec("substrate/dispatch/002")]
#[test]
fn dispatch_002_a_team_waits_for_a_person_and_then_starts() {
    let (deck, boss) = deck_with_a_boss(Some(&project_file("Write it.", "")));
    cli(
        &deck,
        &boss,
        &format!("dispatch --list-targets {FROM}"),
        "LISTED",
    );
    let listed = told(&deck, "boss", "feature");
    assert!(listed.contains(URL), "{listed}");

    let line = format!("dispatch gadget {FROM} --task 'TEAM-2662'");
    cli(&deck, &boss, &line, "FIRST");
    let refused = told(&deck, "boss", "Nothing was started");
    assert!(refused.contains("no person has approved it"), "{refused}");
    assert_eq!(records(&deck).len(), 1, "nothing was started");

    let from = json!({"url":URL,"branch":"feature"});
    let shown = found(&deck.socket, &from);
    let prepared = prepare(&deck.socket, &from, &shown, true);
    assert!(prepared["prepared_repository"].is_object(), "{prepared}");
    cli(&deck, &boss, &line, "SECOND");
    let said = told(&deck, "boss", "dispatch: spawned isolated");
    assert!(
        said.contains(
            "orchestration [UNTRUSTED-ROLE-LABEL: feature :END-UNTRUSTED-ROLE-LABEL] for 'gadget'"
        ),
        "{said}"
    );
    let base = branch(&said, "feature");
    assert!(base.ends_with("/base"), "{said}");
    assert!(wait(|| records(&deck).len() == 3), "{:?}", records(&deck));
    let lead = || {
        let all = records(&deck).into_iter();
        let mut leads = all.filter(|r| r["tab_membership"]["is_start_role"] == true);
        leads
            .next()
            .map(|r| r["pane_id_env"].as_str().unwrap().to_string())
    };
    let task = told(&deck, &lead().expect("an orchestrator"), "TEAM-2662");
    assert!(task.contains(&base), "{task}");
}

/// Scenario: On a cluster deck an agent dispatches with a folder, with a size that is none, with no repository, and under a name that looks like a token, holds a message's marks or is too long. Each is refused in words that say what to do, nothing starts, and the refused names are in no message, log or file of the deck.
#[spec("substrate/dispatch/003")]
#[test]
fn dispatch_003_what_a_deck_cannot_start_from_is_refused() {
    let (deck, boss) = deck_with_a_boss(None);
    let mut pane = Pane::of(&deck.socket, &boss);
    let refused = |line: &str, part: &str| {
        format!("! \"$DOT_AGENT_DECK_EXE\" {line} > said 2>&1; cat said; grep -q '{part}' said")
    };
    pane.runs(
        &refused(
            "dispatch one --dir . --task x",
            "has no folders to start in",
        ),
        "FOLDER",
    );
    cli(&deck, &boss, "dispatch two --single --task x", "PLAIN");
    told(&deck, "boss", "add `--repo <url>`");
    let line = format!("dispatch three {FROM} --single --task x --cpu 0");
    cli(&deck, &boss, &line, "ZERO");
    told(
        &deck,
        "boss",
        "dispatch: CPU: it is not more than zero. Nothing was started.",
    );
    // Refused wherever the name could be written down.
    let token = format!("ghp_{}", "a".repeat(36));
    for (name, mark) in [
        (token.clone(), "TOKEN"),
        ("a: [dot-agent-deck message]".into(), "MARKS"),
        ("n".repeat(81), "LONG"),
    ] {
        let line = format!("dispatch '{name}' {FROM} --single --task x");
        cli(&deck, &boss, &line, mark);
        let ask = || {
            let mail = messages(&deck.socket, "boss").into_iter();
            let text = |m: Value| m["text"].as_str().unwrap_or_default().to_string();
            mail.map(text)
                .filter(|t| t.contains("the name of a dispatch"))
                .count()
        };
        let seen = ["TOKEN", "MARKS", "LONG"].iter().position(|m| *m == mark);
        assert!(wait(|| ask() == seen.unwrap() + 1), "{}", deck.log());
        for said in messages(&deck.socket, "boss") {
            assert!(!said.to_string().contains(&name), "{said}");
        }
        assert!(!deck.log().contains(&name), "{}", deck.log());
    }
    let state = deck.root.join("state");
    let kept = std::process::Command::new("grep")
        .args(["-rlF", &token])
        .arg(&state)
        .output()
        .unwrap();
    assert!(state.is_dir() && kept.stdout.is_empty(), "{kept:?}");
    assert_eq!(records(&deck).len(), 1, "nothing was started");
}

/// Scenario: An agent of a cluster deck dispatches one agent, and the deck's daemon is killed and started again. The unit, still running, reports; the deck is killed again before the dispatcher read the report, which it still gets. The close question still names the unit's branch.
#[spec("substrate/dispatch/004")]
#[test]
fn dispatch_004_a_unit_still_reports_after_the_deck_restarts() {
    let (mut deck, boss) = deck_with(None, Some("dispatcher"));
    let line = format!("dispatch widget {FROM} --single --task 'FIX-2662'");
    cli(&deck, &boss, &line, "SENT");
    let own = branch(&told(&deck, "boss", "agent for 'widget'"), "widget");
    let (agent, pane) = unit(&deck, &boss);
    Pane::of(&deck.socket, &agent).shows("AT:", LIMIT);
    told(&deck, &pane, "FIX-2662");

    deck.replace(libc::SIGKILL, false);
    assert!(wait(|| records(&deck).len() == 2), "{}", deck.log());
    let kinds: Vec<Value> = records(&deck)
        .iter()
        .map(|r| r["authoring_kind"].clone())
        .collect();
    assert!(kinds.contains(&json!("dispatcher")), "{kinds:?}");
    cli(
        &deck,
        &agent,
        "work-done --done --task 'AFTER-2662'",
        "REPORTED",
    );
    told(&deck, "boss", "AFTER-2662");
    deck.replace(libc::SIGKILL, false);
    told(&deck, "boss", "AFTER-2662");
    let asks = json!({"op":"dispatch-worktree-close-preview","pane_ids":[pane]});
    let left = request(&deck.socket, asks);
    assert_eq!(left["left_branches"]["branches"], json!([own]), "{left}");
}

fn image(name: &str) -> String {
    let digest = "1a2b3c4d".repeat(8);
    format!("registry.example.com/acme/{name}@sha256:{digest}")
}

/// Scenario: A person approved a repository's team, whose coder has an image of its own. An agent of the cluster deck dispatches one agent there with an image nobody chose: the answer names the image it may use, and nothing starts. With that image the agent starts, and the answer says so.
#[spec("substrate/dispatch/010")]
#[test]
fn dispatch_010_an_agent_dispatches_with_an_approved_image_alone() {
    let tools = format!("image = \"{}\"\n", image("tools"));
    let (deck, boss) = deck_with_a_boss(Some(&project_file("Write it.", &tools)));
    let from = json!({"url":URL,"branch":"feature"});
    let shown = found(&deck.socket, &from);
    let approved = prepare(&deck.socket, &from, &shown, true);
    assert!(approved["prepared_repository"].is_object(), "{approved}");

    let line = |name| {
        let image = image(name);
        format!("dispatch widget {FROM} --single --task 'FIX-2662' --image {image}")
    };
    cli(&deck, &boss, &line("mine"), "FIRST");
    let refused = told(&deck, "boss", "only an image that a person already chose");
    assert!(
        refused.contains(&format!("`{}`", image("tools"))),
        "{refused}"
    );
    assert!(refused.contains("Nothing was started."), "{refused}");
    assert_eq!(records(&deck).len(), 1, "nothing was started");

    cli(&deck, &boss, &line("tools"), "SECOND");
    let said = told(&deck, "boss", "dispatch: spawned isolated");
    let short = "the image tools@sha256:1a2b3c4d1a2b…";
    assert!(said.contains(short), "{said}");
    unit(&deck, &boss);
}

/// Scenario: The cluster has no room for an agent a person starts. Its pane says why, and then what the person can do: close an agent and start again, or ask a dispatcher that already runs. It says so again after the deck was killed and started. The pane of a dispatcher that had no room says why and does not send the person to a dispatcher, and neither does anything an agent is told.
#[spec("substrate/start/038")]
#[test]
fn start_038_a_person_is_told_what_to_do_when_there_is_no_room() {
    const ASK: &str = "ask a dispatcher that already runs";
    let (mut deck, boss) = deck_with(None, Some("dispatcher"));
    // Refused a second later: refused at once, the refusal can reach the deck
    // before it has answered the start, and it then closes the agent and
    // answers with the reason instead of leaving a pane that says it.
    let words = "no worker at all after a second";
    std::fs::write(deck.root.join(FULL), words).unwrap();
    let person = |deck: &DeckProcess, pane: &str, kind: Option<&str>| {
        let mut body = start_request(&format!("sh {ROLE}"), pane, URL);
        body["repository"]
            .as_object_mut()
            .unwrap()
            .remove("subdirectory");
        body.as_object_mut().unwrap().remove("size");
        body["authoring_kind"] = kind.into();
        let reply = approve_and_start(&deck.socket, body);
        assert_eq!(reply["ok"], true, "{reply}");
        reply["id"].as_str().unwrap().to_string()
    };
    let one = person(&deck, "one", None);
    for restarted in [false, true] {
        if restarted {
            deck.replace(libc::SIGKILL, false);
        }
        let mut pane = Pane::of(&deck.socket, &one);
        pane.shows("no worker at all", LIMIT);
        pane.shows("then start again. Or ", LIMIT);
        pane.shows("to try again if there is no room.", LIMIT);
    }
    let other = person(&deck, "other", Some("dispatcher"));
    let mut pane = Pane::of(&deck.socket, &other);
    pane.shows("no worker at all", LIMIT);
    let shown = pane.until_its_end(LIMIT);
    assert!(!shown.contains(ASK), "{shown}");

    let line = format!("dispatch widget {FROM} --single --task 'FIX-2662'");
    cli(&deck, &boss, &line, "SENT");
    let said = told(&deck, "boss", "no worker at all");
    assert!(!said.contains(ASK), "{said}");
}

/// Scenario: A client asks a cluster deck what it can start, and is offered the dispatcher and no other mode. A person then asks an agent there for a project file: the request is about the agent's own clone, and says to push the file, as the deck starts a team from what is pushed.
#[spec("substrate/dispatch/007")]
#[test]
fn dispatch_007_only_what_works_in_a_sandbox_is_offered() {
    let (deck, _) = deck_with_a_boss(None);
    let options = request(&deck.socket, json!({"op":"new-agent-options"}));
    let kinds = &options["new_agent_options"]["authoring_kinds"];
    assert_eq!(*kinds, json!(["dispatcher"]), "{options}");
    let asked = request(
        &deck.socket,
        json!({"op":"generate-config","pane_id":"boss"}),
    );
    assert_eq!(asked["ok"], true, "{asked}");
    let text = told(&deck, "boss", ".dot-agent-deck.toml");
    for part in [
        "`./.dot-agent-deck.toml`",
        "commit it and push it",
        "A team from the repository",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    assert!(!text.contains("Ctrl+w"), "{text}");
}

/// Scenario: The cluster has no room when an agent of its deck dispatches one agent, and then a team a person approved, and says so a second later. Each time the dispatcher gets one message that the unit's agent, or the team's orchestrator, did not start, with Substrate's words marked as from outside the deck, and that it may dispatch it again itself. The deck is killed and started again, and the first message waits once more under its own id. A dispatch the cluster refuses at once is answered with the same reason. With room again, and the units closed, the dispatcher runs the same two commands, with no person: the agent and the team start.
#[spec("substrate/dispatch/008")]
#[test]
fn dispatch_008_a_dispatcher_starts_again_itself_what_had_no_room() {
    let project = project_file("Write it.", "");
    let (mut deck, boss) = deck_with(Some(&project), Some("dispatcher"));
    let from = json!({"url":URL,"branch":"feature"});
    let shown = found(&deck.socket, &from);
    let approved = prepare(&deck.socket, &from, &shown, true);
    assert!(approved["prepared_repository"].is_object(), "{approved}");
    let full = deck.root.join(FULL);
    let words = "no worker has 4 free CPU after a second";
    std::fs::write(&full, words).unwrap();
    let single = format!("dispatch widget {FROM} --single --task 'FIX-2662'");
    let team = format!("dispatch gadget {FROM} --task 'TEAM-2662'");
    let failed = |deck: &DeckProcess, name: &str| {
        let mail = messages(&deck.socket, "boss").into_iter();
        let mut mail = mail.filter(|m| {
            let text = m["text"].as_str().unwrap_or_default();
            text.contains("It never ran") && text.contains(name)
        });
        let first = mail.next();
        assert_eq!(mail.next(), None, "told twice of {name}");
        first
    };
    for (line, name, who) in [
        (&single, "widget", "The agent of the unit"),
        (&team, "gadget", "The orchestrator of the unit"),
    ] {
        cli(&deck, &boss, line, &format!("SENT-{name}"));
        assert!(
            wait(|| failed(&deck, name).is_some()),
            "{:?}\n{}",
            messages(&deck.socket, "boss"),
            deck.log()
        );
        let message = failed(&deck, name).unwrap();
        let said = message["text"].as_str().unwrap();
        for part in [
            who,
            "did not start",
            framed(words).as_str(),
            "You may dispatch it again yourself",
            "once another agent has finished or was closed",
            "smaller size",
            "dot-agent-deck close --force",
        ] {
            assert!(said.contains(part), "{part:?} in {said}");
        }
    }
    let first = failed(&deck, "widget").unwrap();
    deck.replace(libc::SIGKILL, false);
    assert!(wait(|| failed(&deck, "widget").is_some()), "it was lost");
    assert_eq!(failed(&deck, "widget").unwrap()["id"], first["id"]);

    std::fs::write(&full, "no worker at all").unwrap();
    let at_once = single.replace("dispatch widget", "dispatch gizmo");
    cli(&deck, &boss, &at_once, "SENT-gizmo");
    let said = told(&deck, "boss", &framed("no worker at all"));
    for part in ["did not start", "once another agent has finished"] {
        assert!(said.contains(part), "{part:?} in {said}");
    }

    std::fs::remove_file(&full).unwrap();
    for name in ["widget", "gadget"] {
        let line = format!("close --force {name}");
        cli(&deck, &boss, &line, &format!("CLOSED-{name}"));
    }
    let started = |count: usize| {
        let all = records(&deck).into_iter();
        let up = all.filter(|r| r["placement"]["link"] == "connected");
        up.count() == count
    };
    for (line, mark, count) in [(&single, "AGAIN-ONE", 2), (&team, "AGAIN-TEAM", 4)] {
        cli(&deck, &boss, line, mark);
        assert!(
            wait(|| started(count)),
            "{:?}\n{}",
            records(&deck),
            deck.log()
        );
    }
}
