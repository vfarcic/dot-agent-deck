#![cfg(all(feature = "e2e", target_os = "linux"))]

//! What an agent in Substrate uses of its sandbox, and what a person and the
//! agent that waits for it see once it ended with its sandbox. The agents are on
//! direct agent hosts, which are told what they use and how they ended.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/substrate_tui.rs"]
mod substrate_tui;
#[path = "support/repository_team.rs"]
#[allow(dead_code)]
mod team;

use dot_agent_deck::agent_host::E2E_DROP_LINK_FILE;
use dot_agent_deck::agent_host::procs::E2E_USE_FILE;
use dot_agent_deck::agent_link::direct::HOST_ENDED_FILE;
use repository::*;
use serde_json::{Value, json};
use spec::spec;
use std::path::{Path, PathBuf};
use team::*;

/// The directory of the direct host of `pane`, under the deck's `root`.
fn host_of(root: &Path, pane: &str) -> PathBuf {
    let pointer = root.join(format!("state/sd/{pane}.current"));
    PathBuf::from(std::fs::read_to_string(pointer).unwrap().trim())
}

/// The sandbox of `pane` ends, as Substrate says it did.
fn ends(host: &Path, how: &str) {
    std::fs::write(host.join(HOST_ENDED_FILE), how).unwrap();
    std::fs::write(host.join(E2E_DROP_LINK_FILE), "gone").unwrap();
}

fn uses(host: &Path, tenths_of_a_gib: u64, cpu_ticks: u64) {
    let used = json!({"memory":(tenths_of_a_gib << 30) / 10, "cpu_ticks":cpu_ticks});
    let (file, next) = (host.join(E2E_USE_FILE), host.join("use.next"));
    std::fs::write(&next, used.to_string()).unwrap();
    std::fs::rename(next, file).unwrap();
}

/// Scenario: On a cluster deck in the TUI, one agent runs in a sandbox of 4Gi. Its card shows what it uses, and then that it is close to its limit. The sandbox is stopped for using more: the card reads out of memory, says that what was not pushed is lost, and offers `t: Start again larger`. `t` opens New agent filled in with twice the memory, the review says that the stopped agent is closed, and Start runs the same command in a sandbox of 8Gi, the old agent gone.
#[spec("substrate/memory/011")]
#[test]
fn memory_011_a_person_sees_the_use_and_starts_a_stopped_agent_again_larger() {
    let (_fixture, deck) = substrate_tui::tui_with_agent(
        &[("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200")],
        "#!/bin/sh\necho AGENT-IS-UP\nexec cat\n",
    );
    deck.wait_for_string("AGENT-IS-UP");
    let socket = deck.attach_socket_path().to_path_buf();
    let agents = || request(&socket, json!({"op":"list-agents"}))["agent_records"].clone();
    let first = agents()[0].clone();
    let pane = first["pane_id_env"].as_str().unwrap();
    let host = host_of(deck.workdir(), pane);
    uses(&host, 21, 100);
    deck.send_keys(b"\x04");
    deck.wait_for_string("2.1Gi of 4Gi");
    uses(&host, 39, 100);
    deck.wait_for_string("Using 3.9Gi of 4Gi: close to its limit");

    ends(&host, "out of memory");
    for shown in [
        "Substrate · out of memory",
        "Stopped: it used more than its 4Gi of memory.",
        "t: Start again larger",
    ] {
        deck.wait_for_string(shown);
    }
    assert!(!deck.snapshot_grid().contains("close to its limit"));
    deck.send_keys(b"t");
    deck.wait_until_grid("the filled-in form", |grid| {
        ["It was stopped at 4Gi. Suggested: 8Gi.", URL]
            .iter()
            .all(|shown| grid.contains(shown))
    });
    deck.send_keys(b"\r");
    deck.wait_for_string("Commit:");
    substrate_tui::review::read_to_the_end(&deck);
    deck.wait_for_string("The agent that was stopped is closed.");
    deck.send_keys(b"s");
    assert!(
        wait(|| {
            let now = agents();
            now.as_array().map(Vec::len) == Some(1) && now[0]["id"] != first["id"]
        }),
        "{}",
        agents()
    );
    let second = agents()[0].clone();
    assert_eq!(second["placement"]["size"]["memory"]["value"], "8Gi");
    deck.wait_for_absence("out of memory");
    deck.wait_for_string("AGENT-IS-UP");
}

