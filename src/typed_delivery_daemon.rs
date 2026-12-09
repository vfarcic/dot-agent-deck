//! Issue #2620: the daemon side of typed delivery — the three attach verbs
//! ([`press`], [`card_batch`], [`cancel`]) and the driver ([`spawn_driver`])
//! that types each queued press once its agent is idle and its input box is
//! proved empty.
//!
//! A press is checked exactly as the inbox verb it replaces checks it
//! ([`crate::fleet_view_store::validate_control`],
//! [`crate::fleet_view_store::validate_message`],
//! [`crate::agent_cards::typed_card_check`]), then the agent-written text is
//! checked again ([`crate::typed_delivery::press_text_refusal`]), and the
//! press takes its agent's route ([`crate::typed_delivery::route_for`]):
//!
//! - **typed**: queued in [`crate::typed_delivery::TypedDeliveryStore`] for
//!   that agent generation and typed by the driver through
//!   [`AgentPtyRegistry::type_press`];
//! - **native** (OpenCode, Pi): queued in the same store and held there
//!   until the agent is idle (the typed route's busy gate, FIFO, one per
//!   turn, cancellable while it waits), then posted to the agent's inbox
//!   marked verbatim ([`crate::inbox_hub::InboxHub::post_verbatim_where`]):
//!   the agent's integration submits exactly the text as an ordinary user
//!   message, and the press is delivered once the integration reports the
//!   agent started on it (the inbox ledger). Only while every live receipt
//!   stream of the generation honours the mark (`route_of`); otherwise
//!   the inbox route;
//! - **inbox**: posted by the inbox verb, unchanged, and answered
//!   `route: inbox`: Devin, an agent the deck cannot identify, and OpenCode
//!   or Pi whose integration predates the verbatim mark.
//!
//! Every press is recorded in the ledger its client reads (the dispatcher's
//! Fleet deliveries, the card's delivery records) with its route and typed
//! state ([`crate::typed_delivery::TypedLedger`]).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent_cards::{CardActionRequest, CardBatchEntry, CardBatchMode, CardBatchResult};
use crate::agent_pty::{AgentPtyRegistry, TypeOutcome, TypedAdmission};
use crate::fleet_view_store::{FleetControlRequest, FleetMessageRequest};
use crate::typed_delivery::{
    Admission, AdmissionFacts, CODE_CARD_REFUSED, CODE_REQUEST_INVALID, CODE_TEXT_INVALID,
    CODE_UNKNOWN_REQUEST, Claim, ComposerReading, Delivery, FailReason, InboxPost, InboxReason,
    NativePost, OUTCOME_ACCEPTED, OUTCOME_UNKNOWN, PressSource, Route, StatusClass, TextAuthor,
    TypedLedger, TypedPressRequest, TypedPressResult, TypedState, WaitReason, accepted_typed,
    press_text_refusal, refused, route_for,
};

/// How often the driver looks at the generations with a press waiting.
const DRIVER_TICK: Duration = Duration::from_millis(50);

/// How long the driver sleeps with nothing queued, unless a press arrives.
const DRIVER_IDLE: Duration = Duration::from_millis(500);

/// Whether `request_id` is one a typed press may name: the same rule the
/// inbox verbs apply (1 to 128 letters, digits, `-`, `_`, `.` or `:`).
fn valid_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= crate::fleet_view_store::MAX_REQUEST_ID_BYTES
        && request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// The agent type the deck knows for generation `agent_id`: how it was
/// spawned, else what its own hooks reported.
fn agent_type_of(
    registry: &Arc<AgentPtyRegistry>,
    agent_id: &str,
) -> Option<crate::event::AgentType> {
    registry
        .spawn_agent_type(agent_id)
        .or_else(|| registry.reported_agent_type(agent_id))
}

/// The route a press to `agent_id` in `pane_id` takes now: [`route_for`]
/// its agent type, with the native route taken only while the generation's
/// integration honours the verbatim mark
/// ([`crate::inbox_hub::InboxHub::honours_verbatim`]: its receipt streams
/// declared [`crate::inbox_hub::VERBATIM_INTEGRATION`] through a watcher
/// that forwards the mark). An integration an older deck wrote, or none
/// connected yet, gets the inbox route: posted exactly as the inbox verb
/// posts it, and answered `route: inbox`.
///
/// A typed-route generation whose start-up screen the deck has settled on not
/// recognising ([`screen_settled_unrecognised`]: Claude Code's
/// `--ax-screen-reader` mode draws no release) gets the inbox route too: the
/// deck will never type into it, so a press must not wait for it.
///
/// On the inbox route it also says why ([`InboxReason`]), for the answer and
/// the ledgers to say (ruling 1: the view says why).
fn route_of(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
) -> (Route, Option<InboxReason>) {
    use crate::inbox_hub::VerbatimSupport;
    match route_for(agent_type_of(registry, agent_id)) {
        Route::Native => match registry.inbox().verbatim_support(pane_id, agent_id) {
            VerbatimSupport::Honoured => (Route::Native, None),
            VerbatimSupport::Older => (Route::Inbox, Some(InboxReason::IntegrationOutdated)),
            VerbatimSupport::NotConnected => {
                (Route::Inbox, Some(InboxReason::IntegrationNotConnected))
            }
        },
        Route::Typed if never_typed(registry, pane_id, agent_id) => {
            (Route::Inbox, Some(InboxReason::ScreenNotRecognised))
        }
        Route::Inbox => (Route::Inbox, Some(InboxReason::NoInputSignal)),
        route => (route, None),
    }
}

/// Whether the deck has settled on never typing into `agent_id`'s generation
/// in `pane_id` because it did not recognise its start-up screen.
fn never_typed(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: &str) -> bool {
    // The release clauses do not depend on the hook route.
    let clause = registry.doorbell_refusal(pane_id, agent_id, true);
    let closed = registry
        .release_window_closed(pane_id, agent_id)
        .unwrap_or(false);
    screen_settled_unrecognised(clause, closed)
}

/// Queue `text` on `route` (typed or native) for `agent_id` in `pane_id`;
/// `post` is what a native press is posted as once handed over.
fn enqueue(
    registry: &Arc<AgentPtyRegistry>,
    route: Route,
    pane_id: &str,
    agent_id: &str,
    text: String,
    view_id: Option<String>,
    post: NativePost,
) -> Result<Delivery, &'static str> {
    let store = registry.typed_deliveries();
    if route == Route::Native {
        store.enqueue_native(pane_id, agent_id, text, view_id, post)
    } else {
        store.enqueue(pane_id, agent_id, text, view_id)
    }
}

/// `typed-press`: check the press as its inbox verb would, then type it,
/// hand it to the agent's integration, or post it, by the agent's route. A
/// repeat of `request_id` with the same press answers the first result and
/// queues nothing again.
pub async fn press(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    request: TypedPressRequest,
) -> TypedPressResult {
    let rid = request.request_id.clone();
    if !valid_request_id(&rid) {
        return refused(
            &rid,
            CODE_REQUEST_INVALID,
            format!(
                "request_id must be 1 to {} letters, digits, '-', '_', '.' or ':'; nothing was sent",
                crate::fleet_view_store::MAX_REQUEST_ID_BYTES
            ),
        );
    }
    let fingerprint = crate::typed_delivery::fingerprint(&request.press);
    let store = registry.typed_deliveries();
    // Review R1: the id is reserved before anything is checked, queued or
    // posted for it, so two callers of one id never both act on it.
    let reservation = match store.claim_press(&rid, &fingerprint).await {
        Claim::Run(reservation) => reservation,
        Claim::Answer(first) => return first,
        Claim::Conflict => {
            return refused(
                &rid,
                CODE_REQUEST_INVALID,
                "this request id was already used for a different press; nothing was sent",
            );
        }
    };
    let result = match &request.press {
        PressSource::FleetControl {
            dispatcher_pane_id,
            revision,
            view_id,
            source_component_id,
            text,
            values,
        } => {
            let control = FleetControlRequest {
                dispatcher_pane_id: dispatcher_pane_id.clone(),
                revision: *revision,
                view_id: Some(view_id.clone()),
                source_component_id: source_component_id.clone(),
                text: text.clone(),
                values: values.clone(),
                request_id: rid.clone(),
            };
            fleet_control(registry, state, &request.press, control).await
        }
        PressSource::FleetMessage {
            dispatcher_pane_id,
            expected_agent_id,
            text,
        } => {
            let message = FleetMessageRequest {
                dispatcher_pane_id: dispatcher_pane_id.clone(),
                expected_agent_id: expected_agent_id.clone(),
                text: text.clone(),
                request_id: rid.clone(),
            };
            fleet_message(registry, state, &request.press, message).await
        }
        PressSource::CardAction {
            pane_id,
            agent_id,
            action_id,
            action_token,
            instance_id,
            confirm,
            text,
        } => {
            let card = CardActionRequest {
                pane_id: pane_id.clone(),
                agent_id: agent_id.clone(),
                action_id: action_id.clone(),
                action_token: action_token.clone(),
                instance_id: instance_id.clone(),
                request_id: rid.clone(),
                confirm: *confirm,
                text: text.clone(),
            };
            card_press(registry, state, card).await
        }
    };
    // Only an accepted press is remembered: a refused one may be retried
    // under the same id. A caller waiting on this one shares either.
    reservation.complete(result.clone(), result.outcome == OUTCOME_ACCEPTED);
    result
}

