import type { FleetDelivery, FleetViews } from "../types";
import { FLEET_MESSAGE_SOURCE_ID } from "../components/FleetView";
import { FLEET_LIMITS } from "./fleetLimits";
import { createFleetMessageStore, type FleetMessageStore } from "./fleetMessages";
import { fleetPageListing, type FleetPageListable } from "./fleetPageListing";

/** What a control sends besides its text: the value at each placeholder's path. */
type Values = Record<string, string | string[]>;

/** One control of one view: the deck, the dispatcher (pane and agent), the view (`viewId` and revision) and the component. */
export interface FleetControlIdentity {
  deckId: string;
  pane: string;
  agentId: string;
  viewId: string;
  revision: number;
  sourceComponentId: string;
}

/**
 * A press the deck has not confirmed: the control it was made on, its own
 * request id, exactly the text and values it sent, and whether its answer is
 * awaited (`sending`) or was not read (`uncertain`, so it may have been sent).
 * `seq` orders presses: a later press has a larger one.
 */
interface FleetPress extends FleetControlIdentity {
  requestId: string;
  text: string;
  values: Values;
  state: "sending" | "uncertain";
  seq: number;
  /**
   * The request ids of earlier unanswered presses of the same control and
   * text this press stands for (round 16): a listing showing any of them
   * delivered settles it. At most {@link FLEET_LIMITS.deliveries}, the most a
   * listing the desktop keeps can show.
   */
  earlierRequestIds?: string[];
  /**
   * Issue #2620 — its unanswered send went the typed way: Check again asks
   * the deck about it by its request id, and it offers no "I checked, clear
   * this" while the deck can still answer for it.
   */
  typed?: boolean;
  /** Issue #2620 (review D1) — the daemon process the press went to, when the listing named it: Check again asks that process only. */
  incarnation?: string;
  /**
   * Issue #2620 (review D1) — Check again asked the deck and it could not
   * say whether the press was sent: it no longer knows it (`unknown`), it
   * restarted since (`restarted`), or it cannot be asked (`unsupported`).
   * The press stays unconfirmed; only the user's Press again, a new press,
   * sends its text.
   */
  forgotten?: FleetForgotten;
}

/** Issue #2620 (review D1) — why Check again could not say whether a press or message was sent. */
export type FleetForgotten = "unknown" | "restarted" | "unsupported";

/**
 * Issue #2620 — a press or message the deck's last listing showed waiting to
 * be typed, which the listing of the daemon process that replaced it does not
 * show. It stays unconfirmed (review D6): the desktop saw it waiting, not
 * that it was still waiting when that daemon exited, so it may have been
 * typed in between and the new daemon cannot say. Kept until the user
 * dismisses it, presses or sends it again, or the deck goes.
 */
export interface FleetLostPress {
  deckId: string;
  dispatcherPaneId: string;
  requestId: string;
  /** The control it pressed (or the message field's id): Press again prefers the control of the same id in the view now shown. */
  sourceComponentId: string;
  text: string;
  /** A message from the "Message the dispatcher" field rather than a button's press. */
  message: boolean;
}

/**
 * PRD #2557 — every Fleet press the deck has not confirmed, and the line each
 * control shows from its latest press, held by the deck runtime rather than by
 * the overview, so leaving the dashboard and coming back keeps an uncertain
 * press and its disabled button (round 15 of the 2026-11-28 review). Nothing
 * here sends anything or runs a timer: a press is settled by its answer, by a
 * listing that shows it (or a later press of the same text) delivered, by a
 * confirmed Send again, by the user's explicit "I checked, clear this", or by
 * its view or its deck going away. A control holds one unconfirmed press per
 * text: an unanswered press of a text replaces the earlier unanswered presses
 * of that text, keeping their request ids (round 16).
 *
 * A control's line is only the deck's answer to an actual send ("Not sent"
 * and why), never what a refused request said (round 16). It goes when
 * a later send of the control starts, when a press of its text is settled,
 * when the control's unconfirmed presses are dismissed, and with its view or
 * deck.
 */
