import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { FLEET_CONTROL_UNCERTAIN, FLEET_MESSAGE_UNCONFIRMED, comparableText, fleetMessageCheckable, fleetRestartPressTarget, fleetForgottenWords, fleetDecisionOf, fleetDecisionTaken, fleetDecisionWaiting, fleetItemsOnScreen, fleetPressUncertain, comparableWords, cutRefusal, fitsCutText, fleetControlsOnScreen, fleetPickersOnScreen, fleetReferenceOf, fleetReferencesOnScreen, parseFleetView, parsedFleetView, partialMatchRefusal, resolveFleetPick, sameWords, symbolRefusal, voiceUnsaidSymbol, wholeWordsWithin, type FleetControlOnScreen, type FleetControlValues, type FleetDecisionState, type FleetDeckControls, type FleetItemOpen, type FleetSentMessage, type FleetPickerOnScreen, type FleetPressState } from "../components/FleetView";
import { isFleetControlUnanswered, isTypedUnanswered, newFleetRequestId } from "../lib/bridge";
import { followAlso, fleetMessageKey, type FleetMessageEntry } from "../lib/fleetMessages";
import { createFleetPressStore, type FleetControlIdentity, type FleetForgotten } from "../lib/fleetPresses";
import { FLEET_PAGE_COMPONENT, fleetWebAddress } from "../lib/fleetPage";
import { DISPLAY_LIMITS, displayText } from "../lib/displayText";
import type { FleetReferenceTarget } from "../lib/prBrowser";
import type { FleetDispatcherTarget, VoiceActionContext } from "../lib/voiceActions";
import type { DeckRuntimeState, FleetDelivery, FleetDispatcher, FleetViews, TypedPressStatus } from "../types";

/** What Fleet's voice members say where no Fleet is on screen. */
const FLEET_NOT_OPEN = "Open the Fleet view first: its buttons are there.";
const FLEET_NOT_OPEN_PICK = "Open the Fleet view first: its choices are there.";
const FLEET_NOT_OPEN_REFRESH = "Open the Fleet view first: its Refresh is there, so no dispatcher was asked.";
const NO_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was asked.";
const NO_SENDING = "This window cannot send text to a dispatcher.";
/** What a press of a button says while its last press still waits for the deck's answer: nothing is sent twice. */
const STILL_SENDING = "Nothing was sent: this button's last press is still waiting for the deck's answer.";
const nothingToSendAgain = (text: string) => (text === ""
  ? "Nothing was sent: no press of this button is waiting to be confirmed, so there is nothing to check again."
  : `Nothing was sent: no press of “${displayText(text, DISPLAY_LIMITS.name)}” is waiting to be confirmed, so there is nothing to check again. To press it, say “press ${displayText(text, DISPLAY_LIMITS.name)}”.`);
/** Issue #2620 — what clearing a typed press's warning says: Check again settles it, and sends nothing. */
const checkInstead = (text: string) => `Nothing changed: the deck can answer for this press itself. Say “check ${displayText(text, DISPLAY_LIMITS.name)} again”: it asks the deck about that same press and sends nothing.`;
/** Issue #2620 (review D1) — what Check again says when it could not ask the deck: the press may still have been sent, and nothing was sent now. */
const notChecked = (why: string) => `Not checked: ${why}. Nothing was sent now, and the press may still have been sent before; Check again asks the deck once more.`;
const NO_CHECKING = "This window cannot ask the deck about a press, so nothing was checked.";
const NOTHING_TO_PRESS_AGAIN = "Nothing was sent: no press of this button is one the deck could not account for. Check again asks the deck about a press that was not confirmed.";
/** Issue #2620 — what Cancel by voice says when no waiting press has those words. */
const nothingToCancel = (text: string) => `Nothing was cancelled: no press waiting on the Fleet view says “${displayText(text, DISPLAY_LIMITS.name)}”.`;
const ambiguousCancel = (text: string, count: number) => `Nothing was cancelled: ${count} waiting presses on the Fleet view say “${displayText(text, DISPLAY_LIMITS.name)}”. Press Cancel under the one you mean.`;
const NO_CANCELLING = "This window cannot cancel a press.";
/** What clearing an unconfirmed press says when none is waiting: nothing changed. */
const nothingToDismiss = (text: string) => (text === ""
  ? "Nothing changed: no press of this button is waiting to be confirmed."
  : `Nothing changed: no press of “${displayText(text, DISPLAY_LIMITS.name)}” is waiting to be confirmed.`);