/// A Fleet control press.
async fn fleet_control(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    press: &PressSource,
    control: FleetControlRequest,
) -> TypedPressResult {
    let rid = control.request_id.clone();
    let fleet = registry.fleet_views();
    let (turn, deadline) = match crate::fleet_view_store::typed_turn(fleet).await {
        Ok(turn) => turn,
        Err((code, why)) => return refused(&rid, code, why),
    };
    let agent_id =
        match crate::fleet_view_store::validate_control(registry, state, deadline, &control, true)
            .await
        {
            Ok(agent_id) => agent_id,
            Err((code, why)) => return refused(&rid, code, why),
        };
    // The whole body the press sends, on every route (audit A1).
    let body = crate::typed_delivery::typed_text(press, &control.text);
    if let Some(why) = press_text_refusal(TextAuthor::Agent, &body) {
        return refused(&rid, CODE_TEXT_INVALID, format!("{why}; nothing was sent"));
    }
    let pane_id = control.dispatcher_pane_id.clone();
    let (route, why) = route_of(registry, &pane_id, &agent_id);
    match route {
        route @ (Route::Typed | Route::Native) => {
            let text = crate::typed_delivery::typed_text(press, &control.text);
            let view_id = control.view_id.clone();
            let post = NativePost {
                reason: crate::fleet_view_store::CONTROL_POST_REASON,
                subject: format!("fleet control: {}", control.source_component_id),
                untrusted: false,
            };
            let inbox_post = InboxPost {
                reason: post.reason,
                subject: post.subject.clone(),
                body: crate::fleet_view_store::with_updated_view_line(&control.text),
            };
            let delivery = match enqueue(registry, route, &pane_id, &agent_id, text, view_id, post)
            {
                Ok(delivery) => delivery,
                Err(code) => return refused(&rid, code, queue_full()),
            };
            registry
                .typed_deliveries()
                .set_inbox_post(&delivery.id, inbox_post);
            crate::fleet_view_store::record_typed(
                registry,
                &pane_id,
                &agent_id,
                &rid,
                &control.source_component_id,
                &control.text,
                Some(control.revision),
                &delivery.id,
                delivery.ledger(),
            );
            drop(turn);
            accepted_typed(&rid, &delivery)
        }
        _ => {
            // The inbox verb takes the store's turn itself.
            drop(turn);
            let source = control.source_component_id.clone();
            let text = control.text.clone();
            let revision = control.revision;
            match crate::fleet_view_store::control(registry, state, control).await {
                Ok(posted) => {
                    crate::fleet_view_store::record_typed(
                        registry,
                        &pane_id,
                        &agent_id,
                        &rid,
                        &source,
                        &text,
                        Some(revision),
                        &posted.message_id,
                        TypedLedger::inbox(why),
                    );
                    accepted_inbox(&rid, posted.message_id, why)
                }
                Err(why) => refused(&rid, CODE_REQUEST_INVALID, why),
            }
        }
    }
}

/// A message from Fleet's "Message the dispatcher" field.
async fn fleet_message(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    press: &PressSource,
    message: FleetMessageRequest,
) -> TypedPressResult {
    let rid = message.request_id.clone();
    let fleet = registry.fleet_views();
    let (turn, deadline) = match crate::fleet_view_store::typed_turn(fleet).await {
        Ok(turn) => turn,
        Err((code, why)) => return refused(&rid, code, why),
    };
    let agent_id = match crate::fleet_view_store::validate_message(
        registry, state, deadline, &message,
    )
    .await
    {
        Ok(agent_id) => agent_id,
        Err((code, why)) => return refused(&rid, code, why),
    };
    // The whole body the press sends, on every route (audit A1): the user's
    // text may start with anything, but must show as itself.
    let body = crate::typed_delivery::typed_text(press, &message.text);
    if let Some(why) = press_text_refusal(TextAuthor::User, &body) {
        return refused(&rid, CODE_TEXT_INVALID, format!("{why}; nothing was sent"));
    }
    let pane_id = message.dispatcher_pane_id.clone();
    let (route, why) = route_of(registry, &pane_id, &agent_id);
    match route {
        route @ (Route::Typed | Route::Native) => {
            let text = crate::typed_delivery::typed_text(press, &message.text);
            let post = NativePost {
                reason: crate::fleet_view_store::MESSAGE_POST_REASON,
                subject: "fleet view message".to_string(),
                untrusted: false,
            };
            let inbox_post = InboxPost {
                reason: post.reason,
                subject: post.subject.clone(),
                body: crate::fleet_view_store::with_updated_view_line(&format!(
                    "{}{}",
                    crate::fleet_view_store::MESSAGE_MARKER,
                    message.text
                )),
            };
            let delivery = match enqueue(registry, route, &pane_id, &agent_id, text, None, post) {
                Ok(delivery) => delivery,
                Err(code) => return refused(&rid, code, queue_full()),
            };
            registry
                .typed_deliveries()
                .set_inbox_post(&delivery.id, inbox_post);
            crate::fleet_view_store::record_typed(
                registry,
                &pane_id,
                &agent_id,
                &rid,
                crate::fleet_view_store::MESSAGE_SOURCE_ID,
                &message.text,
                None,
                &delivery.id,
                delivery.ledger(),
            );
            drop(turn);
            accepted_typed(&rid, &delivery)
        }
        _ => {
            drop(turn);
            let text = message.text.clone();
            match crate::fleet_view_store::message(registry, state, message).await {
                Ok(posted) => {
                    crate::fleet_view_store::record_typed(
                        registry,
                        &pane_id,
                        &agent_id,
                        &rid,
                        crate::fleet_view_store::MESSAGE_SOURCE_ID,
                        &text,
                        None,
                        &posted.message_id,
                        TypedLedger::inbox(why),
                    );
                    accepted_inbox(&rid, posted.message_id, why)
                }
                Err(why) => refused(&rid, CODE_REQUEST_INVALID, why),
            }
        }
    }
}

fn queue_full() -> String {
    format!(
        "this agent already has {} presses waiting; wait for one to be typed or cancel one; nothing was sent",
        crate::typed_delivery::MAX_WAITING_PER_AGENT
    )
}

fn accepted_inbox(
    request_id: &str,
    message_id: String,
    why: Option<InboxReason>,
) -> TypedPressResult {
    TypedPressResult {
        request_id: request_id.to_string(),
        outcome: OUTCOME_ACCEPTED.to_string(),
        delivery_id: Some(message_id),
        route: Some(Route::Inbox),
        inbox_reason: why,
        ..TypedPressResult::default()
    }
}

/// A refused card press, as a typed refusal: [`CODE_CARD_REFUSED`] with the
/// card path's own code and sentence in `message`.
fn card_refused(
    request_id: &str,
    refusal: &crate::agent_cards::CardActionResult,
) -> TypedPressResult {
    let code = refusal.code.as_deref().unwrap_or("refused");
    let why = refusal.message.as_deref().unwrap_or("the card refused it");
    refused(request_id, CODE_CARD_REFUSED, format!("{code}: {why}"))
}

/// A close the typed path never performs: a card action that sends no text
/// is refused before it gets here.
fn no_close() -> impl FnOnce(String, bool) -> std::future::Ready<crate::agent_cards::CloseOutcome> {
    |_, _| std::future::ready(Err("a typed press closes no agent".to_string()))
}

/// One card action press.
async fn card_press(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    card: CardActionRequest,
) -> TypedPressResult {
    let rid = card.request_id.clone();
    if let Err(refusal) = crate::agent_cards::check_request(&card) {
        return card_refused(&rid, &refusal);
    }
    card_press_checked(registry, state, card).await
}

/// [`card_press`] for a request whose identifiers are checked (a batch
/// entry's id is in the batches' own namespace, which a client's may not
/// name).
async fn card_press_checked(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    card: CardActionRequest,
) -> TypedPressResult {
    let rid = card.request_id.clone();
    let checked = match crate::agent_cards::typed_card_check(registry, state, &card).await {
        Ok(checked) => checked,
        Err(refusal) => return card_refused(&rid, &refusal),
    };
    let author = if checked.user_text {
        TextAuthor::User
    } else {
        TextAuthor::Agent
    };
    if let Some(why) = press_text_refusal(author, &checked.body) {
        return refused(&rid, CODE_TEXT_INVALID, format!("{why}; nothing was sent"));
    }
    let (route, why) = route_of(registry, &card.pane_id, &card.agent_id);
    match route {
        route @ (Route::Typed | Route::Native) => {
            let press = PressSource::CardAction {
                pane_id: card.pane_id.clone(),
                agent_id: card.agent_id.clone(),
                action_id: card.action_id.clone(),
                action_token: card.action_token.clone(),
                instance_id: card.instance_id.clone(),
                confirm: card.confirm,
                text: card.text.clone(),
            };
            let text = crate::typed_delivery::typed_text(&press, &checked.body);
            // As the card verb posts it: text the agent wrote is its own
            // suggestion the user chose, framed as untrusted should anything
            // read it as a block (audit A1).
            let post = NativePost {
                reason: if checked.user_text {
                    crate::agent_cards::CARD_ACTION_POST_REASON
                } else {
                    crate::agent_cards::CARD_SUGGESTION_POST_REASON
                },
                subject: format!("card action: {}", checked.label),
                untrusted: !checked.user_text,
            };
            let inbox_post = InboxPost {
                reason: post.reason,
                subject: post.subject.clone(),
                body: checked.body.clone(),
            };
            let delivery = match enqueue(
                registry,
                route,
                &card.pane_id,
                &card.agent_id,
                text,
                None,
                post,
            ) {
                Ok(delivery) => delivery,
                Err(code) => return refused(&rid, code, queue_full()),
            };
            registry
                .typed_deliveries()
                .set_inbox_post(&delivery.id, inbox_post);
            let revision = crate::agent_cards::record_typed_press(
                registry,
                state,
                &checked,
                &delivery.id,
                delivery.ledger(),
            )
            .await;
            TypedPressResult {
                message: Some(checked.entry_name.clone()),
                entry_revision: revision,
                ..accepted_typed(&rid, &delivery)
            }
        }
        _ => {
            let result = crate::agent_cards::invoke(registry, state, card, no_close()).await;
            if result.outcome == "sent" {
                if let Some(id) = result.message_id.as_deref() {
                    crate::agent_cards::note_inbox_route(
                        registry,
                        state,
                        id,
                        TypedLedger::inbox(why),
                    )
                    .await;
                }
                TypedPressResult {
                    message: result.message,
                    entry_revision: result.entry_revision,
                    ..accepted_inbox(&rid, result.message_id.unwrap_or_default(), why)
                }
            } else {
                card_refused(&rid, &result)
            }
        }
    }
}

