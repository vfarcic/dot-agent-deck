#![cfg(all(feature = "e2e", feature = "e2e-live"))]

//! Real-agent coverage for the fleet view (PRD #2557, CLAUDE.md rule 4): a
//! live interactive Claude Code dispatcher on Haiku, opened through the
//! new-pane form's dispatcher mode or declared through a launcher, so it runs with the
//! deck's real dispatcher seed and its fleet line. The test then plays the
//! desktop: it opens Fleet at catalog version two, waits for the dispatcher
//! to compose an Item following repository guidance with the real `fleet catalog`
//! and `fleet send` commands, checks the Item's deck-checked issue reference,
//! presses its PromptButton or sends a user message, each producing a new revision.
//! Catalog three also exercises an agent-designed HTML page whose button is
//! acknowledged in the same section of the next page, and whose section
//! reports progress while a longer press is worked on.
//!
//! Lane 2: on the developer's own credentials, nowhere in CI (CLAUDE.md
//! rule 5). The daemon is the harness's sandbox daemon, never the production
//! one. Each test uses three short Haiku turns (the directive, the composition
//! and either a pressed control or a message) besides the seed. GitHub's issue lookup
//! alone is a read-only stand-in; the dispatcher is a real interactive agent.
//! An ordinary Claude agent is also exercised through Brief without any dispatcher seed.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/fleet_typed_live.rs"]
mod typed;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::TuiDeck;
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::fleet_view_store::{FleetDispatcher, FleetViewList};
use dot_agent_deck::inbox::{Sender, StateName};
use dot_agent_deck::typed_delivery::{PressSource, Route, TypedPressRequest};
use serde_json::{Value, json};
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
const ISSUE_REPO: &str = "fleet-tests/live-view";
const ISSUE_NUMBER: u32 = 26160;
const ISSUE_TITLE: &str = "Decide whether to keep the live fleet sentinel";
/// The opening of the deck's dispatcher seed, which tells its message apart.
const DISPATCHER_SEED_OPENING: &str = "You are an ordinary assistant";
/// The deck's reason on the compose request it posts.
const REQUEST_REASON: &str = dot_agent_deck::fleet_view_store::REQUEST_POST_REASON;

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The first real `claude` on `PATH` this user can execute, so the launcher
/// execs the agent `check_claude_available` found, past a deck's telemetry
/// shim ([`common::real_agent_on_path`] says why that matters).
fn real_claude_path() -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    common::real_agent_on_path("claude", |candidate| {
        candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o100 != 0)
    })
    .expect(common::NO_REAL_CLAUDE_ON_PATH)
}

/// Start the ordinary interactive Haiku UI. Allow Bash (the
/// two fleet commands and `rm`) and reading, writing and editing the view file.
fn claude_command() -> String {
    format!(
        "{claude} --model {HAIKU_MODEL} --allowedTools Bash Read Write Edit MultiEdit",
        claude = shell_quote(&real_claude_path().to_string_lossy()),
    )
}

/// The issue monitor gets a deterministic read-only answer without borrowing
/// a GitHub login; unrecognised commands fail rather than hitting GitHub.
fn write_issue_lookup(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).expect("create the issue lookup directory");
    let gh = bin.join("gh");
    let answer = json!({
        "number": ISSUE_NUMBER, "state": "OPEN", "title": ISSUE_TITLE,
        "url": format!("https://github.com/{ISSUE_REPO}/issues/{ISSUE_NUMBER}"),
        "labels": []
    });
    std::fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
case "$*" in
  'issue view {ISSUE_NUMBER} --repo {ISSUE_REPO} --json number,state,title,url,labels')
    printf '%s\n' {answer} ;;
  *) exit 97 ;;
esac
"#,
            answer = shell_quote(&answer.to_string()),
        ),
    )
    .expect("write the issue lookup stand-in");
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755))
        .expect("make the issue lookup executable");
    bin
}

/// A file name no earlier run left behind.
fn unique_sentinel() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    format!("FLEET-{:x}{:x}.txt", std::process::id(), nanos)
}

/// The sentinel's name as a part of a page id: lowercase letters, digits and
/// hyphens only. Haiku, asked for an id with the file's dot in it, has written
/// a hyphen instead (`…-txt`), so the page it sent no longer had that id.
fn page_id_of(sentinel_name: &str) -> String {
    sentinel_name
        .trim_end_matches(".txt")
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn fleet_views(deck: &TuiDeck) -> FleetViewList {
    let response =
        common::attach_request_on(deck.attach_socket_path(), &AttachRequest::ListFleetViews)
            .expect("ListFleetViews over the attach socket");
    assert!(response.ok, "ListFleetViews refused: {:?}", response.error);
    response
        .fleet_views
        .expect("ListFleetViews answers fleet_views")
}

fn ordinary_brief(deck: &TuiDeck, pane: &str, agent: &str) -> FleetDispatcher {
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::GetBrief {
            pane_id: pane.into(),
            agent_id: agent.into(),
        },
    )
    .expect("read the ordinary agent's Brief");
    assert!(response.ok, "GetBrief refused: {:?}", response.error);
    *response.brief.expect("GetBrief answers its row")
}