fn from() -> Value {
    json!({"url":URL,"branch":"feature"})
}

/// A deck whose repository's branch `feature` has the project file of a team.
fn deck() -> DeckProcess {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    let repo = deck.root.join("fixture");
    let git = |args: &[&str]| {
        let out = common::fixture_git(&repo, &deck.root).args(args).output();
        assert!(out.unwrap().status.success(), "git {args:?}");
    };
    git(&["checkout", "-q", "feature"]);
    std::fs::write(repo.join(ROLE), ROLE_SCRIPT).unwrap();
    std::fs::write(
        repo.join(".dot-agent-deck.toml"),
        project_file("Write it.", ""),
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "the team"]);
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    deck
}

fn started_as(reply: &Value) -> String {
    assert_eq!(reply["ok"], true, "{reply}");
    reply["id"].as_str().unwrap().to_string()
}

/// How the agent `id` stands, once its sandbox is known to be gone.
fn lost(socket: &Path, id: &str) -> Value {
    let placement = || {
        let listed = request(socket, json!({"op":"list-agents"}));
        let live = listed["agent_records"].as_array().unwrap().iter();
        let ended = listed["ended_roles"].as_array().into_iter().flatten();
        let mut all = live
            .map(|a| (&a["id"], &a["placement"]))
            .chain(ended.map(|a| (&a["agent_id"], &a["placement"])));
        let one = all.find(|(of, _)| *of == id);
        one.map(|(_, placement)| placement.clone())
            .unwrap_or_default()
    };
    assert!(wait(|| placement()["lost"].is_string()), "{}", placement());
    placement()
}

/// The messages in `pane` that say an agent used more than its memory.
fn told(socket: &Path, pane: &str) -> Vec<Value> {
    let mail = messages(socket, pane).into_iter();
    mail.filter(|m| {
        m["text"]
            .to_string()
            .contains("more than its 4Gi of memory")
    })
    .collect()
}

/// Kill the deck and start it again: `id` still reads as out of memory, and
/// `pane` still holds the one message, which `reader` then takes. After the next
/// restart nothing new is told.
fn told_once_over_restarts(deck: &mut DeckProcess, pane: &str, reader: &str, id: &str) {
    let socket = deck.socket.clone();
    assert!(wait(|| !told(&socket, pane).is_empty()), "{}", deck.log());
    let first = told(&socket, pane);
    assert_eq!(first.len(), 1, "{first:?}");
    deck.replace(libc::SIGKILL, false);
    assert_eq!(lost(&socket, id)["out_of_memory"], true);
    assert!(wait(|| !told(&socket, pane).is_empty()), "it was lost");
    let again = told(&socket, pane);
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0]["id"], first[0]["id"]);
    let run = |line: &str, mark: &str| {
        let line = format!("\"$DOT_AGENT_DECK_EXE\" {line}");
        Pane::of(&socket, reader).runs(&line, mark);
    };
    run("inbox fetch", "TAKEN");
    run(&format!("ack {}", first[0]["id"].as_str().unwrap()), "READ");
    deck.replace(libc::SIGKILL, false);
    assert_eq!(lost(&socket, id)["out_of_memory"], true);
    run("inbox list", "LISTED");
    let unread = told(&socket, pane)
        .into_iter()
        .filter(|m| m["id"] != first[0]["id"]);
    assert_eq!(unread.collect::<Vec<_>>(), Vec::<Value>::new());
}

