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
//! - **inbox**: posted by the inbox verb, unchanged, and answered
//!   `route: inbox`. A press to an agent whose route would be native
//!   (OpenCode, Pi) goes this way too until their integrations carry the
//!   verbatim mark (`route_of`).
//!
//! Every press is recorded in the ledger its client reads (the dispatcher's
//! Fleet deliveries, the card's delivery records) with its route and typed
//! state ([`crate::typed_delivery::TypedLedger`]).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent_cards::{CardActionRequest, CardBatchEntry, CardBatchMode, CardBatchResult};
use crate::agent_pty::{AgentPtyRegistry, TypeOutcome};
use crate::fleet_view_store::{FleetControlRequest, FleetMessageRequest};
use crate::typed_delivery::{
    Admission, AdmissionFacts, CODE_CARD_REFUSED, CODE_REQUEST_INVALID, CODE_TEXT_INVALID,
    ComposerReading, FailReason, OUTCOME_ACCEPTED, PressSource, Route, StatusClass, TextAuthor,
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

/// The route a press to `agent_id` takes now: [`route_for`] its agent type,
/// with the native route answered as the inbox route. The native route needs
/// the agent's integration (OpenCode's plugin, Pi's extension) to hand a
/// message marked verbatim to the agent without the inbox framing, and to
/// announce that it does; neither integration in this build carries that
/// mark yet, so a press to OpenCode or Pi is posted to its inbox exactly as
/// the inbox verb posts it, and answered `route: inbox`.
fn route_of(registry: &Arc<AgentPtyRegistry>, agent_id: &str) -> Route {
    match route_for(agent_type_of(registry, agent_id)) {
        Route::Native => Route::Inbox,
        route => route,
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
    match store.recall(&rid, &fingerprint) {
        Some(Ok(first)) => return first,
        Some(Err(())) => {
            return refused(
                &rid,
                CODE_REQUEST_INVALID,
                "this request id was already used for a different press; nothing was sent",
            );
        }
        None => {}
    }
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
    if result.outcome == OUTCOME_ACCEPTED {
        store.remember(&rid, fingerprint, result.clone());
    }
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
    let agent_id = match crate::fleet_view_store::validate_control(
        registry, state, deadline, &control,
    )
    .await
    {
        Ok(agent_id) => agent_id,
        Err((code, why)) => return refused(&rid, code, why),
    };
    if let Some(why) = press_text_refusal(TextAuthor::Agent, &control.text) {
        return refused(&rid, CODE_TEXT_INVALID, format!("{why}; nothing was sent"));
    }
    let pane_id = control.dispatcher_pane_id.clone();
    match route_of(registry, &agent_id) {
        Route::Typed => {
            let text = crate::typed_delivery::typed_text(press, &control.text);
            let view_id = control.view_id.clone();
            let delivery = match registry
                .typed_deliveries()
                .enqueue(&pane_id, &agent_id, text, view_id)
            {
                Ok(delivery) => delivery,
                Err(code) => return refused(&rid, code, queue_full()),
            };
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
                        TypedLedger::inbox(),
                    );
                    accepted_inbox(&rid, posted.message_id)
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
    let pane_id = message.dispatcher_pane_id.clone();
    match route_of(registry, &agent_id) {
        Route::Typed => {
            let text = crate::typed_delivery::typed_text(press, &message.text);
            let delivery = match registry
                .typed_deliveries()
                .enqueue(&pane_id, &agent_id, text, None)
            {
                Ok(delivery) => delivery,
                Err(code) => return refused(&rid, code, queue_full()),
            };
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
                        TypedLedger::inbox(),
                    );
                    accepted_inbox(&rid, posted.message_id)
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

fn accepted_inbox(request_id: &str, message_id: String) -> TypedPressResult {
    TypedPressResult {
        request_id: request_id.to_string(),
        outcome: OUTCOME_ACCEPTED.to_string(),
        delivery_id: Some(message_id),
        route: Some(Route::Inbox),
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
    match route_of(registry, &card.agent_id) {
        Route::Typed => {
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
            let delivery =
                match registry
                    .typed_deliveries()
                    .enqueue(&card.pane_id, &card.agent_id, text, None)
                {
                    Ok(delivery) => delivery,
                    Err(code) => return refused(&rid, code, queue_full()),
                };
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
                TypedPressResult {
                    message: result.message,
                    entry_revision: result.entry_revision,
                    ..accepted_inbox(&rid, result.message_id.unwrap_or_default())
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
    match store.recall_batch(request_id, &fingerprint) {
        Some(Ok(first)) => return Ok(first),
        Some(Err(())) => {
            return Err(
                "this batch request id was already used for a different batch; nothing was sent"
                    .to_string(),
            );
        }
        None => {}
    }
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
    store.remember_batch(request_id, fingerprint, answer.clone());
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
                route: Some(Route::Typed),
                state: Some(delivery.state),
                typed_text: Some(delivery.text.clone()),
                ..TypedPressResult::default()
            }
        }
        Err((code, current)) => {
            let message = match code {
                crate::typed_delivery::CODE_NOT_WAITING => {
                    "the deck has already typed this press, or it ended; it can no longer be cancelled"
                }
                _ => "the deck holds no typed press with this id (the daemon may have restarted)",
            };
            TypedPressResult {
                delivery_id: Some(delivery_id.to_string()),
                state: current.map(|(state, _)| state),
                fail_reason: current.and_then(|(_, fail)| fail),
                route: current.map(|_| Route::Typed),
                ..refused("", code, message)
            }
        }
    }
}

/// Ring the doorbells of the ledgers a typed press in `pane_id` shows in:
/// the dispatcher's Fleet row (a client re-reads `list-fleet-views`); the
/// card's doorbell rings from the cards' own refresh.
fn ring_ledgers(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: &str) {
    crate::fleet_view_store::ring_state(registry, pane_id, agent_id);
}

/// The facts one admission reads for `agent_id` in `pane_id`, and whether a
/// check of a touched box could prove it empty (the composer probe), which
/// the driver asks for only when nothing else holds the press.
struct Read {
    facts: AdmissionFacts,
    hooked: bool,
    probe_could_check: bool,
}

async fn read_facts(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
) -> Read {
    let (admission, hooked, status) = {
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
    let composer = match screen {
        Some(screen) if screen.shows_text => ComposerReading::NotEmpty,
        _ if input.draft => {
            if registry.composer_probe_failing(agent_id) {
                ComposerReading::CannotCheck
            } else {
                probe_could_check = true;
                ComposerReading::NotEmpty
            }
        }
        _ if input.unchecked.is_some() => ComposerReading::CannotCheck,
        Some(screen) if screen.ready_empty => ComposerReading::ProvenEmpty,
        _ => {
            // No ready input box on screen (a dialog, a start-up screen).
            if status == StatusClass::Idle {
                status = StatusClass::NotReady;
            }
            ComposerReading::CannotCheck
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
                drive_one(&registry, &state, &typing, pane, agent).await;
            }
        }
    })
}

async fn drive_one(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    typing: &Arc<Mutex<HashSet<(String, String)>>>,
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
        return;
    };
    if first.state != TypedState::Waiting {
        return;
    }
    let read = read_facts(registry, state, &pane, &agent).await;
    let verdict = crate::typed_delivery::admit(&read.facts);
    let reason = match verdict {
        Admission::Type => None,
        Admission::Wait(reason) => Some(reason),
    };
    if let Some(reason) = reason {
        if reason == WaitReason::InputNotEmpty && read.probe_could_check {
            // A touched box a check can read: ask the composer probe, as the
            // doorbell's tick does before a ring.
            registry.composer_probe_tick(&pane, &agent);
        }
        if store.set_waiting(&pane, &agent, reason) {
            ring_ledgers(registry, &pane, &agent);
        }
        return;
    }
    if !store.start_typing(&first.id) {
        return;
    }
    ring_ledgers(registry, &pane, &agent);
    typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    let registry = Arc::clone(registry);
    let typing = Arc::clone(typing);
    let id = first.id.clone();
    let text = first.text.clone();
    let hooked = read.hooked;
    tokio::spawn(async move {
        let outcome = registry.type_press(&pane, &agent, &text, hooked).await;
        let store = registry.typed_deliveries();
        match outcome {
            TypeOutcome::NotTyped(reason) => store.back_to_waiting(&id, reason),
            TypeOutcome::Gone => store.finish(&id, TypedState::Failed, Some(FailReason::AgentGone)),
            TypeOutcome::Submitted => store.finish(&id, TypedState::Delivered, None),
            TypeOutcome::Unconfirmed => {
                // A prompt hook that already reported it made it delivered.
                if store
                    .get(&id)
                    .is_some_and(|d| d.state == TypedState::Typing)
                {
                    store.finish(&id, TypedState::Unconfirmed, None);
                }
            }
            TypeOutcome::LeftInInput => {
                store.finish(&id, TypedState::Failed, Some(FailReason::LeftInInput))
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
