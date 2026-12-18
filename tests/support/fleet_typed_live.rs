//! The desktop's capability-gated Fleet press seam, against the scratch daemon.

use crate::common::TuiDeck;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::fleet_view_store::{FleetDelivery, FleetViewSnapshot, UPDATED_VIEW_LINE};
use dot_agent_deck::typed_delivery::{Route, TypedPressRequest, TypedPressResult};
use serde_json::Value;

/// Quoted prompt attributes, including either quote style an agent can use.
pub fn html_prompt_texts(html: &str) -> Vec<String> {
    let attribute = regex::Regex::new(r#"(?:^|\s)data-fleet-prompt\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("HTML prompt attribute pattern");
    attribute
        .captures_iter(html)
        .filter_map(|capture| capture.get(1).or_else(|| capture.get(2)))
        .map(|text| text.as_str().to_owned())
        .collect()
}

/// Structured buttons and HTML prompts, as `(source_component_id, exact_text)`.
/// The desktop names the HtmlPage component when pressing a control inside it.
pub fn prompt_controls(messages: &Value) -> Vec<(String, String)> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["updateComponents"]["components"].as_array())
        .flatten()
        .flat_map(|component| {
            let Some(id) = component["id"].as_str() else {
                return Vec::new();
            };
            let texts = match component["component"].as_str() {
                Some("PromptButton") => component["text"]
                    .as_str()
                    .map(str::to_owned)
                    .into_iter()
                    .collect(),
                Some("HtmlPage") => component["html"]
                    .as_str()
                    .map(html_prompt_texts)
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            texts
                .into_iter()
                .map(|text| (id.to_owned(), text))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Read what the user sees immediately before choosing a control. A dispatcher
/// can resend its view while its pane settles, so the first composed snapshot
/// is not necessarily the view the user presses in. Keep its revision, identity,
/// component and text together; never update only a saved request's revision.
pub fn current_view(deck: &TuiDeck, pane: &str) -> FleetViewSnapshot {
    let response =
        crate::common::attach_request_on(deck.attach_socket_path(), &AttachRequest::ListFleetViews)
            .expect("read the Fleet view shown at press time");
    assert!(response.ok, "ListFleetViews refused: {:?}", response.error);
    response
        .fleet_views
        .expect("ListFleetViews answers fleet_views")
        .dispatchers
        .into_iter()
        .find(|entry| entry.dispatcher_pane_id == pane)
        .and_then(|entry| entry.view)
        .expect("the composed view remains visible at press time")
}

pub fn press(
    deck: &TuiDeck,
    request: TypedPressRequest,
    route: Route,
    shown: &str,
) -> TypedPressResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Fleet press runtime");
    let result = runtime.block_on(async {
        let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
        let GatedQuery::Answered((_, incarnation)) = client
            .list_fleet_views_identified()
            .await
            .expect("list Fleet with its daemon incarnation")
        else {
            panic!("the branch daemon must advertise Fleet listings");
        };
        client.bound_to(incarnation).typed_press(&request).await
    });
    let GatedQuery::Answered(result) = result.expect("typed-press must answer") else {
        panic!("the branch daemon must advertise typed-presses; no inbox fallback in this test");
    };
    assert_eq!(result.request_id, request.request_id, "{result:?}");
    assert_eq!(result.outcome, "accepted", "{result:?}");
    assert_eq!(result.route, Some(route), "{result:?}");
    assert!(result.delivery_id.is_some(), "{result:?}");
    if route != Route::Inbox {
        assert_eq!(
            result.typed_text.as_deref(),
            Some(format!("{shown}\n{UPDATED_VIEW_LINE}").as_str()),
            "the receipt must name the exact user turn, without inbox framing: {result:?}"
        );
    }
    result
}

pub fn delivered(delivery: &FleetDelivery, id: &str, route: Route) -> bool {
    let receipt = serde_json::to_value(delivery).expect("serialize Fleet delivery");
    delivery.message_id == id
        && delivery.state == "delivered"
        && receipt["route"] == serde_json::to_value(route).unwrap()
        && (route == Route::Inbox || receipt["typed_state"] == "delivered")
}
