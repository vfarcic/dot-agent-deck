//! Fleet presses observed through the generated native inbox integrations.
#![allow(dead_code)] // Each agent exercises a different subset of the helpers.

use crate::{common, inbox, route};
use inbox::{Endpoint, Pane, WAIT};
use serde_json::{Value, json};

pub const UPDATE: &str = "Answer in your fleet view: at once, update the section it concerns with dot-agent-deck fleet send --sections <path> (a view without a page: --file), and keep it current as you progress; for a press, write a short line such as Working on ... next to its button, never in it, and leave the button as it is: the deck shows the press's state on the button. Answer a message with dot-agent-deck fleet send --reply <text> as well.";

pub fn fleet(endpoint: &impl Endpoint, pane: &Pane) -> Value {
    let reply = inbox::attach(endpoint, json!({"op":"list-fleet-views"}));
    assert_eq!(reply["ok"], true, "Fleet listing: {reply}");
    reply["fleet_views"]["dispatchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["dispatcher_pane_id"] == pane.id)
        .unwrap_or_else(|| panic!("native fixture must be a dispatcher: {reply}"))
        .clone()
}

pub fn publish(endpoint: &impl Endpoint, pane: &Pane, text: &str) -> Value {
    let file = endpoint.home().join("native-typed-view.json");
    std::fs::write(&file, json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]},
            {"id":"go","component":"PromptButton","agent":"dispatcher","text":text}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ]).to_string()).unwrap();
    route::cli(
        endpoint,
        pane,
        endpoint.cwd(),
        &["fleet", "send", "--file", file.to_str().unwrap()],
    );
    fleet(endpoint, pane)
}

pub fn press(
    endpoint: &impl Endpoint,
    pane: &Pane,
    entry: &Value,
    text: &str,
    id: &str,
    route: &str,
) -> Value {
    let reply = inbox::attach(
        endpoint,
        json!({"op":"typed-press","request_id":id,"press":{
            "kind":"fleet_control","dispatcher_pane_id":pane.id,
            "revision":entry["view"]["revision"],"view_id":entry["view"]["view_id"],
            "source_component_id":"go","text":text,"values":{}
        }}),
    );
    assert_eq!(reply["ok"], true, "typed press: {reply}");
    let result = reply["typed_press"].clone();
    assert_eq!(result["outcome"], "accepted", "{reply}");
    assert_eq!(result["route"], route, "{reply}");
    if route == "native" {
        assert_eq!(result["typed_text"], format!("{text}\n{UPDATE}"));
        assert!(result["delivery_id"].as_str().unwrap().starts_with("t-"));
    }
    result
}

pub fn delivery(endpoint: &impl Endpoint, pane: &Pane, id: &str) -> Value {
    fleet(endpoint, pane)["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["message_id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

pub fn wait(endpoint: &impl Endpoint, pane: &Pane, id: &str, state: &str, reason: Option<&str>) {
    assert!(
        common::wait_until(WAIT, || {
            let d = delivery(endpoint, pane, id);
            d["typed_state"] == state && reason.is_none_or(|r| d["wait_reason"] == r)
        }),
        "delivery {id} must read {state}/{reason:?}: {}",
        fleet(endpoint, pane)
    );
}

pub fn cancel(endpoint: &impl Endpoint, id: &str) -> Value {
    let reply = inbox::attach(
        endpoint,
        json!({"op":"cancel-typed-press","delivery_id":id}),
    );
    assert_eq!(reply["ok"], true, "cancel typed press: {reply}");
    reply["typed_press"].clone()
}
