import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { FLEET_CONTROL_UNCERTAIN, FLEET_CONTROL_UNCONFIRMABLE, comparableText, comparableWords, cutRefusal, fitsCutText, fleetControlsOnScreen, fleetPickersOnScreen, parseFleetView, partialMatchRefusal, resolveFleetPick, sameWords, symbolRefusal, voiceUnsaidSymbol, wholeWordsWithin, type FleetControlValues, type FleetDeckControls, type FleetPickerOnScreen } from "../components/FleetView";
import { FLEET_CONTROL_RETRY_WINDOW_MS, isFleetControlUnanswered, newFleetRequestId } from "../lib/bridge";
import { DISPLAY_LIMITS, displayText } from "../lib/displayText";
import type { VoiceActionContext } from "../lib/voiceActions";
import type { DeckRuntimeState, FleetDispatcher, FleetViews } from "../types";

/** What Fleet's voice members say where no Fleet is on screen. */
const FLEET_NOT_OPEN = "Open the Fleet view first: its buttons are there.";
const FLEET_NOT_OPEN_PICK = "Open the Fleet view first: its choices are there.";
const FLEET_NOT_OPEN_REFRESH = "Open the Fleet view first: its Refresh is there, so no dispatcher was asked.";
const NO_DISPATCHER = "No dispatcher on the Fleet view composes a view, so nothing was asked.";
const NO_SENDING = "This window cannot send text to a dispatcher.";

/** What a Refresh says when the deck did not ask the dispatcher again: an earlier request is still unanswered. */
export const FLEET_REFRESH_SKIPPED = "The dispatcher was not asked again: it has not answered the last request for a fresh view yet.";
const noSuchButton = (text: string) => `No button on the Fleet view says “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent.`;
const ambiguousButton = (text: string, count: number) => `${count} buttons on the Fleet view match “${displayText(text, DISPLAY_LIMITS.name)}”, so nothing was sent. Say the whole text of the one you mean.`;
const NEEDS_INPUT = "That button needs a choice or some text first; it sends nothing until it shows its whole text.";
const notPicked = (text: string) => `“${displayText(text, DISPLAY_LIMITS.name)}” is not picked, so nothing changed.`;
const NOTHING_PICKED = "No choice on the Fleet view has anything picked, so nothing changed.";
const labelAndOption = (text: string) => `“${displayText(text, DISPLAY_LIMITS.name)}” is both a choice's label and an option on the Fleet view, so nothing changed. Change it with the mouse or keyboard.`;
const whichToClear = (count: number) => `${count} choices on the Fleet view have options picked, so nothing changed. Say the choice's label, such as “clear which”, or unpick the options one by one.`;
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
  voice: Partial<Pick<VoiceActionContext, "refreshFleetView" | "pressFleetControl" | "pickFleetChoice" | "unpickFleetChoice" | "clearFleetChoice">>;
}