/// `typed-card-action-batch`: `invoke-card-action-batch` with each executed
/// entry pressed as [`press`] presses a card action, under the entry's own
/// id in the batches' namespace. A preview is the inbox verb's preview. A
/// repeat of an executed batch's id with the same cards answers the first
/// execution and presses nothing again. `Err` refuses the whole request
/// before any entry ran.
pub async fn card_batch(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    mode: CardBatchMode,
    request_id: &str,
    action_id: &str,
    entries: &[CardBatchEntry],
) -> Result<CardBatchResult, String> {
    crate::agent_cards::check_batch(request_id, action_id, entries)?;
    if mode == CardBatchMode::Preview {
        return crate::agent_cards::invoke_batch(
            registry, state, mode, request_id, action_id, entries, no_close,
        )
        .await;
    }
    let requests = crate::agent_cards::typed_batch_requests(request_id, action_id, entries);
    let mut cards: Vec<(String, String, String, String)> = requests
        .iter()
        .map(|(t, _)| {
            (
                t.pane_id.clone(),
                t.agent_id.clone(),
                t.action_token.clone(),
                t.instance_id.clone(),
            )
        })
        .collect();
    cards.sort();
    let fingerprint =
        serde_json::to_string(&("typed-card-action-batch", action_id, &cards)).unwrap_or_default();
    let store = registry.typed_deliveries();
    // Review R1: reserved before any entry is pressed.
    let reservation = match store.claim_batch(request_id, &fingerprint).await {
        Claim::Run(reservation) => reservation,
        Claim::Answer(first) => return Ok(first),
        Claim::Conflict => {
            return Err(
                "this batch request id was already used for a different batch; nothing was sent"
                    .to_string(),
            );
        }
    };
    let mut outcomes = Vec::with_capacity(requests.len());
    for (target, request) in requests {
        let result = card_press_checked(registry, state, request).await;
        let delivery = if result.outcome == OUTCOME_ACCEPTED {
            let state_word = result
                .state
                .map_or("queued", crate::typed_delivery::legacy_state);
            Ok((result.delivery_id.clone().unwrap_or_default(), state_word))
        } else {
            Err((
                result
                    .code
                    .clone()
                    .unwrap_or_else(|| CODE_CARD_REFUSED.into()),
                result.message.clone().unwrap_or_default(),
            ))
        };
        let name = (result.outcome == OUTCOME_ACCEPTED)
            .then(|| result.message.clone())
            .flatten();
        outcomes.push(crate::agent_cards::typed_batch_outcome(
            &target, name, delivery,
        ));
    }
    let answer = CardBatchResult {
        request_id: request_id.to_string(),
        entries: outcomes,
    };
    reservation.complete(answer.clone(), true);
    Ok(answer)
}

/// `cancel-typed-press`: cancel delivery `delivery_id` while it waits. Its
/// answer carries the delivery's state after the call; a refusal says
/// whether the deck does not know the delivery or it is no longer waiting.
pub fn cancel(registry: &Arc<AgentPtyRegistry>, delivery_id: &str) -> TypedPressResult {
    let store = registry.typed_deliveries();
    match store.cancel(delivery_id) {
        Ok(delivery) => {
            ring_ledgers(registry, &delivery.pane_id, &delivery.agent_id);
            TypedPressResult {
                request_id: String::new(),
                outcome: OUTCOME_ACCEPTED.to_string(),
                delivery_id: Some(delivery.id.clone()),
                route: Some(delivery.route),
                state: Some(delivery.state),
                typed_text: Some(delivery.text.clone()),
                ..TypedPressResult::default()
            }
        }
        Err((code, current)) => {
            let now = store.get(delivery_id);
            let message = match code {
                // Issue #2736 (third review, auditor S2): a press the deck is
                // posting to the inbox, or posted there, was never typed.
                crate::typed_delivery::CODE_NOT_WAITING
                    if now.as_ref().is_some_and(Delivery::claimed_for_inbox) =>
                {
                    "the deck is sending this press to the agent's inbox, because it could not check that the input box was empty; it can no longer be cancelled"
                }
                crate::typed_delivery::CODE_NOT_WAITING
                    if now
                        .as_ref()
                        .is_some_and(|d| d.route == Route::Inbox || d.inbox_claimed) =>
                {
                    "the deck has already sent this press to the agent's inbox; it can no longer be cancelled"
                }
                crate::typed_delivery::CODE_NOT_WAITING => {
                    "the deck has already typed this press, or it ended; it can no longer be cancelled"
                }
                _ => "the deck holds no typed press with this id (the daemon may have restarted)",
            };
            let ledger = now.as_ref().map(Delivery::ledger);
            TypedPressResult {
                delivery_id: Some(delivery_id.to_string()),
                state: current.map(|(state, _)| state),
                fail_reason: current.and_then(|(_, fail)| fail),
                route: now.as_ref().map(|d| d.route),
                inbox_reason: ledger.and_then(|l| l.inbox_reason),
                ..refused("", code, message)
            }
        }
    }
}

/// Issue #2620 (review D1): the answer the deck gave the `typed-press`
/// named `request_id`, with its delivery's state now when the deck still
/// holds the delivery, and no state at all once it does not (review D8,
/// [`crate::typed_delivery::TypedDeliveryStore::current_status`]). A lookup
/// only: nothing is queued, typed or posted,
/// whatever it answers. An id the deck holds no answer for reads
/// [`OUTCOME_UNKNOWN`] with [`CODE_UNKNOWN_REQUEST`].
pub async fn status(registry: &Arc<AgentPtyRegistry>, request_id: &str) -> TypedPressResult {
    let store = registry.typed_deliveries();
    let Some(result) = store.recall_press(request_id).await else {
        return TypedPressResult {
            request_id: request_id.to_string(),
            outcome: OUTCOME_UNKNOWN.to_string(),
            code: Some(CODE_UNKNOWN_REQUEST.to_string()),
            message: Some(
                "the deck has no record of this press: it never took it, or it no longer remembers it"
                    .to_string(),
            ),
            ..TypedPressResult::default()
        };
    };
    store.current_status(result)
}

/// Ring the doorbells of the ledgers a typed press in `pane_id` shows in:
/// the dispatcher's Fleet row (a client re-reads `list-fleet-views`); the
/// card's doorbell rings from the cards' own refresh.
fn ring_ledgers(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: &str) {
    crate::fleet_view_store::ring_state(registry, pane_id, agent_id);
}

/// Issue #2620: what decided a press's composer reading, for the log line a
/// change of admission decision writes ([`Decision`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComposerSource {
    /// The screen alone: the empty ready box, or text in a box no probe can
    /// check.
    Screen,
    /// The composer probe: its read of the box itself, or a check it is
    /// asked for (or cannot make) because the box shows text or was touched.
    Probe,
    /// Something entered the box and the deck has no check that could read
    /// it.
    InputHold,
}

/// The facts one admission reads for `agent_id` in `pane_id`, and whether a
/// check of the box could prove it empty (the composer probe), which the
/// driver asks for only when nothing else holds the press.
struct Read {
    facts: AdmissionFacts,
    hooked: bool,
    probe_could_check: bool,
    /// What decided `facts.composer`.
    source: ComposerSource,
    /// The doorbell's clause for why the deck may not type into the
    /// generation, when it may not.
    refused: Option<&'static str>,
    /// The admission the facts were read under (the agent idle by its own
    /// hooks, at one pane event epoch), which the typing transaction asks
    /// again before each of its jobs, the paste and the Enter (review R4).
    admission: Option<crate::state::DoorbellAdmission>,
    /// The pane event epoch the admission is bound to.
    epoch: u64,
    /// The latest pane event epoch at which the agent was busy
    /// ([`crate::state::AppState::agent_busy_epoch`]), and when
    /// ([`crate::state::AppState::agent_busy_at`]).
    busy: (u64, Option<std::time::Instant>),
}

async fn read_facts(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
) -> Read {
    let (admission, hooked, status, epoch, busy) = {
        let state = state.read().await;
        (
            state.doorbell_admission(agent_id, pane_id),
            !matches!(
                state.doorbell_readiness(agent_id, pane_id).0,
                crate::state::ReadinessLevel::Unproven
            ),
            state
                .agent_status_and_activity(agent_id, pane_id)
                .map(|(status, _)| status),
            state.pane_event_epoch(pane_id),
            (
                state.agent_busy_epoch(agent_id, pane_id),
                state.agent_busy_at(agent_id, pane_id),
            ),
        )
    };
    let mut status = if status == Some(crate::state::SessionStatus::WaitingForInput) {
        StatusClass::NotReady
    } else if admission.is_some()
        && (hooked || registry.doorbell_ready_before_hooks(pane_id, agent_id))
    {
        StatusClass::Idle
    } else {
        StatusClass::Busy
    };
    let refused = registry.doorbell_refusal(pane_id, agent_id, hooked);
    let may_type = refused.is_none() && !registry.doorbell_suspended(agent_id);
    if status == StatusClass::Idle
        && may_type
        && registry.doorbell_settling(pane_id, agent_id, hooked)
    {
        status = StatusClass::NotReady;
    }
    let input = registry.pane_input_hold(pane_id, agent_id);
    let screen = registry.typed_screen(pane_id, agent_id, hooked);
    let mut probe_could_check = false;
    let (composer, source) = match screen {
        // Text in the box on screen is not always input: Claude Code draws
        // its generated next-prompt suggestion there, dim, in an empty box.
        // Where the composer probe can read the box itself, its answer
        // decides: empty once a probe read it so with nothing entered since,
        // while the box still shows what it showed when that probe was
        // admitted (a draft the agent restored into it since, with no input,
        // shows something else), and until then the press waits for the
        // check the driver asks for. Only where no probe can check the box
        // does the screen decide, and text there holds the press.
        Some(screen) if screen.shows_text => {
            if screen.probe_read_empty {
                if screen.ready {
                    (ComposerReading::ProvenEmpty, ComposerSource::Probe)
                } else {
                    if status == StatusClass::Idle {
                        status = StatusClass::NotReady;
                    }
                    (ComposerReading::CannotCheck, ComposerSource::Probe)
                }
            } else if registry.composer_probe_armable(pane_id, agent_id) {
                probe_could_check = true;
                (ComposerReading::NotEmpty, ComposerSource::Probe)
            } else {
                (ComposerReading::NotEmpty, ComposerSource::Screen)
            }
        }
        _ if input.draft => {
            // Issue #2736: the box was touched and the generation is
            // `Armable`, so a check can read it, whether or not the last
            // one failed. While the schedule waits after a failure (a
            // refusal for the screen alone after a resize included) the
            // press reads `CannotCheck`, and the driver asks the schedule's
            // retry once it falls due: nothing else asks it while no inbox
            // message rings the doorbell.
            probe_could_check = true;
            if registry.composer_probe_failing(agent_id) {
                (ComposerReading::CannotCheck, ComposerSource::Probe)
            } else {
                (ComposerReading::NotEmpty, ComposerSource::Probe)
            }
        }
        _ if input.unchecked.is_some() => (ComposerReading::CannotCheck, ComposerSource::InputHold),
        Some(screen) if screen.ready_empty => {
            (ComposerReading::ProvenEmpty, ComposerSource::Screen)
        }
        _ => {
            // No ready input box on screen (a dialog, a start-up screen).
            if status == StatusClass::Idle {
                status = StatusClass::NotReady;
            }
            (ComposerReading::CannotCheck, ComposerSource::Screen)
        }
    };
    if screen.is_some_and(|s| s.dialog) && status == StatusClass::Idle {
        status = StatusClass::NotReady;
    }
    Read {
        facts: AdmissionFacts {
            status,
            composer,
            may_type,
            paste_open: input.paste_open,
            behind_earlier: false,
        },
        hooked,
        probe_could_check,
        source,
        refused,
        admission,
        epoch,
        busy,
    }
}

