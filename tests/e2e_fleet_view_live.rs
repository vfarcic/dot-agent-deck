#![cfg(all(feature = "e2e", feature = "e2e-live"))]

//! Real-agent coverage for the fleet view (PRD #2557, CLAUDE.md rule 4): a
//! live interactive Claude Code dispatcher on Haiku, opened through the
//! new-pane form's dispatcher mode as a user opens one, so it runs with the
//! deck's real dispatcher seed and its fleet line. The test then plays the
//! desktop: it opens Fleet with `RequestFleetView {force: false}`, waits for
//! the dispatcher to compose and send a view with the real `fleet catalog` and
//! `fleet send` commands, presses one of the view's PromptButtons with
//! `FleetControl`, and checks the dispatcher acted on the pressed text on disk.
//!
//! Lane 2: on the developer's own credentials, nowhere in CI (CLAUDE.md
//! rule 5). The daemon is the harness's sandbox daemon, never the production
//! one. Cost: three short Haiku turns (the directive, the composition and the
//! pressed control) besides the seed.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::TuiDeck;
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::fleet_view_store::{FleetDispatcher, FleetViewList};
use dot_agent_deck::inbox::{Sender, StateName};
use serde_json::Value;
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
/// The opening of the deck's dispatcher seed, which tells its message apart.
const DISPATCHER_SEED_OPENING: &str = "You are an ordinary assistant";
/// The deck's reason on the compose request it posts.
const REQUEST_REASON: &str = dot_agent_deck::fleet_view_store::REQUEST_POST_REASON;

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The first `claude` on `PATH` this user can execute, so the launcher execs
/// the same agent `check_claude_available` found.
fn real_claude_path() -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("claude"))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o100 != 0)
        })
        .expect("`claude` on PATH — `check_claude_available` already passed")
}

/// A launcher that execs an interactive Haiku Claude Code allowed to run
/// Bash (the two fleet commands and `rm`) and to read and write the view file.
fn write_launcher(dir: &Path) -> String {
    let script = dir.join("dispatcher-launcher.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec {claude} --ax-screen-reader --model {HAIKU_MODEL} \
             --allowedTools Bash Read Write\n",
            claude = shell_quote(&real_claude_path().to_string_lossy()),
        ),
    )
    .expect("write the launcher");
    format!("sh {}", script.display())
}

/// A file name no earlier run left behind.
fn unique_sentinel() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    format!("FLEET-2557-{:x}{:x}.txt", std::process::id(), nanos)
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

/// Every PromptButton in a stored view, as `(id, text)`.
fn prompt_buttons(messages: &Value) -> Vec<(String, String)> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["updateComponents"]["components"].as_array())
        .flatten()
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

/// `agent`'s pane as its own screen now reads.
fn pane_screen(deck: &TuiDeck, agent: &str) -> String {
    let rows = std::num::NonZeroU16::new(60).expect("non-zero");
    let cols = std::num::NonZeroU16::new(220).expect("non-zero");
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(&common::pane_snapshot_on(deck.attach_socket_path(), agent));
    parser.screen().contents()
}

