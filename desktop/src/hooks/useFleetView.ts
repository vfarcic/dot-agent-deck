import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { comparableWords, fleetControlsOnScreen, fleetPickersOnScreen, parseFleetView, partialMatchRefusal, resolveFleetPick, wholeWordsWithin, type FleetControlValues, type FleetDeckControls, type FleetPickerOnScreen } from "../components/FleetView";
import { newFleetRequestId } from "../lib/bridge";
import { DISPLAY_LIMITS, displayText } from "../lib/displayText";
import type { VoiceActionContext } from "../lib/voiceActions";
import type { DeckRuntimeState, FleetDispatcher, FleetViews } from "../types";

/** What Fleet's voice members say where no Fleet is on screen. */
const FLEET_NOT_OPEN = "Open the Fleet view first: its buttons are there.";
const FLEET_NOT_OPEN_PICK = "Open the Fleet view first: its choices are there.";
const FLEET_NOT_OPEN_REFRESH = "Open the Fleet view first: its Refresh is there, so no dispatcher was asked.";
const NO_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was asked.";
const NO_SENDING = "This window cannot send text to a dispatcher.";
const noSuchButton = (text: string) => `No button on the Fleet view says “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent.`;
const ambiguousButton = (text: string, count: number) => `${count} buttons on the Fleet view match “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent. Say the whole text of the one you mean.`;
const NEEDS_INPUT = "That button needs a choice or some text first; it sends nothing until it shows its whole text.";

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
  /** Why the last Refresh did not happen, until dismissed. */
  notice: string | undefined;
  dismissNotice: () => void;
  /** The members published to voice while Fleet is offered. */
  voice: Partial<Pick<VoiceActionContext, "refreshFleetView" | "pressFleetControl" | "pickFleetChoice">>;
}

type FleetRuntime = Pick<DeckRuntimeState, "fleetViews" | "listFleetViews" | "requestFleetView" | "sendFleetControl" | "desktopFeatures">;

/**
 * PRD #2557 — the dashboard's Fleet. Opening it lists every deck's fleet
 * views and asks each listed dispatcher once for a fresh view
 * (`requestFleetView(pane, false)`; the daemon asks only when the view is
 * missing or old); Refresh asks one dispatcher with `force`. Table and Cards
 * ask nothing. A pressed control's exact text goes to the dispatcher that
 * composed it. Nothing here decides anything about a view: it is drawn as
 * the dispatcher sent it, with the deck's own facts.
 */