/// Issue #2620 (reviews R2, R3, R7, `fleet-view/typed/017`): whether
/// `agent_id`'s generation in `pane_id` is still on the turn its latest
/// press started: a press reached it at the generation's turn gate
/// ([`crate::typed_delivery::TypedDeliveryStore::turn_gate`]) and the agent
/// has not been seen busy since (`busy`: the epoch and the moment it last
/// was), for less than [`crate::typed_delivery::TURN_START_GRACE`]. Its
/// next press waits ([`WaitReason::AgentBusy`]) until the agent's own hooks
/// report the turn under way and then idle again: one press per agent turn,
/// however soon the input box empties after the Enter and however late the
/// receipt of a native press is read. A submission that started no turn (a
/// local command, a lost report) holds the next press only for the grace.
fn turn_unfinished(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    (busy_epoch, busy_at): (u64, Option<std::time::Instant>),
) -> bool {
    registry
        .typed_deliveries()
        .turn_gate(pane_id, agent_id)
        .is_some_and(|gate| gate.unfinished(busy_epoch, busy_at, std::time::Instant::now()))
}

/// Issue #2620 (reviews R4, R8): the check a typing transaction asks before
/// each of its jobs (the paste, the Enter), from the typing task and again
/// on the PTY writer thread right before the job's first byte: the agent is
/// still admitted as it was when the driver admitted the press (`admission`:
/// idle by its own hooks at the same pane event epoch, so not even a turn
/// that started and ended in between), and a Fleet control's view
/// (`view_id`) is still the dispatcher's current one.
///
/// It never waits: it takes one `try_` snapshot of the deck's state and of
/// the Fleet views, and a lock held at that instant reads
/// [`TypedAdmission::Contended`]. The typing task asks again after an async
/// sleep ([`crate::agent_pty`]'s `admission_now`); a job the writer refused
/// on it wrote nothing and is queued again.
fn admission_check(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    admission: crate::state::DoorbellAdmission,
    view_id: Option<String>,
) -> crate::agent_pty::TypedAdmissionCheck {
    let registry = Arc::clone(registry);
    let state = Arc::clone(state);
    let (pane, agent) = (pane_id.to_string(), agent_id.to_string());
    Arc::new(move || {
        admission_snapshot(
            &registry,
            &state,
            &pane,
            &agent,
            &admission,
            view_id.as_deref(),
        )
    })
}

/// One non-blocking read of what [`admission_check`] checks.
fn admission_snapshot(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    admission: &crate::state::DoorbellAdmission,
    view_id: Option<&str>,
) -> TypedAdmission {
    if let Some(view) = view_id {
        match crate::fleet_view_store::try_current_view_id(registry, pane_id, agent_id) {
            None => return TypedAdmission::Contended,
            Some(current) if current.as_deref() != Some(view) => return TypedAdmission::Lapsed,
            Some(_) => {}
        }
    }
    let Ok(state) = state.try_read() else {
        return TypedAdmission::Contended;
    };
    if state
        .doorbell_admission(agent_id, pane_id)
        .is_some_and(|now| admission.still_holds(&now))
    {
        TypedAdmission::Holds
    } else {
        TypedAdmission::Lapsed
    }
}

/// Issue #2620: one admission decision for a generation's oldest waiting
/// typed press: what read its composer, what it read, the agent's status,
/// and the wait reason (`None`: typed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decision {
    source: ComposerSource,
    composer: ComposerReading,
    status: StatusClass,
    wait: Option<WaitReason>,
}

/// Issue #2620: the last admission decision the driver logged for each
/// generation's oldest waiting press, so a decision is logged at INFO once
/// when it changes, not on every tick: a press that waits says why in the
/// log the deck keeps by default. No text of the box is logged.
#[derive(Default)]
struct Decisions(Mutex<std::collections::HashMap<(String, String), (String, Decision)>>);

impl Decisions {
    fn note(&self, delivery_id: &str, pane: &str, agent: &str, decision: Decision) {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (pane.to_string(), agent.to_string());
        if last
            .get(&key)
            .is_some_and(|(id, seen)| id == delivery_id && *seen == decision)
        {
            return;
        }
        last.insert(key, (delivery_id.to_string(), decision));
        drop(last);
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            delivery_id = %delivery_id,
            composer_source = ?decision.source,
            composer = ?decision.composer,
            status = ?decision.status,
            wait = ?decision.wait,
            "typed press: admission decision"
        );
    }

    /// The generation has no press waiting any more.
    fn forget(&self, pane: &str, agent: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(pane.to_string(), agent.to_string()));
    }
}

/// Run the typed-delivery driver for as long as the returned task lives.
///
/// Each turn, for every agent generation with a press that has not ended:
/// a generation that no longer holds its pane fails its waiting presses
/// ([`FailReason::AgentGone`], nothing typed into its successor); a Fleet
/// control pressed in a view its dispatcher has since replaced fails
/// ([`FailReason::ViewReplaced`]); otherwise the oldest waiting press is
/// admitted ([`crate::typed_delivery::admit`]) and typed, or its wait reason
/// recorded. One press is typed at a time per generation.
pub fn spawn_driver(
    registry: Arc<AgentPtyRegistry>,
    state: crate::state::SharedState,
) -> tokio::task::JoinHandle<()> {
    let typing: Arc<Mutex<HashSet<(String, String)>>> = Arc::default();
    let decisions = Decisions::default();
    tokio::spawn(async move {
        loop {
            let open = registry.typed_deliveries().open_generations();
            let wait = if open.is_empty() {
                DRIVER_IDLE
            } else {
                DRIVER_TICK
            };
            registry.typed_deliveries().changed(wait).await;
            for (pane, agent) in registry.typed_deliveries().open_generations() {
                drive_one(&registry, &state, &typing, &decisions, pane, agent).await;
            }
        }
    })
}

