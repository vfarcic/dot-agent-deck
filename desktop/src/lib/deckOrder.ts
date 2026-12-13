import { useSyncExternalStore } from "react";
import { modeScopedKey } from "./bridge";

/**
 * Issue #2801 — the order of the decks on the agent dashboard, as the user
 * arranged it.
 *
 * # Why the dashboard keeps its own order
 *
 * The fleet the bridge hands the app is ordered by ARRIVAL: the deck the
 * bootstrap answered for first, then every other deck in the order its
 * watcher's first snapshot happened to land, with the ones still to report
 * after them. A Refresh clears that and lets them land again, so a deck whose
 * daemon answered sooner this time jumped above one that answered sooner last
 * time — the reshuffle the maintainer reported. That order is also not the
 * fleet's to change: `fleet[0]` is the SELECTED deck, which every single-deck
 * surface binds to. So the dashboard arranges its sections by an order of its
 * own, and leaves the fleet as it is.
 *
 * # Keyed on the deck id
 *
 * `connection.deckId` is the crate's `EndpointIdentity::wire_id()`, a hash of
 * the deck's address: the same across a reconnect, a Refresh, a restart of the
 * deck's daemon and a restart of the app. A deck the app has never shown goes
 * LAST, and is written into the order the first time it is shown, so its place
 * no longer depends on when it answers.
 *
 * # A deck that is not shown keeps its place
 *
 * An id is never dropped because its deck is absent from one fleet: a
 * single-daemon selection shows one deck, a deck being re-read by a settings
 * save can be missing from one arrival, and dropping either would send it to
 * the bottom when it came back. The cost is that a deck removed in Settings and
 * added again later returns to where it was. The list is capped at
 * {@link DECK_ORDER_MAX} ids, and over it lets go of the oldest ids of decks
 * NOT shown, but only while the Dashboard shows every configured deck (All
 * daemons, or no remote deck configured): with one daemon selected, a deck
 * that is not shown may still be configured, and the webview cannot tell it
 * from a removed one, so the list waits until it can. A deck on screen is
 * never let go of, because the next render would record it again, last, and
 * the sections would rotate on every render; so with more decks shown than
 * the cap, the list holds every shown deck and nothing else.
 *
 * Kept in `localStorage`, so it survives a restart of the app, and per runtime
 * mode, so the browser preview's fixture decks never mix with real ones.
 */
export const DECK_ORDER_STORAGE_KEY = modeScopedKey("dot-agent-deck.desktop.deck-order.v1");

/** The most deck ids the saved order holds. */
export const DECK_ORDER_MAX = 200;

/** Where a deck is moved: one place up or down, or to a position in the order shown. */
export type DeckMove = "up" | "down" | { to: number };

/** A saved order read back: the strings, each once; anything unreadable is no order. Not capped here: a cap on read could drop a deck on screen, which the next render records again (see {@link withNewDecks}). */
export function readStoredDeckOrder(raw: string | null): string[] {
  if (!raw) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    const ids = parsed && typeof parsed === "object" && Array.isArray((parsed as { decks?: unknown }).decks) ? (parsed as { decks: unknown[] }).decks : [];
    return [...new Set(ids.filter((id): id is string => typeof id === "string" && id.length > 0))];
  } catch {
    return [];
  }
}

/** `order` cut to {@link DECK_ORDER_MAX} ids by letting go of the oldest ids not in `shown`; every shown id stays, even past the cap. */
function capped(order: readonly string[], shown: ReadonlySet<string>): string[] {
  let spare = order.length - DECK_ORDER_MAX;
  if (spare <= 0) return [...order];
  return order.filter((id) => shown.has(id) || spare-- <= 0);
}

/**
 * `decks` in the saved order: every deck the order names in its place, then
 * every other one — a deck shown for the first time, or one with no id yet —
 * in the order it came in.
 */