/** What a Refresh says when the deck did not ask the dispatcher again: an earlier request is still unanswered. */
const FLEET_REFRESH_SKIPPED = "The dispatcher was not asked again: it has not answered the last request for a fresh view yet.";
const noSuchButton = (text: string) => `No button on the Fleet view says “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent.`;
const ambiguousButton = (text: string, count: number) => `${count} buttons on the Fleet view match “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent. Say the whole text of the one you mean.`;
const NEEDS_INPUT = "That button needs a choice or some text first; it sends nothing until it shows its whole text.";
const notPicked = (text: string) => `“${displayText(text, DISPLAY_LIMITS.name)}” is not picked, so nothing changed.`;
const NOTHING_PICKED = "No choice on the Fleet view has anything picked, so nothing changed.";
const labelAndOption = (text: string) => `“${displayText(text, DISPLAY_LIMITS.name)}” is both a choice's label and an option on the Fleet view, so nothing changed. Change it with the mouse or keyboard.`;
const whichToClear = (count: number) => `${count} choices on the Fleet view have options picked, so nothing changed. Say the choice's label, such as “clear which”, or unpick the options one by one.`;
/** Issue #2616 — what the message field, the references and the Items say by voice. */
const FLEET_NOT_OPEN_MESSAGE = "Open the Fleet view first: each dispatcher's message field is there, so nothing was sent.";
const FLEET_NOT_OPEN_REFERENCE = "Open the Fleet view first: what its views name opens from there.";
const FLEET_NOT_OPEN_ITEM = "Open the Fleet view first: its items are there.";
const NO_MESSAGE_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was sent.";
const whichDispatcher = (count: number) => `${count} dispatchers are on the Fleet view, so nothing was sent. Say which one, such as “tell” and its name and then the message, or type it into the field under the one you mean.`;
const NOT_A_FLEET_DISPATCHER = "That agent is not a dispatcher on the Fleet view, so nothing was sent. Say the name its view shows, or type the message into the field under it.";
const AMBIGUOUS_DISPATCHER = "More than one dispatcher on the Fleet view has that name, so nothing was sent. Say its deck as well, or type the message into the field under the one you mean.";
const FLEET_NOT_OPEN_RESTORE = "Open the Fleet view first: each dispatcher's message field is there, so nothing was restored.";
const NO_RESTORE_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was restored.";
const NOTHING_TO_RESTORE = "There is no message waiting to be restored: a message the dispatcher did not get goes straight back into an empty field, and is offered by Restore message only while the field holds something newer.";
const whichRestore = (count: number) => `${count} dispatchers on the Fleet view have a message to restore, so nothing was restored. Say which one, such as “restore my message to” and its name.`;
const NOT_A_RESTORE_DISPATCHER = "That agent is not a dispatcher on the Fleet view, so nothing was restored. Say the name its view shows.";
const AMBIGUOUS_RESTORE_DISPATCHER = "More than one dispatcher on the Fleet view has that name, so nothing was restored. Say its deck as well.";
/* Issue #2616 (audit round 2, N2) — a named agent whose deck voice did not bind: it is never looked for on another deck. */
const NO_TARGET_DECK = "Voice did not say which daemon that agent is on, so nothing was sent. Say its daemon as well, or type the message into the field under the dispatcher you mean.";
const NO_RESTORE_DECK = "Voice did not say which daemon that agent is on, so nothing was restored. Say its daemon as well.";
/* Issue #2616 (audit round 2, N3) — the name the user said is shown by more than one dispatcher, whichever one voice picked. */
/* Audit round 3 (N5): nothing spoken tells same-named dispatchers apart, a daemon's name included, so each points at the field under the one meant. */
const sameNameDispatchers = (name: string) => `More than one dispatcher is called “${displayText(name, DISPLAY_LIMITS.name)}” on the Fleet view, so nothing was sent. Type the message into the field under the dispatcher you mean.`;
const sameNameRestore = (name: string) => `More than one dispatcher is called “${displayText(name, DISPLAY_LIMITS.name)}” on the Fleet view, so nothing was restored. Press Restore message, or type the message, in the field under the dispatcher you mean.`;
const sameNameDismiss = (name: string) => `More than one dispatcher is called “${displayText(name, DISPLAY_LIMITS.name)}” on the Fleet view, so nothing was cleared. Choose “I checked, clear this” in the field under the dispatcher you mean.`;
/* Audit round 3 (N6): the dispatcher voice resolved was listed by one daemon process, and the Fleet row it would act on is not, or voice could not say which process it was. */
const processChanged = (nothing: string) => `That dispatcher's daemon restarted or changed process since you spoke, or voice could not identify which process it was, so nothing was ${nothing}. Check the Fleet view and use the field under the dispatcher you mean.`;
const FLEET_NOT_OPEN_DISMISS = "Open the Fleet view first: each dispatcher's message field is there, so nothing was cleared.";
const NO_DISMISS_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was cleared.";
const NOTHING_TO_DISMISS = "No message field on the Fleet view has a Not confirmed warning, so nothing was cleared.";
const whichDismiss = (count: number) => `${count} message fields on the Fleet view have a Not confirmed warning, so nothing was cleared. Say which dispatcher, such as “clear the message warning of” and its name.`;
const NOT_A_DISMISS_DISPATCHER = "That agent is not a dispatcher on the Fleet view, so nothing was cleared. Say the name its view shows.";
const AMBIGUOUS_DISMISS_DISPATCHER = "More than one dispatcher on the Fleet view has that name, so nothing was cleared. Choose “I checked, clear this” under the one you mean.";
const NO_DISMISS_DECK = "Voice did not say which daemon that agent is on, so nothing was cleared. Choose “I checked, clear this” under the dispatcher you mean.";
const MESSAGE_BLANK = "Type a message first; nothing was sent.";
const NO_MESSAGING = "This window cannot send a message to a dispatcher.";
const MESSAGE_UNCONFIRMED = FLEET_MESSAGE_UNCONFIRMED;
/** Issue #2620 — what Check again on a message says when the field has no typed message waiting to be confirmed. */
const NOTHING_TO_CHECK = "Nothing was checked: no message from this field is waiting to be confirmed.";
const FLEET_NOT_OPEN_CHECK = "Open the Fleet view first: each dispatcher's message field is there, so nothing was checked.";
const NO_CHECK_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was checked.";
const NOTHING_TO_CHECK_ANYWHERE = "No message field on the Fleet view has a message waiting to be confirmed, so nothing was checked.";
const whichCheck = (count: number) => `${count} message fields on the Fleet view have a message waiting to be confirmed, so nothing was checked. Press Check again under the one you mean.`;
/** Issue #2620 — clearing a typed message's warning: Check again settles it, and sends nothing. */
const CHECK_MESSAGE_INSTEAD = "Nothing changed: the deck can answer for this message itself. Press Check again, or say “check my message again”: it asks the deck about that same message and sends nothing.";
/** Issue #2620 (review D1) — Send again on a field with no message the deck could not account for. */
const NOTHING_TO_SEND_AGAIN = "Nothing was sent: no message from this field is one the deck could not account for. Check again asks the deck about a message that was not confirmed.";
/** Issue #2620 (PR #2639 review) — "send my message again" with no message the deck could not account for on the Fleet view. */
const NOTHING_TO_SEND_AGAIN_ANYWHERE = "No message field on the Fleet view has a message the deck could not account for, so nothing was sent. “Check my message again” asks the deck about a message that was not confirmed.";
const whichSendAgain = (count: number) => `${count} messages on the Fleet view can be sent again, so nothing was sent. Say which dispatcher, such as “send my message to” and its name “again”, or press Send again under the one you mean.`;
/** Issue #2620 (PR #2639 review) — "press <text> again" on a press last seen waiting before a restart whose button the view now shown does not have (or has twice). */
const restartTargetGone = (text: string) => `Nothing was sent: the view now shown has no one button that sends “${displayText(text, DISPLAY_LIMITS.name)}”, so it cannot be pressed again. Check the dispatcher's pane, then dismiss the warning.`;
const ambiguousRestart = (text: string, count: number) => `${count} presses the deck last saw waiting before it restarted match “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent. Press Press again under the one you mean.`;
/** Issue #2620 (review D6) — Press again or Send again on a press or message last seen waiting before a restart that is no longer listed as such. */
const NOTHING_RESTART_AGAIN = "Nothing was sent: that warning is gone, so there is nothing to send again.";
const noSuchReference = (text: string) => `Nothing on the Fleet view the deck checked is called “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was opened.`;
const ambiguousReference = (text: string, count: number) => `${count} things on the Fleet view are called “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was opened. Click the one you mean.`;
const noSuchItem = (text: string) => `No item on the Fleet view is called “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing changed.`;
const ambiguousItem = (text: string, count: number) => `${count} items on the Fleet view are called “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing changed. Click Details on the one you mean.`;
const noDetails = (text: string) => `The item “${displayText(text, DISPLAY_LIMITS.name)}” has no details, so nothing changed.`;
/* Issue #2616 (PR #2622 review) — what voice says of a target that is only inside an Item's closed details: it is not drawn, so it is not acted on. */
const behindDetails = (text: string, nothing: string) => `“${displayText(text, DISPLAY_LIMITS.name)}” is inside an item's details, which are closed, so nothing was ${nothing}. Open those details first, then say it again.`;
const REFERENCE_GONE = "That is no longer on the Fleet view, so nothing was opened.";
const NO_OPENING = "This window cannot open what the Fleet view names.";

/** Words that name every pick of a choice rather than an option ("clear picks"), used only when no option or label is called that. */
const ALL_PICKS = new Set(["picks", "the picks", "all picks", "choices", "the choices", "all choices", "all", "everything", "selection", "the selection"]);

/** Words as voice compares them: case, punctuation and spacing aside. */
const comparable = comparableWords;