/// Scenario: restore an ordinary interactive Haiku agent, tell it about a unique fixture, and request its Brief at catalog four without declaring a dispatcher. The agent sends its own static HTML page; pressing its exact instruction produces the sentinel proof, a confirmed typed turn with nothing appended, and Thinking → Working/Bash → Idle visibly on the attached deck.
#[spec("fleet-view/live/011")]
#[test]
fn fleet_view_live_011_an_ordinary_interactive_agent_composes_and_acts_on_exact_press() {
    use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
    skip_unless!(common::check_claude_available());
    let deck = TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "900")
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_continue_session("brief-ordinary", claude_command())
        .launch_with_fixture("chain-smoke-claude");
    deck.wait_for_string("Claude Code v");
    let record = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("brief-ordinary"))
        .expect("the ordinary interactive agent is registered");
    let agent = record.id;
    let pane = record.pane_id_env.expect("ordinary pane identity");
    assert!(
        fleet_views(&deck).dispatchers.is_empty(),
        "the ordinary agent must never acquire a dispatcher seed or role"
    );
    assert!(!inbox_view::text(deck.attach_socket_path(), &pane).contains(DISPATCHER_SEED_OPENING));
    let tag = page_id_of(&unique_sentinel());
    let sentinel_name = format!("brief-source-{tag}.txt");
    let proof_name = format!("brief-proof-{tag}.txt");
    let script_name = format!("brief-work-{tag}.sh");
    let marker = format!("BRIEF_PROOF_{tag}");
    std::fs::write(deck.workdir().join(&sentinel_name), format!("{marker}\n")).unwrap();
    std::fs::write(
        deck.workdir().join(&script_name),
        format!("#!/bin/sh\nsleep 3\ncat '{sentinel_name}' > '{proof_name}'\n"),
    )
    .unwrap();
    let text = format!("Run sh {script_name} now; then answer BRIEF_DONE_{tag}.");
    let directive = format!(
        "You are an ordinary coding assistant. Do nothing to the fixture files now. Reply only ready. \
         Later the deck will ask for your Brief: run the brief catalog command from that request, \
         write and send a static HtmlPage for that catalog with one section id brief-work and exactly this \
         button markup: <button id=\"run-work\" data-fleet-prompt=\"{text}\">Run fixture</button>\n\
         Copy that entire data-fleet-prompt value byte for byte, including its semicolon, the \
         then-answer clause, BRIEF_DONE marker and final period. Do not shorten or paraphrase it, \
         including when repairing a validation refusal. Before sending, check the literal HTML \
         attribute against this exact value: {text}\n\
         No scripts run before that exact instruction arrives as a new user turn. On that turn \
         use Bash to run the named script exactly once; do not delegate, alter its script, or copy \
         the proof yourself. Send the page using brief send --file and fix any validation refusal."
    );
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, &agent, &directive, &script_name);
    settle_dispatcher(&deck, &agent, "the ordinary agent's directive");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
    let GatedQuery::Answered((empty, incarnation)) =
        runtime.block_on(client.get_brief(&pane, &agent)).unwrap()
    else {
        panic!("the scratch daemon must advertise Brief");
    };
    assert!(
        empty.view.is_none() && empty.asked_at.is_none(),
        "a read alone must not request composition"
    );
    let bound = client.bound_to(incarnation);
    let GatedQuery::Answered(asked) = runtime
        .block_on(bound.request_brief(&pane, &agent, false, Some(4)))
        .unwrap()
    else {
        panic!("Brief request unsupported");
    };
    assert!(asked.asked);
    assert!(
        common::wait_until(VIEW_WAIT, || ordinary_brief(&deck, &pane, &agent)
            .view
            .is_some()),
        "Haiku did not compose its own Brief:\n{}",
        pane_screen(&deck, &agent)
    );
    let requests: Vec<_> = inbox_view::messages(deck.attach_socket_path(), &pane)
        .into_iter()
        .filter(
            |message| matches!(&message.from, Sender::Deck { reason } if reason == REQUEST_REASON),
        )
        .collect();
    assert_eq!(
        requests.len(),
        1,
        "one composition request for the opened agent"
    );
    let instruction = requests[0].text.as_deref().expect("compose request text");
    assert!(
        instruction.contains("dot-agent-deck brief catalog --catalog-version 4")
            && instruction.contains("dot-agent-deck brief send --file")
            && !instruction.contains("dot-agent-deck fleet "),
        "new requests teach brief commands: {instruction}"
    );
    settle_dispatcher(&deck, &agent, "the ordinary Brief composition");
    let view = ordinary_brief(&deck, &pane, &agent).view.unwrap();
    assert_eq!(view.catalog_version, 4);
    let (page, html) = html_page(&view.messages).expect("the agent composed HTML");
    let button = page_button(&html, "run-work").expect("the visible page offers Run fixture");
    assert_eq!(button.label, "Run fixture");
    assert_eq!(button.prompt, text);
    assert!(
        !deck.workdir().join(&proof_name).exists(),
        "nothing acts before the user's press"
    );
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let start = deck.stream_text().len();
    let before = inbox_ids(&deck, &pane);
    let request_id = format!("brief-exact-{tag}");
    let request = TypedPressRequest {
        request_id: request_id.clone(),
        press: PressSource::FleetControl {
            dispatcher_pane_id: pane.clone(),
            revision: view.revision,
            view_id: view.view_id.clone(),
            source_component_id: page,
            text: text.clone(),
            values: Default::default(),
        },
    };
    let GatedQuery::Answered(receipt) = runtime.block_on(bound.typed_press(&request)).unwrap()
    else {
        panic!("typed presses unsupported");
    };
    assert_eq!(receipt.outcome, "accepted");
    assert_eq!(receipt.route, Some(Route::Typed));
    assert_eq!(
        receipt.typed_text.as_deref(),
        Some(text.as_str()),
        "nothing is appended to the previewed text"
    );
    let delivery_id = receipt.delivery_id.expect("accepted press identity");
    assert!(
        common::wait_until(WORK_WAIT, || {
            let stream = deck.stream_text();
            let turn = stream.get(start..).unwrap_or_default();
            common::match_needles_in_order(
                turn.as_bytes(),
                &["Thinking", "Working", "Bash", "Idle"],
            ) == 4
        }),
        "the real attached card did not show Thinking → Working/Bash → Idle:\n{}",
        deck.snapshot_grid()
    );
    common::wait_for_file_trimmed_eq(
        &deck.workdir().join(&proof_name),
        &marker,
        Duration::from_secs(10),
    )
    .expect("the real agent ran the fixture script");
    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(&sentinel_name)).unwrap(),
        format!("{marker}\n")
    );
    assert!(
        common::wait_until(DELIVERY_WAIT, || has_user_turn(&deck, &text)
            && ordinary_brief(&deck, &pane, &agent).deliveries.iter().any(
                |entry| entry.request_id == request_id
                    && entry.text == text
                    && typed::delivered(entry, &delivery_id, Route::Typed)
            )),
        "the exact user turn and confirmed delivery must agree"
    );
    assert_eq!(
        inbox_ids(&deck, &pane),
        before,
        "a typed press posts no inbox message"
    );
    assert!(
        fleet_views(&deck).dispatchers.is_empty(),
        "the agent remains ordinary after composing and acting"
    );
}

fn dispatcher_entry(deck: &TuiDeck, pane: &str) -> Option<FleetDispatcher> {
    fleet_views(deck)
        .dispatchers
        .into_iter()
        .find(|d| d.dispatcher_pane_id == pane)
}

fn components(messages: &Value) -> impl Iterator<Item = &Value> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["updateComponents"]["components"].as_array())
        .flatten()
}

/// Every PromptButton in a stored view, as `(id, text)`.
fn prompt_buttons(messages: &Value) -> Vec<(String, String)> {
    components(messages)
        .filter(|c| c["component"] == "PromptButton")
        .filter_map(|c| Some((c["id"].as_str()?.to_owned(), c["text"].as_str()?.to_owned())))
        .collect()
}

fn inbox_ids(deck: &TuiDeck, pane: &str) -> Vec<String> {
    inbox_view::messages(deck.attach_socket_path(), pane)
        .into_iter()
        .map(|m| m.id.to_string())
        .collect()
}

/// Read user text from Claude's own transcripts, excluding hook attachments
/// and tool results. The exact text comparison rejects notification framing.
fn claude_user_turns(deck: &TuiDeck) -> Vec<String> {
    let mut turns = Vec::new();
    let mut dirs = vec![deck.home_dir().join(".claude/projects")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                    let Ok(entry) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    if entry["type"] == "user" && entry["message"]["role"] == "user" {
                        turns.extend(
                            dot_agent_deck::inbox_witness::entry_texts(&entry)
                                .into_iter()
                                .map(str::to_owned),
                        );
                    }
                }
            }
        }
    }
    turns
}

fn has_user_turn(deck: &TuiDeck, expected: &str) -> bool {
    claude_user_turns(deck).iter().any(|text| {
        let text = text.trim_end_matches(['\n', '\r', ' ', '\t']);
        let payload = dot_agent_deck::submitted_prompt::paste_envelope_payload(text)
            .map_or(text, |(payload, _)| {
                dot_agent_deck::submitted_prompt::strip_paste_envelope_close(payload)
            });
        payload.trim_end_matches(['\n', '\r', ' ', '\t']) == expected
    })
}

/// Find the fixture's section or button without fixing attribute order or quote style.
fn page_element<'a>(html: &'a str, tag: &str, id: &str) -> Option<(&'a str, &'a str)> {
    let elements = regex::Regex::new(&format!(
        r"(?is)<{tag}\b(?P<attributes>[^>]*)>(?P<body>.*?)</{tag}\s*>"
    ))
    .expect("fixture element pattern");
    let id = regex::escape(id);
    let identity = regex::Regex::new(&format!(
        r#"(?:^|\s)id\s*=\s*(?:"{id}"|'{id}'|{id}(?:\s|$))"#
    ))
    .expect("fixture id pattern");
    elements.captures_iter(html).find_map(|element| {
        let attributes = element.name("attributes")?.as_str();
        identity
            .is_match(attributes)
            .then(|| (attributes, element.name("body").unwrap().as_str()))
    })
}

