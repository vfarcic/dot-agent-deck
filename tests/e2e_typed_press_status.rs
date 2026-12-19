#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Issue #2620 (review D1): the desktop's Check again asks the deck about a
//! press whose answer was lost with `typed-press-status`, which must never
//! type, queue or post anything. Driven through the real daemon and a native
//! synthetic composer; the turn log is the recipient's own observation.
dot_agent_deck_test_harness::link!(then = live::native_entry);
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/live_segments.rs"]
mod live;

use live::{Fixture, WAIT};
use serde_json::{Value, json};
use spec::spec;
use std::fs;
use std::process::Output;
use std::time::Duration;

const PANE: &str = "live-segments";
const UPDATE: &str = "Before you do this, send the section holding this button again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --sections <path>. What you send replaces the whole section, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work and send the section again with the result; only then may you change or remove the button. For a view without a page, send the whole view with --file instead.";
const ENV: &[(&str, &str)] = &[("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000")];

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

fn publish_view(f: &Fixture, text: &str) -> Value {
    let view = json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]},
            {"id":"go","component":"PromptButton","agent":"dispatcher","text":text}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ]);
    let file = f.daemon.home.join("status-view.json");
    fs::write(&file, view.to_string()).unwrap();
    let out = as_agent(f, &["fleet", "send", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "publish Fleet fixture: {out:?}");
    fleet(f)
}

fn status(f: &Fixture, id: &str) -> Value {
    let r = inbox::attach(
        &f.daemon,
        json!({"op":"typed-press-status","request_id":id}),
    );
    assert_eq!(r["ok"], true, "typed-press-status must be supported: {r}");
    r["typed_press"].clone()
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

/// Scenario: Press a Fleet button while the dispatcher is busy, then ask the deck about that press's request id, and about one it never took, twice. The answer names the same delivery waiting for the busy dispatcher, the unknown id reads unknown, and nothing reaches the composer; once the dispatcher is idle the press is typed exactly once and the lookup reads it delivered.
#[test]
#[spec("fleet-view/typed/020")]
fn typed_020_status_lookup_reads_a_press_and_never_sends_it() {
    let f = Fixture::dispatcher("claude", ENV);
    f.hook_event("session_start");
    f.hook_event("idle");
    let entry = publish_view(&f, "Look me up");
    f.hook_event("thinking");
    let press = json!({"kind":"fleet_control","dispatcher_pane_id":PANE,
        "revision":entry["view"]["revision"], "view_id":entry["view"]["view_id"],
        "source_component_id":"go","text":"Look me up","values":{}});
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"typed-press","request_id":"status-press","press":press}),
    );
    assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
    let delivery = reply["typed_press"]["delivery_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = f.input();
    // Asked twice: a repeated lookup is still only a lookup.
    let look = || {
        let known = status(&f, "status-press");
        assert_eq!(known["outcome"], "accepted", "{known}");
        assert_eq!(known["delivery_id"], delivery.as_str(), "{known}");
        assert_eq!(known["state"], "waiting", "{known}");
        assert_eq!(known["wait_reason"], "agent_busy", "{known}");
        let unknown = status(&f, "never-pressed");
        assert_eq!(unknown["outcome"], "unknown", "{unknown}");
        assert_eq!(unknown["code"], "unknown_request", "{unknown}");
    };
    look();
    look();
    let queued = fleet(&f)["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["source_component_id"] == "go")
        .count();
    assert_eq!(queued, 1, "the lookups queued nothing: {}", fleet(&f));
    f.stable(&before);
    assert!(turns(&f).is_empty(), "nothing typed while busy");
    f.hook_event("idle");
    let text = format!("Look me up\n{UPDATE}");
    assert!(
        common::wait_until(WAIT, || status(&f, "status-press")["state"] == "delivered"),
        "the lookup follows the press to delivered: {}",
        status(&f, "status-press")
    );
    assert!(
        common::wait_until(Duration::from_secs(40), || turns(&f)
            == std::slice::from_ref(&text)),
        "typed exactly once: {:?}",
        turns(&f)
    );
    let _ = status(&f, "status-press");
    let bytes = f.input();
    f.stable(&bytes);
    assert_eq!(turns(&f), [text], "a lookup after delivery types nothing");
}
