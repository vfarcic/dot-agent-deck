//! The desktop's capability-gated Fleet press seam, against the scratch daemon.

use crate::common::TuiDeck;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::fleet_view_store::{FleetDelivery, FleetViewSnapshot};
use dot_agent_deck::typed_delivery::{PressSource, Route, TypedPressRequest, TypedPressResult};

#[path = "fleet_view_lines.rs"]
pub mod lines;

/// Read what the user sees immediately before choosing a control. A dispatcher
/// can resend its view while its pane settles, so the first composed snapshot
/// is not necessarily the view the user presses in. Keep its revision, identity,
/// component and text together; never update only a saved request's revision.
pub fn current_view(deck: &TuiDeck, pane: &str) -> FleetViewSnapshot {
    stored_view(deck, pane).expect("the composed view remains visible at press time")
}

fn stored_view(deck: &TuiDeck, pane: &str) -> Option<FleetViewSnapshot> {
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
}

/// The line the deck must add under `press`. A press goes by what was
/// pressed: a button of a page, which names its `HtmlPage`, or any other
/// control. A message goes by whether the dispatcher's view has a page.
fn added_line(deck: &TuiDeck, press: &PressSource) -> &'static str {
    let pages = |pane: &str| -> Vec<String> {
        let messages = stored_view(deck, pane).map(|view| view.messages);
        messages
            .iter()
            .filter_map(|messages| messages.as_array())
            .flatten()
            .filter_map(|message| message["updateComponents"]["components"].as_array())
            .flatten()
            .filter(|component| component["component"] == "HtmlPage")
            .filter_map(|page| page["id"].as_str().map(str::to_owned))
            .collect()
    };
    match press {
        PressSource::FleetControl {
            dispatcher_pane_id,
            source_component_id,
            ..
        } => {
            if pages(dispatcher_pane_id).contains(source_component_id) {
                lines::PRESS_PAGE
            } else {
                lines::PRESS_WHOLE_VIEW
            }
        }
        PressSource::FleetMessage {
            dispatcher_pane_id, ..
        } => {
            if pages(dispatcher_pane_id).is_empty() {
                lines::MESSAGE_WHOLE_VIEW
            } else {
                lines::MESSAGE_PAGE
            }
        }
        PressSource::CardAction { .. } => panic!("a card action gets no Fleet line: {press:?}"),
    }
}

pub fn press(
    deck: &TuiDeck,
    request: TypedPressRequest,
    route: Route,
    shown: &str,
) -> TypedPressResult {
    // Read before the press: the dispatcher can send a new view right after it.
    let line = added_line(deck, &request.press);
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
            Some(format!("{shown}\n{line}").as_str()),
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

/// A button of an agent-designed page that sends text when it is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageButton {
    pub id: String,
    /// What the user reads on the button.
    pub label: String,
    /// The `data-fleet-prompt` text, as a browser hands it over.
    pub prompt: String,
}

/// The buttons of `html` carrying `data-fleet-prompt`, in page order. A page
/// button is pressed through the id of the `HtmlPage` holding it, not its own.
pub fn page_buttons(html: &str) -> Vec<PageButton> {
    let html = regex::Regex::new(r"(?s)<!--.*?-->")
        .expect("comment pattern")
        .replace_all(html, "");
    let button = regex::Regex::new(
        r#"(?is)<button\b(?P<attributes>(?:[^>"']|"[^"]*"|'[^']*')*)>(?P<body>.*?)</button\s*>"#,
    )
    .expect("button pattern");
    let tag = regex::Regex::new(r"(?s)<[^>]*>").expect("tag pattern");
    button
        .captures_iter(&html)
        .filter_map(|found| {
            let attributes = &found["attributes"];
            let label = decode_entities(&tag.replace_all(&found["body"], " "));
            Some(PageButton {
                id: attribute(attributes, "id").unwrap_or_default(),
                label: label.split_whitespace().collect::<Vec<_>>().join(" "),
                prompt: attribute(attributes, "data-fleet-prompt")?,
            })
        })
        .collect()
}

fn attribute(attributes: &str, name: &str) -> Option<String> {
    let found = regex::Regex::new(&format!(
        r#"(?is)(?:^|\s){name}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#
    ))
    .expect("attribute pattern")
    .captures(attributes)?;
    let value = found.get(1).or(found.get(2)).or(found.get(3))?;
    Some(decode_entities(value.as_str()))
}

fn decode_entities(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
