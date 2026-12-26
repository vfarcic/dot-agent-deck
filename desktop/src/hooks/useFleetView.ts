import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";

import { FLEET_CONTROL_UNCERTAIN, FLEET_MESSAGE_UNCONFIRMED, fleetMessageCheckable, fleetForgottenWords, fleetDecisionOf, fleetDecisionTaken, fleetDecisionWaiting, fleetHoldRefusal, fleetHoldWay, fleetPageStageOf, fleetPageTargetOf, fleetPressHeld, fleetPressUncertain, fleetReferenceOf, parsedFleetView, type FleetControlValues, type FleetDecisionState, type FleetDeckControls, type FleetKeptPressStage, type FleetPageButtonPress, type FleetSentMessage, type FleetSentOutcome, type FleetPressState } from "../components/FleetView";
import { fleetErrorWords, fleetRefusalCode, isFleetControlUnanswered, isTypedUnanswered, newFleetRequestId } from "../lib/bridge";
import { followAlso, fleetMessageKey, type FleetMessageEntry } from "../lib/fleetMessages";
import { fleetStructuredKey } from "../lib/fleetPressHold";
import { createFleetPressStore, fleetPageKey, type FleetControlIdentity, type FleetForgotten } from "../lib/fleetPresses";
import { FLEET_PAGE_COMPONENT, fleetPageTargetKey, fleetWebAddress } from "../lib/fleetPage";
import { fleetPressTaken, fleetTypedNotSent, type FleetPressAnswered } from "../lib/fleetPageListing";
import { quotedText } from "../lib/displayText";
import { linkAnswers, type FleetReferenceTarget, type LinkAnswer } from "../lib/githubLinks";
import type { DeckRuntimeState, FleetDelivery, FleetDispatcher, FleetViews, TypedPressStatus } from "../types";

const NO_SENDING = "This window cannot send text to a dispatcher.";
/** What a press of a button says while its last press still waits for the deck's answer: nothing is sent twice. */
const STILL_SENDING = "Nothing was sent: this button's last press is still waiting for the deck's answer.";
const nothingToSendAgain = (text: string) => (text === ""
  ? "Nothing was sent: no press of this button is waiting to be confirmed, so there is nothing to check again."
  : `Nothing was sent: no press of ${quotedText(text)} is waiting to be confirmed, so there is nothing to check again.`);
/** Issue #2620 — what clearing a typed press's warning says: Check again settles it, and sends nothing. */
const checkInstead = (text: string) => `Nothing changed: the deck can answer for this press of ${quotedText(text)} itself. Press Check again: it asks the deck about that same press and sends nothing.`;
/** Issue #2620 (review D1) — what Check again says when it could not ask the deck: the press may still have been sent, and nothing was sent now. */
const notChecked = (why: string) => `Not checked: ${why}. Nothing was sent now, and the press may still have been sent before; Check again asks the deck once more.`;
const NO_CHECKING = "This window cannot ask the deck about a press, so nothing was checked.";
const NOTHING_TO_PRESS_AGAIN = "Nothing was sent: no press of this button is one the deck could not account for. Check again asks the deck about a press that was not confirmed.";
const NO_CANCELLING = "This window cannot cancel a press.";
/** What clearing an unconfirmed press says when none is waiting: nothing changed. */
const nothingToDismiss = (text: string) => (text === ""
  ? "Nothing changed: no press of this button is waiting to be confirmed."
  : `Nothing changed: no press of ${quotedText(text)} is waiting to be confirmed.`);

/** What a Refresh says when the deck did not ask the dispatcher again: an earlier request is still unanswered. */
const FLEET_REFRESH_SKIPPED = "The dispatcher was not asked again: it has not answered the last request for a fresh view yet.";
const NOTHING_TO_DISMISS = "No message field on the Fleet view has a Not confirmed warning, so nothing was cleared.";
const MESSAGE_BLANK = "Type a message first; nothing was sent.";
const NO_MESSAGING = "This window cannot send a message to a dispatcher.";
const MESSAGE_UNCONFIRMED = FLEET_MESSAGE_UNCONFIRMED;
/** Issue #2620 — what Check again on a message says when the field has no typed message waiting to be confirmed. */
const NOTHING_TO_CHECK = "Nothing was checked: no message from this field is waiting to be confirmed.";
/** Issue #2620 — clearing a typed message's warning: Check again settles it, and sends nothing. */
const CHECK_MESSAGE_INSTEAD = "Nothing changed: the deck can answer for this message itself. Press Check again: it asks the deck about that same message and sends nothing.";
/** Issue #2620 (review D1) — Send again on a field with no message the deck could not account for. */
const NOTHING_TO_SEND_AGAIN = "Nothing was sent: no message from this field is one the deck could not account for. Check again asks the deck about a message that was not confirmed.";
/** Issue #2620 (review D6) — Press again or Send again on a press or message whose warning that its dispatcher stopped is gone. */
const NOTHING_RESTART_AGAIN = "Nothing was sent: that warning is gone, so there is nothing to send again.";
const REFERENCE_GONE = "That is no longer on the Fleet view, so nothing was opened.";
const NO_OPENING = "This window cannot open what the Fleet view names.";

/** The overview's Fleet: what is on screen per deck, and every control that acts on it. */
export interface FleetViewState {
  /** Whether the switch offers Fleet: the experimental flag is on and a daemon on screen has fleet views. */
  shown: boolean;
  /** A deck's fleet views while Fleet is on screen and its daemon has them. */
  viewsOf: (deckId: string | undefined) => FleetViews | undefined;
  /** The Refresh and press of one deck's views. */
  controlsFor: (deckId: string) => FleetDeckControls;
  /** What the user picked or typed in one dispatcher's inputs, by path. */
  valuesFor: (deckId: string) => (dispatcherPaneId: string) => ReadonlyMap<string, unknown>;
  setValueFor: (deckId: string) => (dispatcherPaneId: string, path: string, value: unknown) => void;
}

type FleetRuntime = Pick<DeckRuntimeState, "fleetViews" | "listFleetViews" | "requestFleetView" | "sendFleetControl" | "sendFleetViewMessage" | "cancelTypedPress" | "typedPressStatus" | "fleetViewOpen" | "desktopFeatures" | "fleetPresses"> & Partial<Pick<DeckRuntimeState, "fleet" | "openWebPage">>;

/** What the user picked or typed for one dispatcher, and the view (`viewId` and revision) it was done in. */
interface Held {
  view: string;
  values: ReadonlyMap<string, unknown>;
}

/**
 * PRD #2557 — the dashboard's Fleet. Opening it lists every deck's fleet
 * views and asks each listed dispatcher once for a fresh view
 * (`requestFleetView(pane, false)`; the daemon asks only when the view is
 * missing or old); Refresh asks one dispatcher with `force`. Table
 * asks nothing. A pressed control's exact text goes to the dispatcher that
 * composed it. Nothing here decides anything about a view: it is drawn as
 * the dispatcher sent it, with the deck's own facts.
 */