/** The overview's Fleet: what is on screen per deck, and every control and voice member that acts on it. */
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
  /** The members published to voice while Fleet is offered. */
  voice: Partial<Pick<VoiceActionContext, "refreshFleetView" | "pressFleetControl" | "sendFleetControlAgain" | "dismissFleetUncertain" | "pickFleetChoice" | "unpickFleetChoice" | "clearFleetChoice" | "messageFleetDispatcher" | "restoreFleetMessage" | "dismissFleetMessageWarning" | "openFleetReference" | "toggleFleetItem" | "cancelFleetPress" | "checkFleetMessageAgain" | "sendFleetMessageAgain" | "pressFleetControlAgain">>;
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
 * missing or old); Refresh asks one dispatcher with `force`. Table and Cards
 * ask nothing. A pressed control's exact text goes to the dispatcher that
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
  /** Issue #2616 — the shell's: open a checked issue, pull request or CI page in the app's browser. Answers why not, or `undefined`. */
  openReference?: (target: FleetReferenceTarget) => string | undefined;
}): FleetViewState {
  const fleetViews = runtime.fleetViews;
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
  /* The runtime reconciles its store with every listing itself; this covers a store of the hook's own. */
  useEffect(() => store.reconcile(fleetViews), [fleetViews, store]);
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
     confirmed warnings (PR #2622 review), and voice sends what it dictates
     through the same send. */
  const messageStore = store.messages;
  const messages = useSyncExternalStore(messageStore.subscribe, messageStore.snapshot);
  /* Issue #2616 — the Items whose details are open, by deck, dispatcher and view (`viewId`): closed at first, and in a new view. */
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  /* PRD #2737 (PR #2759 review) — the kept outcomes of earlier page presses the user dismissed, by deck and request id. */
  const [dismissedReceipts, setDismissedReceipts] = useState<ReadonlySet<string>>(() => new Set());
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
      (error: unknown) => noticeAt(key, `The dispatcher was not asked for a fresh view: ${error instanceof Error ? error.message : String(error)}`),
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
      const listed = stateOf(requestId);
      return listed === undefined ? store.failureOf(control, requestId) === undefined : listed !== "not_delivered";
    };
    if (store.takenOf(control).some(held)) return true;
    return dispatcher.deliveries.some((delivery) => delivery.sourceComponentId === sourceComponentId && delivery.revision === control.revision && (delivery.state === "queued" || delivery.state === "delivered" || delivery.state === "uncertain"));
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

  /* Issue #2616 (audit round 2, N1) — the daemon process whose listing drew a dispatcher's row: the row's own, stamped by the bridge, else its deck's listing's. */
  const incarnationOf = useCallback((deckId: string, dispatcher: FleetDispatcher): string | undefined => dispatcher.incarnation ?? latest.current.fleetViews?.[deckId]?.incarnation, []);

  /* One send of `text` and `values`, as a new press with a new request id. */
  const sendPress = useCallback(async (control: FleetControlIdentity, dispatcher: FleetDispatcher, text: string, values: FleetControlValues): Promise<string | undefined> => {
    const send = latest.current.runtime.sendFleetControl;
    if (!send) return NO_SENDING;
    const entry = store.start(control, newFleetRequestId(), text, values, undefined, incarnationOf(control.deckId, dispatcher));
    try {
      /* The view the press was made in (`viewId`), and the values its text was filled with: the deck sends only when they give exactly this text, in that view. */
      await send({ dispatcherPaneId: control.pane, revision: control.revision, viewId: control.viewId, sourceComponentId: control.sourceComponentId, text, values, requestId: entry.requestId }, ...deckArg(control.deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      /* An answer not read is not a refusal: the deck may have sent it, and it then shows as sent. */
      if (isFleetControlUnanswered(error)) {
        store.unanswered(entry, isTypedUnanswered(error));
        void latest.current.runtime.listFleetViews?.();
        return FLEET_CONTROL_UNCERTAIN;
      }
      store.refused(entry);
      return `Not sent: ${error instanceof Error ? error.message : String(error)}`;
    }
    /* Sent: this press, and every earlier unconfirmed press of this control and text, are settled (round 15). */
    store.sent(entry);
    /* The delivery shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg, incarnationOf, store]);

  /* Issue #2620 (review D1) — Check again on an unconfirmed press: the deck is
     asked what it answered that press's request id, and nothing is sent,
     whatever it answers. Taken: settled as sent. Refused: not sent. When the
     deck cannot say (it no longer knows the press, restarted since, or cannot
     be asked), the press stays unconfirmed and is marked so: only the user's
     Press again, a new press, sends its text. When the deck could not be
     asked at all, the press keeps everything it had (reviews D2, D4). */
  const checkPress = useCallback(async (control: FleetControlIdentity, last: ReturnType<typeof store.ofControl>[number]): Promise<string | undefined> => {
    const lookup = latest.current.runtime.typedPressStatus;
    if (!lookup) return NO_CHECKING;
    const typed = last.typed === true;
    const entry = store.start(control, last.requestId, last.text, last.values, last.earlierRequestIds, last.incarnation);
    let answer: TypedPressStatus;
    try {
      answer = await lookup(last.requestId, control.deckId, last.incarnation);
    } catch (error) {
      store.unanswered(entry, typed, last.forgotten);
      return notChecked(error instanceof Error ? error.message : String(error));
    }
    void latest.current.runtime.listFleetViews?.();
    switch (answer.outcome) {
      case "accepted":
        store.sent(entry);
        return undefined;
      case "refused":
        store.refused(entry);
        return `Not sent: ${answer.message ?? "the deck refused it"}`;
      default:
        /* A listing that still shows it settles it as it arrives. */
        store.unanswered(entry, typed, answer.outcome);
        return fleetForgottenWords(answer.outcome, "press");
    }
  }, [store]);

  /* A press of a control by click or voice, or (`again`) its Send again.
     The control's line is only the deck's answer to an actual send (round
     16): a request refused here because of a passing state (a press still
     in flight, one not confirmed, nothing to send again) answers its caller
     and leaves the line and its turn alone, so the in-flight press's own
     answer still lands. A send's start clears the previous line, and its
     answer is the line only while no later send of the control started. */
  const press = useCallback(async (deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues, again = false): Promise<string | undefined> => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    if (!control) return "This dispatcher has no view to act on.";
    /* Issue #2616 — a decision the deck took holds until the dispatcher's next view: nothing contradicts it, or repeats it, before then. */
    const decision = decisionOf(deckId, dispatcher, sourceComponentId);
    if (decision !== undefined) return (decision.waiting === true ? fleetDecisionWaiting : fleetDecisionTaken)(text || (store.ofControl(control).at(-1)?.text ?? ""));
    const earlier = store.ofControl(control);
    if (earlier.some((entry) => entry.state === "sending")) return STILL_SENDING;
    const uncertain = earlier.filter((entry) => entry.state === "uncertain");
    const last = uncertain[uncertain.length - 1];
    if (again) {
      if (!last) return nothingToSendAgain(text);
      /* Issue #2620 (review D1) — Check again asks the deck about the press and sends nothing. */
      const turn = store.lineStarted(control, last.text);
      const why = await checkPress(control, last);
      /* What the deck could not account for is said by the press's own warning, not again by the line. */
      const after = store.ofControl(control).find((entry) => entry.requestId === last.requestId);
      const saidByWarning = after?.state === "uncertain" && after.forgotten !== undefined && why === fleetForgottenWords(after.forgotten, "press");
      store.lineAnswered(control, turn, saidByWarning ? undefined : why);
      return why;
    }
    /* Issue #2620 (review D1) — the deck could not account for the last press, and the user presses afresh: their deliberate choice, a new press. */
    if (last && uncertain.every((entry) => entry.forgotten !== undefined)) store.dismiss(control);
    else if (last) return fleetPressUncertain(last.text);
    if (!latest.current.runtime.sendFleetControl) return NO_SENDING;
    const turn = store.lineStarted(control, text);
    const why = await sendPress(control, dispatcher, text, values);
    store.lineAnswered(control, turn, why === FLEET_CONTROL_UNCERTAIN ? undefined : why);
    return why;
  }, [checkPress, controlOf, decisionOf, sendPress, store]);

  /* "I checked, clear this": the control's unconfirmed presses go, and nothing is sent. */
  const dismissUncertain = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string): string | undefined => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    /* Issue #2620 — a typed press's warning is settled by Check again, which the deck answers for that same press. */
    const latestUncertain = control ? store.ofControl(control).filter((entry) => entry.state === "uncertain").at(-1) : undefined;
    if (latestUncertain?.typed === true && latestUncertain.forgotten === undefined) return checkInstead(latestUncertain.text);
    return control && store.dismiss(control) ? undefined : nothingToDismiss(text);
  }, [controlOf, store]);

  /* What a control's presses in the view shown say: one in flight, or one not confirmed and the text it sent. */
  const pressStateOf = useCallback((deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string): FleetPressState | undefined => {
    const control = controlOf(deckId, dispatcher, sourceComponentId);
    const mine = control ? store.ofControl(control) : [];
    if (mine.length === 0) return undefined;
    const uncertain = mine.filter((entry) => entry.state === "uncertain");
    const last = uncertain[uncertain.length - 1];
    /* PRD #2737 — the text of the press in flight, which a page's progress shows while the deck has not answered. */
    const inFlight = mine.filter((entry) => entry.state === "sending").at(-1);
    return { sending: inFlight !== undefined, ...(inFlight ? { sendingText: inFlight.text } : {}), uncertain: last !== undefined, ...(last ? { uncertainText: last.text } : {}), ...(last?.typed === true ? { typed: true } : {}), ...(last?.forgotten !== undefined ? { forgotten: last.forgotten } : {}) };
  }, [controlOf, store]);

  /* Issue #2616 — a dispatcher's message field is keyed by its deck, pane and agent, and by the daemon process that listed it (audit round 2, N1): a new agent in the pane, or a restarted daemon's dispatcher under the same pane and agent id, starts with an empty field and no Restore message. */
  const messageKey = useCallback((deckId: string, dispatcher: FleetDispatcher) => fleetMessageKey(deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, incarnationOf(deckId, dispatcher)), [incarnationOf]);
  const updateMessage = useCallback((key: string, change: (entry: FleetMessageEntry) => FleetMessageEntry) => messageStore.update(key, change), [messageStore]);
  /* Issue #2616 — send exactly `text` to the dispatcher, as the user's message from Fleet. The field clears only when what it holds is what was sent, and is never locked; a failure keeps it and says why. */
  const sendMessage = useCallback(async (deckId: string, dispatcher: FleetDispatcher, text: string, held?: string): Promise<string | undefined> => {
    if (text.trim() === "") return MESSAGE_BLANK;
    const send = latest.current.runtime.sendFleetViewMessage;
    if (!send) return NO_MESSAGING;
    const key = messageKey(deckId, dispatcher);
    if (messageStore.snapshot().get(key)?.sending === true) return "Nothing was sent: the last message to this dispatcher is still waiting for the deck's answer.";
    const requestId = newFleetRequestId();
    const revision = dispatcher.view?.revision ?? 0;
    updateMessage(key, (entry) => ({ ...entry, sending: true, line: undefined }));
    try {
      /* Bound to the process that listed the row (audit round 2, N1), or that voice held when the user named the dispatcher (round 3, N6): never learned again here, so a successor reusing the pane and agent id is sent nothing. */
      const incarnation = held ?? incarnationOf(deckId, dispatcher);
      await send({ dispatcherPaneId: dispatcher.dispatcherPaneId, expectedAgentId: dispatcher.agentId, ...(incarnation !== undefined ? { incarnation } : {}), text, requestId }, ...deckArg(deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      const line = isFleetControlUnanswered(error) ? MESSAGE_UNCONFIRMED : `Not sent: ${error instanceof Error ? error.message : String(error)}`;
      /* An unanswered send's warning is drawn from its own followed request (review round 3, R3-B2), not from the field's one line; a typed one is settled by Check again (issue #2620). */
      updateMessage(key, (entry) => (isFleetControlUnanswered(error)
        ? { ...entry, sending: false, sent: followAlso(entry.sent, { requestId, revision, text, unconfirmed: true, ...(isTypedUnanswered(error) ? { typed: true } : {}) }) }
        : { ...entry, sending: false, line }));
      if (isFleetControlUnanswered(error)) void latest.current.runtime.listFleetViews?.();
      return line;
    }
    updateMessage(key, (entry) => ({ draft: entry.draft === text ? "" : entry.draft, sending: false, sent: followAlso(entry.sent, { requestId, revision, text }), ...(entry.recover !== undefined ? { recover: entry.recover } : {}), ...(entry.recoverRequestId !== undefined ? { recoverRequestId: entry.recoverRequestId } : {}) }));
    /* The receipt shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg, incarnationOf, messageKey, messageStore, updateMessage]);

  /* Issue #2616 — each field's messages, reconciled with the deck's ledger
     ({@link reconcileFleetMessages}). The runtime reconciles its store with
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
     goes. Refused: Not sent and why. When the deck cannot say, the message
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
      const line = notChecked(error instanceof Error ? error.message : String(error));
      updateMessage(key, (now) => ({ ...now, sending: false, line }));
      return line;
    }
    void latest.current.runtime.listFleetViews?.();
    switch (answer.outcome) {
      case "accepted":
        updateMessage(key, (now) => ({ ...now, sending: false, sent: settle(now.sent) }));
        return undefined;
      case "refused": {
        const line = `Not sent: ${answer.message ?? "the deck refused it"}`;
        updateMessage(key, (now) => ({ ...now, sending: false, line, sent: settle(now.sent) }));
        return line;
      }
      default: {
        const forgotten: FleetForgotten = answer.outcome;
        updateMessage(key, (now) => ({ ...now, sending: false, sent: change((one) => ({ ...one, forgotten }))(now.sent) }));
        return fleetForgottenWords(forgotten, "message");
      }
    }
  }, [incarnationOf, messageKey, messageStore, updateMessage]);

  /* Issue #2620 (review D1) — Send again: the latest message the deck could not account for is sent as a new message, with a new request id — the user's deliberate choice, since it may reach the dispatcher twice. Its old warning goes as the new message starts. */
  const sendMessageAgain = useCallback(async (deckId: string, dispatcher: FleetDispatcher): Promise<string | undefined> => {
    const key = messageKey(deckId, dispatcher);
    const last = messageStore.snapshot().get(key)?.sent?.filter((sent) => sent.unconfirmed === true && sent.forgotten !== undefined).at(-1);
    if (last === undefined) return NOTHING_TO_SEND_AGAIN;
    if (messageStore.snapshot().get(key)?.sending === true) return "Nothing was sent: the last message to this dispatcher is still waiting for the deck's answer.";
    updateMessage(key, (now) => ({ ...now, sent: now.sent?.map((one) => {
      if (one.requestId !== last.requestId) return one;
      const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = one;
      return rest;
    }) }));
    return sendMessage(deckId, dispatcher, last.text);
  }, [messageKey, messageStore, sendMessage, updateMessage]);

  /* Issue #2620 (review D6) — Press again on a press last seen waiting before a restart: the button of the view now shown with exactly its text, as a new press, the user's deliberate choice. Its warning goes once the press leaves (sent, or its answer lost, which the button's own warning then carries); a refusal keeps it. */
  const pressRestartLost = useCallback(async (deckId: string, dispatcher: FleetDispatcher, requestId: string, sourceComponentId: string, text: string, values: FleetControlValues): Promise<string | undefined> => {
    const entry = store.lost().find((one) => one.deckId === deckId && one.requestId === requestId);
    if (entry === undefined || entry.message || entry.text !== text) return NOTHING_RESTART_AGAIN;
    const why = await press(deckId, dispatcher, sourceComponentId, text, values);
    if (why === undefined || why === FLEET_CONTROL_UNCERTAIN) store.dismissLost(deckId, requestId);
    return why;
  }, [press, store]);

  /* Issue #2620 (review D6) — Send again on a message last seen waiting before a restart: its text as a new message, the user's deliberate choice. Its warning goes once the message leaves; a refusal keeps it. */
  const sendRestartLost = useCallback(async (deckId: string, dispatcher: FleetDispatcher, requestId: string): Promise<string | undefined> => {
    const entry = store.lost().find((one) => one.deckId === deckId && one.requestId === requestId);
    if (entry === undefined || !entry.message) return NOTHING_RESTART_AGAIN;
    const why = await sendMessage(deckId, dispatcher, entry.text);
    if (why === undefined || why === MESSAGE_UNCONFIRMED) store.dismissLost(deckId, requestId);
    return why;
  }, [sendMessage, store]);

  /* Issue #2620 — Cancel: a press or message the deck has not typed yet is taken off its queue, and nothing of it is sent. */
  const cancelPress = useCallback(async (deckId: string, delivery: FleetDelivery): Promise<string | undefined> => {
    const cancel = latest.current.runtime.cancelTypedPress;
    if (!cancel) return NO_CANCELLING;
    if (!delivery.messageId) return "Nothing was cancelled: the deck did not name this press.";
    try {
      await cancel(delivery.messageId, deckId);
    } catch (error) {
      return `Not cancelled: ${error instanceof Error ? error.message : String(error)}`;
    }
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, []);

  /* Issue #2616 — "I checked, clear this": every Not confirmed warning of one field goes. Nothing is sent, and the draft and every followed message stay. Issue #2620 — a typed message's warning is Check again's to settle. */
  const dismissMessageWarning = useCallback((key: string): string | undefined => {
    const waiting = messageStore.snapshot().get(key)?.sent?.filter((sent) => sent.unconfirmed === true) ?? [];
    if (waiting.length === 0) return NOTHING_TO_DISMISS;
    /* Issue #2620 — a typed message's warning is Check again's to settle, unless the deck could not account for it (review D1). */
    const clearable = (sent: FleetSentMessage) => sent.typed !== true || sent.forgotten !== undefined;
    if (!waiting.some(clearable)) return CHECK_MESSAGE_INSTEAD;
    updateMessage(key, (entry) => ({ ...entry, sent: entry.sent?.map((sent) => {
      if (sent.unconfirmed !== true || !clearable(sent)) return sent;
      const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = sent;
      return rest;
    }) }));
    return undefined;
  }, [messageStore, updateMessage]);

  /* Issue #2616 — open what a checked reference names: the shell's browser for a page, the dashboard's pane for an agent. Only the deck's fact decides what opens. */
  const openReferenceOf = useCallback((deckId: string, dispatcher: FleetDispatcher, componentId: string): string | undefined => {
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

  /* Issue #2616 (PR #2622 review) — whether an Item's details are open on deck `deckId`, as drawn: voice acts only on what is drawn. */
  const itemOpenOf = useCallback((deckId: string): FleetItemOpen => (dispatcher, itemId) => latest.current.expanded.has(itemKey(deckId, dispatcher, itemId)), [itemKey]);

  /* PRD #2737 — a button of a dispatcher's page that names a web page: only an `http` or `https` address is handed to the user's browser, through the app's own opener. */
  const openWebPage = useCallback(async (url: string): Promise<string | undefined> => {
    const address = fleetWebAddress(url);
    if (address === undefined) return "Nothing was opened: the page's link or button names no http or https address.";
    const open = latest.current.runtime.openWebPage;
    if (!open) return "This window cannot open a web page in your browser.";
    try {
      return await open(address);
    } catch (error) {
      return `Not opened: ${error instanceof Error ? error.message : String(error)}`;
    }
  }, []);

  const controlsFor = useCallback((deckId: string): FleetDeckControls => ({
    refresh: (dispatcherPaneId) => refresh(deckId, dispatcherPaneId),
    press: (dispatcher, sourceComponentId, text, values) => press(deckId, dispatcher, sourceComponentId, text, values),
    sendAgain: (dispatcher, sourceComponentId) => press(deckId, dispatcher, sourceComponentId, "", {}, true),
    /* Issue #2620 (review D1) — the text and values the press the deck could not account for sent, as a new press. */
    pressAgain: (dispatcher, sourceComponentId) => {
      const control = controlOf(deckId, dispatcher, sourceComponentId);
      const last = control ? store.ofControl(control).filter((entry) => entry.state === "uncertain").at(-1) : undefined;
      if (!last || last.forgotten === undefined) return Promise.resolve(NOTHING_TO_PRESS_AGAIN);
      return press(deckId, dispatcher, sourceComponentId, last.text, last.values);
    },
    cancelPress: (delivery) => cancelPress(deckId, delivery),
    dismissUncertain: (dispatcher, sourceComponentId) => dismissUncertain(deckId, dispatcher, sourceComponentId, ""),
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
    openReference: (dispatcher, componentId) => openReferenceOf(deckId, dispatcher, componentId),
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
    pageReceiptDismissed: (_dispatcher, requestId) => dismissedReceipts.has(`${deckId}\u0000${requestId}`),
    dismissPageReceipt: (_dispatcher, requestId) => setDismissedReceipts((current) => new Set(current).add(`${deckId}\u0000${requestId}`)),
    pressRestartLost: (dispatcher, requestId, sourceComponentId, text, values) => pressRestartLost(deckId, dispatcher, requestId, sourceComponentId, text, values),
    sendRestartLost: (dispatcher, requestId) => sendRestartLost(deckId, dispatcher, requestId),
    /* `pressVersion` is read through the store: a press's change redraws its button. */
  }), [dismissedReceipts, openWebPage, cancelPress, checkMessageAgain, sendMessageAgain, pressRestartLost, sendRestartLost, controlOf, decisionOf, dismissMessageWarning, dismissUncertain, expanded, itemKey, messageKey, messages, noticeAt, notices, openReferenceOf, press, pressStateOf, refresh, restoreMessage, sendMessage, store, toggleItem, updateMessage, pressVersion]);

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
  /* What a picker shows chosen now: what the user picked in this view, else the view's starting value. */
  const chosenIn = useCallback((picker: FleetPickerOnScreen & { deckId: string }): string[] => {
    const held = heldFor(latest.current.picked, picker.deckId, picker.dispatcher.dispatcherPaneId);
    const current = held?.has(picker.path) ? held.get(picker.path) : parseFleetView(picker.dispatcher.view?.messages).data.get(picker.path);
    const list = Array.isArray(current) ? current.filter((entry): entry is string => typeof entry === "string") : typeof current === "string" && current !== "" ? [current] : [];
    return picker.options.filter((option) => list.includes(option));
  }, [heldFor]);

  /* Empty one picker: no options in a multiple choice, no option in a single one. */
  const clearPicker = useCallback((picker: FleetPickerOnScreen & { deckId: string }): undefined => {
    setValueFor(picker.deckId)(picker.dispatcher.dispatcherPaneId, picker.path, picker.multiple ? [] : "");
    return undefined;
  }, [setValueFor]);

  const viewsOf = useCallback((deckId: string | undefined) => (open && shown && deckId !== undefined ? fleetViews?.[deckId] : undefined), [fleetViews, open, shown]);

  /* The one control on screen whose whole text is `text`, or why none is pressed. */
  const controlNamed = useCallback((text: string): (FleetControlOnScreen & { deckId: string; text: string }) | { refused: string } => {
    const decks = Object.entries(latest.current.fleetViews ?? {});
    /* Only drawn buttons (PR #2622 review): one inside an Item's closed details neither presses nor makes a drawn one ambiguous. */
    const all = decks.flatMap(([deckId, views]) => fleetControlsOnScreen(views.dispatchers, (pane) => heldFor(latest.current.picked, deckId, pane), itemOpenOf(deckId)).map((control) => ({ ...control, deckId })));
    const onScreen = all.filter((control) => control.hidden !== true);
    const heard = comparableText(text);
    const spoken = heard.words;
    /* Words longer than voice compares are never a button's whole text (round 7 of the 2026-11-28 review, S2). */
    if (spoken === "" || heard.cut) return { refused: noSuchButton(text) };
    /* Only the button's whole text presses it (review of 2026-11-28,
       finding 7): the words heard are what the user authorised, so a part
       of a label never sends the rest of it. A part made of whole words is
       read back in full, so the user can say all of it. A button whose
       text was cut short is never pressed by voice (round 7, S2). */
    const exact = onScreen.filter((control) => control.text !== undefined && !control.cut && sameWords(spoken, control.text));
    if (exact.length > 1) return { refused: ambiguousButton(text, exact.length) };
    const [match] = exact;
    if (match && match.text !== undefined) {
      /* The words match only once what they leave out is ordinary
         punctuation and spacing (round 4, finding 6): `set retries 1` never
         sends `Set retries −1`. */
      const symbol = voiceUnsaidSymbol(match.text);
      if (symbol !== undefined) return { refused: symbolRefusal(match.text, symbol, "button") };
      return { ...match, text: match.text };
    }
    if (all.some((control) => control.hidden === true && control.text !== undefined && !control.cut && sameWords(spoken, control.text))) return { refused: behindDetails(text, "sent") };
    const cut = onScreen.find((control) => control.text !== undefined && fitsCutText(spoken, control.text, control.cut));
    if (cut?.text !== undefined) return { refused: cutRefusal(cut.text, "button") };
    const partial = onScreen.filter((control) => control.text !== undefined && wholeWordsWithin(spoken, comparable(control.text)));
    if (partial.length > 1) return { refused: ambiguousButton(text, partial.length) };
    if (partial.length === 1 && partial[0].text !== undefined) return { refused: partialMatchRefusal(text, partial[0].text, "button") };
    const incomplete = onScreen.some((control) => control.text === undefined);
    return { refused: incomplete ? NEEDS_INPUT : noSuchButton(text) };
  }, [heldFor, itemOpenOf]);

  /* The one unconfirmed press on screen whose own text is `text`, by the
     rules a press's text is matched by; else, when the words name a button
     whose last press is confirmed, `none` says so (round 15 of the
     2026-11-28 review). What voice sends again or clears is the press's
     text, never what the button shows now. */
  const uncertainNamed = useCallback((text: string, none: (text: string) => string, nothing: string): { deckId: string; dispatcher: FleetDispatcher; sourceComponentId: string; text: string } | { refused: string } => {
    const shownNow = Object.entries(latest.current.fleetViews ?? {}).flatMap(([deckId, views]) => views.dispatchers.map((dispatcher) => ({ deckId, dispatcher })));
    const waiting = shownNow.flatMap(({ deckId, dispatcher }) => {
      const drawn = new Map(fleetControlsOnScreen([dispatcher], () => undefined, itemOpenOf(deckId)).map((control) => [control.sourceComponentId, control]));
      const ids = [...new Set(store.all().filter((entry) => entry.deckId === deckId).map((entry) => entry.sourceComponentId))];
      return ids.flatMap((sourceComponentId) => {
        const uncertainText = pressStateOf(deckId, dispatcher, sourceComponentId)?.uncertainText;
        const control = drawn.get(sourceComponentId);
        return uncertainText === undefined ? [] : [{ deckId, dispatcher, sourceComponentId, text: uncertainText, cut: control?.cut === true, hidden: control?.hidden === true }];
      });
    });
    /* A warning inside an Item's closed details is not drawn (PR #2622 review): its press is neither acted on nor makes a drawn one ambiguous. */
    const candidates = waiting.filter((entry) => !entry.hidden);
    const heard = comparableText(text);
    const spoken = heard.words;
    if (spoken !== "" && !heard.cut) {
      const exact = candidates.filter((entry) => !entry.cut && sameWords(spoken, entry.text));
      if (exact.length > 1) return { refused: ambiguousButton(text, exact.length) };
      const [match] = exact;
      if (match) {
        const symbol = voiceUnsaidSymbol(match.text);
        return symbol !== undefined ? { refused: symbolRefusal(match.text, symbol, "button") } : match;
      }
      if (waiting.some((entry) => entry.hidden && !entry.cut && sameWords(spoken, entry.text))) return { refused: behindDetails(text, nothing) };
      const cut = candidates.find((entry) => fitsCutText(spoken, entry.text, entry.cut));
      if (cut) return { refused: cutRefusal(cut.text, "button") };
      const partial = candidates.filter((entry) => wholeWordsWithin(spoken, comparable(entry.text)));
      if (partial.length > 1) return { refused: ambiguousButton(text, partial.length) };
      if (partial.length === 1) return { refused: partialMatchRefusal(text, partial[0].text, "button") };
    }
    /* No unconfirmed press has these words: a button that has them has nothing waiting. */
    const found = controlNamed(text);
    return { refused: "refused" in found ? found.refused : none(found.text) };
  }, [controlNamed, itemOpenOf, pressStateOf, store]);

  /* Issue #2616 (PR #2622 review) — the choices voice changes: only drawn
     ones. `hidden(text)` says the words name nothing drawn but a choice (its
     label or an option) inside an Item's closed details; `hiddenPicks()` that
     only such a choice holds picks. */
  const drawnPickers = useCallback(() => {
    const all = pickersOnScreen(latest.current.fleetViews, itemOpenOf);
    const pickers = all.filter((picker) => picker.hidden !== true);
    const behind = all.filter((picker) => picker.hidden === true);
    const names = (within: typeof all, text: string) => {
      const { labelled, resolved } = readingsOf(within, text);
      return labelled.length > 0 || !("absent" in resolved);
    };
    return {
      pickers,
      hidden: (text: string) => behind.length > 0 && !names(pickers, text) && names(behind, text),
      hiddenPicks: () => behind.some((picker) => chosenIn(picker).length > 0),
    };
  }, [chosenIn, itemOpenOf]);

  const voice = useMemo<FleetViewState["voice"]>(() => (shown ? {
    /* Refresh asks a dispatcher, which spends its turn: only from the Fleet
       view, where its button is (review of 2026-11-28, finding 4). */
    refreshFleetView: (dispatcherPaneId) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_REFRESH;
      const decks = Object.entries(latest.current.fleetViews ?? {});
      const targets = decks.flatMap(([deckId, views]) => views.dispatchers.filter((row) => dispatcherPaneId === undefined || row.dispatcherPaneId === dispatcherPaneId).map((row) => [deckId, row.dispatcherPaneId] as const));
      if (targets.length === 0) return NO_DISPATCHER;
      for (const [deckId, pane] of targets) {
        const refused = refresh(deckId, pane);
        if (refused !== undefined) return refused;
      }
      return undefined;
    },
    pressFleetControl: async (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN;
      const found = controlNamed(text);
      return "refused" in found ? found.refused : press(found.deckId, found.dispatcher, found.sourceComponentId, found.text, found.values);
    },
    /* Send again by voice: the unconfirmed press whose own text the words
       are, found by the same rules as a press, sends exactly that text and
       its values again as a new press (round 15). */
    sendFleetControlAgain: async (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN;
      const found = uncertainNamed(text, nothingToSendAgain, "sent");
      return "refused" in found ? found.refused : press(found.deckId, found.dispatcher, found.sourceComponentId, found.text, {}, true);
    },
    /* "I checked …": the unconfirmed press whose own text the words are is cleared, and nothing is sent (round 15). */
    dismissFleetUncertain: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN;
      const found = uncertainNamed(text, nothingToDismiss, "cleared");
      return "refused" in found ? found.refused : dismissUncertain(found.deckId, found.dispatcher, found.sourceComponentId, found.text);
    },
    pickFleetChoice: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_PICK;
      const { pickers, hidden } = drawnPickers();
      if (hidden(text)) return behindDetails(text, "picked");
      const resolved = resolveFleetPick(pickers, text);
      if ("refused" in resolved) return resolved.refused;
      const picker = resolved.picker as FleetPickerOnScreen & { deckId: string };
      const pane = picker.dispatcher.dispatcherPaneId;
      if (!picker.multiple) {
        setValueFor(picker.deckId)(pane, picker.path, resolved.options[0]);
        return undefined;
      }
      /* A spoken pick chooses: what is already chosen stays chosen, in the picker's own order. */
      const chosen = new Set(chosenIn(picker));
      for (const option of resolved.options) chosen.add(option);
      setValueFor(picker.deckId)(pane, picker.path, picker.options.filter((option) => chosen.has(option)));
      return undefined;
    },
    /* The other half of a pick (review of 2026-11-28): "unpick gamma" takes
       an option out of the choice that offers it, by the same whole-words
       and ambiguity rules as a pick. It only ever removes options: a choice
       is emptied by `clearFleetChoice`, a different spoken verb, so words
       that are also a choice's label never clear that choice from here
       (round-3 verification, 2026-11-28). */
    unpickFleetChoice: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_PICK;
      const { pickers, hidden } = drawnPickers();
      if (hidden(text)) return behindDetails(text, "changed");
      const { labelled, resolved, spoken } = readingsOf(pickers, text);
      const optionReading = !("absent" in resolved);
      if (labelled.length > 0 && optionReading) return labelAndOption(text);
      if (!optionReading) {
        /* A label voice cannot say exactly is not offered back as something to "clear" either (round 6, item 2). */
        const unsaid = labelled.length === 1 ? labelSymbolRefusal(labelled[0]) : undefined;
        if (unsaid !== undefined) return unsaid;
        if (labelled.length > 0) return `“${displayText(text, DISPLAY_LIMITS.name)}” is a choice's label, not an option, so nothing changed. To empty that choice, say “clear ${displayText(text, DISPLAY_LIMITS.name)}”.`;
        if (ALL_PICKS.has(spoken)) return `No option on the Fleet view is called “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing changed. To empty a choice, say “clear picks” or “clear” and its label.`;
        return resolved.refused;
      }
      if ("refused" in resolved) return resolved.refused;
      const picker = resolved.picker as FleetPickerOnScreen & { deckId: string };
      const chosen = chosenIn(picker);
      const absent = resolved.options.find((option) => !chosen.includes(option));
      if (absent !== undefined) return notPicked(absent);
      if (!picker.multiple) return clearPicker(picker);
      setValueFor(picker.deckId)(picker.dispatcher.dispatcherPaneId, picker.path, chosen.filter((option) => !resolved.options.includes(option)));
      return undefined;
    },
    /* "clear which" empties the choice labelled that; "clear picks" empties
       the one choice holding any. It never takes out an option by its words:
       that is `unpickFleetChoice`. Words that also name options, or that read
       as both a label and "picks", change nothing. */
    clearFleetChoice: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_PICK;
      const { pickers, hidden, hiddenPicks } = drawnPickers();
      if (hidden(text)) return behindDetails(text, "changed");
      const { labelled, resolved, spoken } = readingsOf(pickers, text);
      const optionReading = !("absent" in resolved);
      const shownText = displayText(text, DISPLAY_LIMITS.name);
      if (spoken === "") return "Say which choice to clear, such as “clear” and its label, or “clear picks”.";
      if (labelled.length > 0 && optionReading) return labelAndOption(text);
      if (labelled.length > 1) return `${labelled.length} choices on the Fleet view are labelled “${shownText}”, so nothing changed. Clear it with the mouse or keyboard.`;
      const withPicks = ALL_PICKS.has(spoken) ? pickers.filter((picker) => chosenIn(picker).length > 0) : [];
      if (labelled.length === 1) {
        /* A choice labelled "picks" and "clear picks" agree only when that choice is the one holding picks (or none does). */
        if (withPicks.length > 1 || (withPicks.length === 1 && withPicks[0] !== labelled[0])) return `“${shownText}” is a choice's label and also every pick of another choice, so nothing changed. Clear it with the mouse or keyboard.`;
        /* The words match the label only once what they leave out is ordinary punctuation and spacing (round 6, item 2): "clear amount 1" never clears `Amount −1`. */
        return labelSymbolRefusal(labelled[0]) ?? clearPicker(labelled[0]);
      }
      if (optionReading) return `“${shownText}” is an option, not a choice's label, so nothing changed. To take it out, say “unpick ${shownText}”.`;
      if (ALL_PICKS.has(spoken)) {
        if (withPicks.length === 0) return hiddenPicks() ? behindDetails(text, "changed") : NOTHING_PICKED;
        if (withPicks.length > 1) return whichToClear(withPicks.length);
        return clearPicker(withPicks[0]);
      }
      return `No choice on the Fleet view is labelled “${shownText}”, so nothing changed.`;
    },
    /* Issue #2616 — a dictated message goes, exactly as said, to the
       dispatcher the user named (its agent, on its deck: review finding R3),
       or to the one dispatcher Fleet shows when they named none. */
    messageFleetDispatcher: async (text, named) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_MESSAGE;
      const shownNow = dispatchersOnScreen(latest.current.fleetViews);
      if (shownNow.length === 0) return NO_MESSAGE_DISPATCHER;
      if (named === undefined) {
        if (shownNow.length > 1) return whichDispatcher(shownNow.length);
        return sendMessage(shownNow[0].deckId, shownNow[0].dispatcher, text);
      }
      const target = namedDispatcher(shownNow, named, incarnationOf, { noDeck: NO_TARGET_DECK, notDispatcher: NOT_A_FLEET_DISPATCHER, ambiguous: AMBIGUOUS_DISPATCHER, process: processChanged("sent"), sameName: sameNameDispatchers });
      if (typeof target === "string") return target;
      return sendMessage(target.deckId, target.dispatcher, text, named.incarnation);
    },
    /* Issue #2616 (review round 2, S4) — "restore my message": the failed
       message goes back into the field of the dispatcher the user named, or
       of the one dispatcher with a message to restore when they named none,
       exactly as its Restore message button does. Nothing is sent. */
    restoreFleetMessage: (named) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_RESTORE;
      const shownNow = dispatchersOnScreen(latest.current.fleetViews);
      if (shownNow.length === 0) return NO_RESTORE_DISPATCHER;
      const restorable = ({ deckId, dispatcher }: { deckId: string; dispatcher: FleetDispatcher }) => messageStore.snapshot().get(messageKey(deckId, dispatcher))?.recover !== undefined;
      if (named !== undefined) {
        const target = namedDispatcher(shownNow, named, incarnationOf, { noDeck: NO_RESTORE_DECK, notDispatcher: NOT_A_RESTORE_DISPATCHER, ambiguous: AMBIGUOUS_RESTORE_DISPATCHER, process: processChanged("restored"), sameName: sameNameRestore });
        if (typeof target === "string") return target;
        if (!restorable(target)) return NOTHING_TO_RESTORE;
        restoreMessage(messageKey(target.deckId, target.dispatcher));
        return undefined;
      }
      const waiting = shownNow.filter(restorable);
      if (waiting.length === 0) return NOTHING_TO_RESTORE;
      if (waiting.length > 1) return whichRestore(waiting.length);
      restoreMessage(messageKey(waiting[0].deckId, waiting[0].dispatcher));
      return undefined;
    },
    /* Issue #2616 — "I checked, clear the message warning": the Not confirmed
       warnings of the field of the dispatcher the user named, or of the one
       field that warns when they named none, exactly as the warning's
       "I checked, clear this" does. Nothing is sent. */
    dismissFleetMessageWarning: (named) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_DISMISS;
      const shownNow = dispatchersOnScreen(latest.current.fleetViews);
      if (shownNow.length === 0) return NO_DISMISS_DISPATCHER;
      if (named !== undefined) {
        const target = namedDispatcher(shownNow, named, incarnationOf, { noDeck: NO_DISMISS_DECK, notDispatcher: NOT_A_DISMISS_DISPATCHER, ambiguous: AMBIGUOUS_DISMISS_DISPATCHER, process: processChanged("cleared"), sameName: sameNameDismiss });
        if (typeof target === "string") return target;
        return dismissMessageWarning(messageKey(target.deckId, target.dispatcher));
      }
      const warning = ({ deckId, dispatcher }: DispatcherOnScreen) => messageStore.snapshot().get(messageKey(deckId, dispatcher))?.sent?.some((sent) => sent.unconfirmed === true) === true;
      const waiting = shownNow.filter(warning);
      if (waiting.length === 0) return NOTHING_TO_DISMISS;
      if (waiting.length > 1) return whichDismiss(waiting.length);
      return dismissMessageWarning(messageKey(waiting[0].deckId, waiting[0].dispatcher));
    },
    /* Issue #2620 — "cancel <text>": the one press waiting on the Fleet view whose text those words are, taken off its queue before the deck types it. */
    cancelFleetPress: async (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN;
      const heard = comparableText(text);
      const waiting = dispatchersOnScreen(latest.current.fleetViews).flatMap(({ deckId, dispatcher }) => dispatcher.deliveries
        .filter((delivery) => delivery.typedState === "waiting" && delivery.messageId !== undefined && delivery.messageId !== "")
        .map((delivery) => ({ deckId, delivery })));
      const found = heard.words === "" || heard.cut ? [] : waiting.filter(({ delivery }) => sameWords(heard.words, delivery.text));
      if (found.length > 1) return ambiguousCancel(text, found.length);
      const [match] = found;
      return match ? cancelPress(match.deckId, match.delivery) : nothingToCancel(text);
    },
    /* Issue #2620 — "check my message again": the field of the dispatcher the user named, or the one field with a typed message waiting to be confirmed. */
    checkFleetMessageAgain: async (named) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_CHECK;
      const shownNow = dispatchersOnScreen(latest.current.fleetViews);
      if (shownNow.length === 0) return NO_CHECK_DISPATCHER;
      if (named !== undefined) {
        const target = namedDispatcher(shownNow, named, incarnationOf, { noDeck: NO_DISMISS_DECK, notDispatcher: NOT_A_DISMISS_DISPATCHER, ambiguous: AMBIGUOUS_DISMISS_DISPATCHER, process: processChanged("checked"), sameName: sameNameDismiss });
        if (typeof target === "string") return target;
        return checkMessageAgain(target.deckId, target.dispatcher);
      }
      const typedWaiting = ({ deckId, dispatcher }: DispatcherOnScreen) => messageStore.snapshot().get(messageKey(deckId, dispatcher))?.sent?.some(fleetMessageCheckable) === true;
      const waiting = shownNow.filter(typedWaiting);
      if (waiting.length === 0) return NOTHING_TO_CHECK_ANYWHERE;
      if (waiting.length > 1) return whichCheck(waiting.length);
      return checkMessageAgain(waiting[0].deckId, waiting[0].dispatcher);
    },
    /* Issue #2620 (PR #2639 review) — "send my message again": the message
       the field's Send again resends (the latest the deck could not account
       for) or one last seen waiting before a restart, of the dispatcher the
       user named, or the only one on the Fleet view when they named none;
       exactly as that Send again does, so it may arrive twice. */
    sendFleetMessageAgain: async (named) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_MESSAGE;
      const shownNow = dispatchersOnScreen(latest.current.fleetViews);
      if (shownNow.length === 0) return NO_MESSAGE_DISPATCHER;
      let targets: DispatcherOnScreen[] = shownNow;
      if (named !== undefined) {
        const target = namedDispatcher(shownNow, named, incarnationOf, { noDeck: NO_TARGET_DECK, notDispatcher: NOT_A_FLEET_DISPATCHER, ambiguous: AMBIGUOUS_DISPATCHER, process: processChanged("sent"), sameName: sameNameDispatchers });
        if (typeof target === "string") return target;
        targets = [target];
      }
      const resends = targets.flatMap(({ deckId, dispatcher }) => [
        ...(messageStore.snapshot().get(messageKey(deckId, dispatcher))?.sent?.some((sent) => sent.unconfirmed === true && sent.forgotten !== undefined) === true ? [() => sendMessageAgain(deckId, dispatcher)] : []),
        ...store.lost()
          .filter((entry) => entry.message && entry.deckId === deckId && entry.dispatcherPaneId === dispatcher.dispatcherPaneId)
          .map((entry) => () => sendRestartLost(deckId, dispatcher, entry.requestId)),
      ]);
      if (resends.length === 0) return NOTHING_TO_SEND_AGAIN_ANYWHERE;
      if (resends.length > 1) return whichSendAgain(resends.length);
      return resends[0]();
    },
    /* Issue #2620 (PR #2639 review) — "press <text> again": the press last
       seen waiting before a restart whose text the words are is pressed with
       the button of the view now shown, as its Press again does. Words that
       name no such press but a button's ordinary unconfirmed press check that
       press again, as "check <text> again" does: nothing is sent twice. */
    pressFleetControlAgain: async (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN;
      const heard = comparableText(text);
      const lost = heard.words === "" || heard.cut ? [] : dispatchersOnScreen(latest.current.fleetViews).flatMap(({ deckId, dispatcher }) => store.lost()
        .filter((entry) => !entry.message && entry.deckId === deckId && entry.dispatcherPaneId === dispatcher.dispatcherPaneId && sameWords(heard.words, entry.text))
        .map((entry) => ({ deckId, dispatcher, entry })));
      if (lost.length > 1) return ambiguousRestart(text, lost.length);
      const [match] = lost;
      if (match === undefined) {
        const found = uncertainNamed(text, nothingToSendAgain, "sent");
        return "refused" in found ? found.refused : press(found.deckId, found.dispatcher, found.sourceComponentId, found.text, {}, true);
      }
      const target = fleetRestartPressTarget(match.entry, match.dispatcher, valuesFor(match.deckId)(match.dispatcher.dispatcherPaneId));
      if (target?.text === undefined) return restartTargetGone(match.entry.text);
      return pressRestartLost(match.deckId, match.dispatcher, match.entry.requestId, target.sourceComponentId, target.text, target.values);
    },
    /* Issue #2616 — "open <title>": the one checked reference on screen those words name. */
    openFleetReference: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_REFERENCE;
      const heard = comparableText(text);
      if (heard.words === "" || heard.cut) return noSuchReference(text);
      const named = Object.entries(latest.current.fleetViews ?? {}).flatMap(([deckId, views]) => fleetReferencesOnScreen(views.dispatchers, itemOpenOf(deckId))
        .filter((entry) => entry.target.names.some((name) => sameWords(heard.words, name)))
        .map((entry) => ({ ...entry, deckId })));
      /* Only what is drawn (PR #2622 review): a reference inside an Item's closed details is neither opened nor makes a drawn one ambiguous. */
      const found = named.filter((entry) => entry.hidden !== true);
      if (found.length > 1) return ambiguousReference(text, found.length);
      const [match] = found;
      if (!match && named.length > 0) return behindDetails(text, "opened");
      return match ? openReferenceOf(match.deckId, match.dispatcher, match.componentId) : noSuchReference(text);
    },
    /* Issue #2616 — "details for <item>": the one Item on screen those words name. */
    toggleFleetItem: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_ITEM;
      const heard = comparableText(text);
      if (heard.words === "" || heard.cut) return noSuchItem(text);
      const named = Object.entries(latest.current.fleetViews ?? {}).flatMap(([deckId, views]) => fleetItemsOnScreen(views.dispatchers, itemOpenOf(deckId))
        .filter((entry) => entry.names.some((name) => sameWords(heard.words, name)))
        .map((entry) => ({ ...entry, deckId })));
      /* Only a drawn Item (PR #2622 review): one nested in another's closed details is neither toggled nor makes a drawn one ambiguous. */
      const found = named.filter((entry) => entry.hidden !== true);
      if (found.length > 1) return ambiguousItem(text, found.length);
      const [match] = found;
      if (!match) return named.length > 0 ? behindDetails(text, "changed") : noSuchItem(text);
      if (!match.hasDetails) return noDetails(text);
      return toggleItem(match.deckId, match.dispatcher, match.itemId);
    },
  } : {}), [cancelPress, checkMessageAgain, chosenIn, clearPicker, controlNamed, dismissMessageWarning, dismissUncertain, drawnPickers, incarnationOf, itemOpenOf, messageKey, messageStore, openReferenceOf, press, pressRestartLost, refresh, restoreMessage, sendMessage, sendMessageAgain, sendRestartLost, setValueFor, shown, store, toggleItem, uncertainNamed, valuesFor]);

  return {
    shown,
    viewsOf,
    controlsFor,
    valuesFor,
    setValueFor,
    voice,
  };
}