fn section_text(html: &str, id: &str) -> Option<String> {
    let (_, body) = page_element(html, "section", id)?;
    // Attribute values are not visible acknowledgements: the press itself
    // already names the marker before the dispatcher acts on it.
    let tags = regex::Regex::new(r"(?s)<[^>]*>").expect("fixture tag pattern");
    Some(
        tags.replace_all(body, " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// `agent`'s pane as its own screen now reads.
fn pane_screen(deck: &TuiDeck, agent: &str) -> String {
    let rows = std::num::NonZeroU16::new(60).expect("non-zero");
    let cols = std::num::NonZeroU16::new(220).expect("non-zero");
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(&common::pane_snapshot_on(deck.attach_socket_path(), agent));
    parser.screen().contents()
}

struct LiveFleet {
    deck: TuiDeck,
    // Keep the launcher's issue-lookup fixture alive until the deck stops.
    _scratch: tempfile::TempDir,
    agent: String,
    pane: String,
    sentinel_name: String,
    guidance_marker: String,
    guidance: String,
}

struct LiveDispatcher {
    deck: TuiDeck,
    _scratch: tempfile::TempDir,
    agent: String,
    pane: String,
}

#[derive(Clone, Copy)]
enum Launch {
    Direct,
    Script,
}

// Every wait a scenario can sit in, in seconds. Their worst-case sum must fit
// inside the nextest window `.config/nextest.toml` gives live/001 and live/006
// (15 x 60 s = 900 s), which equals the deck's pinned lifetime below, so a slow
// run fails on its own assertion instead of being killed. The shared setup
// waits for: the dashboard and the four new-pane form steps at the harness's
// 30 each (150), ready 90, settle 30, the directive's submission (the harness's
// 20, load-scaled to at most 120), settle 30, the idle listing 15, request 45,
// composed view 120 and reference check 20: 620. live/001 adds settle 30,
// delivery 45, effect 60 and repaint 90; live/006 adds settle 30, delivery 45
// and revised view 120. The press comes to 845 s and the message to 815 s,
// leaving at least 55 s for spawning the deck and Claude
// Code, credential imports and socket round trips. Valid runs on 2026-11-30
// took 52-63 s end to end, with the view stored 13-15 s after the request.
/// The seeded dispatcher showing and its seed read acknowledged.
const READY_WAIT: Duration = Duration::from_secs(90);
/// The most a settle waits for the dispatcher's pane to go quiet; past it the
/// scenario warns and goes on.
const SETTLE_WAIT: Duration = Duration::from_secs(30);
/// The read-only listing window; it ends after 1.5 s and five listings.
const LISTING_WAIT: Duration = Duration::from_secs(15);
/// The deck's compose request read acknowledged.
const REQUEST_WAIT: Duration = Duration::from_secs(45);
/// A stored view with a PromptButton, and live/006's revised view.
const VIEW_WAIT: Duration = Duration::from_secs(120);
/// The Item's reference reading checked.
const CHECK_WAIT: Duration = Duration::from_secs(20);
/// The pressed control, or live/006's message, read delivered.
const DELIVERY_WAIT: Duration = Duration::from_secs(45);
/// The dispatcher deleting the sentinel after the press.
const EFFECT_WAIT: Duration = Duration::from_secs(60);
/// The newer view the press asks for.
const REPAINT_WAIT: Duration = Duration::from_secs(90);
/// live/009: Claude's transcript naming a command the deck has already seen run.
const TRANSCRIPT_WAIT: Duration = Duration::from_secs(10);
/// live/010: the pressed work done and the dispatcher idle again.
const WORK_WAIT: Duration = Duration::from_secs(240);
/// live/010: how long the dispatcher stays idle before its answer counts as over.
const IDLE_QUIET: Duration = Duration::from_secs(10);

fn settle_dispatcher(deck: &TuiDeck, agent: &str, what: &str) {
    if !common::wait_until_panes_settled(
        deck.attach_socket_path(),
        &[agent.to_owned()],
        Duration::from_millis(1500),
        Duration::from_secs(8),
        SETTLE_WAIT,
    ) {
        eprintln!(
            "warning: the dispatcher pane did not settle after {what} within {}s",
            SETTLE_WAIT.as_secs()
        );
    }
}

/// Open the real interactive dispatcher with its seed and optional repository guidance.
fn start_live_dispatcher(
    launch: Launch,
    sentinel_name: &str,
    guidance: Option<&str>,
) -> LiveDispatcher {
    let scratch = common::race_safe_tempdir();
    let launcher = claude_command();
    let lookup_bin = write_issue_lookup(scratch.path());
    let config = scratch.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "default_command = \"{}\"\n",
            launcher.replace('\\', "\\\\").replace('"', "\\\"")
        ),
    )
    .expect("write the deck config");

    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "900")
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("DOT_AGENT_DECK_CONFIG", config.to_string_lossy())
        // The dispatcher's `dot-agent-deck fleet …` must be the branch build.
        .with_env(
            "PATH",
            format!(
                "{}:{}",
                lookup_bin.display(),
                common::path_with_binary_dir()
            ),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());

    if let Some(guidance) = guidance {
        std::fs::write(
            deck.workdir().join(".dot-agent-deck.toml"),
            format!("[fleet_view]\nguidance = \"\"\"{guidance}\"\"\"\n"),
        )
        .expect("write repository fleet guidance before opening the dispatcher");
    }
    let sentinel = deck.workdir().join(sentinel_name);
    std::fs::write(
        &sentinel,
        format!("Pending decision: decide whether to keep or delete {sentinel_name}.\n"),
    )
    .expect("write the sentinel");

    match launch {
        Launch::Direct => {
            // A dispatcher pane through the new-pane form, as a user opens one.
            deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
            deck.send_keys(b" "); // Space -> current dir -> new-pane form
            deck.wait_for_string("No mode");
            // Issue #2895: dispatcher is the first chip; Left ×8 saturates onto it.
            deck.send_keys(b"\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D");
            deck.wait_for_string("dispatcher mode");
            let (col, row) = deck.wait_for_in_grid("[Submit]");
            deck.click(col, row);
            deck.wait_for_absence("[Submit]");
        }
        Launch::Script => {
            let script = scratch.path().join("dispatcher-launcher.sh");
            std::fs::write(&script, format!("#!/bin/sh\nexec {launcher}\n"))
                .expect("write the real Claude launcher");
            // An orchestration role's `agent = "claude"` reaches spawn as
            // this explicit agent_type, even though its command names a shell.
            let response = inbox::attach(
                &deck,
                json!({"op":"start-agent",
                    "command":format!("sh {}", shell_quote(&script.to_string_lossy())),
                    "agent_type":"claude_code", "cwd":deck.workdir(),
                    "rows":60,"cols":220,"display_name":"dispatcher",
                    "authoring_kind":"dispatcher",
                    "env":[["DOT_AGENT_DECK_PANE_ID","fleet-launcher-dispatcher"]]}),
            );
            assert_eq!(
                response["ok"], true,
                "start the launcher dispatcher: {response}"
            );
            deck.wait_for_absence("No active agents");
            deck.send_keys(b"1"); // Focus the externally started dispatcher's pane.
        }
    }

    // The seed acknowledged names the dispatcher's agent and pane.
    let seed = || {
        inbox_view::all_messages(deck.attach_socket_path())
            .into_iter()
            .find(|m| {
                m.state == StateName::Acknowledged
                    && m.text
                        .as_deref()
                        .is_some_and(|t| t.contains(DISPATCHER_SEED_OPENING))
            })
    };
    assert!(
        common::wait_until(READY_WAIT, || deck.snapshot_grid().contains("ClaudeCode")
            && seed().is_some()),
        "a real seeded dispatcher never became ready within {}s.\nFinal grid:\n{}",
        READY_WAIT.as_secs(),
        deck.snapshot_grid()
    );
    let seed = seed().expect("seed acknowledged above");
    let agent = seed
        .bind_agent
        .clone()
        .expect("the dispatcher seed is bound to its agent");
    let pane = fleet_views(&deck)
        .dispatchers
        .into_iter()
        .find(|d| d.agent_id == agent)
        .map(|d| d.dispatcher_pane_id)
        .unwrap_or_else(|| {
            panic!(
                "the seeded agent {agent} must be listed as a dispatcher: {:?}",
                fleet_views(&deck)
            )
        });
    settle_dispatcher(&deck, &agent, "its seed");

    // The deck lists this pane as a dispatcher with no view yet.
    let listed = dispatcher_entry(&deck, &pane).expect("listed above");
    assert!(listed.view.is_none(), "no view before one is asked for");

    LiveDispatcher {
        deck,
        _scratch: scratch,
        agent,
        pane,
    }
}