export function arrangeDecks<T>(decks: readonly T[], idOf: (deck: T) => string | undefined, order: readonly string[]): T[] {
  const place = new Map(order.map((id, at) => [id, at]));
  const known: { deck: T; at: number }[] = [];
  const rest: T[] = [];
  for (const deck of decks) {
    const id = idOf(deck);
    const at = id === undefined ? undefined : place.get(id);
    if (at === undefined) rest.push(deck);
    else known.push({ deck, at });
  }
  known.sort((left, right) => left.at - right.at);
  return [...known.map((entry) => entry.deck), ...rest];
}

/**
 * `order` with every id in `ids` (the decks shown) it does not hold yet added
 * last, in the order given. When `everyDeckShown` (every configured deck is in
 * `ids`), a list past the cap then lets go of its oldest decks not shown,
 * never of one in `ids`; otherwise nothing is let go of. The same array when
 * nothing changed, so a second call with the same arguments settles.
 */
export function withNewDecks(order: readonly string[], ids: readonly (string | undefined)[], everyDeckShown: boolean): readonly string[] {
  const held = new Set(order);
  const added = ids.filter((id): id is string => id !== undefined && !held.has(id) && (held.add(id), true));
  const grown = added.length ? [...order, ...added] : order;
  if (!everyDeckShown || grown.length <= DECK_ORDER_MAX) return grown;
  const kept = capped(grown, new Set(ids.filter((id): id is string => id !== undefined)));
  return kept.length === grown.length ? grown : kept;
}

/**
 * The saved order after moving `deckId` within `shown`, the ids in the order
 * the dashboard shows them; `undefined` when the move changes nothing (the
 * deck is not shown, or is already where it was asked to go).
 *
 * Only the shown decks change places. The slots they hold in `order` are kept
 * and refilled in the new order, so a deck that is not on the dashboard now —
 * under a single-daemon selection, say — keeps its place among the others.
 */
export function moveDeckInOrder(order: readonly string[], shown: readonly string[], deckId: string, move: DeckMove): string[] | undefined {
  const from = shown.indexOf(deckId);
  if (from < 0) return undefined;
  const to = move === "up" ? from - 1 : move === "down" ? from + 1 : Math.min(Math.max(Math.trunc(move.to), 0), shown.length - 1);
  if (to < 0 || to >= shown.length || to === from) return undefined;
  const arranged = shown.filter((id) => id !== deckId);
  arranged.splice(to, 0, deckId);
  const full = withNewDecks(order, shown, false);
  const visible = new Set(shown);
  let next = 0;
  return full.map((id) => (visible.has(id) ? arranged[next++] : id));
}

// -- the saved order, shared by every screen showing it -----------------------

let memory: string | null = null;
/** Set once storage refused a write, after which {@link memory} is the order. */
let storageFailed = false;
let cached: { raw: string | null; order: readonly string[] } | undefined;
const listeners = new Set<() => void>();

function readRaw(): string | null {
  if (storageFailed) return memory;
  try {
    return window.localStorage.getItem(DECK_ORDER_STORAGE_KEY);
  } catch {
    return memory;
  }
}

/** The saved deck order now. */
export function currentDeckOrder(): readonly string[] {
  const raw = readRaw();
  if (cached?.raw !== raw) cached = { raw, order: readStoredDeckOrder(raw) };
  return cached.order;
}

/** Replace the saved deck order, and tell every screen showing it. */
export function setDeckOrder(order: readonly string[]): void {
  const raw = JSON.stringify({ decks: order });
  memory = raw;
  try {
    window.localStorage.setItem(DECK_ORDER_STORAGE_KEY, raw);
  } catch {
    // Storage is unavailable or full: the order holds for this page instead.
    storageFailed = true;
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  const onStorage = (event: StorageEvent) => { if (event.key === DECK_ORDER_STORAGE_KEY) listener(); };
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
}

/** The saved deck order, re-rendering when it changes. */
export function useDeckOrder(): readonly string[] {
  return useSyncExternalStore(subscribe, currentDeckOrder, currentDeckOrder);
}