export function useFleetView({ runtime, shown, open }: {
  runtime: FleetRuntime;
  /** The experimental flag is on and a daemon on screen has fleet views (the caller's one gate). */
  shown: boolean;
  /** Fleet is the view on screen. */
  open: boolean;
}): FleetViewState {
  const fleetViews = runtime.fleetViews;
  const [notice, setNotice] = useState<string>();
  /* What the user picked, by deck and dispatcher, for the view revision it was picked in. */
  const [picked, setPicked] = useState<Readonly<Record<string, { revision: number; values: ReadonlyMap<string, unknown> }>>>({});
  const latest = useRef({ fleetViews, runtime, open, picked });
  latest.current = { fleetViews, runtime, open, picked };

  /* The deck a call names only where another deck lists a dispatcher in the same pane. */
  const deckArg = useCallback((deckId: string, dispatcherPaneId: string): [] | [string] => {
    const listing = Object.values(latest.current.fleetViews ?? {}).filter((views) => views.dispatchers.some((row) => row.dispatcherPaneId === dispatcherPaneId));
    return listing.length > 1 ? [deckId] : [];
  }, []);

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
    void request(dispatcherPaneId, true, ...deckArg(deckId, dispatcherPaneId)).then(
      () => setNotice(undefined),
      (error: unknown) => setNotice(`The dispatcher was not asked for a fresh view: ${error instanceof Error ? error.message : String(error)}`),
    );
    return undefined;
  }, [deckArg]);

  const press = useCallback(async (deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues): Promise<string | undefined> => {
    const send = latest.current.runtime.sendFleetControl;
    if (!send) return NO_SENDING;
    if (!dispatcher.view) return "This dispatcher has no view to act on.";
    try {
      /* The view the press was made in (`viewId`), and the values its text was filled with: the deck sends only when they give exactly this text, in that view. */
      await send({ dispatcherPaneId: dispatcher.dispatcherPaneId, revision: dispatcher.view.revision, viewId: dispatcher.view.viewId, sourceComponentId, text, values, requestId: newFleetRequestId() }, ...deckArg(deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      return `Not sent: ${error instanceof Error ? error.message : String(error)}`;
    }
    /* The delivery shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg]);

  const controlsFor = useCallback((deckId: string): FleetDeckControls => ({
    refresh: (dispatcherPaneId) => refresh(deckId, dispatcherPaneId),
    press: (dispatcher, sourceComponentId, text, values) => press(deckId, dispatcher, sourceComponentId, text, values),
  }), [press, refresh]);

  const revisionOf = useCallback((deckId: string, dispatcherPaneId: string) => (
    latest.current.fleetViews?.[deckId]?.dispatchers.find((row) => row.dispatcherPaneId === dispatcherPaneId)?.view?.revision ?? 0
  ), []);
  const valuesFor = useCallback((deckId: string) => (dispatcherPaneId: string): ReadonlyMap<string, unknown> => {
    const held = picked[`${deckId}\u0000${dispatcherPaneId}`];
    return held && held.revision === revisionOf(deckId, dispatcherPaneId) ? held.values : EMPTY;
    /* `fleetViews` is read through `revisionOf`: a new revision forgets the picks made in the old one. */
  }, [picked, revisionOf, fleetViews]);
  const setValueFor = useCallback((deckId: string) => (dispatcherPaneId: string, path: string, value: unknown) => {
    const key = `${deckId}\u0000${dispatcherPaneId}`;
    const revision = revisionOf(deckId, dispatcherPaneId);
    setPicked((current) => {
      const held = current[key];
      const values = new Map(held && held.revision === revision ? held.values : EMPTY);
      values.set(path, value);
      return { ...current, [key]: { revision, values } };
    });
  }, [revisionOf]);

  const viewsOf = useCallback((deckId: string | undefined) => (open && shown && deckId !== undefined ? fleetViews?.[deckId] : undefined), [fleetViews, open, shown]);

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
      const decks = Object.entries(latest.current.fleetViews ?? {});
      const onScreen = decks.flatMap(([deckId, views]) => fleetControlsOnScreen(views.dispatchers, (pane) => {
        const held = latest.current.picked[`${deckId}\u0000${pane}`];
        return held && held.revision === revisionOf(deckId, pane) ? held.values : undefined;
      }).map((control) => ({ ...control, deckId })));
      const spoken = comparable(text);
      if (spoken === "") return noSuchButton(text);
      /* Only the button's whole text presses it (review of 2026-11-28,
         finding 7): the words heard are what the user authorised, so a part
         of a label never sends the rest of it. A part made of whole words is
         read back in full, so the user can say all of it. */
      const exact = onScreen.filter((control) => control.text !== undefined && comparable(control.text) === spoken);
      if (exact.length > 1) return ambiguousButton(text, exact.length);
      const [match] = exact;
      if (match && match.text !== undefined) return press(match.deckId, match.dispatcher, match.sourceComponentId, match.text, match.values);
      const partial = onScreen.filter((control) => control.text !== undefined && wholeWordsWithin(spoken, comparable(control.text)));
      if (partial.length > 1) return ambiguousButton(text, partial.length);
      if (partial.length === 1 && partial[0].text !== undefined) return partialMatchRefusal(text, partial[0].text, "button");
      const incomplete = onScreen.some((control) => control.text === undefined);
      return incomplete ? NEEDS_INPUT : noSuchButton(text);
    },
    pickFleetChoice: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_PICK;
      const decks = Object.entries(latest.current.fleetViews ?? {});
      const pickers: (FleetPickerOnScreen & { deckId: string })[] = decks.flatMap(([deckId, views]) => fleetPickersOnScreen(views.dispatchers).map((picker) => ({ ...picker, deckId })));
      const resolved = resolveFleetPick(pickers, text);
      if ("refused" in resolved) return resolved.refused;
      const picker = resolved.picker as FleetPickerOnScreen & { deckId: string };
      const pane = picker.dispatcher.dispatcherPaneId;
      if (!picker.multiple) {
        setValueFor(picker.deckId)(pane, picker.path, resolved.options[0]);
        return undefined;
      }
      /* A spoken pick chooses: what is already chosen stays chosen, in the picker's own order. */
      const held = latest.current.picked[`${picker.deckId}\u0000${pane}`];
      const current = held && held.revision === revisionOf(picker.deckId, pane) && held.values.has(picker.path)
        ? held.values.get(picker.path)
        : parseFleetView(picker.dispatcher.view?.messages).data.get(picker.path);
      const chosen = new Set(Array.isArray(current) ? current.filter((entry): entry is string => typeof entry === "string") : typeof current === "string" && current !== "" ? [current] : []);
      for (const option of resolved.options) chosen.add(option);
      setValueFor(picker.deckId)(pane, picker.path, picker.options.filter((option) => chosen.has(option)));
      return undefined;
    },
  } : {}), [press, refresh, revisionOf, setValueFor, shown]);

  return {
    shown,
    viewsOf,
    controlsFor,
    valuesFor,
    setValueFor,
    notice,
    dismissNotice: () => setNotice(undefined),
    voice,
  };
}

const EMPTY: ReadonlyMap<string, unknown> = new Map();