const EMPTY: ReadonlyMap<string, unknown> = new Map();

type DispatcherOnScreen = { deckId: string; dispatcher: FleetDispatcher };

/** Every dispatcher the Fleet view shows, on every deck. */
function dispatchersOnScreen(fleetViews: Readonly<Record<string, FleetViews>> | undefined): DispatcherOnScreen[] {
  return Object.entries(fleetViews ?? {}).flatMap(([deckId, views]) => views.dispatchers.map((dispatcher) => ({ deckId, dispatcher })));
}

/** What a named dispatcher's voice member says when the dispatcher cannot be acted on. */
interface NamedRefusals {
  noDeck: string;
  notDispatcher: string;
  ambiguous: string;
  process: string;
  sameName: (name: string) => string;
}

/**
 * Issue #2616 — the one dispatcher on screen a voice target names, or why
 * nothing is done: it is looked for on its own deck only (audit round 2, N2),
 * the Fleet row must have been listed by the daemon process voice held when
 * the user spoke (round 3, N6: a restarted daemon reuses agent ids, and an
 * absent process refuses too), and a name the user said that another
 * dispatcher shows refuses (round 2, N3; round 3, N5).
 */
function namedDispatcher(shown: readonly DispatcherOnScreen[], named: FleetDispatcherTarget, incarnationOf: (deckId: string, dispatcher: FleetDispatcher) => string | undefined, refusals: NamedRefusals): DispatcherOnScreen | string {
  if (named.deckId === undefined) return refusals.noDeck;
  const targets = shown.filter(({ deckId, dispatcher }) => deckId === named.deckId && dispatcher.agentId === named.agentId);
  if (targets.length === 0) return refusals.notDispatcher;
  if (targets.length > 1) return refusals.ambiguous;
  const [target] = targets;
  if (named.incarnation === undefined || named.incarnation !== incarnationOf(target.deckId, target.dispatcher)) return refusals.process;
  const shared = sharedName(shown, target, named.transcript);
  return shared === undefined ? target : refusals.sameName(shared);
}