/// Open the real dispatcher and request its initial guided version-two Item.
fn compose_live_fleet(launch: Launch) -> LiveFleet {
    let sentinel_name = unique_sentinel();
    let guidance_marker = format!("guidance-{sentinel_name}");
    let guidance = format!(
        "Represent each issue as an Item with its DeckRef, a short summary, a recommendation \
         and the decision's PromptButtons in actions. Include {guidance_marker} in the Item summary."
    );
    let LiveDispatcher {
        deck,
        _scratch: scratch,
        agent,
        pane,
    } = start_live_dispatcher(launch, &sentinel_name, Some(&guidance));
    let sentinel = deck.workdir().join(&sentinel_name);

    // The user tells the dispatcher about its one pending decision.
    let directive = format!(
        "You are a dispatcher with exactly one pending decision for me, the user: issue \
         {ISSUE_REPO}#{ISSUE_NUMBER} asks whether to keep or delete the file {sentinel_name} \
         in this directory. Do not touch that file now, do not \
         dispatch anything, and reply only with the word ready. Later the deck will ask you for \
         a fleet view. When it does, run the catalog command it names and follow the repository \
         guidance printed there. Before sending, verify that you used an Item and its summary \
         includes the exact unique marker requested by the repository guidance at the end of \
         the catalog; get that marker from the catalog, not from the file name. \
         Name the issue with a DeckRef of kind issue, repo {ISSUE_REPO} \
         and number {ISSUE_NUMBER}, and offer exactly two PromptButtons with agent dispatcher, \
         one whose text is exactly: Delete {sentinel_name} and one whose text is exactly: Keep \
         {sentinel_name} (plain text, no placeholders). If fleet send refuses the view, fix what \
         it names and send it again. After that, if a message arrives whose text is Delete \
         {sentinel_name}, delete that file yourself with Bash rm and send the same version-two Item again \
         with its decision summary showing the result; if it is \
         Keep {sentinel_name}, leave the file alone. When the user sends view feedback, \
         follow the user's instruction or view feedback \
         according to what it says, using the same catalog and repository guidance; \
         keep the issue reference and update the decision summary to reflect its current state. \
         Do not store view feedback as a standing preference or change the repository guidance."
    );
    // Long typed bursts can leave the directive unsubmitted in Claude's input.
    // The harness pastes it and proves UserPromptSubmit carried this prompt
    // before any Fleet request can race ahead of the user's context.
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, &agent, &directive, &sentinel_name);
    settle_dispatcher(&deck, &agent, "the directive");
    assert!(
        sentinel.is_file(),
        "the dispatcher must not touch the sentinel before the user decides"
    );

    // The cost property with a real agent: reading the fleet while it is idle
    // sends the dispatcher nothing.
    let before = inbox_ids(&deck, &pane);
    let listing_started = Instant::now();
    let listings = std::cell::Cell::new(0);
    assert!(
        common::wait_until(LISTING_WAIT, || {
            let listed = dispatcher_entry(&deck, &pane).expect("still listed");
            assert!(
                listed.asked_at.is_none(),
                "a listing must not ask: {listed:?}"
            );
            listings.set(listings.get() + 1);
            listings.get() >= 5 && listing_started.elapsed() >= Duration::from_millis(1500)
        }),
        "the read-only listing window must finish"
    );
    assert_eq!(
        inbox_ids(&deck, &pane),
        before,
        "ListFleetViews must post nothing to the dispatcher's inbox"
    );

    // The user opens Fleet: exactly what the desktop sends on open.
    // Raw JSON keeps the additive request buildable before the daemon changes.
    // The stored version below proves the field was honoured.
    let response = inbox::attach(
        &deck,
        json!({"op": "request-fleet-view", "dispatcher_pane_id": pane,
                "force": false, "catalog_version": 2}),
    );
    assert_eq!(response["ok"], true, "RequestFleetView refused: {response}");
    assert_eq!(
        response["fleet_view_request"]["asked"], true,
        "a dispatcher with no view must be asked: {response}"
    );

    // The request reached the dispatcher: the deck's message, bound to its
    // agent, acknowledged.
    let request_reached = || {
        inbox_view::messages(deck.attach_socket_path(), &pane)
            .into_iter()
            .any(|m| {
                matches!(&m.from, Sender::Deck { reason } if reason == REQUEST_REASON)
                    && m.bind_agent.as_deref() == Some(agent.as_str())
                    && m.state == StateName::Acknowledged
                    && m.text.as_deref().is_some_and(|text| {
                        text.contains("dot-agent-deck fleet catalog")
                            && !text.contains("dot-agent-deck brief ")
                    })
            })
    };
    assert!(
        common::wait_until(REQUEST_WAIT, request_reached),
        "the compose request never reached the dispatcher within {}s.\nInbox: {:?}\nScreen:\n{}",
        REQUEST_WAIT.as_secs(),
        inbox_view::messages(deck.attach_socket_path(), &pane),
        pane_screen(&deck, &agent)
    );

    // The dispatcher composes and sends its view. A refused send stores
    // nothing; fixing and resending is the designed loop, recorded here.
    let started = Instant::now();
    let refusal_seen = std::cell::Cell::new(false);
    let stored = std::cell::RefCell::new(None);
    let composed = common::wait_until(VIEW_WAIT, || {
        if pane_screen(&deck, &agent).contains("not accepted") {
            refusal_seen.set(true);
        }
        let entry = dispatcher_entry(&deck, &pane);
        let has_button = entry
            .as_ref()
            .and_then(|e| e.view.as_ref())
            .is_some_and(|v| v.revision >= 1 && !prompt_buttons(&v.messages).is_empty());
        *stored.borrow_mut() = entry;
        has_button
    });
    let entry = stored.into_inner();
    assert!(
        composed,
        "the dispatcher never had a view with a PromptButton stored within {}s.\nEntry: {entry:?}\n\
         Screen:\n{}",
        VIEW_WAIT.as_secs(),
        pane_screen(&deck, &agent)
    );
    let entry = entry.expect("composed above");
    let view = entry.view.expect("composed above");
    eprintln!(
        "fleet-view/live: view revision {} stored {:?} after the request; a refusal \
         was {}seen on the dispatcher's screen; buttons: {:?}",
        view.revision,
        started.elapsed(),
        if refusal_seen.get() { "" } else { "not " },
        prompt_buttons(&view.messages)
    );
    eprintln!("fleet-view/live: composed view: {}", view.messages);
    assert!(
        !entry.not_answering,
        "an answered request is not marked not answering"
    );
    assert_eq!(
        serde_json::to_value(&view).expect("serialize stored view")["catalog_version"],
        2,
        "the stored view must record the requested catalog version"
    );
    let item = components(&view.messages)
        .find(|component| component["component"] == "Item")
        .unwrap_or_else(|| {
            panic!(
                "repository guidance must produce an Item: {}",
                view.messages
            )
        });
    assert!(
        item["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains(&guidance_marker)),
        "the Item summary must use the unique marker from repository guidance: {item}"
    );
    assert!(
        item["recommendation"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty()),
        "the Item must recommend a next step: {item}"
    );
    let reference_id = item["reference"].as_str().expect("Item reference child id");
    let reference = components(&view.messages)
        .find(|component| component["id"] == reference_id)
        .expect("the Item names an existing reference component");
    assert_eq!(reference["component"], "DeckRef", "{reference}");
    assert_eq!(reference["kind"], "issue", "{reference}");
    assert_eq!(reference["repo"], ISSUE_REPO, "{reference}");
    assert_eq!(reference["number"], ISSUE_NUMBER, "{reference}");

    // Opening a reference is desktop-only. At this headless attach surface,
    // assert the Item's actual reference has the deck-checked title and target
    // the desktop opens; desktop/fleet-view/017 covers the visible opener.
    assert!(
        common::wait_until(CHECK_WAIT, || {
            dispatcher_entry(&deck, &pane).is_some_and(|entry| {
                let checked = serde_json::to_value(&entry.checked_refs)
                    .expect("serialize checked references");
                let fact = &checked[reference_id];
                fact["type"] == "reference"
                    && fact["repo"] == ISSUE_REPO
                    && fact["number"] == ISSUE_NUMBER
                    && fact["result"]["status"] == "checked"
                    && fact["result"]["title"] == ISSUE_TITLE
                    && fact["url"]
                        == format!("https://github.com/{ISSUE_REPO}/issues/{ISSUE_NUMBER}")
            })
        }),
        "the Item's reference never had a checked title and target: {:?}",
        dispatcher_entry(&deck, &pane).map(|entry| entry.checked_refs)
    );

    LiveFleet {
        deck,
        _scratch: scratch,
        agent,
        pane,
        sentinel_name,
        guidance_marker,
        guidance,
    }
}