export function useFleetView({ runtime, shown, open, openAgent, openReference }: {
  runtime: FleetRuntime;
  /** The experimental flag is on and a daemon on screen has fleet views (the caller's one gate). */
  shown: boolean;
  /** Fleet is the view on screen. */
  open: boolean;
  /** Issue #2616 — open the pane of agent `agentId` on deck `deckId`, as the dashboard opens an agent. Answers why not, or `undefined`. */
  openAgent?: (deckId: string, agentId: string) => string | undefined;
  /** Issue #2616 — the shell's: open a checked issue, pull request or CI page in the user's browser. Answers why not, or `undefined`. */
  openReference?: (target: FleetReferenceTarget) => LinkAnswer;
}): FleetViewState {
  /* Why a Refresh did not ask its dispatcher, one notice per deck and
     dispatcher, shown on that dispatcher: a Refresh that asks clears only its
     own dispatcher's notice, and one dispatcher's notice never replaces
     another's (rounds 10 and 11 of the 2026-11-28 review). */
  const [notices, setNotices] = useState<ReadonlyMap<string, string>>(() => new Map());
  const noticeAt = useCallback((key: string, text: string | undefined) => setNotices((current) => {
    if (text === undefined ? !current.has(key) : current.get(key) === text) return current;
    const next = new Map(current);
    if (text === undefined) next.delete(key);
    else next.set(key, text);
    return next;
  }), []);
  /* Issue #3015 — the links clicked under each dispatcher, by the same key:
     their answers can arrive in any order. A click clears what an earlier
     link said, and leaves a notice that is not a link's, such as a
     Refresh's. */
  const linksClicked = useRef(new Map<string, ReturnType<typeof linkAnswers>>());
  const linkClicked = useCallback((key: string) => {
    let clicked = linksClicked.current.get(key);
    if (!clicked) {
      let said: string | undefined;
      clicked = linkAnswers((why) => {
        const before = said;
        said = why;
        if (why !== undefined) noticeAt(key, why);
        else if (before !== undefined) setNotices((current) => {
          if (current.get(key) !== before) return current;
          const next = new Map(current);
          next.delete(key);
          return next;
        });
      });
      linksClicked.current.set(key, clicked);
    }
    return clicked();
  }, [noticeAt]);
  /* Each press the deck has not confirmed, by everything that names it:
     deck, dispatcher, view (`viewId` and revision), control and its own
     request id, with exactly the text and values it sent (rounds 14 and 15
     of the 2026-11-28 review). The store is the deck runtime's, not this
     hook's, so leaving the dashboard and coming back keeps an uncertain
     press, its line and its disabled button. A press is `sending` until its
     answer, and `uncertain` when that answer was not read: the deck may have
     sent it. No request id is ever sent twice and no timer settles anything:
     an uncertain press waits for a listing showing it (or a later press of
     the same text) delivered, a confirmed Send again, or the user's "I
     checked, clear this". A runtime with no store (a render-only test
     runtime) gets one of this hook's own. */
  const [ownPresses] = useState(createFleetPressStore);
  const store = runtime.fleetPresses ?? ownPresses;
  const pressVersion = useSyncExternalStore(store.subscribe, store.version);
  /* The deck's listings, with what it answered since about a press it had listed as waiting (`endedNotSent`). */
  const arrivedViews = runtime.fleetViews;
  const fleetViews = store.asListed(arrivedViews);
  /* The runtime reconciles its store with every listing itself; this covers a store of the hook's own. As it arrived, since the store tells a new listing by that. */
  useEffect(() => store.reconcile(arrivedViews), [arrivedViews, store]);
  /* What the user picked or typed, by deck and dispatcher, for the view it
     was done in: the view's identity (`viewId`) as well as its revision, so a
     dispatcher replaced in the same pane at the same revision starts from its
     own view's values, not the last one's (review of 2026-11-28). */
  const [picked, setPicked] = useState<ReadonlyMap<string, Held>>(() => new Map());
  /* Issue #2616 — each dispatcher's "Message the dispatcher" field, by deck,
     pane, agent and daemon process: kept by the runtime's store beside the
     presses, not by the drawn view or this hook, so a new revision of the
     view keeps what is typed, leaving the Dashboard and coming back keeps
     drafts, followed sends, their outcomes, Restore message and Not
     confirmed warnings (PR #2622 review). */
  const messageStore = store.messages;
  const messages = useSyncExternalStore(messageStore.subscribe, messageStore.snapshot);
  /* Issue #2616 — the Items whose details are open, by deck, dispatcher and view (`viewId`): closed at first, and in a new view. */
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const latest = useRef({ fleetViews, runtime, open, picked, expanded, openAgent, openReference });
  latest.current = { fleetViews, runtime, open, picked, expanded, openAgent, openReference };

  /* The deck a call names only where another deck lists a dispatcher in the same pane. */
  const deckArg = useCallback((deckId: string, dispatcherPaneId: string): [] | [string] => {
    const listing = Object.values(latest.current.fleetViews ?? {}).filter((views) => views.dispatchers.some((row) => row.dispatcherPaneId === dispatcherPaneId));
    return listing.length > 1 ? [deckId] : [];
  }, []);

  /* The backend re-reads fleet listings on membership changes and its
     reconciliation tick only while Fleet is on screen, so it is told when
     Fleet opens and closes (round-2 report, item 7). */
  const fleetOn = open && shown;
  useEffect(() => {
    const tell = latest.current.runtime.fleetViewOpen;
    if (!tell) return undefined;
    tell(fleetOn);
    return fleetOn ? () => latest.current.runtime.fleetViewOpen?.(false) : undefined;
  }, [fleetOn]);

  /* Opening Fleet lists the views once; each dispatcher listed while it stays open is asked once. */
  const asked = useRef(new Set<string>());
  useEffect(() => {
    if (!open || !shown) {
      asked.current = new Set();
      return;
    }
    void latest.current.runtime.listFleetViews?.();
  }, [open, shown]);
  useEffect(() => {
    if (!open || !shown) return;
    const request = runtime.requestFleetView;
    if (!request) return;
    for (const [deckId, views] of Object.entries(fleetViews ?? {})) {
      for (const dispatcher of views.dispatchers) {
        const key = `${deckId}\u0000${dispatcher.dispatcherPaneId}\u0000${dispatcher.agentId}`;
        if (asked.current.has(key)) continue;
        asked.current.add(key);
        void request(dispatcher.dispatcherPaneId, false, ...deckArg(deckId, dispatcher.dispatcherPaneId)).catch(() => undefined);
      }
    }
  }, [deckArg, fleetViews, open, runtime.requestFleetView, shown]);

  const refresh = useCallback((deckId: string, dispatcherPaneId: string): string | undefined => {
    const request = latest.current.runtime.requestFleetView;
    if (!request) return NO_SENDING;
    const key = `${deckId}\u0000${dispatcherPaneId}`;
    void request(dispatcherPaneId, true, ...deckArg(deckId, dispatcherPaneId)).then(
      /* The deck asks no dispatcher twice while a request is unanswered; say so, rather than read as asked. */
      (answer) => noticeAt(key, answer.asked ? undefined : FLEET_REFRESH_SKIPPED),
      (error: unknown) => noticeAt(key, `The dispatcher was not asked for a fresh view: ${fleetErrorWords(error)}`),
    );
    return undefined;
  }, [deckArg, noticeAt]);

  /* The control a press acts on: the view a dispatcher shows now. */
  const controlOf = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): FleetControlIdentity | undefined => {
    const view = dispatcher.view;
    return view ? { deckId, pane: dispatcher.dispatcherPaneId, agentId: dispatcher.agentId, viewId: view.viewId, revision: view.revision, sourceComponentId } : undefined;
  }, []);

  /* Issue #2616 — whether the deck took a press of the control in the view
     shown: a press answered as sent or shown in a listing, which the listing
     does not show not delivered; or a delivery the listing shows for this
     control in this very revision (pressed in another window, or before the
     app restarted). */
  const controlTaken = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): boolean => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    if (!control) return false;
    const stateOf = (requestId: string) => dispatcher.deliveries.find((delivery) => delivery.requestId === requestId)?.state;
    /* A press a listing showed not delivered holds nothing, even once the ledger's window drops it (PR #2622 review). */
    const held = (requestId: string) => {
      /* PRD #2737 (issue #2876) — one the user checked and cleared holds nothing either, whatever the deck still lists. */
      if (store.cleared(requestId)) return false;
      const listed = stateOf(requestId);
      return listed === undefined ? store.failureOf(control, requestId) === undefined : listed !== "not_delivered";
    };
    if (store.takenOf(control).some(held)) return true;
    /* PRD #2737 (issue #2876) — nor does a press known only from the deck's list (made before the app started, or in another window) let go once the list has dropped it: nothing says it did not arrive. */
    const view = `${control.viewId}\u0000${control.revision}`;
    if (store.keptOf(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, dispatcher.incarnation ?? latest.current.fleetViews?.[deckId]?.incarnation).some(({ componentId, press }) => componentId === sourceComponentId && press.view === view && press.listed === true && press.settled?.stage !== "not-sent" && stateOf(press.requestId) === undefined)) return true;
    return dispatcher.deliveries.some((delivery) => !store.cleared(delivery.requestId) && delivery.sourceComponentId === sourceComponentId && delivery.revision === control.revision && (delivery.state === "queued" || delivery.state === "delivered" || delivery.state === "uncertain"));
  }, [controlOf, store]);

  /* Issue #2616 — whether a press of the control in the view shown is still
     waiting for the deck's answer, or its answer was lost (PR #2622 review):
     either may have reached the deck, so it holds its decision until its
     answer, a listing or the user's "I checked, clear this" settles it. */
  const controlUnsettled = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): boolean => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    return control !== undefined && store.ofControl(control).length > 0;
  }, [controlOf, store]);

  /* Issue #2616 — a control's decision in the view shown: it was pressed, or
     another control of its decision was, or another's press is still in
     flight or unconfirmed (review finding R1; PR #2622 review). A send in
     flight holds its siblings from the moment it starts, so two
     contradictory presses never both leave; a refusal releases them, and an
     accepted press holds them until the dispatcher's next view. A press
     whose answer was lost keeps holding them: a listing showing it queued or
     delivered turns it into a taken press, one showing it not delivered or
     the user's "I checked, clear this" releases them. The unsettled control
     itself is held by its own state, not marked pressed. */
  const decisionOf = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): FleetDecisionState | undefined => {
    if (!dispatcher.view) return undefined;
    const parsed = parsedFleetView(dispatcher.view.messages);
    /* PRD #2737 — the buttons of a page the dispatcher designed are independent of each other: a press holds none of them. */
    if (parsed.byId.get(sourceComponentId)?.component === FLEET_PAGE_COMPONENT) return undefined;
    const decision = fleetDecisionOf(parsed, sourceComponentId);
    const pressed = decision.filter((id) => controlTaken(deckId, dispatcher, id));
    const inFlight = decision.filter((id) => id !== sourceComponentId && controlUnsettled(deckId, dispatcher, id));
    if (pressed.length === 0 && inFlight.length === 0) return undefined;
    const self = pressed.includes(sourceComponentId);
    return { pressed: self, held: !self, ...(pressed.length === 0 ? { waiting: true } : {}) };
  }, [controlUnsettled, controlTaken]);

  /* PRD #2737 — whether a control is a page the dispatcher designed (`HtmlPage`). */
  const pageControl = useCallback((dispatcher: FleetDispatcher, sourceComponentId: string): boolean => (
    dispatcher.view ? parsedFleetView(dispatcher.view.messages).byId.get(sourceComponentId)?.component === FLEET_PAGE_COMPONENT : false
  ), []);

  /* Issue #2616 (audit round 2, N1) — the daemon process whose listing drew a dispatcher's row: the row's own, stamped by the bridge, else its deck's listing's. */
  const incarnationOf = useCallback((deckId: string, dispatcher: FleetDispatcher): string | undefined => dispatcher.incarnation ?? latest.current.fleetViews?.[deckId]?.incarnation, []);

  /* PRD #2737 (issue #2876) — what the deck answered a press, kept on it ({@link FleetPressStore.keepPress}): a refused one sent nothing, so nothing of it is kept. */
  const keepAnswer = useCallback((requestId: string, answered: FleetPressAnswered) => store.changeKept(requestId, (press) => {
    if (answered.answer === "refused") return undefined;
    return answered.answer === "sent" ? fleetPressTaken(press, answered) : { ...press, answer: "uncertain" };
  }), [store]);

  /* PRD #2737 (issue #2876) — the presses kept of a dispatcher, each with where it is now as the deck's last listing shows it. */
  const keptPressesOf = useCallback((deckId: string, dispatcher: FleetDispatcher): FleetKeptPressStage[] => {
    const kept = store.keptOf(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher));
    if (kept.length === 0) return [];
    const phases = new Map(store.all().filter((entry) => entry.deckId === deckId).map((entry) => [entry.requestId, entry.state]));
    return kept.map(({ componentId, press }) => ({ componentId, press, stage: fleetPageStageOf(press, dispatcher, phases.get(press.requestId), store.listedAt(deckId)) }));
  }, [incarnationOf, store]);

  /* PRD #2737 (issue #2876) — the press that holds a structured view's button now sending `text`, if any: one of that text that may still reach the dispatcher, made on this button or on one the view no longer has. */
  const heldBy = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string): FleetKeptPressStage | undefined => {
    const kept = keptPressesOf(deckId, dispatcher);
    if (kept.length === 0) return undefined;
    const held = latest.current.picked.get(`${deckId}\u0000${dispatcher.dispatcherPaneId}`);
    const view = dispatcher.view ? `${dispatcher.view.viewId}\u0000${dispatcher.view.revision}` : "";
    return fleetPressHeld(dispatcher, held?.view === view ? held.values : undefined, kept, { componentId: sourceComponentId, text });
  }, [keptPressesOf]);

  /* What a control's presses in the view shown say: one in flight, or one not confirmed and the text it sent. */
  const pressStateOf = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): FleetPressState | undefined => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    const mine = control ? store.ofControl(control) : [];
    if (mine.length === 0) return undefined;
    const uncertain = mine.filter((entry) => entry.state === "uncertain");
    const last = uncertain[uncertain.length - 1];
    /* PRD #2737 — the text of the press in flight, which a page's progress shows while the deck has not answered. */
    const inFlight = mine.filter((entry) => entry.state === "sending").at(-1);
    /* PRD #2737 — each unconfirmed press on its own, which a page's independent buttons each answer for. */
    const each = uncertain.map((entry) => ({ requestId: entry.requestId, text: entry.text, ...(entry.typed === true ? { typed: true } : {}), ...(entry.forgotten !== undefined ? { forgotten: entry.forgotten } : {}) }));
    return { sending: inFlight !== undefined, ...(inFlight ? { sendingText: inFlight.text } : {}), uncertain: last !== undefined, ...(last ? { uncertainText: last.text } : {}), ...(last?.typed === true ? { typed: true } : {}), ...(last?.forgotten !== undefined ? { forgotten: last.forgotten } : {}), ...(each.length > 0 ? { uncertainPresses: each } : {}) };
  }, [controlOf, store]);

  /* One send of `text` and `values`, as a new press with a new request id. `heard` is told what the deck answered, with a refusal's code; the line returned is only words. `ownButton`: the page keeps the press on its button itself; any other is kept here. */
  const sendPress = useCallback(async (control: FleetControlIdentity, dispatcher: FleetDispatcher, text: string, values: FleetControlValues, ownButton: boolean, requestId?: string, told?: (answered: FleetPressAnswered) => void): Promise<string | undefined> => {
    const send = latest.current.runtime.sendFleetControl;
    if (!send) return NO_SENDING;
    /* PRD #2737 — a page names its press's request id itself, so it can follow that press on the button pressed. */
    const incarnation = incarnationOf(control.deckId, dispatcher);
    const entry = store.start(control, requestId ?? newFleetRequestId(), text, values, undefined, incarnation);
    if (!ownButton) {
      const press: FleetPageButtonPress = { key: fleetStructuredKey(entry.requestId), requestId: entry.requestId, text, view: `${control.viewId}\u0000${control.revision}`, answer: "sending", pressedAt: Date.now() };
      store.keepPress(fleetPageKey(control.deckId, control.pane, control.agentId, incarnation, control.sourceComponentId), press);
    }
    const heard = (answered: FleetPressAnswered) => {
      if (!ownButton) keepAnswer(entry.requestId, answered);
      told?.(answered);
    };
    try {
      /* The view the press was made in (`viewId`), and the values its text was filled with: the deck sends only when they give exactly this text, in that view. */
      await send({ dispatcherPaneId: control.pane, revision: control.revision, viewId: control.viewId, sourceComponentId: control.sourceComponentId, text, values, requestId: entry.requestId }, ...deckArg(control.deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      /* An answer not read is not a refusal: the deck may have sent it, and it then shows as sent. */
      if (isFleetControlUnanswered(error)) {
        store.unanswered(entry, isTypedUnanswered(error));
        heard({ answer: "uncertain" });
        void latest.current.runtime.listFleetViews?.();
        return FLEET_CONTROL_UNCERTAIN;
      }
      store.refused(entry);
      const why = `Not sent: ${fleetErrorWords(error)}`;
      const code = fleetRefusalCode(error);
      heard({ answer: "refused", why, ...(code !== undefined ? { code } : {}) });
      return why;
    }
    /* Sent: this press, and every earlier unconfirmed press of this control and text, are settled (round 15). */
    store.sent(entry);
    heard({ answer: "sent" });
    /* The delivery shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg, incarnationOf, keepAnswer, store]);

  /* Issue #2620 (review D1) — Check again on an unconfirmed press: the deck is
     asked what it answered that press's request id, and nothing is sent,
     whatever it answers. Taken: settled as sent, and as delivered when the
     deck says so; taken but failed or cancelled since, or refused: not sent.
     When the deck cannot say (it no longer knows the press, restarted since,
     or cannot be asked), the press stays unconfirmed and is marked so: only the user's
     Press again, a new press, sends its text. When the deck could not be
     asked at all, the press keeps everything it had (reviews D2, D4).
     `heard` is told which: only an answer of refused is a refusal (PR #2918
     review). */
  const checkPress = useCallback(async (control: FleetControlIdentity, last: ReturnType<typeof store.ofControl>[number], heard?: (answered: FleetPressAnswered) => void): Promise<string | undefined> => {
    const lookup = latest.current.runtime.typedPressStatus;
    if (!lookup) return NO_CHECKING;
    const typed = last.typed === true;
    const entry = store.start(control, last.requestId, last.text, last.values, last.earlierRequestIds, last.incarnation);
    let answer: TypedPressStatus;
    try {
      answer = await lookup(last.requestId, control.deckId, last.incarnation);
    } catch (error) {
      store.unanswered(entry, typed, last.forgotten);
      heard?.({ answer: "uncertain" });
      return notChecked(fleetErrorWords(error));
    }
    void latest.current.runtime.listFleetViews?.();
    switch (answer.outcome) {
      case "accepted": {
        const notSent = fleetTypedNotSent(answer.typedState);
        if (notSent !== undefined) {
          store.refused(entry);
          store.endedNotSent(control.deckId, last.requestId, answer.typedState === "cancelled" ? "cancelled" : "failed");
          heard?.({ answer: "refused", why: notSent });
          return notSent;
        }
        store.sent(entry);
        heard?.({ answer: "sent", checked: answer.typedState === "delivered" ? "delivered" : "taken" });
        return undefined;
      }
      case "refused": {
        store.refused(entry);
        const why = `Not sent: ${answer.message ?? "the deck refused it"}`;
        heard?.({ answer: "refused", why, ...(answer.code !== undefined ? { code: answer.code } : {}) });
        return why;
      }
      default:
        /* A listing that still shows it settles it as it arrives. */
        store.unanswered(entry, typed, answer.outcome);
        heard?.({ answer: "uncertain" });
        return fleetForgottenWords(answer.outcome, "press");
    }
  }, [store]);

  /* A press of a control, or (`again`) its Send again.
     The control's line is only the deck's answer to an actual send (round
     16): a request refused here because of a passing state (a press still
     in flight, one not confirmed, nothing to send again) answers its caller
     and leaves the line and its turn alone, so the in-flight press's own
     answer still lands. A send's start clears the previous line, and its
     answer is the line only while no later send of the control started. */
  const press = useCallback(async (deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues, again = false, requestId?: string, ownButton = false, heard?: (answered: FleetPressAnswered) => void): Promise<string | undefined> => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    if (!control) return "This dispatcher has no view to act on.";
    /* Issue #2616 — a decision the deck took holds until the dispatcher's next view: nothing contradicts it, or repeats it, before then. */
    const decision = decisionOf(deckId, dispatcher, sourceComponentId);
    if (decision !== undefined) return (decision.waiting === true ? fleetDecisionWaiting : fleetDecisionTaken)(text || (store.ofControl(control).at(-1)?.text ?? ""));
    /* PRD #2737 — a page's buttons are one control but independent of each other: the page keeps each button's own press, and refuses a button whose own press is sending or not confirmed (FleetPage), so another button's press holds none of them here. A press the page cannot place on a button is held by every earlier one, as any control's is. */
    if (!again && ownButton && pageControl(dispatcher, sourceComponentId)) {
      if (!latest.current.runtime.sendFleetControl) return NO_SENDING;
      const turn = store.lineStarted(control, text);
      const why = await sendPress(control, dispatcher, text, values, true, requestId, heard);
      store.lineAnswered(control, turn, why === FLEET_CONTROL_UNCERTAIN ? undefined : why);
      return why;
    }
    const earlier = store.ofControl(control);
    const uncertain = earlier.filter((entry) => entry.state === "uncertain");
    /* PRD #2737 — a page's Check again names the press it is about: another button's press in flight does not hold it, and it asks about that press only. */
    const named = again && requestId !== undefined && pageControl(dispatcher, sourceComponentId);
    if (!named && earlier.some((entry) => entry.state === "sending")) return STILL_SENDING;
    const last = named ? uncertain.find((entry) => entry.requestId === requestId) : uncertain[uncertain.length - 1];
    if (again) {
      if (!last) return nothingToSendAgain(text);
      /* Issue #2620 (review D1) — Check again asks the deck about the press and sends nothing. */
      const turn = store.lineStarted(control, last.text);
      /* A page keeps what it hears on its own button; any other press is kept by the store. */
      const why = await checkPress(control, last, heard ?? ((answered) => { if (answered.answer !== "uncertain") keepAnswer(last.requestId, answered); }));
      /* What the deck could not account for is said by the press's own warning, not again by the line. */
      const after = store.ofControl(control).find((entry) => entry.requestId === last.requestId);
      const saidByWarning = after?.state === "uncertain" && after.forgotten !== undefined && why === fleetForgottenWords(after.forgotten, "press");
      store.lineAnswered(control, turn, saidByWarning ? undefined : why);
      return why;
    }
    /* Issue #2620 (review D1) — the deck could not account for the last press, and the user presses afresh: their deliberate choice, a new press. */
    if (last && uncertain.every((entry) => entry.forgotten !== undefined)) store.dismiss(control);
    else if (last) return fleetPressUncertain(last.text);
    /* PRD #2737 (issue #2876) — the same text, pressed in an earlier view, may still reach the dispatcher: nothing is sent twice. */
    const holding = heldBy(deckId, dispatcher, sourceComponentId, text);
    if (holding !== undefined) return fleetHoldRefusal(holding, fleetHoldWay(holding, dispatcher, pressStateOf(deckId, dispatcher, holding.componentId)), "view");
    if (!latest.current.runtime.sendFleetControl) return NO_SENDING;
    const turn = store.lineStarted(control, text);
    const why = await sendPress(control, dispatcher, text, values, false, requestId, heard);
    store.lineAnswered(control, turn, why === FLEET_CONTROL_UNCERTAIN ? undefined : why);
    return why;
  }, [checkPress, controlOf, decisionOf, heldBy, keepAnswer, pageControl, pressStateOf, sendPress, store]);

  /* "I checked, clear this": the control's unconfirmed presses go, or (PRD #2737, a page's press, `requestId`) that one only, and nothing is sent. */
  const dismissUncertain = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string, requestId?: string): string | undefined => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    const uncertain = control ? store.ofControl(control).filter((entry) => entry.state === "uncertain") : [];
    const which = requestId === undefined ? uncertain.at(-1) : uncertain.find((entry) => entry.requestId === requestId);
    /* Issue #2620 — a typed press's warning is settled by Check again, which the deck answers for that same press. */
    if (which?.typed === true && which.forgotten === undefined) return checkInstead(which.text);
    return control && store.dismiss(control, requestId) ? undefined : nothingToDismiss(text);
  }, [controlOf, store]);

  /* Issue #2616 — a dispatcher's message field is keyed by its deck, pane and agent, and by the daemon process that listed it (audit round 2, N1): a new agent in the pane, or a restarted daemon's dispatcher under the same pane and agent id, starts with an empty field and no Restore message. */
  const messageKey = useCallback((deckId: string, dispatcher: FleetDispatcher) => fleetMessageKey(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher)), [incarnationOf]);
  const updateMessage = useCallback((key: string, change: (entry: FleetMessageEntry) => FleetMessageEntry) => messageStore.update(key, change), [messageStore]);
  /* Issue #2616 — send exactly `text` to the dispatcher, as the user's message from Fleet. The field clears only when what it holds is what was sent, and is never locked; a failure keeps it and says why. */
  const sendMessage = useCallback(async (deckId: string, dispatcher: FleetDispatcher, text: string): Promise<string | undefined> => {
    if (text.trim() === "") return MESSAGE_BLANK;
    const send = latest.current.runtime.sendFleetViewMessage;
    if (!send) return NO_MESSAGING;
    const key = messageKey(deckId, dispatcher);
    if (messageStore.snapshot().get(key)?.sending === true) return "Nothing was sent: the last message to this dispatcher is still waiting for the deck's answer.";
    const requestId = newFleetRequestId();
    const revision = dispatcher.view?.revision ?? 0;
    const pressedAt = Date.now();
    updateMessage(key, (entry) => ({ ...entry, sending: true, line: undefined, inFlight: { requestId, text } }));
    try {
      /* Bound to the process that listed the row (audit round 2, N1): never learned again here, so a successor reusing the pane and agent id is sent nothing. */
      const incarnation = incarnationOf(deckId, dispatcher);
      await send({ dispatcherPaneId: dispatcher.dispatcherPaneId, expectedAgentId: dispatcher.agentId, ...(incarnation !== undefined ? { incarnation } : {}), text, requestId }, ...deckArg(deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      const line = isFleetControlUnanswered(error) ? MESSAGE_UNCONFIRMED : `Not sent: ${fleetErrorWords(error)}`;
      if (!isFleetControlUnanswered(error)) store.neverSent(deckId, requestId);
      /* An unanswered send's warning is drawn from its own followed request (review round 3, R3-B2), not from the field's one line; a typed one is settled by Check again (issue #2620). */
      updateMessage(key, ({ inFlight: _inFlight, ...entry }) => (isFleetControlUnanswered(error)
        ? { ...entry, sending: false, sent: followAlso(entry.sent, { requestId, revision, text, pressedAt, unconfirmed: true, ...(isTypedUnanswered(error) ? { typed: true } : {}) }) }
        : { ...entry, sending: false, line }));
      if (isFleetControlUnanswered(error)) void latest.current.runtime.listFleetViews?.();
      return line;
    }
    updateMessage(key, (entry) => ({ draft: entry.draft === text ? "" : entry.draft, sending: false, sent: followAlso(entry.sent, { requestId, revision, text, pressedAt }), ...(entry.recover !== undefined ? { recover: entry.recover } : {}), ...(entry.recoverRequestId !== undefined ? { recoverRequestId: entry.recoverRequestId } : {}) }));
    /* The receipt shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg, incarnationOf, messageKey, messageStore, store, updateMessage]);

  /* Issue #2616 — each field's messages, reconciled with the deck's ledger
     (`reconcileFleetMessages` in `lib/fleetMessages.ts`). The runtime reconciles its store with
     every listing, whether or not the overview is drawn; this catches a
     field's own changes up (a send answered while a non-delivery waited its
     turn) and covers a store of the hook's own. */
  useEffect(() => messageStore.reconcile(fleetViews), [fleetViews, messages, messageStore]);

  /* Issue #2616 (R4) — "Restore message": the failed message replaces what the field holds. Nothing is sent. */
  const restoreMessage = useCallback((key: string) => updateMessage(key, (entry) => {
    if (entry.recover === undefined) return entry;
    const { recover, recoverRequestId: _id, ...rest } = entry;
    return { ...rest, draft: recover };
  }), [updateMessage]);

  /* Issue #2620 (review D1) — Check again: the deck is asked what it
     answered the field's latest typed message whose answer was lost, by its
     request id, and nothing is sent, whatever it answers. Taken: its warning
     goes, and how it ended is kept when the deck says it was delivered, failed
     or was cancelled, as a listing showing that would. Refused: Not sent and
     why. When the deck cannot say, the message
     stays unconfirmed and is marked so, and only the user's Send again, a
     new message, sends its text. When the deck could not be asked at all,
     the message keeps its warning and everything it had (review D2). */
  const checkMessageAgain = useCallback(async (deckId: string, dispatcher: FleetDispatcher): Promise<string | undefined> => {
    const lookup = latest.current.runtime.typedPressStatus;
    if (!lookup) return NO_CHECKING;
    const key = messageKey(deckId, dispatcher);
    const entry = messageStore.snapshot().get(key);
    if (entry?.sending === true) return "Nothing was checked: the last message to this dispatcher is still waiting for the deck's answer.";
    /* Review D7 — the latest message the field's Check again stands for: one the deck already could not account for is not asked about again. */
    const last = entry?.sent?.filter(fleetMessageCheckable).at(-1);
    if (last === undefined) return NOTHING_TO_CHECK;
    const change = (alter: (one: FleetSentMessage) => FleetSentMessage) => (sent: readonly FleetSentMessage[] | undefined) => sent?.map((one) => (one.requestId === last.requestId ? alter(one) : one));
    const settle = change((one) => {
      const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = one;
      return rest;
    });
    updateMessage(key, (now) => ({ ...now, sending: true, line: undefined }));
    let answer: TypedPressStatus;
    try {
      answer = await lookup(last.requestId, deckId, incarnationOf(deckId, dispatcher));
    } catch (error) {
      /* Review D2: the deck could not be asked, which says nothing about the message: it keeps its warning, its typed mark and anything Check again learned before. */
      const line = notChecked(fleetErrorWords(error));
      updateMessage(key, (now) => ({ ...now, sending: false, line }));
      return line;
    }
    void latest.current.runtime.listFleetViews?.();
    switch (answer.outcome) {
      case "accepted": {
        const notSent = fleetTypedNotSent(answer.typedState);
        /* When it was sent, not when this answer came. */
        const sentAt = new Date(last.pressedAt ?? Date.now()).toISOString();
        const outcome: FleetSentOutcome | undefined = notSent !== undefined ? { state: "not_delivered", sentAt, detail: notSent.replace(/^Not sent: /, "") }
          : answer.typedState === "delivered" ? { state: "delivered", sentAt } : undefined;
        if (notSent !== undefined) store.endedNotSent(deckId, last.requestId, answer.typedState === "cancelled" ? "cancelled" : "failed");
        updateMessage(key, (now) => ({ ...now, sending: false, sent: change((one) => (outcome === undefined || (notSent !== undefined && one.outcome?.state === "not_delivered") ? one : { ...one, outcome }))(settle(now.sent)) }));
        return undefined;
      }
      case "refused": {
        const line = `Not sent: ${answer.message ?? "the deck refused it"}`;
        store.neverSent(deckId, last.requestId);
        updateMessage(key, (now) => ({ ...now, sending: false, line, sent: settle(now.sent) }));
        return line;
      }
      default: {
        const forgotten: FleetForgotten = answer.outcome;
        updateMessage(key, (now) => ({ ...now, sending: false, sent: change((one) => ({ ...one, forgotten }))(now.sent) }));
        return fleetForgottenWords(forgotten, "message");
      }
    }
  }, [incarnationOf, messageKey, messageStore, store, updateMessage]);

  /* Issue #2620 (review D1) — Send again: the latest message the deck could not account for is sent as a new message, with a new request id — the user's deliberate choice, since it may reach the dispatcher twice. Its old warning goes as the new message starts. */
  const sendMessageAgain = useCallback(async (deckId: string, dispatcher: FleetDispatcher): Promise<string | undefined> => {
    const key = messageKey(deckId, dispatcher);
    const last = messageStore.snapshot().get(key)?.sent?.filter((sent) => sent.unconfirmed === true && sent.forgotten !== undefined).at(-1);
    if (last === undefined) return NOTHING_TO_SEND_AGAIN;
    if (messageStore.snapshot().get(key)?.sending === true) return "Nothing was sent: the last message to this dispatcher is still waiting for the deck's answer.";
    store.clearKept(last.requestId);
    updateMessage(key, (now) => ({ ...now, sent: now.sent?.map((one) => {
      if (one.requestId !== last.requestId) return one;
      const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = one;
      return rest;
    }) }));
    return sendMessage(deckId, dispatcher, last.text);
  }, [messageKey, messageStore, sendMessage, store, updateMessage]);

  /* Issue #2620 (review D6) — Press again on a press not confirmed when its dispatcher stopped: the button of the view now shown with exactly its text, as a new press, the user's deliberate choice. A page's button is pressed through its page (`viaPage`), so the press is marked and held on it as any other (PRD #2737). Its warning goes once the press leaves (sent, or its answer lost, which the button's own warning then carries); one that sent nothing keeps it. */
  const pressRestartLost = useCallback(async (deckId: string, dispatcher: FleetDispatcher, requestId: string, sourceComponentId: string, text: string, values: FleetControlValues, viaPage?: (text: string, button?: string) => Promise<string | undefined>): Promise<string | undefined> => {
    const entry = store.lost().find((one) => one.deckId === deckId && one.requestId === requestId);
    if (entry === undefined || entry.message || entry.text !== text) return NOTHING_RESTART_AGAIN;
    const why = await (viaPage !== undefined ? viaPage(text, entry.button) : press(deckId, dispatcher, sourceComponentId, text, values));
    if (why === undefined || why === FLEET_CONTROL_UNCERTAIN) store.dismissLost(deckId, requestId);
    return why;
  }, [press, store]);

  /* Issue #2620 (review D6) — Send again on a message last listed as waiting or being typed when its dispatcher stopped: its text as a new message, the user's deliberate choice. Its warning goes once the message leaves; a refusal keeps it. */
  const sendRestartLost = useCallback(async (deckId: string, dispatcher: FleetDispatcher, requestId: string): Promise<string | undefined> => {
    const entry = store.lost().find((one) => one.deckId === deckId && one.requestId === requestId);
    if (entry === undefined || !entry.message) return NOTHING_RESTART_AGAIN;
    const why = await sendMessage(deckId, dispatcher, entry.text);
    if (why === undefined || why === MESSAGE_UNCONFIRMED) store.dismissLost(deckId, requestId);
    return why;
  }, [sendMessage, store]);

  /* Issue #2620 — Cancel: a press or message the deck has not typed yet is taken off its queue, and nothing of it is sent, so once the deck says so it holds nothing, and nothing warns about it if its dispatcher then stops (issue #2876). A cancel the deck refused, or whose answer was lost, settles nothing. */
  const cancelPress = useCallback(async (deckId: string, delivery: FleetDelivery): Promise<string | undefined> => {
    const cancel = latest.current.runtime.cancelTypedPress;
    if (!cancel) return NO_CANCELLING;
    if (!delivery.messageId) return "Nothing was cancelled: the deck did not name this press.";
    try {
      await cancel(delivery.messageId, deckId);
    } catch (error) {
      return `Not cancelled: ${fleetErrorWords(error)}`;
    }
    store.endedNotSent(deckId, delivery.requestId, "cancelled", delivery);
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [store]);

  /* Issue #2616 — "I checked, clear this": every Not confirmed warning of one field goes. Nothing is sent, and the draft and every followed message stay. Issue #2620 — a typed message's warning is Check again's to settle. */
  const dismissMessageWarning = useCallback((key: string): string | undefined => {
    const waiting = messageStore.snapshot().get(key)?.sent?.filter((sent) => sent.unconfirmed === true) ?? [];
    if (waiting.length === 0) return NOTHING_TO_DISMISS;
    /* Issue #2620 — a typed message's warning is Check again's to settle, unless the deck could not account for it (review D1). */
    const clearable = (sent: FleetSentMessage) => sent.typed !== true || sent.forgotten !== undefined;
    if (!waiting.some(clearable)) return CHECK_MESSAGE_INSTEAD;
    for (const { requestId } of waiting.filter(clearable)) store.clearKept(requestId);
    updateMessage(key, (entry) => ({ ...entry, sent: entry.sent?.map((sent) => {
      if (sent.unconfirmed !== true || !clearable(sent)) return sent;
      const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = sent;
      return rest;
    }) }));
    return undefined;
  }, [messageStore, store, updateMessage]);

  /* Issue #2616 — open what a checked reference names: the user's browser for a page, the dashboard's pane for an agent. Only the deck's fact decides what opens. */
  const openReferenceOf = useCallback((deckId: string, dispatcher: FleetDispatcher, componentId: string): LinkAnswer => {
    const target = fleetReferenceOf(dispatcher, parsedFleetView(dispatcher.view?.messages), componentId);
    if (!target) return REFERENCE_GONE;
    if (target.kind === "agent") {
      const opener = latest.current.openAgent;
      return opener && target.agentId !== undefined ? opener(deckId, target.agentId) : NO_OPENING;
    }
    const opener = latest.current.openReference;
    if (!opener || target.url === undefined) return NO_OPENING;
    return opener({ deckId, dispatcherPaneId: dispatcher.dispatcherPaneId, agentId: dispatcher.agentId, componentId, kind: target.kind, url: target.url, ...(target.number !== undefined ? { number: target.number } : {}) });
  }, []);

  /* PRD #2737 — open a deck target a dispatcher's page names, from the deck's own fact checked for exactly that target: the agent's pane, or the issue or pull request in the user's browser. */
  const openTargetOf = useCallback((deckId: string, dispatcher: FleetDispatcher, target: string): LinkAnswer => {
    const fact = fleetPageTargetOf(dispatcher, target);
    if (fact === undefined) return "Nothing was opened: the page names no agent, pull request or issue.";
    if (typeof fact === "string") return fact;
    if (fact.kind === "agent") {
      const opener = latest.current.openAgent;
      return opener ? opener(deckId, fact.agentId) : NO_OPENING;
    }
    const opener = latest.current.openReference;
    if (!opener) return NO_OPENING;
    /* The fact's key, as the deck keys it: the target without ASCII whitespace at its ends (PR #2918 review). */
    return opener({ deckId, dispatcherPaneId: dispatcher.dispatcherPaneId, agentId: dispatcher.agentId, componentId: fleetPageTargetKey(target), kind: fact.kind, url: fact.url, number: fact.number });
  }, []);

  /* Issue #2616 — an Item's details are open per deck, dispatcher and view. */
  const itemKey = useCallback((deckId: string, dispatcher: FleetDispatcher, itemId: string) => `${deckId}\u0000${dispatcher.dispatcherPaneId}\u0000${dispatcher.agentId}\u0000${dispatcher.view?.viewId ?? ""}\u0000${itemId}`, []);
  const toggleItem = useCallback((deckId: string, dispatcher: FleetDispatcher, itemId: string): undefined => {
    const key = itemKey(deckId, dispatcher, itemId);
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
    return undefined;
  }, [itemKey]);

  /* PRD #2737 — a button of a dispatcher's page that names a web page: only an `http` or `https` address is handed to the user's browser, through the app's own opener. */
  const openWebPage = useCallback(async (url: string): Promise<string | undefined> => {
    const address = fleetWebAddress(url);
    if (address === undefined) return "Nothing was opened: the page's link or button names no http or https address.";
    const open = latest.current.runtime.openWebPage;
    if (!open) return "This window cannot open a web page in your browser.";
    try {
      return await open(address);
    } catch (error) {
      return `Not opened: ${fleetErrorWords(error)}`;
    }
  }, []);

  const controlsFor = useCallback((deckId: string): FleetDeckControls => ({
    refresh: (dispatcherPaneId) => refresh(deckId, dispatcherPaneId),
    press: (dispatcher, sourceComponentId, text, values, requestId, ownButton, heard) => press(deckId, dispatcher, sourceComponentId, text, values, false, requestId, ownButton === true, heard),
    pressPhaseFor: (_dispatcher, requestId) => store.all().find((entry) => entry.deckId === deckId && entry.requestId === requestId)?.state,
    openTarget: (dispatcher, target) => openTargetOf(deckId, dispatcher, target),
    pageButtonsFor: (dispatcher, componentId) => store.pageButtons(fleetPageKey(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher), componentId)),
    keepPageButtons: (dispatcher, componentId, buttons) => store.keepPageButtons(fleetPageKey(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher), componentId), buttons),
    keptPressesFor: (dispatcher) => keptPressesOf(deckId, dispatcher),
    clearKeptPress: (requestId) => store.clearKept(requestId),
    pressCleared: (requestId) => store.cleared(requestId),
    pressHeldFor: (dispatcher, sourceComponentId, text) => heldBy(deckId, dispatcher, sourceComponentId, text),
    pageViewFor: (dispatcher, componentId) => store.pageView(fleetPageKey(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher), componentId)),
    sendAgain: (dispatcher, sourceComponentId, requestId, heard) => press(deckId, dispatcher, sourceComponentId, "", {}, true, requestId, false, heard),
    /* Issue #2620 (review D1) — the text and values the press the deck could not account for sent, as a new press. */
    pressAgain: (dispatcher, sourceComponentId, requestId) => {
      const control = controlOf(deckId, dispatcher, sourceComponentId);
      const uncertain = control ? store.ofControl(control).filter((entry) => entry.state === "uncertain") : [];
      const last = requestId === undefined ? uncertain.at(-1) : uncertain.find((entry) => entry.requestId === requestId);
      if (!last || last.forgotten === undefined) return Promise.resolve(NOTHING_TO_PRESS_AGAIN);
      return press(deckId, dispatcher, sourceComponentId, last.text, last.values);
    },
    cancelPress: (delivery) => cancelPress(deckId, delivery),
    dismissUncertain: (dispatcher, sourceComponentId, requestId) => dismissUncertain(deckId, dispatcher, sourceComponentId, "", requestId),
    noticeFor: (dispatcherPaneId) => notices.get(`${deckId}\u0000${dispatcherPaneId}`),
    dismissNotice: (dispatcherPaneId) => noticeAt(`${deckId}\u0000${dispatcherPaneId}`, undefined),
    pressStateFor: (dispatcher, sourceComponentId) => pressStateOf(deckId, dispatcher, sourceComponentId),
    lineFor: (dispatcher, sourceComponentId) => {
      const control = controlOf(deckId, dispatcher, sourceComponentId);
      return control ? store.lineOf(control) : undefined;
    },
    decisionFor: (dispatcher, sourceComponentId) => decisionOf(deckId, dispatcher, sourceComponentId),
    retainedFailureFor: (dispatcher, sourceComponentId) => {
      const control = controlOf(deckId, dispatcher, sourceComponentId);
      const last = control ? store.takenOf(control).at(-1) : undefined;
      return control && last !== undefined ? store.failureOf(control, last) : undefined;
    },
    /* Why it did not open is said under the dispatcher's header. */
    openReference: (dispatcher, componentId) => {
      void Promise.resolve(openReferenceOf(deckId, dispatcher, componentId)).then(linkClicked(`${deckId}\u0000${dispatcher.dispatcherPaneId}`));
    },
    openWebPage: (url) => openWebPage(url),
    itemExpanded: (dispatcher, itemId) => expanded.has(itemKey(deckId, dispatcher, itemId)),
    toggleItem: (dispatcher, itemId) => toggleItem(deckId, dispatcher, itemId),
    message: {
      draftFor: (dispatcher) => messages.get(messageKey(deckId, dispatcher))?.draft ?? "",
      setDraft: (dispatcher, text) => updateMessage(messageKey(deckId, dispatcher), (entry) => ({ ...entry, draft: text })),
      send: (dispatcher, text) => sendMessage(deckId, dispatcher, text),
      stateFor: (dispatcher) => messages.get(messageKey(deckId, dispatcher)),
      restore: (dispatcher) => restoreMessage(messageKey(deckId, dispatcher)),
      dismissWarning: (dispatcher) => dismissMessageWarning(messageKey(deckId, dispatcher)),
      checkAgain: (dispatcher) => checkMessageAgain(deckId, dispatcher),
      sendAgain: (dispatcher) => sendMessageAgain(deckId, dispatcher),
    },
    restartLost: () => store.lost().filter((entry) => entry.deckId === deckId),
    dismissRestartLost: (requestId) => store.dismissLost(deckId, requestId),
    pageReceiptDismissed: (_dispatcher, requestId) => store.receiptDismissed(deckId, requestId),
    dismissPageReceipt: (_dispatcher, requestId) => store.dismissReceipt(deckId, requestId),
    pressRestartLost: (dispatcher, requestId, sourceComponentId, text, values, viaPage) => pressRestartLost(deckId, dispatcher, requestId, sourceComponentId, text, values, viaPage),
    sendRestartLost: (dispatcher, requestId) => sendRestartLost(deckId, dispatcher, requestId),
    /* `pressVersion` is read through the store: a press's change redraws its button. */
  }), [heldBy, keptPressesOf, incarnationOf, openTargetOf, openWebPage, cancelPress, checkMessageAgain, sendMessageAgain, pressRestartLost, sendRestartLost, controlOf, decisionOf, dismissMessageWarning, dismissUncertain, expanded, itemKey, linkClicked, messageKey, messages, noticeAt, notices, openReferenceOf, press, pressStateOf, refresh, restoreMessage, sendMessage, store, toggleItem, updateMessage, pressVersion]);

  /* The view a dispatcher shows now, as held input is keyed: its identity and revision. */
  const viewOf = useCallback((deckId: string, dispatcherPaneId: string): string => {
    const view = latest.current.fleetViews?.[deckId]?.dispatchers.find((row) => row.dispatcherPaneId === dispatcherPaneId)?.view;
    return view ? `${view.viewId}\u0000${view.revision}` : "";
  }, []);
  /* What is held for a dispatcher's current view, or `undefined`: input from another view is never read. */
  const heldFor = useCallback((held: ReadonlyMap<string, Held>, deckId: string, dispatcherPaneId: string): ReadonlyMap<string, unknown> | undefined => {
    const entry = held.get(`${deckId}\u0000${dispatcherPaneId}`);
    return entry && entry.view === viewOf(deckId, dispatcherPaneId) ? entry.values : undefined;
  }, [viewOf]);
  const valuesFor = useCallback((deckId: string) => (dispatcherPaneId: string): ReadonlyMap<string, unknown> => heldFor(picked, deckId, dispatcherPaneId) ?? EMPTY,
    /* `fleetViews` is read through `viewOf`: another view forgets the input made in the old one. */
    [picked, heldFor, fleetViews]);
  const setValueFor = useCallback((deckId: string) => (dispatcherPaneId: string, path: string, value: unknown) => {
    const key = `${deckId}\u0000${dispatcherPaneId}`;
    const view = viewOf(deckId, dispatcherPaneId);
    setPicked((current) => {
      const held = current.get(key);
      const values = new Map(held && held.view === view ? held.values : EMPTY);
      values.set(path, value);
      const next = new Map(current);
      next.set(key, { view, values });
      return next;
    });
  }, [viewOf]);

  const viewsOf = useCallback((deckId: string | undefined) => (open && shown && deckId !== undefined ? fleetViews?.[deckId] : undefined), [fleetViews, open, shown]);

  return {
    shown,
    viewsOf,
    controlsFor,
    valuesFor,
    setValueFor,
  };
}

const EMPTY: ReadonlyMap<string, unknown> = new Map();