/// Scenario: A person starts one agent with an image of their own, and it is stopped for using more than its memory. Start again has that image and twice the memory; started so, the new agent runs that image with 8Gi, and its CPU is what it was.
#[spec("substrate/memory/020")]
#[test]
fn memory_020_start_again_larger_keeps_the_image() {
    let deck = deck();
    let socket = &deck.socket;
    let image = format!(
        "registry.example.com/acme/mine@sha256:{}",
        "1a2b3c4d".repeat(8)
    );
    let start = |pane: &str, size: &Value| {
        let mut body = start_request(&format!("sh {ROLE}"), pane, URL);
        let repository = body["repository"].as_object_mut().unwrap();
        repository.remove("subdirectory");
        body["size"] = size.clone();
        let id = started_as(&approve_and_start(socket, body));
        Pane::of(socket, &id).shows("AT:", LIMIT);
        let listed = request(socket, json!({"op":"list-agents"}));
        let all = listed["agent_records"].as_array().unwrap();
        let one = all.iter().find(|a| a["id"] == id.as_str()).unwrap();
        (id, one["placement"]["size"].clone())
    };
    let (first, had) = start("first", &json!({"image":image}));
    ends(&host_of(&deck.root, "first"), "out of memory");
    assert_eq!(lost(socket, &first)["out_of_memory"], true);
    let was = request(socket, json!({"op":"read-start","agent_id":first}));
    let larger = &was["start_again"]["size"];
    assert_eq!(larger, &json!({"image":image,"memory":"8Gi"}), "{was}");
    let (_, has) = start("second", larger);
    assert_eq!(has["image"], had["image"], "{has}");
    assert_eq!(has["image"]["value"], image.as_str(), "{has}");
    assert_eq!(has["memory"]["value"], "8Gi", "{has}");
    assert_eq!(has["cpu"], had["cpu"], "{has}");
}

/// Scenario: A team's coder is stopped for using more than its memory. Its role says so and is not offered to be started again, and the orchestrator gets one message that says what is lost and names twice the memory. The deck is killed and started again before the orchestrator read it, and the role and the same message are there again; once it is confirmed, another restart brings no second one.
#[spec("substrate/memory/012")]
#[test]
fn memory_012_an_orchestrator_is_told_once_of_a_worker_that_ran_out_of_memory() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    let shown = found(&socket, &from());
    let team = prepare(&socket, &from(), &shown, true)["prepared_repository"].clone();
    let lead = started_as(&start(&socket, &from(), &team, "lead"));
    let coder = started_as(&start(&socket, &from(), &team, "coder"));
    for agent in [&lead, &coder] {
        Pane::of(&socket, agent).shows("AT:", LIMIT);
    }
    ends(&host_of(&deck.root, "coder"), "out of memory");
    let placement = lost(&socket, &coder);
    assert_eq!(placement["out_of_memory"], true, "{placement}");
    assert!(placement["start_again"].is_null(), "{placement}");
    assert!(wait(|| !told(&socket, "lead").is_empty()), "{}", deck.log());
    let said = told(&socket, "lead")[0]["text"].to_string();
    for part in ["coder", "had not pushed is lost", "--memory 8Gi"] {
        assert!(said.contains(part), "{part:?} in {said}");
    }
    told_once_over_restarts(&mut deck, "lead", &lead, &coder);
}

/// An agent of the deck, `boss`, dispatched one other: its own id, and the
/// unit's pane and id.
fn dispatched(deck: &DeckProcess) -> (String, String, String) {
    let socket = deck.socket.clone();
    let mut body = start_request(&format!("sh {ROLE}"), "boss", URL);
    body["repository"] = from();
    body.as_object_mut().unwrap().remove("size");
    let boss = started_as(&approve_and_start(&socket, body));
    Pane::of(&socket, &boss).shows("AT:", LIMIT);
    let line = format!(
        "\"$DOT_AGENT_DECK_EXE\" dispatch widget --repo {URL} --branch feature --single --task 'Fix it.'"
    );
    Pane::of(&socket, &boss).runs(&line, "SENT");
    let unit = || {
        let listed = request(&socket, json!({"op":"list-agents"}));
        let mut all = listed["agent_records"]
            .as_array()
            .unwrap()
            .clone()
            .into_iter();
        all.find(|agent| agent["id"] != boss.as_str())
    };
    assert!(wait(|| unit().is_some()), "{}", deck.log());
    let record = unit().unwrap();
    let id = record["id"].as_str().unwrap().to_string();
    Pane::of(&socket, &id).shows("AT:", LIMIT);
    let pane = record["pane_id_env"].as_str().unwrap().to_string();
    (boss, pane, id)
}

