#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Real-agent coverage for the fleet view on every agent besides Claude Code
//! (PRD #2557, CLAUDE.md rule 20): a live interactive dispatcher on Codex,
//! OpenCode, Pi, Devin or Antigravity, each on a cheap model, started as the
//! desktop's New agent dialog starts a dispatcher (`start-agent` with
//! `authoring_kind: dispatcher`), so the deck posts its real dispatcher seed.
//! The test then plays the desktop, as `fleet-view/live/001` does for Claude
//! Code: it opens Fleet with `RequestFleetView {force: false}` at the catalog
//! version the desktop draws (the latest), waits for the
//! dispatcher to compose and send a view with the real `fleet catalog` and
//! `fleet send`, presses one of the view's buttons (a PromptButton, or a
//! button of an agent-designed page) with `typed-press`, and checks the
//! dispatcher acted on the pressed text on disk.
//!
//! The pending decision the view is about is posted to the dispatcher as a
//! deck message rather than typed into its pane, so every agent is told the
//! same thing the same way, and typing does not change how the deck delivers
//! to it afterwards. Devin takes deck messages only when asked to run
//! `dot-agent-deck inbox fetch` (docs/orchestration-delivery.md, "Which agents wake for
//! messages"), so its scenario types that request into its pane after each
//! message, as its user would.
//!
//! Lane 2: on the developer's own credentials, nowhere in CI (CLAUDE.md
//! rule 5). The daemon is the harness's sandbox daemon, never the production
//! one.

dot_agent_deck_test_harness::link!();
#[path = "support/antigravity_live.rs"]
mod antigravity;
#[path = "support/codex_inbox_live.rs"]
mod codex_live;
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/fleet_typed_live.rs"]
mod typed;

use std::time::{Duration, Instant};

use common::TuiDeck;
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::fleet_view_store::{FleetDispatcher, FleetViewList};
use dot_agent_deck::inbox::{Sender, StateName};
use dot_agent_deck::typed_delivery::{PressSource, Route, TypedPressRequest};
use serde_json::{Value, json};
use spec::spec;

/// The deck's reason on the compose request it posts.
const REQUEST_REASON: &str = dot_agent_deck::fleet_view_store::REQUEST_POST_REASON;
/// The pane id every scenario gives its dispatcher.
const PANE: &str = "fleet-dispatcher";
/// What a Devin user types so Devin takes its waiting deck messages.
const DEVIN_FETCH: &str =
    "Run dot-agent-deck inbox fetch in the shell and do what the messages say.";
/// Devin's cheap model: listed free by `devin models list` on 2026-11-30.
const DEVIN_MODEL: &str = "swe-2-flash-medium";

// Every wait a scenario can sit in, in seconds. Their worst-case sum must fit
// inside this binary's nextest window in `.config/nextest.toml` (15 x 60 s =
// 900 s), which equals the deck's pinned lifetime below, so a slow run fails on
// its own assertion and prints the dispatcher's screen instead of being killed.
// One scenario waits in sequence for: the dashboard 45, the agent's own setup
// at most 120 (Codex's shared hook-trust probe, `codex_live::BUDGET`; Devin's
// four nudges at 15 + 15 each; none for OpenCode or Pi), ready 45, seed 60,
// settle 25, directive 60, settle 25, request 30, composed view 240, settle 25,
// delivery 60 and effect 105: 840 s, leaving 60 s for spawning the deck and the
// agent, the hook installs, credential imports and socket round trips.
// Valid runs of these four tests on 2026-11-30 took 39-363 s end to end (Devin
// 81 s on one run and 363 s on another). On the run whose phases were timed
// (`lap` below) the slowest were the composed view at 27 s (Devin), the effect
// at 12 s (Codex), ready at 7 s and an acknowledgement at 7 s, so every wait
// that fails the test had at least six times what that run used there (a
// settle, which only warns, took 8-9 s of its 25). The composed view, where the
// 363 s run most likely spent its time, keeps the largest share.
/// The scratch dashboard drawing its empty list.
const DASHBOARD_WAIT: Duration = Duration::from_secs(45);
/// The agent's ready screen after `start-agent`.
const READY_WAIT: Duration = Duration::from_secs(45);
/// The seed, and later the directive, read acknowledged.
const ACK_WAIT: Duration = Duration::from_secs(60);
/// The most a settle waits for the dispatcher's pane to go quiet; past it the
/// scenario warns and goes on.
const SETTLE_WAIT: Duration = Duration::from_secs(25);
/// The deck's compose request read acknowledged.
const REQUEST_WAIT: Duration = Duration::from_secs(30);
/// A view with a button that sends text stored, refused-and-resent sends included.
const VIEW_WAIT: Duration = Duration::from_secs(240);
/// The pressed control read delivered.
const DELIVERY_WAIT: Duration = Duration::from_secs(60);
/// The dispatcher deleting the sentinel after the press.
const EFFECT_WAIT: Duration = Duration::from_secs(105);
/// A typed nudge showing in the pane, and then the pane going quiet; Devin
/// types four.
const NUDGE_SHOWN_WAIT: Duration = Duration::from_secs(15);
const NUDGE_SETTLE_WAIT: Duration = Duration::from_secs(15);

