//! The desktop's capability-gated Fleet press seam, against the scratch daemon.

use crate::common::TuiDeck;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::fleet_view_store::{FleetDelivery, UPDATED_VIEW_LINE};
use dot_agent_deck::typed_delivery::{Route, TypedPressRequest, TypedPressResult};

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