async fn drive_one(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    typing: &Arc<Mutex<HashSet<(String, String)>>>,
    decisions: &Decisions,
    pane: String,
    agent: String,
) {
    let store = registry.typed_deliveries();
    let key = (pane.clone(), agent.clone());
    if typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
    {
        return;
    }
    settle_native(registry, &pane, &agent).await;
    if registry.pane_current_agent_id(&pane).as_deref() != Some(agent.as_str())
        || !registry.agent_is_live_on_pane(&agent, &pane)
    {
        if !store
            .fail_waiting(&pane, &agent, FailReason::AgentGone, None)
            .is_empty()
        {
            ring_ledgers(registry, &pane, &agent);
        }
        return;
    }
    if let Some(view) = crate::fleet_view_store::current_view_id(registry, &pane, &agent)
        && !store
            .fail_waiting(&pane, &agent, FailReason::ViewReplaced, Some(&view))
            .is_empty()
    {
        ring_ledgers(registry, &pane, &agent);
    }
    let open = store.open_of(&pane, &agent);
    let Some(first) = open.first() else {
        decisions.forget(&pane, &agent);
        return;
    };
    if first.state != TypedState::Waiting {
        return;
    }
    if first.route == Route::Native {
        match native_wait(registry, state, &pane, &agent).await {
            Err(reason) => {
                if store.set_waiting(&pane, &agent, reason) {
                    ring_ledgers(registry, &pane, &agent);
                }
            }
            Ok(epoch) => hand_over(registry, first, epoch).await,
        }
        return;
    }
    let mut read = read_facts(registry, state, &pane, &agent).await;
    if read.facts.status == StatusClass::Idle && turn_unfinished(registry, &pane, &agent, read.busy)
    {
        read.facts.status = StatusClass::Busy;
    }
    let verdict = crate::typed_delivery::admit(&read.facts);
    let reason = match verdict {
        Admission::Type => None,
        Admission::Wait(WaitReason::CannotType)
            if read.refused.is_some_and(screen_unrecognised) =>
        {
            let closed = registry
                .release_window_closed(&pane, &agent)
                .unwrap_or(false);
            if screen_settled_unrecognised(read.refused, closed) {
                // The deck will never type into this generation: end its
                // waiting presses rather than hold them forever. A new press
                // to it takes the inbox route (`route_of`).
                if !store
                    .fail_waiting(&pane, &agent, FailReason::ScreenNotRecognised, None)
                    .is_empty()
                {
                    ring_ledgers(registry, &pane, &agent);
                }
                return;
            }
            Some(WaitReason::ScreenNotRecognised)
        }
        Admission::Wait(reason) => Some(reason),
    };
    decisions.note(
        &first.id,
        &pane,
        &agent,
        Decision {
            source: read.source,
            composer: read.facts.composer,
            status: read.facts.status,
            wait: reason,
        },
    );
    if let Some(reason) = reason {
        if matches!(
            reason,
            WaitReason::InputNotEmpty | WaitReason::CannotCheckInput
        ) && read.probe_could_check
        {
            // A box a check can read, touched or showing text: ask the
            // composer probe, on the schedule the doorbell's tick uses. A
            // press waiting because the last check failed asks too
            // (#2736): the schedule decides when its retry is due, so this
            // asks no more often than the doorbell's tick would.
            registry.composer_probe_typed_check(&pane, &agent);
        }
        if store.set_waiting(&pane, &agent, reason) {
            ring_ledgers(registry, &pane, &agent);
        }
        if store
            .inbox_post_due(&first.id, std::time::Instant::now())
            .is_some()
        {
            spawn_inbox_handoff(registry, state, typing, key, first.clone());
        }
        return;
    }
    // Admitted only while the agent is idle, so its admission is there.
    let Some(admission) = read.admission else {
        return;
    };
    if !store.start_typing(&first.id) {
        return;
    }
    ring_ledgers(registry, &pane, &agent);
    typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    let admitted = admission_check(
        registry,
        state,
        &pane,
        &agent,
        admission,
        first.view_id.clone(),
    );
    let registry = Arc::clone(registry);
    let typing = Arc::clone(typing);
    let id = first.id.clone();
    let text = first.text.clone();
    let view_id = first.view_id.clone();
    let hooked = read.hooked;
    let epoch = read.epoch;
    tokio::spawn(async move {
        let outcome = registry
            .type_press(&pane, &agent, &id, &text, hooked, admitted)
            .await;
        let store = registry.typed_deliveries();
        match outcome {
            TypeOutcome::NotTyped(reason) => store.back_to_waiting(&id, reason),
            TypeOutcome::Gone => store.finish(&id, TypedState::Failed, Some(FailReason::AgentGone)),
            // The admission still held at the Enter, so `epoch` is the one
            // the turn the press started is counted from.
            TypeOutcome::Submitted => store.submitted(&id, TypedState::Delivered, epoch),
            TypeOutcome::Unconfirmed => store.submitted(&id, TypedState::Unconfirmed, epoch),
            TypeOutcome::LeftInInput => {
                store.finish(&id, TypedState::Failed, Some(FailReason::LeftInInput))
            }
            TypeOutcome::AdmissionLost => {
                let current = crate::fleet_view_store::current_view_id(&registry, &pane, &agent);
                if view_id
                    .as_deref()
                    .is_some_and(|view| current.as_deref() != Some(view))
                {
                    // "A press acts only on the view you made it in."
                    store.finish(&id, TypedState::Failed, Some(FailReason::ViewReplaced));
                } else {
                    // The agent moved on (a turn started, a dialog): the
                    // press waits for it to be idle again.
                    store.back_to_waiting(&id, WaitReason::AgentBusy);
                }
            }
        }
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            delivery_id = %id,
            ?outcome,
            "typed press"
        );
        typing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        ring_ledgers(&registry, &pane, &agent);
    });
}

/// Issue #2736 (third review, test seam): where an inbox handoff waits once
/// it has prepared the post and before it takes the Fleet turn and claims
/// the press ([`AgentPtyRegistry::pause_point`], a no-op outside tests).
const INBOX_PREPARED_PAUSE: &str = "typed-inbox-prepared";
/// Issue #2736 (third review, test seam): where an inbox handoff blocks
/// right after claiming the press, inside the Fleet turn, before the inbox
/// is asked ([`AgentPtyRegistry::pause_point_sync`], a no-op outside tests).
const INBOX_CLAIMED_PAUSE: &str = "typed-inbox-claimed";
/// Issue #2736 (third review, test seam): a fault injected between claiming
/// the press and asking the inbox to take it
/// ([`AgentPtyRegistry::fault_point`], a no-op outside tests).
const INBOX_BEFORE_POST_FAULT: &str = "typed-inbox-before-post";
/// Issue #2736 (third review, test seam): a fault injected right after the
/// inbox took the post, before the claim is settled.
const INBOX_AFTER_POST_FAULT: &str = "typed-inbox-after-post";

/// Issue #2736 (third review, reviewer N2 and auditor B1): run typed press
/// `first`'s inbox handoff ([`send_to_inbox`]) on a task of its own, so the
/// driver goes on with every other generation while this one waits for the
/// Fleet turn (up to [`crate::fleet_view_store::TURN_DEADLINE`]). Its
/// generation (`key`) stays in `typing` until the task ends, however it ends
/// (an abort or a panic included), so the driver starts no second handoff or
/// typing of it meanwhile, and takes it up again once it has.
fn spawn_inbox_handoff(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    typing: &Arc<Mutex<HashSet<(String, String)>>>,
    key: (String, String),
    first: Delivery,
) -> tokio::task::JoinHandle<()> {
    /// Takes the generation out of `typing` when the handoff's task ends.
    struct Held {
        typing: Arc<Mutex<HashSet<(String, String)>>>,
        key: (String, String),
    }
    impl Drop for Held {
        fn drop(&mut self) {
            self.typing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.key);
        }
    }
    typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    let held = Held {
        typing: Arc::clone(typing),
        key,
    };
    let registry = Arc::clone(registry);
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let _held = held;
        send_to_inbox(&registry, &state, first).await;
    })
}

/// Issue #2736: typed press `first` waited
/// [`crate::typed_delivery::CANNOT_CHECK_INBOX_AFTER`] because the deck
/// can't check that its agent's input box is empty: post it to the agent's
/// inbox as the inbox verb it replaces would have, end it, and move the
/// Fleet row's and the card's record of it onto the inbox message, so both
/// clients show it on the inbox route from now on. The inbox does not type
/// into a box the deck can't check either: the doorbell keeps its own holds
/// (PRD #1666's Q35-16 and Q35-21), and the agent's hooks hand the message
/// over at its next turn's start or end. A post the inbox refuses ends the
/// press failed.
///
/// In this order (second and third reviews of PRD #2737):
/// - the post is prepared first, a long body saved to the agent's working
///   directory included, outside the Fleet turn, so a slow save holds no
///   other Fleet operation (auditor S4); a handoff that goes no further
///   posts nothing and removes what it saved;
/// - a Fleet control is compared with the dispatcher's current view, and
///   claimed and posted, in the Fleet store's turn, which a publication takes
///   too: a control whose view was replaced fails
///   [`FailReason::ViewReplaced`] (or [`FailReason::AgentGone`] when its
///   dispatcher is gone, reviewer N2) and is never posted (auditor B2);
/// - the press is claimed in the typed store before anything is posted
///   ([`crate::typed_delivery::TypedDeliveryStore::claim_inbox_post`]), so a
///   cancel that came first means nothing is posted, and a cancel that comes
///   after is refused as no longer waiting (auditor B1, reviewer B2.2). The
///   claim is owned ([`crate::typed_delivery::InboxClaim`]): if this
///   handoff ends before the post, the press waits again; once the inbox
///   took it, it ends on the inbox route with that message's id, recorded
///   before anything else (third review, auditor B1);
/// - the Fleet record moves onto the inbox message in the same turn; a
///   card's record moves on a task of its own, since it waits for the
///   cards' turn and its refresh, and a card refresh that comes first moves
///   it as well, so a stalled card store holds up neither the press's end
///   nor the driver (third review, auditor B1, reviewer S1).
async fn send_to_inbox(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    first: Delivery,
) {
    let store = registry.typed_deliveries();
    let Some(post) = store.inbox_post_due(&first.id, std::time::Instant::now()) else {
        return;
    };
    let prepared = crate::agent_cards::prepare_card_message(
        registry,
        &first.pane_id,
        &first.agent_id,
        post.reason,
        post.subject,
        post.body,
    );
    registry.pause_point(INBOX_PREPARED_PAUSE).await;
    let ledger = TypedLedger::inbox(Some(InboxReason::CannotCheckInput));
    let gone = || {
        registry.pane_current_agent_id(&first.pane_id).as_deref() != Some(first.agent_id.as_str())
    };
    let handed = crate::fleet_view_store::with_view_current(
        registry,
        &first.pane_id,
        &first.agent_id,
        first.view_id.as_deref(),
        || {
            let mut claim = store.claim_inbox_post(&first.id, std::time::Instant::now())?;
            registry.pause_point_sync(INBOX_CLAIMED_PAUSE);
            let posted = prepared.and_then(|prepared| {
                let _ = registry.fault_point(INBOX_BEFORE_POST_FAULT);
                claim.posting();
                crate::agent_cards::commit_card_message(registry, prepared)
            });
            Some(match posted {
                Ok(inbox_id) => {
                    claim.accepted(inbox_id.clone());
                    let _ = registry.fault_point(INBOX_AFTER_POST_FAULT);
                    // Ends the press on the inbox route with `inbox_id`.
                    drop(claim);
                    let moved = crate::fleet_view_store::move_typed_to_inbox(
                        registry,
                        &first.pane_id,
                        &first.agent_id,
                        &first.id,
                        &inbox_id,
                        ledger.clone(),
                    );
                    Ok((inbox_id, moved))
                }
                Err(why) => {
                    claim.refused(if gone() {
                        FailReason::AgentGone
                    } else {
                        FailReason::NotTaken
                    });
                    Err(why)
                }
            })
        },
    )
    .await;
    match handed {
        // Busy: the press still waits, and the next tick tries again.
        // Cancelled, or no longer due, before the claim: nothing was posted.
        Err(crate::fleet_view_store::ViewCheck::Busy) | Ok(None) => {}
        Err(crate::fleet_view_store::ViewCheck::Replaced) => {
            // "A press acts only on the view you made it in." A dispatcher
            // that is gone holds no view either (reviewer N2).
            let reason = if gone() {
                FailReason::AgentGone
            } else {
                FailReason::ViewReplaced
            };
            store.fail_waiting_one(&first.id, reason);
            ring_ledgers(registry, &first.pane_id, &first.agent_id);
        }
        Ok(Some(Err(why))) => {
            tracing::warn!(
                target: "doorbell",
                pane_id = %first.pane_id,
                agent_id = %first.agent_id,
                delivery_id = %first.id,
                %why,
                "typed press: the inbox did not take it after the deck could not check the box"
            );
            ring_ledgers(registry, &first.pane_id, &first.agent_id);
        }
        Ok(Some(Ok((inbox_id, fleet_moved)))) => {
            tracing::info!(
                target: "doorbell",
                pane_id = %first.pane_id,
                agent_id = %first.agent_id,
                delivery_id = %first.id,
                message_id = %inbox_id,
                "typed press: sent to the inbox after the deck could not check the box"
            );
            ring_ledgers(registry, &first.pane_id, &first.agent_id);
            if !fleet_moved {
                // A press is recorded by the Fleet view or by a card, never
                // both: only a card's record is left to move.
                let registry = Arc::clone(registry);
                let state = Arc::clone(state);
                let id = first.id.clone();
                tokio::spawn(async move {
                    crate::agent_cards::move_typed_press_to_inbox(
                        &registry, &state, &id, &inbox_id, ledger,
                    )
                    .await;
                });
            }
        }
    }
}