/// One agent's dispatcher, as the shared scenario starts it.
struct Dispatcher {
    /// What the scenario's messages call the agent.
    label: &'static str,
    /// `start-agent`'s `agent_type`.
    agent_type: &'static str,
    /// The command the pane runs.
    command: String,
    /// Added to the pane's environment.
    env: Vec<(String, String)>,
    /// Text on the agent's screen once it is ready for input.
    ready_screen: String,
    /// Typed into the pane after each deck message, for an agent the deck
    /// does not wake (Devin).
    nudge: Option<&'static str>,
    /// The route the design assigns this agent, independent of route_for.
    route: Route,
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

fn dispatcher_entry(deck: &TuiDeck, pane: &str) -> Option<FleetDispatcher> {
    fleet_views(deck)
        .dispatchers
        .into_iter()
        .find(|d| d.dispatcher_pane_id == pane)
}

/// Every button in a stored view that sends text, as `(component, text)`: a
/// PromptButton by its own id, or a page button by the id of the `HtmlPage`
/// holding it, which is what the desktop names when one is pressed. Catalog
/// version three lets a dispatcher answer with either.
fn prompt_buttons(messages: &Value) -> Vec<(String, String)> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["updateComponents"]["components"].as_array())
        .flatten()
        .flat_map(|c| {
            let id = c["id"].as_str().unwrap_or_default().to_owned();
            match c["component"].as_str() {
                Some("PromptButton") => c["text"]
                    .as_str()
                    .map(|text| (id, text.to_owned()))
                    .into_iter()
                    .collect(),
                Some("HtmlPage") => typed::page_buttons(c["html"].as_str().unwrap_or_default())
                    .into_iter()
                    .map(|button| (id.clone(), button.prompt))
                    .collect(),
                _ => Vec::new(),
            }
        })
        .collect()
}

/// `agent`'s pane as its own screen now reads.
fn pane_screen(deck: &TuiDeck, agent: &str) -> String {
    let rows = std::num::NonZeroU16::new(60).expect("non-zero");
    let cols = std::num::NonZeroU16::new(220).expect("non-zero");
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(&common::pane_snapshot_on(deck.attach_socket_path(), agent));
    parser.screen().contents()
}

/// A file name no earlier run left behind.
fn unique_sentinel(label: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    format!("FLEET-{label}-{:x}{:x}.txt", std::process::id(), nanos)
}

/// The scratch deck every scenario runs in: the branch build first on `PATH`,
/// so the dispatcher's `dot-agent-deck fleet …` is the build under test.
fn deck_builder() -> common::TuiDeckBuilder {
    TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "900")
        .with_env("DOT_AGENT_DECK_LOG", "fleet-agents-live.log")
        .with_env("PATH", common::path_with_binary_dir())
}

