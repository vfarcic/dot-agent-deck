//! Fleet presses observed through the generated native inbox integrations.
#![allow(dead_code)] // Each agent exercises a different subset of the helpers.

use crate::{common, inbox, route};
use inbox::{Endpoint, Pane, WAIT};
use serde_json::{Value, json};

#[path = "fleet_view_lines.rs"]
pub mod lines;

/// What a press of [`publish`]'s view, which has no page, ends with.
pub const UPDATE: &str = lines::PRESS_WHOLE_VIEW;
/// What a message to a dispatcher with that view ends with. Not every file that includes this module sends one.
#[allow(dead_code)]
pub const MESSAGE_UPDATE: &str = lines::MESSAGE_WHOLE_VIEW;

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
    publish_component(
        endpoint,
        pane,
        json!({"id":"go","component":"PromptButton","agent":"dispatcher","text":text}),
    )
}

/// [`publish`], the button drawn by a page in place of the PromptButton.
pub fn publish_page(endpoint: &impl Endpoint, pane: &Pane, text: &str) -> Value {
    let asked = inbox::attach(
        endpoint,
        json!({"op":"request-fleet-view","dispatcher_pane_id":pane.id,"force":false,
            "catalog_version":3}),
    );
    assert_eq!(asked["fleet_view_request"]["asked"], true, "{asked}");
    let html = format!(
        "<!doctype html><html><body><section id=\"native\"><button id=\"native-go\" data-fleet-prompt=\"{text}\">Go</button></section></body></html>"
    );
    publish_component(
        endpoint,
        pane,
        json!({"id":"go","component":"HtmlPage","html":html}),
    )
}

fn publish_component(endpoint: &impl Endpoint, pane: &Pane, component: Value) -> Value {
    let file = endpoint.home().join("native-typed-view.json");
    std::fs::write(&file, json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]}, component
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
