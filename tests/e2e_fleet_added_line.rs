#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Presses and older-desktop messages preserve their previewed text across
//! typed and inbox routes. The composer turn log and inbox body are observed
//! through the real daemon, without a model or credential.
dot_agent_deck_test_harness::link!(then = live::native_entry);
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/live_segments.rs"]
mod live;

use live::{Fixture, WAIT};
use serde_json::{Value, json};
use spec::spec;
use std::fs;
use std::process::Output;
use std::time::Duration;

const PANE: &str = "live-segments";
const BUTTON_TEXT: &str = "Run the release check";
const MESSAGE_TEXT: &str = "What is still open?";
const PAGE: &str = "<!doctype html><html><body><section id=\"release\"><button id=\"go\" data-fleet-prompt=\"Run the release check\">Run check</button></section></body></html>";
const SCHEDULE: (&str, &str) = ("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000");

/// Case description, whether it is a press, and whether the view is a page.
const CASES: [(&str, bool, bool); 4] = [
    ("a press on a page", true, true),
    ("a press on a view without a page", true, false),
    ("a message to a dispatcher with a page", false, true),
    ("a message to a dispatcher without a page", false, false),
];

fn as_agent(f: &Fixture, args: &[&str]) -> Output {
    let ready = live::read_json(&f.path("ready"));
    let pid = ready["pid"].as_u64().unwrap();
    let environment = fs::read(format!("/proc/{pid}/environ")).unwrap();
    let token = environment
        .split(|b| *b == 0)
        .find_map(|e| e.strip_prefix(b"DOT_AGENT_DECK_PANE_CAPABILITY="))
        .map(|s| std::str::from_utf8(s).unwrap())
        .unwrap();
    std::process::Command::new(common::contained_deck_binary())
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &f.daemon.home)
        .env("DOT_AGENT_DECK_SOCKET", &f.daemon.hook_socket)
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_AGENT_ID", &f.agent)
        .env("DOT_AGENT_DECK_PANE_CAPABILITY", token)
        .current_dir(&f.daemon.home)
        .output()
        .unwrap()
}

fn fleet(f: &Fixture) -> Value {
    let r = inbox::attach(&f.daemon, json!({"op":"list-fleet-views"}));
    assert_eq!(r["ok"], true, "Fleet listing: {r}");
    r["fleet_views"]["dispatchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["dispatcher_pane_id"] == PANE)
        .unwrap_or_else(|| panic!("fixture must be a dispatcher: {r}"))
        .clone()
}

fn ordinary_brief(f: &Fixture) -> Value {
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"get-brief", "pane_id":PANE, "agent_id":f.agent}),
    );
    assert_eq!(reply["ok"], true, "ordinary Brief read: {reply}");
    reply["brief"].clone()
}

/// Publish a view whose one button sends [`BUTTON_TEXT`]: a page, or a view
/// without one. The dispatcher is busy throughout, so the request for the
/// page is not rung for before the press under test.
fn publish(f: &Fixture, page: bool) -> Value {
    let component = if page {
        let asked = inbox::attach(
            &f.daemon,
            json!({"op":"request-fleet-view","dispatcher_pane_id":PANE,"force":false,
                "catalog_version":3}),
        );
        assert_eq!(asked["fleet_view_request"]["asked"], true, "{asked}");
        json!({"id":"go","component":"HtmlPage","html":PAGE})
    } else {
        json!({"id":"go","component":"PromptButton","agent":"dispatcher","text":BUTTON_TEXT})
    };
    let view = json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]}, component
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ]);
    let file = f.daemon.home.join("added-line-view.json");
    fs::write(&file, view.to_string()).unwrap();
    let out = as_agent(f, &["fleet", "send", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "publish page={page}: {out:?}");
    fleet(f)
}