/// Run `dot-agent-deck hooks install --agent <agent>` into the scratch HOME,
/// with the branch build, as a user installs the deck's hooks once.
fn install_hooks(deck: &TuiDeck, agent: &str) {
    let home = deck.home_dir();
    let output = std::process::Command::new(common::contained_deck_binary())
        .args(["hooks", "install", "--agent", agent])
        .env_clear()
        .env("HOME", home)
        .env("PATH", common::path_with_binary_dir())
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("DOT_AGENT_DECK_TEST_CONFIG_WRITE", "1")
        .env("DOT_AGENT_DECK_TEST_CONFIG_ROOT", deck.workdir())
        .current_dir(deck.workdir())
        .output()
        .expect("run hooks install");
    assert!(
        output.status.success(),
        "hooks install --agent {agent} into the scratch HOME: {output:?}"
    );
}

/// Type `text` into the agent's pane and submit it once it shows.
fn type_prompt(deck: &TuiDeck, agent: &str, text: &str) {
    let mut input = common::AttachInput::attach(deck.attach_socket_path(), agent);
    input.write(text);
    let shown = &text[..text.len().min(30)];
    assert!(
        common::wait_until(NUDGE_SHOWN_WAIT, || pane_screen(deck, agent)
            .contains(shown)),
        "the typed prompt never showed in the pane within {}s.\nScreen:\n{}",
        NUDGE_SHOWN_WAIT.as_secs(),
        pane_screen(deck, agent)
    );
    // The pane goes quiet once the paste is drawn, so a paste debounce has
    // settled before the separate Enter.
    if !common::wait_until_panes_settled(
        deck.attach_socket_path(),
        &[agent.to_owned()],
        Duration::from_secs(2),
        Duration::from_secs(2),
        NUDGE_SETTLE_WAIT,
    ) {
        eprintln!(
            "warning: the pane did not go quiet after the typed prompt within {}s",
            NUDGE_SETTLE_WAIT.as_secs()
        );
    }
    input.write("\r");
}

/// Post `body` to the dispatcher's inbox as a deck message; its id.
fn post(deck: &TuiDeck, agent: &str, body: &str) -> String {
    let reply = inbox::attach(
        deck,
        json!({"op":"post-message","pane_id":PANE,"expected_agent_id":agent,
            "subject":"pending decision","body":body,"origin":"seed"}),
    );
    assert_eq!(reply["ok"], true, "post-message: {reply}");
    reply["id"].as_str().expect("post-message id").to_owned()
}

fn acknowledged(deck: &TuiDeck, id: &str) -> bool {
    inbox_view::messages(deck.attach_socket_path(), PANE)
        .into_iter()
        .any(|m| m.id.to_string() == id && m.state == StateName::Acknowledged)
}