/// Issue #2620: whether the doorbell's refusal `clause` says the deck did not
/// recognise the generation from its start-up screen
/// ([`WaitReason::ScreenNotRecognised`]): no release latched from its header
/// (Claude Code's `--ax-screen-reader` mode draws none), two releases, or a
/// pane the release scanner could not read.
fn screen_unrecognised(clause: &str) -> bool {
    use crate::doorbell_activation::NoGo;
    [
        NoGo::UnknownRelease,
        NoGo::ReleaseConflict,
        NoGo::ScannerGeometry,
        NoGo::ScannerBudget,
    ]
    .iter()
    .any(|no| no.clause() == clause)
}

/// Issue #2620: whether the doorbell's refusal `clause` says the deck has
/// settled on not recognising a generation's start-up screen, so it will
/// never type into it: a release conflict or a dropped scanner at once, and
/// no release latched (`unknown_release`) only once the start-up window
/// closed (`window_closed`), since during start-up the header may still be
/// drawn.
fn screen_settled_unrecognised(clause: Option<&str>, window_closed: bool) -> bool {
    use crate::doorbell_activation::NoGo;
    match clause {
        Some(clause) if clause == NoGo::UnknownRelease.clause() => window_closed,
        Some(clause) => screen_unrecognised(clause),
        None => false,
    }
}

/// Issue #2620: why native press of `agent_id` in `pane_id` waits, or, when
/// it may be handed over now, the pane event epoch it is handed over at. The
/// typed route's busy gate without its input-box checks (the integration
/// never touches the box): the generation's integration still honours the
/// verbatim mark, the agent's own hooks report it idle and not at a dialog,
/// and the turn its latest press started has ended (`turn_unfinished`: one
/// press per turn).
async fn native_wait(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
) -> Result<u64, WaitReason> {
    if !registry.inbox().honours_verbatim(pane_id, agent_id) {
        return Err(WaitReason::AgentNotReady);
    }
    let (status, hooked, idle, epoch, busy) = {
        let state = state.read().await;
        (
            state
                .agent_status_and_activity(agent_id, pane_id)
                .map(|(status, _)| status),
            !matches!(
                state.doorbell_readiness(agent_id, pane_id).0,
                crate::state::ReadinessLevel::Unproven
            ),
            state.doorbell_admission(agent_id, pane_id).is_some(),
            state.pane_event_epoch(pane_id),
            (
                state.agent_busy_epoch(agent_id, pane_id),
                state.agent_busy_at(agent_id, pane_id),
            ),
        )
    };
    if status == Some(crate::state::SessionStatus::WaitingForInput) || !hooked {
        return Err(WaitReason::AgentNotReady);
    }
    if !idle || turn_unfinished(registry, pane_id, agent_id, busy) {
        return Err(WaitReason::AgentBusy);
    }
    Ok(epoch)
}

/// Issue #2620: hand native press `first` over at pane event epoch `epoch`:
/// post it to its agent's inbox marked verbatim, for the integration to
/// submit as a user message. A post the inbox refuses ends the press failed:
/// the agent is gone, or the inbox would not take it.
async fn hand_over(registry: &Arc<AgentPtyRegistry>, first: &Delivery, epoch: u64) {
    let store = registry.typed_deliveries();
    let Some(post) = first.native.clone() else {
        return;
    };
    if !store.start_typing(&first.id) {
        return;
    }
    match post_native(
        registry,
        &first.pane_id,
        &first.agent_id,
        &first.text,
        &post,
    ) {
        Ok(inbox_id) => {
            tracing::info!(
                target: "doorbell",
                pane_id = %first.pane_id,
                agent_id = %first.agent_id,
                delivery_id = %first.id,
                message_id = %inbox_id,
                "native press handed to the agent's integration"
            );
            store.hand_native(&first.id, inbox_id, epoch);
        }
        Err(fail) => {
            tracing::warn!(
                target: "doorbell",
                pane_id = %first.pane_id,
                agent_id = %first.agent_id,
                delivery_id = %first.id,
                ?fail,
                "native press: the inbox did not take it"
            );
            store.finish(&first.id, TypedState::Failed, Some(fail));
        }
    }
    ring_ledgers(registry, &first.pane_id, &first.agent_id);
}

/// Issue #2620: post `text` to `agent_id`'s inbox in `pane_id` as `post`
/// says, marked verbatim, while that generation still holds its pane. The
/// inbox message's id, or why the press failed.
fn post_native(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    text: &str,
    post: &NativePost,
) -> Result<String, FailReason> {
    let still_live = || registry.pane_current_agent_id(pane_id).as_deref() == Some(agent_id);
    if !still_live() {
        return Err(FailReason::AgentGone);
    }
    let content = crate::inbox::Content {
        from: crate::inbox::Sender::Deck {
            reason: post.reason.to_string(),
        },
        subject: post.subject.clone(),
        body: text.to_string(),
        body_trust: if post.untrusted {
            crate::inbox::BodyTrust::Untrusted
        } else {
            crate::inbox::BodyTrust::Trusted
        },
        spill_path: None,
        id: None,
        preface: None,
        provenance: None,
    };
    let to = crate::inbox::Recipient::bound(pane_id, agent_id.to_string());
    let inbox = registry.inbox();
    let refusal = |error: crate::inbox::PostError| match error {
        crate::inbox::PostError::RecipientGone { .. } => FailReason::AgentGone,
        _ => FailReason::NotTaken,
    };
    inbox.admit_direct(&to, &content).map_err(refusal)?;
    inbox
        .post_verbatim_where(to, content, &still_live)
        .map(|id| id.to_string())
        .map_err(refusal)
}

/// Issue #2620: settle the native presses of `agent_id` in `pane_id` that
/// were handed over, from the inbox: taken by the agent (its integration
/// reported it started on the message) is delivered, and opens the gate for
/// the next native press only once the agent's status moves on; a message
/// the inbox gave up on is failed; one the inbox no longer keeps, or whose
/// delivery is uncertain (it may have reached the agent, nobody holds it,
/// and a native press is never repeated automatically: ruling 8), is
/// unconfirmed. Anything else is still on its way.
async fn settle_native(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: &str) {
    let store = registry.typed_deliveries();
    let handed: Vec<Delivery> = store
        .open_of(pane_id, agent_id)
        .into_iter()
        .filter(Delivery::handed_native)
        .collect();
    if handed.is_empty() {
        return;
    }
    let mut changed = false;
    for delivery in handed {
        let Some(inbox_id) = delivery.inbox_id.as_deref() else {
            continue;
        };
        use crate::inbox::StateName;
        match registry.inbox().message_state(pane_id, inbox_id) {
            Some((StateName::Acknowledged, _)) => {
                // Review R2: the turn gate is not this moment's: the agent
                // may have finished its turn before the receipt was read.
                // Review R7: nor the post's: a turn between the post and
                // the integration's submission is not the press's. It is
                // the moment the hub recorded right before the submission:
                // the receiver's approval (`may`), or for a press handed
                // over through a doorbell fetch, that fetch (review R10).
                // A press with neither on record (its mark pushed out past
                // `MAX_VERBATIM_MARKS`, for one) falls back to its
                // hand-over epoch.
                let approved = registry.inbox().verbatim_approved_at(inbox_id);
                store.native_taken(&delivery.id, approved);
                changed = true;
            }
            Some((StateName::Undeliverable, reason)) => {
                let fail = match reason {
                    Some(crate::inbox::UndeliverableReason::AgentExited) => FailReason::AgentGone,
                    _ => FailReason::NotTaken,
                };
                store.finish(&delivery.id, TypedState::Failed, Some(fail));
                changed = true;
            }
            // Ruling 8: possibly handed and no longer held, with no automatic
            // repeat to follow: it may have reached the agent, and the user
            // checks its pane before sending it again.
            Some(_)
                if registry
                    .inbox()
                    .delivery_uncertain(pane_id, agent_id, inbox_id) =>
            {
                store.finish(&delivery.id, TypedState::Unconfirmed, None);
                changed = true;
            }
            Some(_) => {}
            None => {
                store.finish(&delivery.id, TypedState::Unconfirmed, None);
                changed = true;
            }
        }
    }
    if changed {
        ring_ledgers(registry, pane_id, agent_id);
    }
}

#[cfg(test)]
mod tests {
    use super::{screen_settled_unrecognised, screen_unrecognised};
    use crate::doorbell_activation::NoGo;