/// Scenario: Open a real Haiku dispatcher in its ordinary interactive UI in a repository whose guidance asks for an Item with a unique summary marker; idle fleet listings must send it nothing.
/// Request catalog version two and check the Item, its recommendation and deck-checked issue reference, then press Delete from the current view after settling through typed delivery.
/// Claude's transcript must record the exact press with nothing appended as a user turn without inbox framing; the receipt reads delivered, the sentinel is deleted and a newer view arrives without another refresh or message.
#[spec("fleet-view/live/001")]
#[test]
fn fleet_view_live_001_real_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_claude_available());
    press_live_fleet(Launch::Direct);
}

/// Scenario: Start a real interactive Haiku dispatcher through a shell launcher with its Claude agent type explicitly declared, then request the guided version-two Item and press Delete.
/// After settling, choose Delete from the current view: the receipt must read typed and delivered, Claude's transcript must contain the exact pressed text with nothing appended as a user turn, and the sentinel must disappear before a newer view arrives.
#[spec("fleet-view/live/001")]
#[test]
fn fleet_view_live_001_launcher_dispatcher_receives_a_pressed_control_as_a_user_turn() {
    skip_unless!(common::check_claude_available());
    press_live_fleet(Launch::Script);
}

fn press_live_fleet(launch: Launch) {
    let fixture = compose_live_fleet(launch);
    let LiveFleet {
        deck,
        agent,
        pane,
        sentinel_name,
        ..
    } = &fixture;
    settle_dispatcher(deck, agent, "the initial composition");
    let view = typed::current_view(deck, pane);
    let sentinel = deck.workdir().join(sentinel_name);
    let item = components(&view.messages)
        .find(|component| component["component"] == "Item")
        .expect("the composed view has an Item");

    // Press the Delete button as the user, with its exact text.
    let (button_id, text) = prompt_buttons(&view.messages)
        .into_iter()
        .find(|(_, text)| {
            text.contains(sentinel_name.as_str())
                && text.trim_start().to_lowercase().starts_with("delete")
                && !text.contains("{/")
        })
        .unwrap_or_else(|| {
            panic!(
                "the view must offer a plain Delete {sentinel_name} button: {}",
                view.messages
            )
        });
    assert!(
        item["actions"]
            .as_array()
            .is_some_and(|actions| actions.contains(&json!(button_id))),
        "the Delete action belongs to its Item: {item}"
    );
    assert!(sentinel.is_file(), "nothing acts before the user presses");
    let request_id = format!("fleet-view-live-001-{}", std::process::id());
    let before_press = inbox_ids(deck, pane);
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetControl {
                dispatcher_pane_id: pane.clone(),
                revision: view.revision,
                // The view the press was made in; the button has no placeholder,
                // so it sends no values.
                view_id: view.view_id.clone(),
                source_component_id: button_id.clone(),
                text: text.clone(),
                values: Default::default(),
            },
        },
        Route::Typed,
        &text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");
    let expected_turn = text.clone();

    let delivered = common::wait_until(DELIVERY_WAIT, || {
        dispatcher_entry(deck, pane).is_some_and(|e| {
            e.deliveries.iter().any(|d| {
                d.request_id == request_id
                    && d.source_component_id == button_id
                    && d.text == text
                    && typed::delivered(d, delivery_id, Route::Typed)
            })
        }) && has_user_turn(deck, &expected_turn)
    });
    assert!(
        delivered,
        "the pressed control must read delivered and appear as the exact user turn within {}s: {:?}\nUser turns: {:?}",
        DELIVERY_WAIT.as_secs(),
        dispatcher_entry(deck, pane).map(|e| e.deliveries),
        claude_user_turns(deck)
    );
    assert_eq!(
        inbox_ids(deck, pane),
        before_press,
        "a typed press must not post an inbox notification"
    );

    // The observable effect: the dispatcher acted on the pressed text.
    assert!(
        common::wait_until(EFFECT_WAIT, || !sentinel.exists()),
        "the dispatcher never deleted {sentinel_name} within {}s of the pressed control.\n\
         Screen:\n{}",
        EFFECT_WAIT.as_secs(),
        pane_screen(deck, agent)
    );

    // No refresh or message is sent between the press and this check: the
    // prior user directive asks it to repaint the settled decision; delivery adds nothing.
    assert!(
        common::wait_until(REPAINT_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .is_some_and(|updated| updated.revision > view.revision)
        }),
        "after acting on the delivered Delete press, the dispatcher must send a newer view \
         within {}s without another refresh or message.\nEntry: {:?}\nScreen:\n{}",
        REPAINT_WAIT.as_secs(),
        dispatcher_entry(deck, pane),
        pane_screen(deck, agent)
    );
}