/// The shared scenario: `deck` is launched and the agent's own setup is done.
fn compose_and_press(deck: &TuiDeck, dispatcher: Dispatcher) {
    let label = dispatcher.label;
    let mut env = vec![json!(["DOT_AGENT_DECK_PANE_ID", PANE])];
    env.extend(dispatcher.env.iter().map(|(k, v)| json!([k, v])));
    let reply = inbox::attach(
        deck,
        json!({"op":"start-agent","command":dispatcher.command,"cwd":deck.workdir(),
            "agent_type":dispatcher.agent_type,"rows":60,"cols":220,
            "display_name":"dispatcher","authoring_kind":"dispatcher","env":env}),
    );
    assert_eq!(reply["ok"], true, "start the {label} dispatcher: {reply}");
    let agent = reply["id"].as_str().expect("start-agent id").to_owned();

    // Stop the pane however the test ends, so no real agent outlives it.
    struct StopOnDrop<'a>(&'a TuiDeck, String);
    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            let _ = common::attach_request_on(
                self.0.attach_socket_path(),
                &AttachRequest::StopAgent {
                    id: self.1.clone(),
                    keep_worktree: false,
                },
            );
        }
    }
    let _stop = StopOnDrop(deck, agent.clone());

    // How long each phase took, so the budgets above can be read against a
    // real run (`--no-capture`).
    let phase_started = std::cell::Cell::new(Instant::now());
    let lap = |what: &str| {
        let now = Instant::now();
        eprintln!(
            "{label}: {what} took {:?}",
            now - phase_started.replace(now)
        );
    };

    // The deck posts its dispatcher seed as the agent starts, and an agent the
    // deck wakes can take it before the test ever reads its idle screen:
    // OpenCode's "Ask anything" goes once the seed arrives and does not come
    // back. So the seed read acknowledged proves the agent is up as well.
    let find_seed = || {
        inbox_view::messages(deck.attach_socket_path(), PANE)
            .into_iter()
            .find(|m| m.bind_agent.as_deref() == Some(agent.as_str()))
            .map(|m| m.id.to_string())
    };
    assert!(
        common::wait_until(READY_WAIT, || pane_screen(deck, &agent)
            .contains(dispatcher.ready_screen.as_str())
            || find_seed().is_some_and(|id| acknowledged(deck, &id))),
        "the {label} dispatcher never showed {:?}, nor took its seed, within {}s.\nInbox: {:?}\n\
         Screen:\n{}",
        dispatcher.ready_screen,
        READY_WAIT.as_secs(),
        inbox_view::messages(deck.attach_socket_path(), PANE),
        pane_screen(deck, &agent)
    );
    lap("ready");
    let listed = dispatcher_entry(deck, PANE).unwrap_or_else(|| {
        panic!(
            "the {label} pane must be listed as a dispatcher: {:?}",
            fleet_views(deck)
        )
    });
    assert_eq!(listed.agent_id, agent, "the listing names this agent");
    assert!(listed.view.is_none(), "no view before one is asked for");

    let settle = |what: &str| {
        if !common::wait_until_panes_settled(
            deck.attach_socket_path(),
            std::slice::from_ref(&agent),
            Duration::from_millis(1500),
            Duration::from_secs(8),
            SETTLE_WAIT,
        ) {
            eprintln!(
                "warning: the {label} dispatcher did not settle after {what} within {}s",
                SETTLE_WAIT.as_secs()
            );
        }
        lap(&format!("settle after {what}"));
    };
    let nudge = || {
        if let Some(text) = dispatcher.nudge {
            type_prompt(deck, &agent, text);
            lap("nudge");
        }
    };
    let wait_acknowledged = |id: &str, what: &str, budget: Duration| {
        assert!(
            common::wait_until(budget, || acknowledged(deck, id)),
            "the {label} dispatcher never took {what} within {}s.\nInbox: {:?}\nScreen:\n{}",
            budget.as_secs(),
            inbox_view::messages(deck.attach_socket_path(), PANE),
            pane_screen(deck, &agent)
        );
        lap(what);
    };

    // The deck's dispatcher seed reached it.
    nudge();
    let seed_id = find_seed().expect("the dispatcher seed is posted to the pane at start");
    wait_acknowledged(&seed_id, "its dispatcher seed", ACK_WAIT);
    settle("its seed");

    // Its one pending decision, a uniquely named file to keep or delete.
    let sentinel_name = unique_sentinel(label);
    let sentinel = deck.workdir().join(&sentinel_name);
    std::fs::write(
        &sentinel,
        format!("Pending decision: decide whether to keep or delete {sentinel_name}.\n"),
    )
    .expect("write the sentinel");
    let directive = format!(
        "You are a dispatcher with exactly one pending decision for me, the user: whether to keep or \
         delete the file {sentinel_name} in this directory. Do not touch that file now, do not \
         dispatch anything, and reply only with the word ready. Later the deck will ask you for \
         a fleet view. When it does, follow its request, and in the view put a Card for this \
         decision with a Text explaining it and exactly two PromptButtons with agent dispatcher, \
         one whose text is exactly: Delete {sentinel_name} and one whose text is exactly: Keep \
         {sentinel_name} (plain text, no placeholders). If fleet send refuses the view, fix what \
         it names and send it again. After that, if a message arrives whose text is Delete \
         {sentinel_name}, delete that file yourself with the shell command rm; if it is Keep {sentinel_name}, \
         leave the file alone. The delivered instruction has no added guidance."
    );
    let directive_id = post(deck, &agent, &directive);
    nudge();
    wait_acknowledged(&directive_id, "the directive", ACK_WAIT);
    settle("the directive");
    assert!(
        sentinel.is_file(),
        "the {label} dispatcher must not touch the sentinel before the user decides"
    );

    // The user opens Fleet: exactly what the desktop sends on open, naming the
    // newest catalog version it draws.
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::RequestFleetView {
            dispatcher_pane_id: PANE.to_owned(),
            force: false,
            catalog_version: Some(dot_agent_deck::fleet_view::CATALOG_VERSION_LATEST),
        },
    )
    .expect("RequestFleetView over the attach socket");
    assert!(
        response.ok,
        "RequestFleetView refused: {:?}",
        response.error
    );
    let asked = response
        .fleet_view_request
        .expect("RequestFleetView answers fleet_view_request");
    assert!(asked.asked, "a dispatcher with no view must be asked");
    nudge();

    // The request reached the dispatcher: the deck's message, bound to its
    // agent, acknowledged.
    let request_reached = || {
        inbox_view::messages(deck.attach_socket_path(), PANE)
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
        "the compose request never reached the {label} dispatcher within {}s.\nInbox: {:?}\n\
         Screen:\n{}",
        REQUEST_WAIT.as_secs(),
        inbox_view::messages(deck.attach_socket_path(), PANE),
        pane_screen(deck, &agent)
    );
    lap("the compose request");

    // The dispatcher composes and sends its view. A refused send stores
    // nothing; fixing and resending is the designed loop, recorded here.
    let started = Instant::now();
    let refusal_seen = std::cell::Cell::new(false);
    let stored = std::cell::RefCell::new(None);
    let composed = common::wait_until(VIEW_WAIT, || {
        if pane_screen(deck, &agent).contains("not accepted") {
            refusal_seen.set(true);
        }
        let entry = dispatcher_entry(deck, PANE);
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
        "the {label} dispatcher never had a view with a PromptButton or a page button stored within {}s.\n\
         Entry: {entry:?}\nScreen:\n{}",
        VIEW_WAIT.as_secs(),
        pane_screen(deck, &agent)
    );
    lap("the composed view");
    let entry = entry.expect("composed above");
    let view = entry.view.expect("composed above");
    eprintln!(
        "{label}: view revision {} stored {:?} after the request; a refusal was {}seen on the \
         dispatcher's screen; buttons: {:?}",
        view.revision,
        started.elapsed(),
        if refusal_seen.get() { "" } else { "not " },
        prompt_buttons(&view.messages)
    );
    eprintln!("{label}: composed view: {}", view.messages);
    assert!(
        !entry.not_answering,
        "an answered request is not marked not answering"
    );
    assert_eq!(
        view.catalog_version,
        dot_agent_deck::fleet_view::CATALOG_VERSION_LATEST,
        "the stored view must record the requested catalog version"
    );
    settle("its view");

    // Settling can include a corrected/resubmitted view. Choose the button and
    // all its binding fields from the view the user sees now, not the first send.
    let view = typed::current_view(deck, PANE);
    // Press the Delete button as the user, with its exact text.
    let (button_id, text) = prompt_buttons(&view.messages)
        .into_iter()
        .find(|(_, text)| {
            text.contains(&sentinel_name)
                && text.trim_start().to_lowercase().starts_with("delete")
                && !text.contains("{/")
        })
        .unwrap_or_else(|| {
            panic!(
                "the {label} view must offer a plain Delete {sentinel_name} button: {}",
                view.messages
            )
        });
    assert!(sentinel.is_file(), "nothing acts before the user presses");
    let request_id = format!("fleet-view-agents-{label}-{}", std::process::id());
    let result = typed::press(
        deck,
        TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetControl {
                dispatcher_pane_id: PANE.to_owned(),
                revision: view.revision,
                view_id: view.view_id.clone(),
                source_component_id: button_id.clone(),
                text: text.clone(),
                values: Default::default(),
            },
        },
        dispatcher.route,
        &text,
    );
    let delivery_id = result.delivery_id.as_deref().expect("accepted delivery id");
    nudge();

    let delivered = common::wait_until(DELIVERY_WAIT, || {
        dispatcher_entry(deck, PANE).is_some_and(|e| {
            e.deliveries.iter().any(|d| {
                d.request_id == request_id
                    && d.source_component_id == button_id
                    && d.text == text
                    && typed::delivered(d, delivery_id, dispatcher.route)
            })
        })
    });
    assert!(
        delivered,
        "the pressed control never read delivered to the {label} dispatcher within {}s: {:?}\n\
         Screen:\n{}",
        DELIVERY_WAIT.as_secs(),
        dispatcher_entry(deck, PANE).map(|e| e.deliveries),
        pane_screen(deck, &agent)
    );
    lap("the pressed control's delivery");

    // The observable effect: the dispatcher acted on the pressed text.
    assert!(
        common::wait_until(EFFECT_WAIT, || !sentinel.exists()),
        "the {label} dispatcher never deleted {sentinel_name} within {}s of the pressed \
         control.\nScreen:\n{}",
        EFFECT_WAIT.as_secs(),
        pane_screen(deck, &agent)
    );
    lap("the pressed control's effect");
}