    /// A registry, an empty deck state, and a typed press to pane `p`, agent
    /// `D`, made in `view_id`, that has waited past the inbox bound because
    /// the deck can't check its box. No agent runs in the pane.
    fn overdue_press(
        view_id: Option<String>,
    ) -> (
        std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
        crate::state::SharedState,
        crate::typed_delivery::Delivery,
    ) {
        use crate::typed_delivery::{CANNOT_CHECK_INBOX_AFTER, InboxPost, WaitReason};
        let registry = std::sync::Arc::new(crate::agent_pty::AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let store = registry.typed_deliveries();
        let d = store
            .enqueue("p", "D", "Merge #41.".into(), view_id)
            .unwrap();
        store.set_inbox_post(
            &d.id,
            InboxPost {
                reason: "fleet-control",
                subject: "fleet view control".into(),
                body: "Merge #41.".into(),
            },
        );
        store.set_waiting("p", "D", WaitReason::CannotCheckInput);
        store.backdate_cannot_check(&d.id, CANNOT_CHECK_INBOX_AFTER);
        assert!(
            store
                .inbox_post_due(&d.id, std::time::Instant::now())
                .is_some()
        );
        let d = store.get(&d.id).unwrap();
        (registry, state, d)
    }

    /// A registry with an idle agent live in pane `p` (a dispatcher with a
    /// stored view when `with_view`), an empty deck state, and a typed press
    /// to that agent, made in that view, that has waited past the inbox bound
    /// because the deck can't check its box. Its inbox takes a post, so a
    /// test sees whether one was made.
    fn live_overdue_press(
        with_view: bool,
    ) -> (
        std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
        crate::state::SharedState,
        crate::typed_delivery::Delivery,
    ) {
        use crate::typed_delivery::{CANNOT_CHECK_INBOX_AFTER, InboxPost, WaitReason};
        let registry = std::sync::Arc::new(crate::agent_pty::AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let agent = registry.insert_idle_member_for_test("p", "team-1", true);
        let view_id = with_view.then(|| {
            registry
                .set_authoring_kind(&agent, crate::authoring_seeds::AuthoringKind::Dispatcher)
                .unwrap();
            crate::fleet_view_store::publish_for_test(&registry, "p", &agent)
        });
        let store = registry.typed_deliveries();
        let d = store
            .enqueue("p", &agent, "Merge #41.".into(), view_id)
            .unwrap();
        store.set_inbox_post(
            &d.id,
            InboxPost {
                reason: "fleet-control",
                subject: "fleet view control".into(),
                body: "Merge #41.".into(),
            },
        );
        store.set_waiting("p", &agent, WaitReason::CannotCheckInput);
        store.backdate_cannot_check(&d.id, CANNOT_CHECK_INBOX_AFTER);
        let d = store.get(&d.id).unwrap();
        (registry, state, d)
    }

    /// How many messages the inbox of pane `p` took.
    fn posts(registry: &crate::agent_pty::AgentPtyRegistry) -> usize {
        registry.inbox().list("p").len()
    }

    /// The driver's set of generations it is typing into or handing over.
    fn typing() -> std::sync::Arc<std::sync::Mutex<std::collections::HashSet<(String, String)>>> {
        std::sync::Arc::default()
    }

    /// Scenario: The user cancels a typed press that has waited past the inbox bound, first before the handoff starts and then, for a second press, while the handoff is under way: it has prepared the post and is held before it claims the press. Either way the cancel wins, the press stays cancelled, and the agent's live inbox, which would take a post, took none (issue #2736, second review: auditor B1, reviewer B2.2; third review: auditor S1, reviewer S2).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_press_cancelled_before_the_inbox_handoff_is_not_posted() {
        use crate::typed_delivery::TypedState;
        let (registry, state, d) = live_overdue_press(false);
        assert!(registry.typed_deliveries().cancel(&d.id).is_ok());
        super::send_to_inbox(&registry, &state, d.clone()).await;
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.state, after.fail_reason, after.inbox_id),
            (TypedState::Cancelled, None, None)
        );
        assert_eq!(posts(&registry), 0, "nothing was posted");