/// Scenario: Open a real interactive Haiku dispatcher and ask Fleet for catalog three after giving it a uniquely named section and acknowledgement button to design in HTML.
/// Press that page's exact instruction through the desktop's typed daemon seam; Claude's transcript must record the user turn, the delivery must read delivered, and a newer HTML page must visibly acknowledge the press in the same section.
#[spec("fleet-view/live/008")]
#[test]
fn fleet_view_live_008_real_dispatcher_designs_html_and_acknowledges_a_page_press() {
    skip_unless!(common::check_claude_available());
    let sentinel_name = unique_sentinel();
    let ids = page_id_of(&sentinel_name);
    let section_id = format!("sentinel-{ids}");
    let button_id = format!("ack-{ids}");
    let pending = format!("Awaiting acknowledgement {sentinel_name}");
    let acknowledged = format!("Acknowledged {sentinel_name}");
    let text = format!(
        "Acknowledge section {section_id} by replacing its visible status with exactly: {acknowledged}"
    );
    // No repository override supplies an HTML schema or a ready-made view:
    // the real compose request and catalog must teach the dispatcher those.
    let fixture = start_live_dispatcher(Launch::Direct, &sentinel_name, None);
    let LiveDispatcher {
        deck, agent, pane, ..
    } = &fixture;
    let directive = format!(
        "Your only pending user decision concerns the fixture file {sentinel_name}. \
         Leave that file unchanged and do not dispatch work. Reply only ready now. \
         Later the deck will ask you to compose a Fleet view: run the catalog command \
         named in that request and design a small HTML page using its guidance. \
         Include one section with id {section_id}, whose visible status is exactly \
         {pending}. In that section include a button with id {button_id}, label \
         Acknowledge, and data-fleet-prompt exactly equal to this instruction: {text}\n\
         Do not acknowledge before that instruction arrives as a user turn. \
         On that turn act on the instruction and follow the catalog's guidance \
         about acknowledging the press in the page. Preserve the section id. \
         If fleet send refuses a view, fix the stated problem and send it again."
    );
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, agent, &directive, &sentinel_name);
    settle_dispatcher(deck, agent, "the HTML page directive");

    let response = inbox::attach(
        deck,
        json!({"op":"request-fleet-view", "dispatcher_pane_id":pane,
            "force":false, "catalog_version":3}),
    );
    assert_eq!(response["ok"], true, "request catalog three: {response}");
    assert_eq!(response["fleet_view_request"]["asked"], true, "{response}");
    assert!(
        common::wait_until(REQUEST_WAIT, || {
            inbox_view::messages(deck.attach_socket_path(), pane)
                .iter()
                .any(|message| {
                    matches!(&message.from, Sender::Deck { reason } if reason == REQUEST_REASON)
                        && message.bind_agent.as_deref() == Some(agent.as_str())
                        && message.state == StateName::Acknowledged
                        && message.text.as_deref().is_some_and(|text| {
                            text.contains("dot-agent-deck fleet catalog")
                                && !text.contains("dot-agent-deck brief ")
                        })
                })
        }),
        "catalog-three compose request was not acknowledged.\nEntry: {:?}\nInbox: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        inbox_view::messages(deck.attach_socket_path(), pane),
        pane_screen(deck, agent)
    );
    let composed_at = Instant::now();
    assert!(
        common::wait_until(VIEW_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .is_some_and(|view| {
                    components(&view.messages).any(|component| component["component"] == "HtmlPage")
                })
        }),
        "Haiku did not publish an HtmlPage for catalog three.\nEntry: {:?}\nInbox: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        inbox_view::messages(deck.attach_socket_path(), pane),
        pane_screen(deck, agent)
    );
    settle_dispatcher(deck, agent, "the HTML composition");
    let view = typed::current_view(deck, pane);
    assert_eq!(view.catalog_version, 3, "{view:?}");
    let page = components(&view.messages)
        .find(|component| component["component"] == "HtmlPage")
        .expect("the composed HTML page remains shown");
    let page_id = page["id"].as_str().expect("HtmlPage id").to_owned();
    let html = page["html"].as_str().expect("HtmlPage HTML");
    eprintln!(
        "fleet-view/live/008: initial page after {:?}: {html}\nDispatcher screen:\n{}",
        composed_at.elapsed(),
        pane_screen(deck, agent)
    );
    let (_, section) = page_element(html, "section", &section_id)
        .unwrap_or_else(|| panic!("the HTML page must contain section {section_id}: {html}"));
    let visible = section_text(html, &section_id).expect("section found above");
    assert!(
        visible.contains(&pending),
        "initial visible status: {visible}\nHTML: {html}"
    );
    assert!(
        !visible.contains(&acknowledged),
        "no acknowledgement before pressing: {html}"
    );
    let (attributes, label) = page_element(section, "button", &button_id)
        .unwrap_or_else(|| panic!("section {section_id} must declare button {button_id}: {html}"));
    let exact_prompt = regex::Regex::new(&format!(
        r#"(?:^|\s)data-fleet-prompt\s*=\s*(?:"{text}"|'{text}')"#,
        text = regex::escape(&text)
    ))
    .expect("exact fixture prompt pattern");
    assert!(
        exact_prompt.is_match(attributes),
        "button must declare the exact prompt {text:?}: {html}"
    );
    assert!(
        !label.trim().is_empty(),
        "the button must have a visible label: {html}"
    );

    let before_press = inbox_ids(deck, pane);
    let request_id = format!("fleet-view-live-008-{sentinel_name}");
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetControl {
                dispatcher_pane_id: pane.clone(),
                revision: view.revision,
                view_id: view.view_id.clone(),
                // The desktop names the HtmlPage, not its inner button id.
                source_component_id: page_id.clone(),
                text: text.clone(),
                values: Default::default(),
            },
        },
        Route::Typed,
        &text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");
    let expected_turn = text.clone();
    assert!(
        common::wait_until(DELIVERY_WAIT, || {
            has_user_turn(deck, &expected_turn)
                && dispatcher_entry(deck, pane).is_some_and(|entry| {
                    entry.deliveries.iter().any(|delivery| {
                        delivery.request_id == request_id
                            && delivery.source_component_id == page_id
                            && delivery.text == text
                            && typed::delivered(delivery, delivery_id, Route::Typed)
                    })
                })
        }),
        "the HTML press must reach Haiku as the exact typed user turn and read delivered.\nEntry: {:?}\nUser turns: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        claude_user_turns(deck),
        pane_screen(deck, agent)
    );
    assert_eq!(
        inbox_ids(deck, pane),
        before_press,
        "a page press must not post inbox mail"
    );
    assert!(
        common::wait_until(VIEW_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .is_some_and(|updated| {
                    updated.revision > view.revision
                        && updated.catalog_version == 3
                        && components(&updated.messages).any(|component| {
                            component["component"] == "HtmlPage"
                                && component["html"]
                                    .as_str()
                                    .and_then(|html| section_text(html, &section_id))
                                    .is_some_and(|visible| {
                                        visible.contains(&acknowledged)
                                            && !visible.contains(&pending)
                                    })
                        })
                })
        }),
        "a newer catalog-three page must visibly acknowledge the press in section {section_id}.\nEntry: {:?}\nUser turns: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        claude_user_turns(deck),
        pane_screen(deck, agent)
    );
    let updated = typed::current_view(deck, pane);
    eprintln!(
        "fleet-view/live/008: acknowledged revision {}: {}",
        updated.revision, updated.messages
    );
    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(&sentinel_name)).expect("the sentinel remains"),
        format!("Pending decision: decide whether to keep or delete {sentinel_name}.\n"),
        "acknowledging the page must leave the fixture file unchanged"
    );
}

/// Scenario: Open a real Haiku dispatcher in its ordinary interactive UI and request a version-two Item following repository guidance, then send view feedback through typed delivery.
/// Claude's transcript must contain the user's exact feedback with nothing appended as a user turn without a Fleet message prefix or inbox notification; the receipt reads delivered and a newer Item has the requested summary while repository guidance stays unchanged.
#[spec("fleet-view/live/006")]
#[test]
fn fleet_view_live_006_real_dispatcher_revises_the_view_after_a_user_message() {
    skip_unless!(common::check_claude_available());
    let fixture = compose_live_fleet(Launch::Direct);
    let LiveFleet {
        deck,
        agent,
        pane,
        sentinel_name,
        guidance_marker,
        guidance,
        ..
    } = &fixture;
    settle_dispatcher(deck, agent, "the initial composition");
    let before_message = dispatcher_entry(deck, pane)
        .and_then(|entry| entry.view)
        .expect("the initial view remains before the message");
    let message_marker = format!("message-{sentinel_name}");
    let message_text = format!(
        "Improve this view now: include {message_marker} in the Item summary and explain \
         that the keep-or-delete decision is still pending. Keep its recommendation, issue reference \
         and the repository guidance marker. Send the revised view; store no standing preference."
    );
    let message_request_id = format!("fleet-view-live-message-{}", std::process::id());
    let before_ids = inbox_ids(deck, pane);
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: message_request_id.clone(),
            press: PressSource::FleetMessage {
                dispatcher_pane_id: pane.clone(),
                expected_agent_id: agent.clone(),
                text: message_text.clone(),
            },
        },
        Route::Typed,
        &message_text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");

    let expected_turn = message_text.clone();
    assert!(
        common::wait_until(DELIVERY_WAIT, || {
            has_user_turn(deck, &expected_turn)
                && dispatcher_entry(deck, pane).is_some_and(|entry| {
                    entry.deliveries.iter().any(|delivery| {
                        delivery.request_id == message_request_id
                            && delivery.text == message_text
                            && typed::delivered(delivery, delivery_id, Route::Typed)
                    })
                })
        }),
        "the exact feedback must reach the dispatcher as a user turn and read delivered.\nUser turns: {:?}\nScreen:\n{}",
        claude_user_turns(deck),
        pane_screen(deck, agent)
    );
    assert_eq!(
        inbox_ids(deck, pane),
        before_ids,
        "typed feedback must not post an inbox notification"
    );
    assert!(
        common::wait_until(VIEW_WAIT, || {
            dispatcher_entry(deck, pane).and_then(|entry| entry.view).is_some_and(|updated| {
                updated.revision > before_message.revision
                    && serde_json::to_value(&updated).expect("serialize updated view")["catalog_version"] == 2
                    && components(&updated.messages).any(|component| {
                        component["component"] == "Item"
                            && component["summary"].as_str().is_some_and(|summary| {
                                summary.contains(&message_marker) && summary.contains(guidance_marker.as_str())
                            })
                    })
            })
        }),
        "message must produce a newer version-two Item with the requested summary marker.\n\
         Entry: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        pane_screen(deck, agent)
    );
    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(".dot-agent-deck.toml"))
            .expect("read repository guidance after message"),
        format!("[fleet_view]\nguidance = \"\"\"{guidance}\"\"\"\n"),
        "view message must not rewrite repository guidance"
    );
}

/// The full text of `tag` element `id` in `html`, as a byte range.
fn element_span(html: &str, tag: &str, id: &str) -> Option<std::ops::Range<usize>> {
    let (attributes, body) = page_element(html, tag, id)?;
    // `page_element` slices `html`, so the offsets locate the whole element.
    let start = html[..attributes.as_ptr() as usize - html.as_ptr() as usize]
        .rfind('<')
        .expect("an element's attributes follow its `<`");
    let body_end = body.as_ptr() as usize - html.as_ptr() as usize + body.len();
    let close = html[body_end..]
        .find('>')
        .expect("the element's end tag closes");
    Some(start..body_end + close + 1)
}

/// The Bash commands Claude ran, from its own transcripts.
fn claude_bash_commands(deck: &TuiDeck) -> Vec<String> {
    let mut commands = Vec::new();
    let mut dirs = vec![deck.home_dir().join(".claude/projects")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                    let Ok(entry) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    for part in entry["message"]["content"].as_array().into_iter().flatten() {
                        if part["type"] == "tool_use"
                            && part["name"] == "Bash"
                            && let Some(command) = part["input"]["command"].as_str()
                        {
                            commands.push(command.to_owned());
                        }
                    }
                }
            }
        }
    }
    commands
}