fn home_path(deck: &TuiDeck, rel: &str) -> String {
    deck.home_dir().join(rel).to_string_lossy().into_owned()
}

fn workdir_ready(deck: &TuiDeck) {
    assert!(
        deck.wait_for_grid_string_within("No active agents", DASHBOARD_WAIT),
        "the scratch dashboard must start: {}",
        deck.snapshot_grid()
    );
    common::commit_fixture_repo(deck.workdir());
}

/// Scenario: Start a real interactive Codex on its cheap model as a dispatcher, in Codex's workspace-write sandbox with network access allowed as the docs say, and post it one pending decision, a uniquely named file to keep or delete.
/// Open Fleet with an ordinary request: the request must reach Codex, which must compose and send a view the deck stores with a button for the decision, a PromptButton or one in a page.
/// After settling, press the current view's Delete button through typed-press: the exact text with nothing appended must have route typed and confirmed delivery, and Codex must delete the file.
#[spec("fleet-view/live/002")]
#[test]
fn fleet_view_live_002_codex_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_codex_available());
    let deck = deck_builder()
        .with_imported_codex_credentials()
        .launch_with_fixture("minimal");
    workdir_ready(&deck);
    codex_live::prepare(&deck);
    let command = format!(
        "exec codex --model {} --sandbox workspace-write --ask-for-approval never \
         -c 'sandbox_workspace_write.network_access=true' -c 'model_reasoning_effort=\"low\"'",
        common::codex_test_model()
    );
    compose_and_press(
        &deck,
        Dispatcher {
            label: "codex",
            agent_type: "codex",
            command,
            env: vec![("CODEX_HOME".into(), home_path(&deck, ".codex"))],
            ready_screen: "? for shortcuts".into(),
            nudge: None,
            route: Route::Typed,
        },
    );
}