/// Scenario: An agent of a cluster deck dispatches one agent, whose sandbox is stopped for using more than its memory. The unit is not offered to be started again, as no person started it, and its dispatcher gets one message, which a restart of the deck neither loses nor sends twice.
#[spec("substrate/memory/013")]
#[test]
fn memory_013_a_dispatcher_is_told_once_of_a_unit_that_ran_out_of_memory() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    let (boss, pane, id) = dispatched(&deck);
    ends(&host_of(&deck.root, &pane), "out of memory");
    let placement = lost(&socket, &id);
    assert!(placement["start_again"].is_null(), "{placement}");
    told_once_over_restarts(&mut deck, "boss", &boss, &id);
}

/// Scenario: The sandboxes of two agents a person started end: one with words of Substrate's that the deck does not know, one deleted. Each says so, the words marked as from outside the deck, and that what was not pushed is lost; neither speaks of a kept sandbox or of memory, and neither can be started again. Both still say it after the deck was killed and started again, and closing them empties the deck.
#[spec("substrate/memory/014")]
#[test]
fn memory_014_another_end_is_told_in_substrates_words() {
    let mut deck = deck();
    let socket = deck.socket.clone();
    let mut agents = Vec::new();
    for (pane, how, said) in [
        ("crashed", "the disk is gone", "Substrate says: "),
        ("deleted", "deleted", "its sandbox was deleted"),
    ] {
        let mut body = start_request(&format!("sh {ROLE}"), pane, URL);
        body["repository"] = from();
        let id = started_as(&approve_and_start(&socket, body));
        Pane::of(&socket, &id).shows("AT:", LIMIT);
        ends(&host_of(&deck.root, pane), how);
        agents.push((id, said));
    }
    for restarted in [false, true] {
        if restarted {
            deck.replace(libc::SIGKILL, false);
        }
        for (id, said) in &agents {
            let placement = lost(&socket, id);
            let words = placement["lost"].as_str().unwrap();
            assert!(words.contains(said), "{words}");
            assert!(
                words.ends_with("What it had not pushed is lost."),
                "{words}"
            );
            for not in ["kept", "memory"] {
                assert!(!words.contains(not), "{words}");
            }
            for key in ["kept", "out_of_memory", "start_again"] {
                assert!(placement[key].is_null(), "{placement}");
            }
        }
        let placement = lost(&socket, &agents[0].0);
        let framed = dot_agent_deck::untrusted_text::mark_substrate_text("the disk is gone");
        assert!(placement["lost"].as_str().unwrap().contains(&framed));
    }
    for (id, _) in &agents {
        let closed = request(&socket, json!({"op":"stop-agent","id":id}));
        assert_eq!(closed["ok"], true, "{closed}");
    }
    let listed = request(&socket, json!({"op":"list-agents"}));
    assert_eq!(listed["agent_records"], json!([]));
}

/// When a sandbox ends that failed or was deleted from outside.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ends {
    WhileTheDeckRuns,
    WhileTheDeckIsDown,
}

/// The sandbox of `pane`, whose agent is `id`, ends as `how` at `when`, and
/// the deck knows it.
fn ends_at(deck: &mut DeckProcess, when: Ends, pane: &str, id: &str, how: &str) {
    let host = host_of(&deck.root, pane);
    if when == Ends::WhileTheDeckIsDown {
        deck.terminate(libc::SIGKILL);
    }
    ends(&host, how);
    if when == Ends::WhileTheDeckIsDown {
        deck.spawn(false);
        deck.wait_ready();
    }
    lost(&deck.socket, id);
}

/// The messages in `pane` that have `part`, once there is one and a moment
/// has passed for a second.
fn hears(deck: &DeckProcess, pane: &str, part: &str) -> Vec<Value> {
    let about = || {
        let mail = messages(&deck.socket, pane).into_iter();
        let about = mail.filter(|m| m["text"].to_string().contains(part));
        about.collect::<Vec<_>>()
    };
    let heard = wait(|| !about().is_empty());
    let all = messages(&deck.socket, pane);
    assert!(heard, "nothing with {part:?} in {all:?}\n{}", deck.log());
    let moment = std::time::Duration::from_millis(500);
    common::wait_until(moment, || about().len() > 1);
    about()
}