export interface FleetPressStore {
  subscribe: (listener: () => void) => () => void;
  /** Changes on every change, for `useSyncExternalStore`. */
  version: () => number;
  /** The presses of one control, oldest first. */
  ofControl: (control: FleetControlIdentity) => FleetPress[];
  /** Every press, oldest first. */
  all: () => FleetPress[];
  /**
   * A new press, `sending`. Issue #2620 — Check again starts the unconfirmed
   * press again under its own request id: it replaces that press, and keeps
   * the request ids it stands for (`earlierRequestIds`).
   */
  start: (control: FleetControlIdentity, requestId: string, text: string, values: Values, earlierRequestIds?: readonly string[], incarnation?: string) => FleetPress;
  /** The deck sent it: it, and every earlier uncertain press of its control and text, are settled. */
  sent: (press: FleetPress) => void;
  /** The deck refused it: nothing was sent. */
  refused: (press: FleetPress) => void;
  /** Its answer was not read: it may have been sent. `typed` when the send went the typed way (issue #2620); `forgotten` when Check again could not tell (review D1). */
  unanswered: (press: FleetPress, typed?: boolean, forgotten?: FleetForgotten) => void;
  /** The user checked and clears the control's uncertain presses, or (PRD #2737, a page's independent buttons) only the one with `requestId`; answers whether there were any. Sends nothing. */
  dismiss: (control: FleetControlIdentity, requestId?: string) => boolean;
  /**
   * Settle what a listing shows delivered, and forget presses and lines of
   * views no longer shown. With `decks`, the decks the user still has, the
   * presses and lines of every other deck go too; a deck in `decks` with no
   * listing (disconnected, or its listing unavailable) keeps them.
   */
  reconcile: (fleetViews: Readonly<Record<string, FleetViews>> | undefined, decks?: ReadonlySet<string>) => void;
  /** The line a control's latest send left (why it was not sent), if any. */
  lineOf: (control: FleetControlIdentity) => string | undefined;
  /**
   * Issue #2616 — the request ids of the control's presses the deck took, in
   * the view shown (its `viewId` and revision): answered as sent, or shown in
   * a listing. Such a press marks the control pressed until the dispatcher's
   * view moves past that revision, unless the listing shows it not delivered.
   * Forgotten with its view or deck.
   */
  takenOf: (control: FleetControlIdentity) => readonly string[];
  /**
   * Issue #2616 (PR #2622 review) — the non-delivery a listing showed for a
   * taken press of the control, kept after the ledger's rolling window drops
   * it, as a message's outcome is: a press known not delivered holds nothing,
   * so its control and its decision stay released when its ledger entry ages
   * out. A later listing showing it delivered or queued replaces it. Forgotten
   * with its view or deck.
   */
  failureOf: (control: FleetControlIdentity, requestId: string) => FleetDelivery | undefined;
  /**
   * Issue #2616 (PR #2622 review) — every dispatcher's message field, held
   * beside the presses so it outlives the overview too. {@link reconcile}
   * reconciles it with each listing.
   */
  messages: FleetMessageStore;
  /** A send of `text` on the control starts: its previous line goes. Answers the send's turn, for {@link lineAnswered}. */
  lineStarted: (control: FleetControlIdentity, text: string) => number;
  /** A send answered: its line is shown only while it is still the control's latest send. */
  lineAnswered: (control: FleetControlIdentity, turn: number, line: string | undefined) => void;
  /**
   * Issue #2620 — the presses and messages last seen waiting before their
   * deck's daemon restarted, unconfirmed ({@link FleetLostPress}), oldest
   * first.
   */
  lost: () => readonly FleetLostPress[];
  /** The user checked one, or pressed or sent it again: it goes. Sends nothing. */
  dismissLost: (deckId: string, requestId: string) => void;
  /**
   * PRD #2737 (PR #2759 review) — whether the user dismissed the kept outcome
   * (not sent, or not confirmed) of a press of a dispatcher's page, by deck
   * and request id. Held here, beside the presses, so it outlives the
   * overview; {@link reconcile} forgets it once its deck goes, or once a
   * listing of its deck no longer shows that request id.
   */
  receiptDismissed: (deckId: string, requestId: string) => boolean;
  /** The user dismissed a page press's kept outcome. Sends nothing. */
  dismissReceipt: (deckId: string, requestId: string) => void;
  /**
   * PRD #2737 — each button of a dispatcher's page and its latest press, by
   * page (`page` names its deck, pane, agent, daemon process and component),
   * held here beside the presses so leaving the overview and coming back
   * keeps a press that may still reach the dispatcher on its button, and
   * that button from sending it twice (issue #2876). What a value holds is
   * the Fleet view's, kept for the most recent {@link PAGE_BUTTONS_KEPT}
   * pages; {@link reconcile} records on its presses what each listing shows
   * of them (`fleetPageListing`).
   */
  pageButtons: <T>(page: string) => T | undefined;
  keepPageButtons: <T>(page: string, value: T) => void;
  /**
   * The view (`viewId` NUL revision) the last listing {@link reconcile} read
   * showed for a page kept here, whether or not Fleet was drawn; `undefined`
   * until one has.
   */
  pageView: (page: string) => string | undefined;
}