/// Scenario: Start a real interactive OpenCode on its cheap model as a dispatcher, with the deck's OpenCode integration installed, and post it one pending decision, a uniquely named file to keep or delete.
/// Open Fleet with an ordinary request: the request must reach OpenCode, which must compose and send a view the deck stores with a button for the decision, a PromptButton or one in a page.
/// After settling, press the current view's Delete button through typed-press: the exact text with nothing appended must have route native and confirmed user-turn delivery, and OpenCode must delete the file.
#[spec("fleet-view/live/003")]
#[test]
fn fleet_view_live_003_opencode_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_opencode_available());
    let deck = deck_builder()
        .with_imported_opencode_credentials()
        .with_env(
            "PATH",
            common::path_with_opencode_test_bin(&common::path_with_binary_dir()),
        )
        .launch_with_fixture("minimal");
    workdir_ready(&deck);
    install_hooks(&deck, "opencode");
    compose_and_press(
        &deck,
        Dispatcher {
            label: "opencode",
            agent_type: "open_code",
            command: format!(
                "exec {}",
                common::opencode_interactive_command(false, true, "")
            ),
            env: vec![],
            ready_screen: "Ask anything".into(),
            nudge: None,
            route: Route::Native,
        },
    );
}

/// Scenario: Start a real interactive Pi on its cheap model as a dispatcher, with tool calls approved, and post it one pending decision, a uniquely named file to keep or delete.
/// Open Fleet with an ordinary request: the request must reach Pi, which must compose and send a view the deck stores with a button for the decision, a PromptButton or one in a page.
/// After settling, press the current view's Delete button through typed-press: the exact text with nothing appended must have route native and confirmed user-turn delivery, and Pi must delete the file.
#[spec("fleet-view/live/004")]
#[test]
fn fleet_view_live_004_pi_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_pi_available());
    let deck = deck_builder()
        .with_imported_pi_credentials()
        .launch_with_fixture("minimal");
    workdir_ready(&deck);
    compose_and_press(
        &deck,
        Dispatcher {
            label: "pi",
            agent_type: "pi",
            command: format!("exec pi {} --approve", common::pi_test_model().cli_args()),
            env: vec![("PI_CODING_AGENT_DIR".into(), home_path(&deck, ".pi/agent"))],
            ready_screen: common::pi_test_model().model.clone(),
            nudge: None,
            route: Route::Native,
        },
    );
}