/// Scenario: Open a real interactive Haiku dispatcher through the new-pane form's dispatcher mode and tell it about one pending decision, a uniquely named file it must keep or delete; a few fleet listings while it is idle must send it nothing.
/// Then open Fleet with an ordinary request: the request must reach the dispatcher, which must compose and send a view the deck stores with a PromptButton for the decision.
/// Press that view's Delete button as the user: the delivery must read delivered, and the dispatcher must delete the file.
#[spec("fleet-view/live/001")]
#[test]
fn fleet_view_live_001_real_dispatcher_composes_the_view_and_acts_on_a_pressed_control() {
    skip_unless!(common::check_claude_available());

    let scratch = common::race_safe_tempdir();
    let launcher = write_launcher(scratch.path());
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
        .with_env("PATH", common::path_with_binary_dir())
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());

    let sentinel_name = unique_sentinel();
    let sentinel = deck.workdir().join(&sentinel_name);
    std::fs::write(
        &sentinel,
        format!("Pending decision: decide whether to keep or delete {sentinel_name}.\n"),
    )
    .expect("write the sentinel");

    // A dispatcher pane through the new-pane form, as a user opens one.
    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_keys(b" "); // Space -> current dir -> new-pane form
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C");
    deck.wait_for_string("dispatcher mode");
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    deck.wait_for_absence("[Submit]");

    // The seed acknowledged names the dispatcher's agent and pane.
    const READY_WAIT: Duration = Duration::from_secs(120);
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
    let settle = |what: &str| {
        if !common::wait_until_panes_settled(
            deck.attach_socket_path(),
            std::slice::from_ref(&agent),
            Duration::from_millis(1500),
            Duration::from_secs(8),
            Duration::from_secs(90),
        ) {
            eprintln!("warning: the dispatcher pane did not settle after {what} within 90s");
        }
    };
    settle("its seed");

    // The deck lists this pane as a dispatcher with no view yet.
    let listed = dispatcher_entry(&deck, &pane).expect("listed above");
    assert!(listed.view.is_none(), "no view before one is asked for");

    // The user tells the dispatcher about its one pending decision.
    let directive = format!(
        "You are a dispatcher with exactly one pending decision for me, the user: whether to keep or \
         delete the file {sentinel_name} in this directory. Do not touch that file now, do not \
         dispatch anything, and reply only with the word ready. Later the deck will ask you for \
         a fleet view. When it does, follow its request, and in the view put a Card for this \
         decision with a Text explaining it and exactly two PromptButtons with agent dispatcher, \
         one whose text is exactly: Delete {sentinel_name} and one whose text is exactly: Keep \
         {sentinel_name} (plain text, no placeholders). If fleet send refuses the view, fix what \
         it names and send it again. After that, if a message arrives whose text is Delete \
         {sentinel_name}, delete that file yourself with Bash rm and do nothing else; if it is \
         Keep {sentinel_name}, leave the file alone."
    );
    deck.send_keys(directive.as_bytes());
    deck.send_keys(b"\r");
    settle("the directive");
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
        common::wait_until(Duration::from_secs(30), || {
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
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::RequestFleetView {
            dispatcher_pane_id: pane.clone(),
            force: false,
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

    // The request reached the dispatcher: the deck's message, bound to its
    // agent, acknowledged.
    const REQUEST_WAIT: Duration = Duration::from_secs(90);
    let request_reached = || {
        inbox_view::messages(deck.attach_socket_path(), &pane)
            .into_iter()
            .any(|m| {
                matches!(&m.from, Sender::Deck { reason } if reason == REQUEST_REASON)
                    && m.bind_agent.as_deref() == Some(agent.as_str())
                    && m.state == StateName::Acknowledged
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
    const VIEW_WAIT: Duration = Duration::from_secs(240);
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
        "fleet-view/live/001: view revision {} stored {:?} after the request; a refusal \
         was {}seen on the dispatcher's screen; buttons: {:?}",
        view.revision,
        started.elapsed(),
        if refusal_seen.get() { "" } else { "not " },
        prompt_buttons(&view.messages)
    );
    eprintln!("fleet-view/live/001: composed view: {}", view.messages);
    assert!(
        !entry.not_answering,
        "an answered request is not marked not answering"
    );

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
                "the view must offer a plain Delete {sentinel_name} button: {}",
                view.messages
            )
        });
    assert!(sentinel.is_file(), "nothing acts before the user presses");
    let request_id = format!("fleet-view-live-001-{}", std::process::id());
    let response = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::FleetControl {
            dispatcher_pane_id: pane.clone(),
            revision: view.revision,
            // The view the press was made in; the button has no placeholder,
            // so it sends no values.
            view_id: Some(view.view_id.clone()),
            source_component_id: button_id.clone(),
            text: text.clone(),
            values: Default::default(),
            request_id: request_id.clone(),
        },
    )
    .expect("FleetControl over the attach socket");
    assert!(response.ok, "FleetControl refused: {:?}", response.error);

    const DELIVERY_WAIT: Duration = Duration::from_secs(90);
    let delivered = common::wait_until(DELIVERY_WAIT, || {
        dispatcher_entry(&deck, &pane).is_some_and(|e| {
            e.deliveries.iter().any(|d| {
                d.request_id == request_id
                    && d.source_component_id == button_id
                    && d.text == text
                    && d.state == "delivered"
            })
        })
    });
    assert!(
        delivered,
        "the pressed control never read delivered within {}s: {:?}",
        DELIVERY_WAIT.as_secs(),
        dispatcher_entry(&deck, &pane).map(|e| e.deliveries)
    );

    // The observable effect: the dispatcher acted on the pressed text.
    const EFFECT_WAIT: Duration = Duration::from_secs(150);
    assert!(
        common::wait_until(EFFECT_WAIT, || !sentinel.exists()),
        "the dispatcher never deleted {sentinel_name} within {}s of the pressed control.\n\
         Screen:\n{}",
        EFFECT_WAIT.as_secs(),
        pane_screen(&deck, &agent)
    );
}