/// Send the press, or the message, and answer the deck's result.
fn send(f: &Fixture, entry: &Value, press: bool) -> Value {
    let press = if press {
        json!({"kind":"fleet_control","dispatcher_pane_id":PANE,
            "revision":entry["view"]["revision"],"view_id":entry["view"]["view_id"],
            "source_component_id":"go","text":BUTTON_TEXT,"values":{}})
    } else {
        json!({"kind":"fleet_message","dispatcher_pane_id":PANE,
            "expected_agent_id":f.agent,"text":MESSAGE_TEXT})
    };
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"typed-press","request_id":"added-line","press":press}),
    );
    let result = reply["typed_press"].clone();
    assert_eq!(result["outcome"], "accepted", "typed press: {reply}");
    assert_eq!(result["route"], "typed", "typed press: {reply}");
    result
}

fn turns(f: &Fixture) -> Vec<String> {
    fs::read_to_string(f.path("turns"))
        .unwrap_or_default()
        .lines()
        .map(|s| {
            serde_json::from_str::<Value>(s).unwrap()["line"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// Scenario: Give a dispatcher a page or a structured view, then press its button or send an older-desktop message. Its real synthetic composer receives exactly the previewed text without an added instruction.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_typed_turns_preserve_exact_previewed_text() {
    let mut wrong = Vec::new();
    for (case, press, page) in CASES {
        let f = Fixture::dispatcher("claude", &[SCHEDULE]);
        f.hook_event("session_start");
        f.hook_event("thinking");
        let entry = publish(&f, page);
        let result = send(&f, &entry, press);
        let shown = if press { BUTTON_TEXT } else { MESSAGE_TEXT };
        let expected = shown;
        if result["typed_text"] != expected {
            wrong.push(format!(
                "{case}: the receipt shows {}, expected {expected:?}",
                result["typed_text"]
            ));
        }
        f.hook_event("idle");
        assert!(
            common::wait_until(WAIT, || turns(&f).iter().any(|t| t.starts_with(shown))),
            "{case}: the composer receives the turn: {:?}; screen {}",
            turns(&f),
            f.screen()
        );
        let typed = turns(&f).remove(0);
        if typed != expected {
            wrong.push(format!(
                "{case}: the agent reads {typed:?}, expected {expected:?}"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "typed turns must contain the previewed text with nothing appended:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Start a dispatcher whose input box cannot be checked, publish a page or structured view, and press its button or send an older-desktop message. After the shortened fallback bound the inbox contains the previewed text with nothing appended, inside the normal message envelope; no turn was typed.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_inbox_fallback_preserves_exact_previewed_text() {
    let mut wrong = Vec::new();
    for (case, press, page) in CASES {
        let env = [
            SCHEDULE,
            (
                dot_agent_deck::typed_delivery::ENV_CANNOT_CHECK_INBOX_AFTER_MS,
                "1000",
            ),
        ];
        let f = Fixture::dispatcher_through(
            "claude",
            r#"sh -c 'cp -p "$0" "$0.new" && mv -f "$0.new" "$0" && exec "$0" "$@"'"#,
            &env,
        );
        f.hook_event("session_start");
        f.hook_event("thinking");
        let mut human = f.connect();
        human.write("human-touch");
        assert!(
            common::wait_until(WAIT, || f.screen().contains("human-touch")),
            "{case}: the human's keys reach the box: {}",
            f.screen()
        );
        human.write("\x15");
        assert!(
            common::wait_until(WAIT, || !f.screen().contains("human-touch")),
            "{case}: the human's erase empties the box: {}",
            f.screen()
        );
        let entry = publish(&f, page);
        send(&f, &entry, press);
        f.hook_event("idle");
        let body = if press {
            BUTTON_TEXT.to_owned()
        } else {
            format!("Message from the user in Fleet: {MESSAGE_TEXT}")
        };
        let shown = if press { BUTTON_TEXT } else { MESSAGE_TEXT };
        assert!(
            inbox_view::wait_for(
                &f.daemon.attach_socket,
                PANE,
                shown,
                Duration::from_secs(30)
            ),
            "{case}: the press reaches the inbox after the bound: {}; screen {}",
            fleet(&f),
            f.screen()
        );
        let posted = inbox_view::messages(&f.daemon.attach_socket, PANE)
            .into_iter()
            .filter_map(|m| m.text)
            .find(|t| t.contains(shown))
            .unwrap();
        if !posted.contains(&format!("\n{body}\n[end of dot-agent-deck message ")) {
            wrong.push(format!(
                "{case}: the inbox holds {posted:?}, expected the body {body:?}"
            ));
        }
        assert!(
            turns(&f).is_empty(),
            "{case}: nothing was typed: {:?}",
            turns(&f)
        );
    }
    assert!(
        wrong.is_empty(),
        "inbox fallback must contain the previewed text with nothing appended:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Publish a page beside a structured PromptButton. Press each button and send an older-desktop message; their typed receipts contain exactly the previewed text, independent of which component supplied it.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_page_and_structured_buttons_preserve_exact_previewed_text() {
    const BESIDE: &str = "Hold the release";
    let f = Fixture::dispatcher("claude", &[SCHEDULE]);
    f.hook_event("session_start");
    f.hook_event("thinking");
    publish(&f, true);
    let view = json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go","beside"]},
            {"id":"go","component":"HtmlPage","html":PAGE},
            {"id":"beside","component":"PromptButton","agent":"dispatcher","text":BESIDE}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ]);
    let file = f.daemon.home.join("page-and-button.json");
    fs::write(&file, view.to_string()).unwrap();
    let out = as_agent(&f, &["fleet", "send", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "publish: {out:?}");
    let entry = fleet(&f);
    let press = |source: &str, text: &str| {
        json!({"kind":"fleet_control","dispatcher_pane_id":PANE,
            "revision":entry["view"]["revision"],"view_id":entry["view"]["view_id"],
            "source_component_id":source,"text":text,"values":{}})
    };
    for (id, press, shown) in [
        ("page-button", press("go", BUTTON_TEXT), BUTTON_TEXT),
        ("beside", press("beside", BESIDE), BESIDE),
        (
            "message",
            json!({"kind":"fleet_message","dispatcher_pane_id":PANE,
                "expected_agent_id":f.agent,"text":MESSAGE_TEXT}),
            MESSAGE_TEXT,
        ),
    ] {
        let reply = inbox::attach(
            &f.daemon,
            json!({"op":"typed-press","request_id":id,"press":press}),
        );
        assert_eq!(reply["typed_press"]["typed_text"], shown, "{id}: {reply}");
    }
}

/// Scenario: Open Brief on an ordinary Claude stand-in, publish a page and press its button while it is busy. When it becomes idle, its synthetic composer receives exactly the page's previewed prompt without added instructions, and the per-agent read exposes the press receipt.
#[test]
#[spec("fleet-view/typed/032")]
fn typed_032_an_ordinary_agents_page_reaches_its_composer_verbatim() {
    let f = Fixture::with_env("claude", &[SCHEDULE]);
    f.hook_event("session_start");
    f.hook_event("thinking");
    let asked = inbox::attach(
        &f.daemon,
        json!({"op":"request-brief", "pane_id":PANE, "agent_id":f.agent, "force":false, "catalog_version":3}),
    );
    assert_eq!(
        asked["brief_request"]["asked"], true,
        "ordinary compose request: {asked}"
    );
    let view = json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]},
            {"id":"go","component":"HtmlPage","html":PAGE}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ]);
    let file = f.daemon.home.join("ordinary-brief.json");
    fs::write(&file, view.to_string()).unwrap();
    let out = as_agent(&f, &["fleet", "send", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "ordinary agent publishes: {out:?}");
    let result = send(&f, &ordinary_brief(&f), true);
    assert_eq!(result["typed_text"], BUTTON_TEXT);
    f.hook_event("idle");
    assert!(
        common::wait_until(WAIT, || turns(&f)
            .iter()
            .any(|t| t.starts_with(BUTTON_TEXT))),
        "ordinary composer receives press: {:?}; screen {}",
        turns(&f),
        f.screen()
    );
    let received: Vec<_> = turns(&f)
        .into_iter()
        .filter(|turn| turn.starts_with(BUTTON_TEXT))
        .collect();
    assert_eq!(received, vec![BUTTON_TEXT.to_owned()]);
    assert!(
        ordinary_brief(&f)["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["text"] == BUTTON_TEXT),
        "ordinary reader receives press ledger"
    );
}