/** PRD #2737 — how many pages' buttons the store keeps, the most recently drawn. */
const PAGE_BUTTONS_KEPT = 32;

/** Issue #2620 — past this many presses last seen waiting before a restart, the oldest go first. */
const LOST_KEPT = 32;

/** The key of one control. */
function fleetControlKey(control: FleetControlIdentity): string {
  return JSON.stringify([control.deckId, control.pane, control.agentId, control.viewId, control.revision, control.sourceComponentId]);
}

export function createFleetPressStore(): FleetPressStore {
  const presses = new Map<string, FleetPress>();
  /* Issue #2616 — the presses the deck took, by control: what marks a control
     pressed, and the non-delivery a listing showed for any of them, kept when
     the ledger drops it (PR #2622 review). */
  const taken = new Map<string, { control: FleetControlIdentity; requestIds: string[]; failures: Map<string, FleetDelivery> }>();
  /* `press` and the presses it stands for were taken by the deck. */
  const markTaken = (press: FleetPress) => {
    const key = fleetControlKey(press);
    const entry = taken.get(key) ?? { control: { deckId: press.deckId, pane: press.pane, agentId: press.agentId, viewId: press.viewId, revision: press.revision, sourceComponentId: press.sourceComponentId }, requestIds: [], failures: new Map<string, FleetDelivery>() };
    const ids = [...new Set([...entry.requestIds, ...(press.earlierRequestIds ?? []), press.requestId])].slice(-FLEET_LIMITS.deliveries);
    taken.set(key, { control: entry.control, requestIds: ids, failures: new Map([...entry.failures].filter(([id]) => ids.includes(id))) });
  };
  const messages = createFleetMessageStore();
  /* Issue #2620 — per deck, the daemon process its last listing came from and what that listing showed waiting; and what was last seen waiting before a restart. */
  const waiting = new Map<string, { incarnation: string; open: Map<string, FleetLostPress> }>();
  let lostPresses: readonly FleetLostPress[] = [];
  /* PRD #2737 (PR #2759 review) — the page receipts the user dismissed, by deck. */
  const dismissedReceipts = new Map<string, Set<string>>();
  /* PRD #2737 — each page's buttons and their latest presses. */
  const pageButtons = new Map<string, unknown>();
  const pageViews = new Map<string, string>();
  const lines = new Map<string, { control: FleetControlIdentity; turn: number; text: string; line?: string }>();
  const listeners = new Set<() => void>();
  let changes = 0;
  let seq = 0;
  let turns = 0;
  const changed = () => {
    changes += 1;
    for (const listener of [...listeners]) listener();
  };
  /* The press still held under its request id, as `press` started it: an answer never touches a press settled first. */
  const held = (press: FleetPress) => {
    const now = presses.get(press.requestId);
    return now !== undefined && now.seq === press.seq ? now : undefined;
  };
  /* The control's line goes, its turn kept, so a send still in flight is still answered on it. */
  const clearLine = (key: string, text?: string): boolean => {
    const entry = lines.get(key);
    if (entry?.line === undefined || (text !== undefined && entry.text !== text)) return false;
    lines.set(key, { control: entry.control, turn: entry.turn, text: entry.text });
    return true;
  };
  /* `press` is settled, with every earlier uncertain press of its control and text (round 15): the text reached the deck, so a line saying a send of it failed goes too (round 16). */
  const settleThrough = (press: FleetPress): boolean => {
    const key = fleetControlKey(press);
    let removed = presses.delete(press.requestId);
    for (const [id, other] of [...presses]) {
      if (other.state === "uncertain" && other.seq < press.seq && other.text === press.text && fleetControlKey(other) === key) {
        presses.delete(id);
        removed = true;
      }
    }
    return clearLine(key, press.text) || removed;
  };
  const ofControl = (control: FleetControlIdentity) => {
    const key = fleetControlKey(control);
    return [...presses.values()].filter((press) => fleetControlKey(press) === key).sort((a, b) => a.seq - b.seq);
  };
  return {
    subscribe: (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    version: () => changes,
    ofControl,
    all: () => [...presses.values()].sort((a, b) => a.seq - b.seq),
    start: (control, requestId, text, values, earlierRequestIds, incarnation) => {
      seq += 1;
      const press: FleetPress = { deckId: control.deckId, pane: control.pane, agentId: control.agentId, viewId: control.viewId, revision: control.revision, sourceComponentId: control.sourceComponentId, requestId, text, values, state: "sending", seq, ...(earlierRequestIds !== undefined && earlierRequestIds.length > 0 ? { earlierRequestIds: [...earlierRequestIds] } : {}), ...(incarnation !== undefined ? { incarnation } : {}) };
      presses.set(requestId, press);
      changed();
      return press;
    },
    sent: (press) => {
      if (!held(press)) return;
      markTaken(press);
      settleThrough(press);
      changed();
    },
    refused: (press) => {
      if (held(press) && presses.delete(press.requestId)) changed();
    },
    unanswered: (press, typed = false, forgotten) => {
      const now = held(press);
      if (!now || now.state === "uncertain") return;
      /* One unconfirmed press per control and text (round 16): the earlier
         unanswered ones are the same decision, so this press stands for them
         and keeps their request ids, which a listing may still show. */
      const key = fleetControlKey(now);
      const earlier: string[] = [];
      for (const [id, other] of [...presses].sort(([, a], [, b]) => a.seq - b.seq)) {
        if (other.state !== "uncertain" || other.seq >= now.seq || other.text !== now.text || fleetControlKey(other) !== key) continue;
        earlier.push(...(other.earlierRequestIds ?? []), id);
        presses.delete(id);
      }
      const kept = [...earlier, ...(now.earlierRequestIds ?? [])].slice(-FLEET_LIMITS.deliveries);
      presses.set(press.requestId, { ...now, state: "uncertain", ...(kept.length > 0 ? { earlierRequestIds: kept } : {}), ...(typed ? { typed: true } : {}), ...(forgotten !== undefined ? { forgotten } : {}) });
      changed();
    },
    dismiss: (control, requestId) => {
      const all = ofControl(control).filter((press) => press.state === "uncertain");
      const uncertain = requestId === undefined ? all : all.filter((press) => press.requestId === requestId);
      for (const press of uncertain) presses.delete(press.requestId);
      /* The user checked: the control's line about an earlier send goes with its last warning (round 16). */
      if (uncertain.length > 0) {
        if (uncertain.length === all.length) clearLine(fleetControlKey(control));
        changed();
      }
      return uncertain.length > 0;
    },
    reconcile: (fleetViews, decks) => {
      let dirty = false;
      /* `removed`: the user no longer has the deck. `undefined`: no listing of a deck the user still has, so its presses and lines stay. */
      const rowOf = (control: FleetControlIdentity) => {
        if (decks !== undefined && !decks.has(control.deckId)) return "removed" as const;
        const views = fleetViews?.[control.deckId];
        if (!views) return undefined;
        const row = views.dispatchers.find((entry) => entry.dispatcherPaneId === control.pane && entry.agentId === control.agentId);
        return { row, shown: row?.view?.viewId === control.viewId && row.view.revision === control.revision };
      };
      for (const press of [...presses.values()].sort((a, b) => b.seq - a.seq)) {
        if (!presses.has(press.requestId)) continue;
        const found = rowOf(press);
        if (!found) continue;
        if (found === "removed" || !found.shown) {
          presses.delete(press.requestId);
          dirty = true;
          continue;
        }
        const ids = new Set([press.requestId, ...(press.earlierRequestIds ?? [])]);
        if (found.row?.deliveries.some((delivery) => ids.has(delivery.requestId)) === true) {
          markTaken(press);
          settleThrough(press);
          dirty = true;
        }
      }
      for (const [key, entry] of [...taken]) {
        const found = rowOf(entry.control);
        if (found === "removed" || (found && !found.shown)) {
          taken.delete(key);
          dirty = true;
          continue;
        }
        /* What the listing shows of each taken press: a non-delivery is kept past the ledger's window, and a later listing showing it otherwise replaces it. */
        for (const requestId of found?.row ? entry.requestIds : []) {
          const delivery = found!.row!.deliveries.find((listed) => listed.requestId === requestId);
          if (delivery === undefined) continue;
          const kept = entry.failures.get(requestId);
          if (delivery.state === "not_delivered") {
            if (kept?.sentAt !== delivery.sentAt || kept.detail !== delivery.detail || kept.text !== delivery.text) {
              entry.failures.set(requestId, { ...delivery });
              dirty = true;
            }
          } else if (kept !== undefined) {
            entry.failures.delete(requestId);
            dirty = true;
          }
        }
      }
      for (const [key, entry] of [...lines]) {
        const found = rowOf(entry.control);
        if (found === "removed" || (found && !found.shown)) {
          lines.delete(key);
          if (entry.line !== undefined) dirty = true;
        }
      }
      /* Issue #2620 — what each deck's listing shows waiting to be typed, and, when the deck's daemon process changed, what it showed waiting before that the new one does not list: the restart may have dropped it, or it may have been typed after that listing (review D6), so it stays unconfirmed. */
      if (decks !== undefined) {
        for (const deckId of [...waiting.keys()]) if (!decks.has(deckId)) waiting.delete(deckId);
        const kept = lostPresses.filter((entry) => decks.has(entry.deckId));
        if (kept.length !== lostPresses.length) {
          lostPresses = kept;
          dirty = true;
        }
      }
      /* PRD #2737 (PR #2759 review) — a dismissed page receipt is forgotten with its deck, or once its deck's listing no longer shows its request id. */
      for (const [deckId, ids] of [...dismissedReceipts]) {
        if (decks !== undefined && !decks.has(deckId)) {
          dismissedReceipts.delete(deckId);
          dirty = true;
          continue;
        }
        const views = fleetViews?.[deckId];
        if (!views) continue;
        const listed = new Set(views.dispatchers.flatMap((row) => row.deliveries.map((delivery) => delivery.requestId)));
        for (const id of [...ids]) {
          if (listed.has(id)) continue;
          ids.delete(id);
          dirty = true;
        }
        if (ids.size === 0) dismissedReceipts.delete(deckId);
      }
      for (const [deckId, views] of Object.entries(fleetViews ?? {})) {
        if (views.incarnation === undefined) continue;
        const listed = new Set(views.dispatchers.flatMap((row) => row.deliveries.map((delivery) => delivery.requestId)));
        const before = waiting.get(deckId);
        if (before !== undefined && before.incarnation !== views.incarnation) {
          const dropped = [...before.open.values()].filter((entry) => !listed.has(entry.requestId) && !lostPresses.some((other) => other.deckId === deckId && other.requestId === entry.requestId));
          if (dropped.length > 0) {
            lostPresses = [...lostPresses, ...dropped].slice(-LOST_KEPT);
            dirty = true;
          }
        }
        const open = new Map<string, FleetLostPress>();
        for (const row of views.dispatchers) {
          for (const delivery of row.deliveries) {
            if (delivery.typedState !== "waiting") continue;
            open.set(delivery.requestId, { deckId, dispatcherPaneId: row.dispatcherPaneId, requestId: delivery.requestId, sourceComponentId: delivery.sourceComponentId, text: delivery.text, message: delivery.sourceComponentId === FLEET_MESSAGE_SOURCE_ID });
          }
        }
        waiting.set(deckId, { incarnation: views.incarnation, open });
      }
      /*
       * PRD #2737 (PR #2918) — what this listing shows of each page's presses, whether or not Fleet is drawn: that the
       * deck listed it and how it settled, which outlive the ledger dropping it, then what the dispatcher did with a
       * delivered one (seen busy or waiting on the user, then answered for good once it stops).
       */
      for (const [page, value] of [...pageButtons]) {
        if (!(value instanceof Map)) continue;
        let parsed: unknown;
        try { parsed = JSON.parse(page); } catch { continue; }
        if (!Array.isArray(parsed)) continue;
        const [deckId, pane, agentId, incarnation] = parsed as unknown[];
        const views = typeof deckId === "string" ? fleetViews?.[deckId] : undefined;
        const row = views?.dispatchers.find((entry) => entry.dispatcherPaneId === pane && entry.agentId === agentId);
        if (!row) continue;
        const listedIncarnation = row.incarnation ?? views?.incarnation ?? "";
        if (typeof incarnation === "string" && incarnation !== "" && listedIncarnation !== "" && incarnation !== listedIncarnation) continue;
        const view = row.view ? `${row.view.viewId}\u0000${row.view.revision}` : "";
        pageViews.set(page, view);
        const next = fleetPageListing(value as ReadonlyMap<string, FleetPageListable>, row.deliveries, row.status, view);
        if (next === value) continue;
        pageButtons.set(page, next);
        dirty = true;
      }
      if (dirty) changed();
      messages.reconcile(fleetViews, decks);
    },
    lineOf: (control) => lines.get(fleetControlKey(control))?.line,
    takenOf: (control) => taken.get(fleetControlKey(control))?.requestIds ?? [],
    failureOf: (control, requestId) => taken.get(fleetControlKey(control))?.failures.get(requestId),
    messages,
    lineStarted: (control, text) => {
      turns += 1;
      const key = fleetControlKey(control);
      const had = lines.get(key)?.line !== undefined;
      lines.set(key, { control, turn: turns, text });
      if (had) changed();
      return turns;
    },
    lineAnswered: (control, turn, line) => {
      const key = fleetControlKey(control);
      const entry = lines.get(key);
      if (entry?.turn !== turn || entry.line === line) return;
      lines.set(key, { control, turn, text: entry.text, ...(line === undefined ? {} : { line }) });
      changed();
    },
    lost: () => lostPresses,
    dismissLost: (deckId, requestId) => {
      const kept = lostPresses.filter((entry) => entry.deckId !== deckId || entry.requestId !== requestId);
      if (kept.length === lostPresses.length) return;
      lostPresses = kept;
      changed();
    },
    receiptDismissed: (deckId, requestId) => dismissedReceipts.get(deckId)?.has(requestId) === true,
    pageButtons: <T>(page: string) => pageButtons.get(page) as T | undefined,
    keepPageButtons: <T>(page: string, value: T) => {
      if (pageButtons.get(page) === value) return;
      pageButtons.delete(page);
      pageButtons.set(page, value);
      if (pageButtons.size > PAGE_BUTTONS_KEPT) {
        const oldest = pageButtons.keys().next().value as string;
        pageButtons.delete(oldest);
        pageViews.delete(oldest);
      }
      /* A frame drawn now reads its buttons from here: an answer kept after its frame went shows at once. */
      changed();
    },
    pageView: (page) => pageViews.get(page),
    dismissReceipt: (deckId, requestId) => {
      const ids = dismissedReceipts.get(deckId) ?? new Set<string>();
      if (ids.has(requestId)) return;
      ids.add(requestId);
      dismissedReceipts.set(deckId, ids);
      changed();
    },
  };
}