/// Scenario: A coder confirmed the task its orchestrator gave it, and its sandbox fails or is deleted from outside, while the deck runs or while it is down. The orchestrator gets one message, which names the task and says that the worker ended without reporting it; another restart brings no second one.
#[spec("substrate/memory/018")]
#[test]
fn memory_018_an_orchestrator_hears_that_a_worker_with_an_open_task_is_gone() {
    for (how, when) in [
        ("the disk is gone", Ends::WhileTheDeckRuns),
        ("deleted", Ends::WhileTheDeckRuns),
        ("the disk is gone", Ends::WhileTheDeckIsDown),
        ("deleted", Ends::WhileTheDeckIsDown),
    ] {
        let mut deck = deck();
        let socket = deck.socket.clone();
        let shown = found(&socket, &from());
        let team = prepare(&socket, &from(), &shown, true)["prepared_repository"].clone();
        let lead = started_as(&start(&socket, &from(), &team, "lead"));
        let coder = started_as(&start(&socket, &from(), &team, "coder"));
        let run = |agent: &str, line: &str, mark: &str| {
            let line = format!("\"$DOT_AGENT_DECK_EXE\" {line}");
            Pane::of(&socket, agent).runs(&line, mark);
        };
        run(&lead, "delegate --to coder --task 'NUMBER-ONE'", "GIVEN");
        let task = || {
            let mail = messages(&socket, "coder");
            let task = mail.iter().find(|m| m.to_string().contains("NUMBER-ONE"));
            task.map(|m| m["id"].as_str().unwrap().to_string())
        };
        assert!(wait(|| task().is_some()), "{}", deck.log());
        let task = task().unwrap();
        run(&coder, "inbox fetch", "TAKEN");
        run(&coder, &format!("ack {task}"), "CONFIRMED");
        let saved = deck.root.join("state/team-work.json");
        let confirmed = || {
            let saved = std::fs::read_to_string(&saved);
            saved.is_ok_and(|saved| saved.contains("\"confirmed\": true"))
        };
        assert!(wait(confirmed), "the confirmed task is on the volume");

        ends_at(&mut deck, when, "coder", &coder, how);
        eprintln!("{how}, {when:?}");
        let told = hears(&deck, "lead", &task);
        assert_eq!(told.len(), 1, "{how}, {when:?}: {told:?}");
        let said = told[0]["text"].to_string();
        assert!(said.contains("exited without work-done"), "{said}");
        deck.replace(libc::SIGKILL, false);
        let again = hears(&deck, "lead", &task);
        assert_eq!(again.len(), 1, "{how}, {when:?}: {again:?}");
    }
}

/// Scenario: The sandbox of an agent that another agent dispatched, and that has not reported, fails or is deleted from outside, while the deck runs or while it is down. The dispatcher gets one message, which names the unit and says that it ended without reporting; another restart brings no second one.
#[spec("substrate/memory/019")]
#[test]
fn memory_019_a_dispatcher_hears_that_a_unit_is_gone() {
    for (how, when) in [
        ("the disk is gone", Ends::WhileTheDeckRuns),
        ("deleted", Ends::WhileTheDeckRuns),
        ("the disk is gone", Ends::WhileTheDeckIsDown),
        ("deleted", Ends::WhileTheDeckIsDown),
    ] {
        let mut deck = deck();
        let (_boss, pane, id) = dispatched(&deck);
        ends_at(&mut deck, when, &pane, &id, how);
        let told = hears(&deck, "boss", "without reporting");
        assert_eq!(told.len(), 1, "{how}, {when:?}: {told:?}");
        assert!(told[0]["text"].to_string().contains("widget"), "{told:?}");
        deck.replace(libc::SIGKILL, false);
        let again = hears(&deck, "boss", "without reporting");
        assert_eq!(again.len(), 1, "{how}, {when:?}: {again:?}");
    }
}