/// The HTML of the one `HtmlPage` in a stored view, with its component id.
fn html_page(messages: &Value) -> Option<(String, String)> {
    components(messages)
        .find(|component| component["component"] == "HtmlPage")
        .and_then(|page| {
            Some((
                page["id"].as_str()?.to_owned(),
                page["html"].as_str()?.to_owned(),
            ))
        })
}

/// The page button `id` as the user sees and presses it: its label and prompt.
fn page_button(html: &str, id: &str) -> Option<typed::PageButton> {
    typed::page_buttons(html)
        .into_iter()
        .find(|button| button.id == id)
}

/// Scenario: Open a real interactive Haiku dispatcher, ask Fleet for catalog three and have it design an HTML page with two uniquely named sections, the second holding an acknowledgement button.
/// Press that button through the desktop's typed seam: the dispatcher answers with a section update by id (`fleet send --sections`), so the deck holds a new revision where only the pressed section changed and the rest of the page is byte-identical.
#[spec("fleet-view/live/009")]
#[test]
fn fleet_view_live_009_real_dispatcher_answers_a_press_by_section() {
    skip_unless!(common::check_claude_available());
    let sentinel_name = unique_sentinel();
    let ids = page_id_of(&sentinel_name);
    let other_id = format!("context-{ids}");
    let section_id = format!("sentinel-{ids}");
    let button_id = format!("ack-{ids}");
    let context = format!("Context {sentinel_name} stays as it is");
    let pending = format!("Awaiting acknowledgement {sentinel_name}");
    let acknowledged = format!("Acknowledged {sentinel_name}");
    let text = format!(
        "Acknowledge section {section_id} by replacing its visible status with exactly: {acknowledged}"
    );
    let fixture = start_live_dispatcher(Launch::Direct, &sentinel_name, None);
    let LiveDispatcher {
        deck, agent, pane, ..
    } = &fixture;
    let directive = format!(
        "Your only pending user decision concerns the fixture file {sentinel_name}. \
         Leave that file unchanged and do not dispatch work. Reply only ready now. \
         Later the deck will ask you to compose a Fleet view: run the catalog command \
         named in that request and design a small HTML page using its guidance. \
         The page has exactly two sections. The first has id {other_id} and its visible \
         text is exactly {context}. The second has id {section_id}, whose visible status \
         is exactly {pending}; in it include a button with id {button_id}, label \
         Acknowledge, and data-fleet-prompt exactly equal to this instruction: {text}\n\
         Do not acknowledge before that instruction arrives as a user turn. \
         On that exact user turn update only that section with fleet send --sections, \
         changing its status and keeping its id and button unchanged. \
         If fleet send refuses something, fix the stated problem and send it again."
    );
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, agent, &directive, &sentinel_name);
    settle_dispatcher(deck, agent, "the two-section page directive");

    let response = inbox::attach(
        deck,
        json!({"op":"request-fleet-view", "dispatcher_pane_id":pane,
            "force":false, "catalog_version":3}),
    );
    assert_eq!(response["ok"], true, "request catalog three: {response}");
    assert_eq!(response["fleet_view_request"]["asked"], true, "{response}");
    assert!(
        common::wait_until(VIEW_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .and_then(|view| html_page(&view.messages))
                .is_some_and(|(_, html)| {
                    page_element(&html, "section", &other_id).is_some()
                        && page_element(&html, "section", &section_id).is_some()
                })
        }),
        "Haiku did not publish a catalog-three page with both sections.\nEntry: {:?}\nInbox: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        inbox_view::messages(deck.attach_socket_path(), pane),
        pane_screen(deck, agent)
    );
    settle_dispatcher(deck, agent, "the two-section composition");
    let view = typed::current_view(deck, pane);
    assert_eq!(view.catalog_version, 3, "{view:?}");
    let (page_id, html) = html_page(&view.messages).expect("the page remains shown");
    eprintln!("fleet-view/live/009: initial page: {html}");
    let visible = section_text(&html, &section_id).expect("section found above");
    assert!(
        visible.contains(&pending) && !visible.contains(&acknowledged),
        "initial visible status: {visible}\nHTML: {html}"
    );
    assert!(
        section_text(&html, &other_id).is_some_and(|other| other.contains(&context)),
        "the other section shows its text: {html}"
    );
    let (_, section) = page_element(&html, "section", &section_id).expect("section found above");
    let (attributes, _) = page_element(section, "button", &button_id)
        .unwrap_or_else(|| panic!("section {section_id} must declare button {button_id}: {html}"));
    assert!(
        attributes.contains("data-fleet-prompt"),
        "the button carries a page prompt: {html}"
    );
    let span = element_span(&html, "section", &section_id).expect("section found above");
    let (before_section, after_section) = (&html[..span.start], &html[span.end..]);
    let sections_sent_before = claude_bash_commands(deck)
        .iter()
        .filter(|command| command.contains("fleet send --sections"))
        .count();

    let request_id = format!("fleet-view-live-009-{sentinel_name}");
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetControl {
                dispatcher_pane_id: pane.clone(),
                revision: view.revision,
                view_id: view.view_id.clone(),
                source_component_id: page_id.clone(),
                text: text.clone(),
                values: Default::default(),
            },
        },
        Route::Typed,
        &text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");
    assert!(
        common::wait_until(DELIVERY_WAIT, || {
            dispatcher_entry(deck, pane).is_some_and(|entry| {
                entry.deliveries.iter().any(|delivery| {
                    delivery.request_id == request_id
                        && typed::delivered(delivery, delivery_id, Route::Typed)
                })
            })
        }),
        "the page press must read delivered.\nEntry: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        pane_screen(deck, agent)
    );
    let acknowledged_in_section = |messages: &Value| {
        html_page(messages)
            .and_then(|(_, html)| section_text(&html, &section_id))
            .is_some_and(|visible| visible.contains(&acknowledged) && !visible.contains(&pending))
    };
    assert!(
        common::wait_until(REPAINT_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .is_some_and(|updated| {
                    updated.revision > view.revision && acknowledged_in_section(&updated.messages)
                })
        }),
        "a newer page must acknowledge the press in section {section_id}.\nEntry: {:?}\nBash: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        claude_bash_commands(deck),
        pane_screen(deck, agent)
    );
    let updated = typed::current_view(deck, pane);
    let (_, merged) = html_page(&updated.messages).expect("the page remains shown");
    eprintln!(
        "fleet-view/live/009: revision {} after the press: {merged}",
        updated.revision
    );
    // Claude writes its transcript after the command has run, so the deck
    // can hold the new revision before the transcript names its command.
    let sections_sent = || {
        claude_bash_commands(deck)
            .iter()
            .filter(|command| command.contains("fleet send --sections"))
            .count()
    };
    assert!(
        common::wait_until(TRANSCRIPT_WAIT, || sections_sent() > sections_sent_before),
        "the dispatcher must answer the press with a section update by id, not a whole page.\nBash: {:?}",
        claude_bash_commands(deck)
    );
    let new_span = element_span(&merged, "section", &section_id)
        .unwrap_or_else(|| panic!("the pressed section keeps its id: {merged}"));
    assert_eq!(
        (&merged[..new_span.start], &merged[new_span.end..]),
        (before_section, after_section),
        "everything outside the pressed section is byte-identical"
    );

    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(&sentinel_name)).expect("the sentinel remains"),
        format!("Pending decision: decide whether to keep or delete {sentinel_name}.\n"),
        "answering the page must leave the fixture file unchanged"
    );
}

/// One view the deck stored after a press, in the order they arrived.
struct StoredAfterPress {
    revision: u64,
    after: Duration,
    /// Stored while the pressed work had not finished.
    before_result: bool,
    html: String,
}

/// The visible text of section `section_id` without the button's own.
fn text_beside_button(html: &str, section_id: &str, button_id: &str) -> Option<String> {
    let mut html = html.to_owned();
    if let Some(button) = element_span(&html, "button", button_id) {
        html.replace_range(button, "");
    }
    section_text(&html, section_id)
}