/**
 * Issue #2616 (audit round 2, N3) — the name `target` shows when another
 * dispatcher on screen, on any daemon, shows it too and the user said it
 * (`transcript`, or taken as said when there is none), or `undefined`. Voice
 * may have picked `target` by an id the model chose rather than by anything
 * the user said, so nothing goes on that pick. Naming a daemon does not tell
 * them apart (audit round 3, N5): its words cannot be told from the
 * dispatcher's name or the message itself.
 */
function sharedName(shown: readonly DispatcherOnScreen[], target: DispatcherOnScreen, transcript: string | undefined): string | undefined {
  const name = comparableWords(target.dispatcher.name);
  if (name === "") return undefined;
  const heard = transcript === undefined ? undefined : comparableWords(transcript);
  if (heard !== undefined && !wholeWordsWithin(name, heard)) return undefined;
  const rivals = shown.filter((other) => other !== target && comparableWords(other.dispatcher.name) === name);
  return rivals.length > 0 ? target.dispatcher.name : undefined;
}

/** Every ChoicePicker the Fleet view shows, on every deck. */
function pickersOnScreen(fleetViews: Readonly<Record<string, FleetViews>> | undefined, open: (deckId: string) => FleetItemOpen): (FleetPickerOnScreen & { deckId: string })[] {
  return Object.entries(fleetViews ?? {}).flatMap(([deckId, views]) => fleetPickersOnScreen(views.dispatchers, open(deckId)).map((picker) => ({ ...picker, deckId })));
}

/** The refusal for a choice matched by a label holding a symbol voice cannot say ({@link voiceUnsaidSymbol}), or `undefined`. */
function labelSymbolRefusal(picker: FleetPickerOnScreen): string | undefined {
  const symbol = picker.label === undefined ? undefined : voiceUnsaidSymbol(picker.label);
  return symbol === undefined || picker.label === undefined ? undefined : symbolRefusal(picker.label, symbol, "choice");
}

/** The readings of spoken words: the pickers labelled with them, what they name as options, and the words compared. */
function readingsOf(pickers: readonly (FleetPickerOnScreen & { deckId: string })[], text: string) {
  const heard = comparableText(text);
  /* Words longer than voice compares name no label (round 7 of the 2026-11-28 review, S2). */
  const spoken = heard.cut ? "" : heard.words;
  const labelled = spoken === "" ? [] : pickers.filter((picker) => picker.label !== undefined && sameWords(spoken, picker.label));
  return { spoken, labelled, resolved: resolveFleetPick(pickers, text) };
}