        let (registry, state, d) = live_overdue_press(false);
        let (reached, release) = registry.pause_at_for_test(super::INBOX_PREPARED_PAUSE);
        let handoff = tokio::spawn({
            let (registry, state, d) = (registry.clone(), state.clone(), d.clone());
            async move { super::send_to_inbox(&registry, &state, d).await }
        });
        reached.await.expect("the handoff prepared the post");
        assert!(
            registry.typed_deliveries().cancel(&d.id).is_ok(),
            "the cancel lands during the handoff"
        );
        release.send(()).unwrap();
        handoff.await.unwrap();
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.state, after.fail_reason, after.inbox_id),
            (TypedState::Cancelled, None, None)
        );
        assert_eq!(posts(&registry), 0, "the cancel won: nothing was posted");
    }

    /// Scenario: A Fleet control pressed in one view waits past the inbox bound, and its dispatcher, live and able to take a post, publishes a replacement view: once before the handoff starts, and once through the deck's own publication while the handoff is held after preparing the post. The handoff fails the control as view replaced, and the dispatcher's inbox took no post (issue #2736, second review: auditor B2; third review: auditor S1, reviewer S2).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_control_whose_view_was_replaced_is_not_posted_to_the_inbox() {
        use crate::typed_delivery::{FailReason, TypedState};
        let (registry, state, d) = live_overdue_press(true);
        crate::fleet_view_store::publish_for_test(&registry, "p", &d.agent_id);
        super::send_to_inbox(&registry, &state, d.clone()).await;
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.state, after.fail_reason, after.inbox_id),
            (TypedState::Failed, Some(FailReason::ViewReplaced), None)
        );
        assert_eq!(posts(&registry), 0);

        let (registry, state, d) = live_overdue_press(true);
        let (reached, release) = registry.pause_at_for_test(super::INBOX_PREPARED_PAUSE);
        let handoff = tokio::spawn({
            let (registry, state, d) = (registry.clone(), state.clone(), d.clone());
            async move { super::send_to_inbox(&registry, &state, d).await }
        });
        reached.await.expect("the handoff prepared the post");
        let published = crate::fleet_view_store::store(
            &registry,
            &state,
            "p",
            &d.agent_id,
            include_str!("../tests/fixtures/fleet_view/dispatcher_view.json"),
        )
        .await;
        assert!(published.accepted, "{published:?}");
        release.send(()).unwrap();
        handoff.await.unwrap();
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.state, after.fail_reason, after.inbox_id),
            (TypedState::Failed, Some(FailReason::ViewReplaced), None)
        );
        assert_eq!(
            posts(&registry),
            0,
            "the replacement won: nothing was posted"
        );
    }

    /// Scenario: A Fleet control's inbox handoff is held right after it claimed the press, inside the Fleet turn. Meanwhile the deck's own publication of a new view waits for that turn, a cancel is refused with words that say the press is being sent to the inbox, and the press's status names the inbox handoff rather than typing. Released, the handoff posts exactly once under the view the press was made in, the status reads the inbox route with that message's id, and only then is the publication stored (issue #2736, third review: auditor S1, S2, reviewer S2, N1).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_publication_waits_behind_a_claimed_inbox_handoff() {
        use crate::typed_delivery::{InboxReason, Route, TypedState};
        let (registry, state, d) = live_overdue_press(true);
        let (reached, release) = registry.pause_at_sync_for_test(super::INBOX_CLAIMED_PAUSE);
        let handoff = tokio::spawn({
            let (registry, state, d) = (registry.clone(), state.clone(), d.clone());
            async move { super::send_to_inbox(&registry, &state, d).await }
        });
        tokio::task::spawn_blocking(move || reached.recv())
            .await
            .unwrap()
            .expect("the handoff claimed the press");
        let publication = tokio::spawn({
            let (registry, state, agent) = (registry.clone(), state.clone(), d.agent_id.clone());
            async move {
                crate::fleet_view_store::store(
                    &registry,
                    &state,
                    "p",
                    &agent,
                    include_str!("../tests/fixtures/fleet_view/dispatcher_view.json"),
                )
                .await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !publication.is_finished(),
            "the publication waits for the handoff's turn"
        );
        let refused = super::cancel(&registry, &d.id);
        assert_eq!(
            refused.code.as_deref(),
            Some(crate::typed_delivery::CODE_NOT_WAITING)
        );
        let words = refused.message.unwrap_or_default();
        assert!(
            words.contains("sending this press to the agent's inbox"),
            "{words}"
        );
        assert!(!words.contains("typed"), "{words}");
        assert_eq!(refused.inbox_reason, Some(InboxReason::CannotCheckInput));
        let claimed = registry.typed_deliveries().get(&d.id).unwrap().ledger();
        assert_eq!(
            (claimed.route, claimed.typed_state, claimed.inbox_reason),
            (
                Some(Route::Typed),
                Some(TypedState::Typing),
                Some(InboxReason::CannotCheckInput)
            ),
            "the status names the inbox handoff"
        );
        assert_eq!(posts(&registry), 0, "claimed, not yet posted");
        release.send(()).unwrap();
        handoff.await.unwrap();
        let published = publication.await.unwrap();
        assert!(published.accepted, "{published:?}");
        assert_eq!(posts(&registry), 1, "posted once");
        let posted = registry.inbox().list("p")[0].id.to_string();
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.route, after.inbox_id.as_deref()),
            (Route::Inbox, Some(posted.as_str()))
        );
    }

    /// Scenario: A typed press's inbox handoff panics after claiming the press and before asking the inbox. The claim it owned puts the press back to waiting, due at once, with nothing posted and its generation free for the driver again; the next handoff posts it once and the press ends on the inbox route with that message's id (issue #2736, third review: auditor B1, reviewer S3).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_an_inbox_handoff_that_unwinds_before_the_post_waits_again() {
        use crate::typed_delivery::{Route, TypedState, WaitReason};
        let (registry, state, d) = live_overdue_press(false);
        let typing = typing();
        let key = ("p".to_string(), d.agent_id.clone());
        registry.inject_fault_for_test(
            super::INBOX_BEFORE_POST_FAULT,
            crate::agent_pty::TestFault::Panic("injected: before the post"),
        );
        let first =
            super::spawn_inbox_handoff(&registry, &state, &typing, key.clone(), d.clone()).await;
        assert!(first.unwrap_err().is_panic());
        let store = registry.typed_deliveries();
        let back = store.get(&d.id).unwrap();
        assert_eq!(
            (back.state, back.wait_reason, back.inbox_claimed),
            (
                TypedState::Waiting,
                Some(WaitReason::CannotCheckInput),
                false
            )
        );
        assert!(
            store
                .inbox_post_due(&d.id, std::time::Instant::now())
                .is_some(),
            "due again at once"
        );
        assert!(
            typing.lock().unwrap().is_empty(),
            "the driver may try again"
        );
        assert_eq!(posts(&registry), 0);
        assert!(store.has_open("p", &d.agent_id));

        super::spawn_inbox_handoff(&registry, &state, &typing, key, d.clone())
            .await
            .unwrap();
        assert_eq!(posts(&registry), 1);
        let posted = registry.inbox().list("p")[0].id.to_string();
        let sent = store.get(&d.id).unwrap();
        assert_eq!(
            (sent.route, sent.inbox_id.as_deref()),
            (Route::Inbox, Some(posted.as_str()))
        );
        assert!(!store.has_open("p", &d.agent_id));
    }

    /// Scenario: A typed press's inbox handoff is aborted after it prepared the post and before it claimed the press. Nothing was claimed or posted, the generation is free for the driver again, and the next handoff posts the press once (issue #2736, third review: auditor B1).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_an_aborted_inbox_handoff_posts_nothing_and_recovers() {
        use crate::typed_delivery::{Route, TypedState};
        let (registry, state, d) = live_overdue_press(false);
        let typing = typing();
        let key = ("p".to_string(), d.agent_id.clone());
        let (reached, _release) = registry.pause_at_for_test(super::INBOX_PREPARED_PAUSE);
        let handoff =
            super::spawn_inbox_handoff(&registry, &state, &typing, key.clone(), d.clone());
        reached.await.expect("the handoff prepared the post");
        handoff.abort();
        assert!(handoff.await.unwrap_err().is_cancelled());
        let store = registry.typed_deliveries();
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Waiting);
        assert!(typing.lock().unwrap().is_empty());
        assert_eq!(posts(&registry), 0);

        super::spawn_inbox_handoff(&registry, &state, &typing, key, d.clone())
            .await
            .unwrap();
        assert_eq!(posts(&registry), 1);
        assert_eq!(store.get(&d.id).unwrap().route, Route::Inbox);
    }

    /// Scenario: A typed press's inbox handoff panics right after the inbox took the post. The claim it owned had recorded the message's id first, so the press ends on the inbox route with that id, is not posted again by a later handoff, and holds the doorbell back no longer (issue #2736, third review: auditor B1, reviewer S3).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_an_inbox_handoff_that_unwinds_after_the_post_ends_sent() {
        use crate::typed_delivery::Route;
        let (registry, state, d) = live_overdue_press(false);
        let typing = typing();
        let key = ("p".to_string(), d.agent_id.clone());
        registry.inject_fault_for_test(
            super::INBOX_AFTER_POST_FAULT,
            crate::agent_pty::TestFault::Panic("injected: after the post"),
        );
        let first =
            super::spawn_inbox_handoff(&registry, &state, &typing, key.clone(), d.clone()).await;
        assert!(first.unwrap_err().is_panic());
        assert_eq!(posts(&registry), 1);
        let posted = registry.inbox().list("p")[0].id.to_string();
        let store = registry.typed_deliveries();
        let sent = store.get(&d.id).unwrap();
        assert_eq!(
            (sent.route, sent.inbox_id.as_deref()),
            (Route::Inbox, Some(posted.as_str()))
        );
        assert!(!store.has_open("p", &d.agent_id));
        super::spawn_inbox_handoff(&registry, &state, &typing, key, d.clone())
            .await
            .unwrap();
        assert_eq!(posts(&registry), 1, "never posted twice");
    }

    /// Scenario: An agent card's typed press is handed to the inbox while another operation holds the cards' turn. The handoff finishes without waiting for that turn: the press ends on the inbox route with the message's id at once and holds the doorbell back no longer, while the card's record still names the typed press; once the turn is released the card's record moves onto the inbox message (issue #2736, third review: auditor B1, reviewer S1).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_held_card_turn_does_not_hold_up_an_inbox_handoff() {
        use crate::typed_delivery::Route;
        let (registry, state, d) = live_overdue_press(false);
        let cards = registry.agent_cards();
        cards.record_typed_press_for_test("p", &d.agent_id, &d.id);
        let held = cards.hold_turn_for_test().await;
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            super::send_to_inbox(&registry, &state, d.clone()),
        )
        .await
        .expect("the handoff does not wait for the cards' turn");
        let posted = registry.inbox().list("p")[0].id.to_string();
        let store = registry.typed_deliveries();
        let sent = store.get(&d.id).unwrap();
        assert_eq!(
            (sent.route, sent.inbox_id.as_deref()),
            (Route::Inbox, Some(posted.as_str()))
        );
        assert!(!store.has_open("p", &d.agent_id));
        assert_eq!(
            cards.delivery_id_for_test("p", &d.agent_id).as_deref(),
            Some(d.id.as_str()),
            "the card's record waits for the turn"
        );
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cards.delivery_id_for_test("p", &d.agent_id).as_deref() != Some(posted.as_str()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the card's record follows the inbox message"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Scenario: A typed press waits past the inbox bound for an agent that is no longer in its pane, so the inbox refuses the post. The press the handoff claimed ends failed because the agent is gone, with no inbox message (issue #2736, second review: auditor B1).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_refused_inbox_handoff_fails_the_claimed_press() {
        use crate::typed_delivery::{FailReason, TypedState};
        let (registry, state, d) = overdue_press(None);
        super::send_to_inbox(&registry, &state, d.clone()).await;
        let after = registry.typed_deliveries().get(&d.id).unwrap();
        assert_eq!(
            (after.state, after.fail_reason, after.inbox_id),
            (TypedState::Failed, Some(FailReason::AgentGone), None)
        );
        assert!(!registry.typed_deliveries().has_open("p", "D"));
    }

    /// Scenario: Ask a typed press's admission check while the deck's state is write-locked, and, for a Fleet control, while the Fleet view store is locked (review R8). Each read answers contended at once rather than waiting for the lock, so it never holds the PTY writer or a runtime worker; with nothing locked it reads the admission as it is (issue #2620).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_delivery_a_contended_admission_read_refuses_without_waiting() {
        use crate::agent_pty::{AgentPtyRegistry, TypedAdmission};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let admission =
            crate::state::DoorbellAdmission::for_test(0, crate::state::ReadinessLevel::Ready);
        let check = super::admission_check(&registry, &state, "p", "a", admission, None);
        assert_eq!(
            check(),
            TypedAdmission::Lapsed,
            "no idle agent, nothing locked"
        );
        let held = state.write().await;
        let started = Instant::now();
        assert_eq!(check(), TypedAdmission::Contended);
        assert!(started.elapsed() < Duration::from_millis(50));
        drop(held);
        let control = super::admission_check(
            &registry,
            &state,
            "p",
            "a",
            admission,
            Some("view-1".to_string()),
        );
        assert_eq!(control(), TypedAdmission::Lapsed, "no such view");
        let store = registry.fleet_views().hold_for_test();
        let started = Instant::now();
        assert_eq!(control(), TypedAdmission::Contended);
        assert!(started.elapsed() < Duration::from_millis(50));
        drop(store);
    }

    /// Scenario: Ask whether the deck has settled on never typing into an agent whose start-up screen it did not recognise. No release seen is settled only once the start-up window has closed (during start-up the header may still be drawn), two releases or a dropped scanner are settled at once, and every other refusal, or none, is not (issue #2620).
    #[test]
    fn typed_delivery_an_unrecognised_screen_settles_once_the_start_up_window_closes() {
        let unknown = Some(NoGo::UnknownRelease.clause());
        assert!(!screen_settled_unrecognised(unknown, false));
        assert!(screen_settled_unrecognised(unknown, true));
        for no in [
            NoGo::ReleaseConflict,
            NoGo::ScannerGeometry,
            NoGo::ScannerBudget,
        ] {
            for closed in [false, true] {
                assert!(
                    screen_settled_unrecognised(Some(no.clause()), closed),
                    "{no:?}"
                );
            }
        }
        for no in [NoGo::TurnedOff, NoGo::AgentNotSupported, NoGo::UnknownAgent] {
            assert!(
                !screen_settled_unrecognised(Some(no.clause()), true),
                "{no:?}"
            );
        }
        assert!(!screen_settled_unrecognised(Some("suspended"), true));
        assert!(!screen_settled_unrecognised(None, true));
    }

    /// Scenario: Ask which of the doorbell's refusals mean the deck did not recognise an agent's start-up screen. No release shown in it (Claude Code's `--ax-screen-reader` mode), two releases, and a pane too large or too busy to read it are; a doorbell turned off, an agent never typed into, and the input-mode and suspension clauses are not, so their presses keep the plain `cannot_type` reason (issue #2620).
    #[test]
    fn typed_delivery_a_start_up_screen_the_deck_did_not_recognise_has_its_own_wait_reason() {
        for no in [
            NoGo::UnknownRelease,
            NoGo::ReleaseConflict,
            NoGo::ScannerGeometry,
            NoGo::ScannerBudget,
        ] {
            assert!(screen_unrecognised(no.clause()), "{no:?}");
        }
        for no in [NoGo::TurnedOff, NoGo::AgentNotSupported, NoGo::UnknownAgent] {
            assert!(!screen_unrecognised(no.clause()), "{no:?}");
        }
        for clause in ["attempt_exhausted", "no_submit_route", "suspended"] {
            assert!(!screen_unrecognised(clause), "{clause}");
        }
    }
}