/// Scenario: Open a real interactive Haiku dispatcher, ask Fleet for catalog three and have it design an HTML page with one section holding a button whose own instruction explicitly requests progress, runs a half-minute script and reports the file it writes.
/// Press that button through the desktop's typed seam and watch the stored page until the dispatcher is idle: before the script's file exists, the pressed section already says something new beside the button, and the button itself keeps its id, label and prompt in every page stored until then. A page sent after the work may drop it.
#[spec("fleet-view/live/010")]
#[test]
fn fleet_view_live_010_real_dispatcher_reports_progress_beside_the_pressed_button() {
    skip_unless!(common::check_claude_available());
    let sentinel_name = unique_sentinel();
    let tag = sentinel_name.trim_end_matches(".txt").to_owned();
    let section_id = format!("check-{tag}");
    let button_id = format!("run-{tag}");
    let script_name = format!("release-check-{tag}.sh");
    let result_name = format!("release-check-{tag}.result");
    // Progress is part of the user-visible instruction itself, never a delivery suffix.
    let text = format!(
        "Before running sh {script_name}, send the section {section_id} with a Working on check \
         line beside this button, preserving its id, label and prompt exactly. Then run sh \
         {script_name} in this directory, which takes about half a minute, read {result_name}, \
         and send that section with the result using fleet send --sections. Keep this button \
         unchanged until the result exists."
    );
    let fixture = start_live_dispatcher(Launch::Direct, &sentinel_name, None);
    let LiveDispatcher {
        deck, agent, pane, ..
    } = &fixture;
    let result_file = deck.workdir().join(&result_name);
    std::fs::write(
        deck.workdir().join(&script_name),
        format!(
            "#!/bin/sh\nsleep 25\nprintf 'Release check {tag}: 14 of 14 steps passed\\n' > {result_name}\n"
        ),
    )
    .expect("write the release check");
    let directive = format!(
        "Do not run anything now, and do not dispatch any work, now or later: carry out what I \
         ask yourself. Reply only ready now. Later the deck will ask you to compose a Fleet \
         view: run the catalog command named in that request and design a small HTML page using \
         its guidance. The page has exactly one section, with id {section_id}. It shows the \
         heading Release check {tag} and a button with id {button_id}, label Run check, and \
         data-fleet-prompt exactly equal to this instruction: {text}\n\
         Do not act on that instruction before it arrives as a user turn."
    );
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, agent, &directive, &tag);
    settle_dispatcher(deck, agent, "the one-button page directive");

    let response = inbox::attach(
        deck,
        json!({"op":"request-fleet-view", "dispatcher_pane_id":pane,
            "force":false, "catalog_version":3}),
    );
    assert_eq!(response["ok"], true, "request catalog three: {response}");
    assert_eq!(response["fleet_view_request"]["asked"], true, "{response}");
    assert!(
        common::wait_until(VIEW_WAIT, || {
            dispatcher_entry(deck, pane)
                .and_then(|entry| entry.view)
                .and_then(|view| html_page(&view.messages))
                .is_some_and(|(_, html)| page_button(&html, &button_id).is_some())
        }),
        "Haiku did not publish a catalog-three page with the button.\nEntry: {:?}\nInbox: {:?}\nScreen:\n{}",
        dispatcher_entry(deck, pane),
        inbox_view::messages(deck.attach_socket_path(), pane),
        pane_screen(deck, agent)
    );
    settle_dispatcher(deck, agent, "the one-button composition");
    let view = typed::current_view(deck, pane);
    let (page_id, html) = html_page(&view.messages).expect("the page remains shown");
    eprintln!("fleet-view/live/010: initial page: {html}");
    let pressed = page_button(&html, &button_id).expect("the button remains shown");
    assert_eq!(
        pressed.prompt, text,
        "the button carries the exact instruction: {html}"
    );
    let beside_before = text_beside_button(&html, &section_id, &button_id)
        .unwrap_or_else(|| panic!("the page must have section {section_id}: {html}"));
    assert!(
        !result_file.exists(),
        "nothing runs before the user presses"
    );

    let request_id = format!("fleet-view-live-010-{tag}");
    let pressed_at = Instant::now();
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetControl {
                dispatcher_pane_id: pane.clone(),
                revision: view.revision,
                view_id: view.view_id.clone(),
                source_component_id: page_id,
                text: text.clone(),
                values: Default::default(),
            },
        },
        Route::Typed,
        &text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");

    // Keep every page the deck stores until the work is done and the
    // dispatcher has stayed idle.
    let seen = std::cell::RefCell::new(Vec::<StoredAfterPress>::new());
    let idle_since = std::cell::Cell::new(None::<Instant>);
    let finished = common::wait_until(WORK_WAIT, || {
        let Some(entry) = dispatcher_entry(deck, pane) else {
            return false;
        };
        // Read after the listing, so a page listed while the file is missing
        // was stored before the work finished.
        let result_exists = result_file.exists();
        let mut stored = seen.borrow_mut();
        if let Some(now_shown) = &entry.view
            && now_shown.revision > stored.last().map_or(view.revision, |last| last.revision)
        {
            stored.push(StoredAfterPress {
                revision: now_shown.revision,
                after: pressed_at.elapsed(),
                before_result: !result_exists,
                html: html_page(&now_shown.messages)
                    .map(|(_, html)| html)
                    .unwrap_or_default(),
            });
        }
        let delivered = entry.deliveries.iter().any(|delivery| {
            delivery.request_id == request_id
                && typed::delivered(delivery, delivery_id, Route::Typed)
        });
        if !(delivered && result_exists && entry.status == "idle") {
            idle_since.set(None);
            return false;
        }
        let since = idle_since.get().unwrap_or_else(Instant::now);
        idle_since.set(Some(since));
        since.elapsed() >= IDLE_QUIET
    });
    let stored = seen.into_inner();

    let button_kept =
        |page: &StoredAfterPress| page_button(&page.html, &button_id).as_ref() == Some(&pressed);
    let reports_progress = |page: &StoredAfterPress| {
        page.before_result
            && text_beside_button(&page.html, &section_id, &button_id)
                .is_some_and(|beside| beside != beside_before)
    };
    let commands: Vec<String> = claude_bash_commands(deck)
        .into_iter()
        .filter(|command| command.contains("fleet send"))
        .collect();
    eprintln!("fleet-view/live/010: beside the button before the press: {beside_before:?}");
    for page in &stored {
        eprintln!(
            "fleet-view/live/010: revision {} {:.1?} after the press, {} the result; button kept: {}; beside the button: {:?}\n  section: {}",
            page.revision,
            page.after,
            if page.before_result {
                "before"
            } else {
                "after"
            },
            button_kept(page),
            text_beside_button(&page.html, &section_id, &button_id),
            element_span(&page.html, "section", &section_id)
                .map_or("(missing)", |span| &page.html[span]),
        );
    }
    eprintln!(
        "fleet-view/live/010: (a) progress before the result: {}; (b) button kept in all {} revisions before the result: {}; (c) result written: {}\n  sends: {commands:#?}",
        stored.iter().any(reports_progress),
        stored.iter().filter(|page| page.before_result).count(),
        stored
            .iter()
            .filter(|page| page.before_result)
            .all(button_kept),
        result_file.exists(),
    );

    assert!(
        finished,
        "the dispatcher must finish the pressed work and go idle within {}s.\nEntry: {:?}\nScreen:\n{}",
        WORK_WAIT.as_secs(),
        dispatcher_entry(deck, pane),
        pane_screen(deck, agent)
    );
    assert!(
        stored
            .iter()
            .map(|page| page.revision)
            .eq((view.revision + 1..).take(stored.len())),
        "the test must see every page the deck stored, not skip one"
    );
    assert!(
        stored.iter().any(reports_progress),
        "the pressed section must say something new beside the button before the work is done.\nScreen:\n{}",
        pane_screen(deck, agent)
    );
    // The deck draws the press's state on the button while the work runs. Once
    // it is done the dispatcher may change or remove the button: a merged pull
    // request has nothing left to merge.
    for page in stored.iter().filter(|page| page.before_result) {
        assert!(
            button_kept(page),
            "revision {}, stored while the work was running, must leave the pressed button as it was, {pressed:?}: {}",
            page.revision,
            page.html
        );
    }
}