/// Scenario: Start a real interactive Devin on its free model as a dispatcher, with the deck's Devin hooks installed, and post it one pending decision, a uniquely named file to keep or delete; after each deck message type into its pane a request to run dot-agent-deck inbox fetch, as a Devin user does.
/// Open Fleet with an ordinary request: the request must reach Devin, which must compose and send a view the deck stores with a button for the decision, a PromptButton or one in a page.
/// After settling, press the current view's Delete button through typed-press: the receipt must name the inbox fallback route, the fetched message must read delivered, and Devin must delete the file.
#[spec("fleet-view/live/005")]
#[test]
fn fleet_view_live_005_devin_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_devin_available());
    let deck = deck_builder()
        .with_imported_devin_credentials()
        .launch_with_fixture("minimal");
    workdir_ready(&deck);
    install_hooks(&deck, "devin");
    compose_and_press(
        &deck,
        Dispatcher {
            label: "devin",
            agent_type: "devin",
            command: format!(
                "exec devin --respect-workspace-trust false --permission-mode dangerous \
                 --model {DEVIN_MODEL}"
            ),
            env: vec![],
            ready_screen: "Ask Devin".into(),
            nudge: Some(DEVIN_FETCH),
            route: Route::Inbox,
        },
    );
}

/// Scenario: Start a real interactive Antigravity dispatcher on cheap Flash with its hooks, credentials and onboarding installed in an isolated HOME, then post a pending keep-or-delete decision.
/// Open Fleet and wait for Antigravity to compose a view, then choose Delete from the view current after the pane settles.
/// The press must read typed and delivered as the user's turn, and Antigravity must delete the uniquely named sentinel it left alone before the press.
#[spec("fleet-view/live/007")]
#[test]
fn fleet_view_live_007_antigravity_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(antigravity::check_antigravity_available());
    let deck = deck_builder()
        .with_env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .launch_with_fixture("minimal");
    workdir_ready(&deck);
    antigravity::seed_home(deck.home_dir(), deck.workdir())
        .expect("seed isolated Antigravity HOME");
    // The shipped Antigravity hooks invoke this installed path, as in its
    // permissions/delegation scenarios; it must be the branch build under test.
    let binary = common::contained_deck_binary();
    let installed = deck.home_dir().join(".local/bin/dot-agent-deck");
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    if !installed.exists() && std::fs::hard_link(binary, &installed).is_err() {
        std::fs::copy(binary, &installed).unwrap();
    }
    install_hooks(&deck, "antigravity");
    let model = antigravity::antigravity_test_model();
    compose_and_press(
        &deck,
        Dispatcher {
            label: "antigravity",
            agent_type: "antigravity",
            command: format!(
                "exec agy --mode auto --dangerously-skip-permissions --model '{}'",
                model.replace('\'', "'\\''")
            ),
            env: vec![],
            ready_screen: "? for shortcuts".into(),
            nudge: None,
            route: Route::Typed,
        },
    );
}