type FleetRuntime = Pick<DeckRuntimeState, "fleetViews" | "listFleetViews" | "requestFleetView" | "sendFleetControl" | "fleetViewOpen" | "desktopFeatures">;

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
export function useFleetView({ runtime, shown, open }: {
  runtime: FleetRuntime;
  /** The experimental flag is on and a daemon on screen has fleet views (the caller's one gate). */
  shown: boolean;
  /** Fleet is the view on screen. */
  open: boolean;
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
  /* The request id of each press whose answer did not confirm it was sent,
     by everything the deck dedupes on, from its first send until it is
     settled (rounds 11 and 13 of the 2026-11-28 review). Pressing the same
     control again with the same text and values in the same view within
     FLEET_CONTROL_RETRY_WINDOW_MS reuses it, so the deck sends it at most
     once; the deck remembers an id longer than that. A press is settled by
     its answer, or by a listing that shows its request id delivered, and a
     later press is then a new one. Past the window with neither, the id is
     dropped and the item says to check the dispatcher's pane first: a retry
     then could be sent twice, so a press after that is a new press. */
  const unconfirmed = useRef(new Map<string, Unconfirmed>());
  const lapses = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  /* What an unconfirmed press's item says, by deck, dispatcher and control:
     uncertain, or past its window could not be confirmed. A listing that
     shows its request id delivered clears it; the delivery line says the rest. */
  const [pressLines, setPressLines] = useState<ReadonlyMap<string, PressLine>>(() => new Map());
  const pressLineAt = useCallback((item: string, line: PressLine | undefined) => setPressLines((current) => {
    if (line === undefined ? !current.has(item) : current.get(item)?.text === line.text && current.get(item)?.requestId === line.requestId) return current;
    const next = new Map(current);
    if (line === undefined) next.delete(item);
    else next.set(item, line);
    return next;
  }), []);
  /* Forget a held id: its press was answered, delivered or dropped. */
  const settle = useCallback((key: string) => {
    unconfirmed.current.delete(key);
    const timer = lapses.current.get(key);
    if (timer !== undefined) clearTimeout(timer);
    lapses.current.delete(key);
  }, []);
  /* Past its window with no answer and no delivery: drop the id, and say to check first. */
  const lapse = useCallback((key: string) => {
    const held = unconfirmed.current.get(key);
    settle(key);
    if (held) pressLineAt(held.item, { text: FLEET_CONTROL_UNCONFIRMABLE, requestId: held.requestId });
  }, [pressLineAt, settle]);
  useEffect(() => () => {
    for (const timer of lapses.current.values()) clearTimeout(timer);
    lapses.current.clear();
  }, []);
  /* A listing that shows a held or lapsed press's request id delivered settles it. */
  useEffect(() => {
    const delivered = (deckId: string, pane: string, requestId: string) => fleetViews?.[deckId]?.dispatchers.some((row) => row.dispatcherPaneId === pane && row.deliveries.some((delivery) => delivery.requestId === requestId)) === true;
    for (const [key, held] of [...unconfirmed.current]) {
      if (delivered(held.deckId, held.pane, held.requestId)) settle(key);
    }
    setPressLines((current) => {
      const settled = [...current].filter(([item, line]) => {
        const [deckId, pane] = item.split("\u0000");
        return delivered(deckId, pane, line.requestId);
      });
      if (settled.length === 0) return current;
      const next = new Map(current);
      for (const [item] of settled) next.delete(item);
      return next;
    });
  }, [fleetViews, settle]);
  /* What the user picked or typed, by deck and dispatcher, for the view it
     was done in: the view's identity (`viewId`) as well as its revision, so a
     dispatcher replaced in the same pane at the same revision starts from its
     own view's values, not the last one's (review of 2026-11-28). */
  const [picked, setPicked] = useState<ReadonlyMap<string, Held>>(() => new Map());
  const latest = useRef({ fleetViews, runtime, open, picked });
  latest.current = { fleetViews, runtime, open, picked };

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

  const press = useCallback(async (deckId: string, dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues): Promise<string | undefined> => {
    const send = latest.current.runtime.sendFleetControl;
    if (!send) return NO_SENDING;
    if (!dispatcher.view) return "This dispatcher has no view to act on.";
    const { revision, viewId } = dispatcher.view;
    const key = JSON.stringify([deckId, dispatcher.dispatcherPaneId, dispatcher.agentId, viewId, revision, sourceComponentId, text, Object.entries(values).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))]);
    const item = itemKey(deckId, dispatcher.dispatcherPaneId, sourceComponentId);
    const now = Date.now();
    const prior = unconfirmed.current.get(key);
    /* Past its window the deck may have forgotten the id: a retry could be sent twice, so it is not sent. */
    if (prior && now - prior.sentAt >= FLEET_CONTROL_RETRY_WINDOW_MS) {
      lapse(key);
      return FLEET_CONTROL_UNCONFIRMABLE;
    }
    /* Held from the first send, so a second press while the first is unanswered reuses its id too. */
    const held: Unconfirmed = prior ?? { requestId: newFleetRequestId(), sentAt: now, deckId, pane: dispatcher.dispatcherPaneId, item };
    if (!prior) {
      unconfirmed.current.set(key, held);
      lapses.current.set(key, setTimeout(() => lapse(key), FLEET_CONTROL_RETRY_WINDOW_MS));
      /* Bounded: the oldest unconfirmed press goes first, and says to check first like one past its window. */
      while (unconfirmed.current.size > MAX_UNCONFIRMED) lapse(unconfirmed.current.keys().next().value!);
    }
    try {
      /* The view the press was made in (`viewId`), and the values its text was filled with: the deck sends only when they give exactly this text, in that view. */
      await send({ dispatcherPaneId: dispatcher.dispatcherPaneId, revision, viewId, sourceComponentId, text, values, requestId: held.requestId }, ...deckArg(deckId, dispatcher.dispatcherPaneId));
    } catch (error) {
      /* An answer not read is not a refusal: the deck may have sent it, and it then shows as sent. */
      if (isFleetControlUnanswered(error)) {
        if (unconfirmed.current.get(key) === held) pressLineAt(item, { text: FLEET_CONTROL_UNCERTAIN, requestId: held.requestId });
        void latest.current.runtime.listFleetViews?.();
        return FLEET_CONTROL_UNCERTAIN;
      }
      /* The deck refused this send. A first press is settled by that; a
         retry is not, since the earlier send's outcome is still unknown. */
      if (!prior && unconfirmed.current.get(key) === held) settle(key);
      return `Not sent: ${error instanceof Error ? error.message : String(error)}`;
    }
    if (unconfirmed.current.get(key) === held) settle(key);
    pressLineAt(item, undefined);
    /* The delivery shows from the next listing; ask for it now rather than wait for the doorbell. */
    void latest.current.runtime.listFleetViews?.();
    return undefined;
  }, [deckArg, lapse, pressLineAt, settle]);

  const controlsFor = useCallback((deckId: string): FleetDeckControls => ({
    refresh: (dispatcherPaneId) => refresh(deckId, dispatcherPaneId),
    press: (dispatcher, sourceComponentId, text, values) => press(deckId, dispatcher, sourceComponentId, text, values),
    noticeFor: (dispatcherPaneId) => notices.get(`${deckId}\u0000${dispatcherPaneId}`),
    dismissNotice: (dispatcherPaneId) => noticeAt(`${deckId}\u0000${dispatcherPaneId}`, undefined),
    pressLineFor: (dispatcherPaneId, sourceComponentId) => pressLines.get(itemKey(deckId, dispatcherPaneId, sourceComponentId))?.text,
  }), [noticeAt, notices, press, pressLines, refresh]);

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
      const onScreen = decks.flatMap(([deckId, views]) => fleetControlsOnScreen(views.dispatchers, (pane) => heldFor(latest.current.picked, deckId, pane)).map((control) => ({ ...control, deckId })));
      const heard = comparableText(text);
      const spoken = heard.words;
      /* Words longer than voice compares are never a button's whole text (round 7 of the 2026-11-28 review, S2). */
      if (spoken === "" || heard.cut) return noSuchButton(text);
      /* Only the button's whole text presses it (review of 2026-11-28,
         finding 7): the words heard are what the user authorised, so a part
         of a label never sends the rest of it. A part made of whole words is
         read back in full, so the user can say all of it. A button whose
         text was cut short is never pressed by voice (round 7, S2). */
      const exact = onScreen.filter((control) => control.text !== undefined && !control.cut && sameWords(spoken, control.text));
      if (exact.length > 1) return ambiguousButton(text, exact.length);
      const [match] = exact;
      if (match && match.text !== undefined) {
        /* The words match only once what they leave out is ordinary
           punctuation and spacing (round 4, finding 6): `set retries 1` never
           sends `Set retries −1`. */
        const symbol = voiceUnsaidSymbol(match.text);
        if (symbol !== undefined) return symbolRefusal(match.text, symbol, "button");
        return press(match.deckId, match.dispatcher, match.sourceComponentId, match.text, match.values);
      }
      const cut = onScreen.find((control) => control.text !== undefined && fitsCutText(spoken, control.text, control.cut));
      if (cut?.text !== undefined) return cutRefusal(cut.text, "button");
      const partial = onScreen.filter((control) => control.text !== undefined && wholeWordsWithin(spoken, comparable(control.text)));
      if (partial.length > 1) return ambiguousButton(text, partial.length);
      if (partial.length === 1 && partial[0].text !== undefined) return partialMatchRefusal(text, partial[0].text, "button");
      const incomplete = onScreen.some((control) => control.text === undefined);
      return incomplete ? NEEDS_INPUT : noSuchButton(text);
    },
    pickFleetChoice: (text) => {
      if (!latest.current.open) return FLEET_NOT_OPEN_PICK;
      const pickers = pickersOnScreen(latest.current.fleetViews);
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
      const pickers = pickersOnScreen(latest.current.fleetViews);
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
      const pickers = pickersOnScreen(latest.current.fleetViews);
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
        if (withPicks.length === 0) return NOTHING_PICKED;
        if (withPicks.length > 1) return whichToClear(withPicks.length);
        return clearPicker(withPicks[0]);
      }
      return `No choice on the Fleet view is labelled “${shownText}”, so nothing changed.`;
    },
  } : {}), [chosenIn, clearPicker, heldFor, press, refresh, setValueFor, shown]);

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

/** How many unconfirmed presses keep their request id for a retry. */
const MAX_UNCONFIRMED = 256;

/** A press whose answer did not confirm it: its request id, when it was first sent, and where it shows. */
interface Unconfirmed {
  requestId: string;
  sentAt: number;
  deckId: string;
  pane: string;
  item: string;
}

/** What an unconfirmed press's item says, and the request id it says it of. */
interface PressLine {
  text: string;
  requestId: string;
}

/** One control of one dispatcher on one deck. */
function itemKey(deckId: string, dispatcherPaneId: string, sourceComponentId: string): string {
  return `${deckId}\u0000${dispatcherPaneId}\u0000${sourceComponentId}`;
}

/** Every ChoicePicker the Fleet view shows, on every deck. */
function pickersOnScreen(fleetViews: Readonly<Record<string, FleetViews>> | undefined): (FleetPickerOnScreen & { deckId: string })[] {
  return Object.entries(fleetViews ?? {}).flatMap(([deckId, views]) => fleetPickersOnScreen(views.dispatchers).map((picker) => ({ ...picker, deckId })));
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
