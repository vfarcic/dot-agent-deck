import type { DeckFleet, FleetDelivery, FleetDispatcher, FleetViews } from "../types";
import { FLEET_MESSAGE_SOURCE_ID, parsedFleetView, type FleetPageButtonPress } from "../components/FleetView";
import { agentKey } from "./agentKey";
import { FLEET_LIMITS } from "./fleetLimits";
import { fleetPageDecisionOf, isFleetPage } from "./fleetPage";
import { fleetDispatcherBlocked, fleetDispatcherBusy, fleetListedDelivered, fleetListedMayArrive } from "./fleetPageAnswer";
import { createFleetNotSent, fleetNotSentDelivery, sameFleetOutcome, type FleetNotSentState } from "./fleetNotSent";
import { fleetPageListedStage, fleetPageListing, fleetPageNotSentView, fleetPressMayArrive } from "./fleetPageListing";
import { fleetPressButton, fleetStructuredKey, type FleetKeptPress } from "./fleetPressHold";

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

/** Issue #2620 (review D1) — why Check again could not say whether a press was sent. */
export type FleetForgotten = "unknown" | "restarted" | "unsupported";

/**
 * Issue #2620, PRD #2737 (issue #2876) — a press that was not
 * settled (neither delivered nor known not sent) when its dispatcher stopped:
 * the deck restarted, another agent took the pane, or the dispatcher was
 * closed. It stays unconfirmed (review D6): it may have reached the
 * dispatcher before that, and nothing can say now. It warns; it holds no
 * button of the dispatcher now shown. Kept until the user dismisses it,
 * presses or sends it again, the deck says it refused it, or the deck goes.
 */
export interface FleetLostPress {
  deckId: string;
  dispatcherPaneId: string;
  /** The agent it was made to, and the daemon process that ran it (`""` when not known): the warning names it where another agent has the pane now ({@link fleetLostTo}). */
  agentId: string;
  incarnation: string;
  /** What that agent was called, when a listing said. */
  agentName?: string;
  requestId: string;
  /** The control it pressed: Press again prefers the control of the same id in the view now shown. */
  sourceComponentId: string;
  /** The page's button it was made on, by its key, when the app knows it: Press again prefers that button. */
  button?: string;
  /** The decision it answers, when it answers one: Press again on a page script's own text holds it again (PRD #3038). */
  decision?: string;
  text: string;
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
  /** The deck refused it: nothing was sent, so a warning that its dispatcher stopped before it was confirmed goes too. */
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
  /** A send of `text` on the control starts: its previous line goes. Answers the send's turn, for {@link lineAnswered}. */
  lineStarted: (control: FleetControlIdentity, text: string) => number;
  /** A send answered: its line is shown only while it is still the control's latest send. */
  lineAnswered: (control: FleetControlIdentity, turn: number, line: string | undefined) => void;
  /**
   * Issue #2620, PRD #2737 — the presses not confirmed when
   * their dispatcher stopped ({@link FleetLostPress}), oldest first.
   */
  lost: () => readonly FleetLostPress[];
  /** The user checked one, or pressed it again: it goes. Sends nothing. */
  dismissLost: (deckId: string, requestId: string) => void;
  /**
   * PRD #2737 (PR #2759 review) — whether the user dismissed the kept outcome
   * (not sent) of a press of a dispatcher's page, by deck
   * and request id. Held here, beside the presses, so it outlives the
   * overview; {@link reconcile} forgets it once its deck goes, or once a
   * listing of its deck no longer shows that request id.
   */
  receiptDismissed: (deckId: string, requestId: string) => boolean;
  /** The user dismissed a page press's kept outcome. Sends nothing. */
  dismissReceipt: (deckId: string, requestId: string) => void;
  /**
   * PRD #2737 — each button of a dispatcher's page and its latest press, by
   * page ({@link fleetPageKey}), held here beside the presses so leaving the
   * overview and coming back keeps a press that may still reach the
   * dispatcher on its button, and that button from sending it twice (issue
   * #2876). A structured view's button keeps its presses here too, under its
   * component id ({@link keepPress}). {@link reconcile} records on them what
   * each listing shows (`fleetPageListing`), keeps a press a listing shows on
   * its way or not confirmed that none is kept of (made before the app
   * started, or in another window), and turns the unsettled ones of a
   * dispatcher that stopped into warnings ({@link lost}). Past
   * {@link PAGE_BUTTONS_KEPT} components, the oldest with nothing left that
   * may still arrive go first; one with such a press is never dropped.
   */
  pageButtons: (page: string) => ReadonlyMap<string, FleetPageButtonPress> | undefined;
  keepPageButtons: (page: string, value: ReadonlyMap<string, FleetPageButtonPress>) => void;
  /** Keep one press beside the component's others, by its `key`. */
  keepPress: (page: string, press: FleetPageButtonPress) => void;
  /** Change the kept press of a request id, or (`undefined`) let go of it; nothing when none is kept. */
  changeKept: (requestId: string, change: (press: FleetPageButtonPress) => FleetPageButtonPress | undefined) => void;
  /**
   * The user checked a press, or sent its text again, and lets go
   * of it: it holds no button, and no warning comes of it, also when the deck
   * still lists it or lists it only later ({@link cleared}). Sends nothing.
   */
  clearKept: (requestId: string) => void;
  /** Whether the user let go of a press ({@link clearKept}, {@link dismiss}): whatever a listing shows of it holds nothing. */
  cleared: (requestId: string) => boolean;
  /**
   * The deck answered that it ended a press undelivered (`state`: a
   * successful Cancel, or Check again): it is settled now, whether or not a
   * listing ever says so, and one that shows it still on its way is older than
   * this answer and changes nothing ({@link asListed}). No warning comes of it.
   * `listed` is its delivery as the listing showed it, when the caller has
   * it; without it the deck's last listing is looked up.
   */
  endedNotSent: (deckId: string, requestId: string, state: FleetNotSentState, listed?: FleetDelivery) => void;
  /** The listings as they read with every {@link endedNotSent} answer: what is drawn, and what {@link reconcile} reads. The same object while no answer changes it. */
  asListed: <T extends Readonly<Record<string, FleetViews>> | undefined>(fleetViews: T) => T;
  /** Every kept press of one dispatcher, with the component it was made in. */
  keptOf: (deckId: string, pane: string, agentId: string, incarnation: string | undefined) => FleetKeptPress<FleetPageButtonPress>[];
  /** When the deck's last answer about an agent's presses arrived, in milliseconds since the epoch, or without `dispatcher` its last about any; `undefined` until one has. */
  listedAt: (deckId: string, dispatcher?: FleetDispatcher) => number | undefined;
  /**
   * PRD #3014 — the Briefs held (`DeckRuntimeState.briefViews`), by deck, as
   * {@link reconcile} reads them. A deck stays here once a Brief of it was
   * held, so that one gone because its agent ended says so; while it is not
   * connected it is marked `stale`, and an absent Brief says nothing. A deck whose Briefs did not change is the same object as before.
   */
  listingsOf: (briefViews: Readonly<Record<string, FleetDispatcher>> | undefined, fleet: DeckFleet) => Readonly<Record<string, FleetViews>>;
  /**
   * The view (`viewId` NUL revision) the last listing {@link reconcile} read
   * showed for a page kept here, whether or not Fleet was drawn; `undefined`
   * until one has.
   */
  pageView: (page: string) => string | undefined;
}

/** PRD #2737 — past this many components, the presses of the one kept longest ago go, once none of them may still arrive. */
const PAGE_BUTTONS_KEPT = 32;

/** Issue #2620 — past this many presses not confirmed when their dispatcher stopped, the oldest go first. */
const LOST_KEPT = 32;

/** PRD #2737 — how many request ids the store remembers having warned about, so a late answer brings none back, and as many the user let go of, far more than the deck lists of one dispatcher. */
const IDS_KEPT = 512;

/**
 * PRD #2737 (issue #2876) — how many presses learned from the deck's list are kept of one dispatcher: as many as one
 * listing may hold, so one the deck still lists is never dropped. A deck lists 16 presses of an agent, so
 * the oldest goes only after about a hundred that the deck dropped from its list and the user cleared none of.
 */
const LEARNED_KEPT = FLEET_LIMITS.deliveries;

/** Adds `id` to `ids`, the oldest going first past {@link IDS_KEPT}. */
function rememberId(ids: Set<string>, id: string): void {
  ids.add(id);
  for (const oldest of ids) {
    if (ids.size <= IDS_KEPT) break;
    ids.delete(oldest);
  }
}

/** PRD #2737 — the key of one component of a dispatcher's view: its deck, pane, agent, daemon process (`""` when not known) and component id. */
export function fleetPageKey(deckId: string, pane: string, agentId: string, incarnation: string | undefined, componentId: string): string {
  return JSON.stringify([deckId, pane, agentId, incarnation ?? "", componentId]);
}

/** What a {@link fleetPageKey} names; `undefined` for any other text. */
function pageOwner(page: string): { deckId: string; pane: string; agentId: string; incarnation: string; componentId: string } | undefined {
  let parsed: unknown;
  try { parsed = JSON.parse(page); } catch { return undefined; }
  if (!Array.isArray(parsed) || parsed.length !== 5 || parsed.some((part) => typeof part !== "string")) return undefined;
  const [deckId, pane, agentId, incarnation, componentId] = parsed as string[];
  return { deckId, pane, agentId, incarnation, componentId };
}

/** Whether two daemon processes, each `""` or `undefined` when not known, are known to be different ones. */
function otherProcess(one: string | undefined, other: string | undefined): boolean {
  return one !== undefined && one !== "" && other !== undefined && other !== "" && one !== other;
}

/**
 * Whether `lost` was made to `agent`: the same agent id of the same daemon
 * process, since another agent can take its pane, and a restarted daemon gives
 * its ids out again. It decides only whether the warning names the agent:
 * which Brief shows the warning goes by the deck and the pane.
 */
export function fleetLostTo(lost: Pick<FleetLostPress, "agentId" | "incarnation">, agent: { id: string; incarnation?: string }): boolean {
  return lost.agentId === agent.id && !otherProcess(lost.incarnation, agent.incarnation);
}

/** The decision of a press the deck lists as made in the view `dispatcher` shows now, when it was made on a page: the one the deck lists with it (PRD #3038), else the one every button there that sends exactly its text names ({@link fleetPageDecisionOf}). */
function listedDecision(dispatcher: FleetDispatcher, delivery: FleetDelivery): string | undefined {
  if (!dispatcher.view || dispatcher.view.revision !== delivery.revision) return undefined;
  const node = parsedFleetView(dispatcher.view.messages).byId.get(delivery.sourceComponentId);
  return isFleetPage(node) && typeof node?.html === "string" ? delivery.decision ?? fleetPageDecisionOf(node.html, delivery.text) : undefined;
}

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
  let lostPresses: readonly FleetLostPress[] = [];
  /* PRD #2737 — the request ids already warned about, or which the user checked: an answer lost later, or their dispatcher stopping, says nothing new. */
  const warned = new Set<string>();
  const warnNoMore = (requestId: string) => rememberId(warned, requestId);
  /* PRD #2737 (issue #2876) — the request ids of the presses the user let go of: the deck may go on listing one, or list it only afterwards. */
  const clearedIds = new Set<string>();
  const letGo = (requestId: string) => {
    rememberId(clearedIds, requestId);
    warnNoMore(requestId);
  };
  /* PRD #3014 — the request ids of the presses the lists have shown that were kept, or already delivered when first seen: none is followed (`followed`) a second time. */
  const seenIds = new Set<string>();
  /* The standing warning about a request goes; answers whether there was one. */
  const dropLost = (deckId: string, requestId: string): boolean => {
    const left = lostPresses.filter((entry) => entry.deckId !== deckId || entry.requestId !== requestId);
    if (left.length === lostPresses.length) return false;
    lostPresses = left;
    return true;
  };
  /* Warn about `entries`, each request once. */
  const warn = (entries: readonly FleetLostPress[]): boolean => {
    const fresh = entries.filter((entry) => !warned.has(entry.requestId));
    if (fresh.length === 0) return false;
    for (const entry of fresh) warnNoMore(entry.requestId);
    lostPresses = [...lostPresses, ...fresh].slice(-LOST_KEPT);
    return true;
  };
  /* What the deck answered it cancelled or could not deliver. */
  const notSent = createFleetNotSent(IDS_KEPT);
  /* Each deck's last listing, as it arrived. */
  const listings = new Map<string, FleetViews>();
  /* Each agent's row in them, and when it arrived: a read of another agent's Brief says nothing about this one's presses. By deck, then pane and agent. */
  const arrivals = new Map<string, Map<string, { row: FleetDispatcher; at: number }>>();
  /* What each agent was called when last listed, by deck, then pane, agent and daemon process: a press outlives its agent's row. */
  const names = new Map<string, Map<string, string>>();
  const nameKey = (pane: string, agentId: string, incarnation: string | undefined) => JSON.stringify([pane, agentId, incarnation ?? ""]);
  /* What `listingsOf` last answered. */
  let briefs: Readonly<Record<string, FleetViews>> = {};
  /* PRD #2737 (PR #2759 review) — the Not sent page receipts the user dismissed, by deck. */
  const dismissedReceipts = new Map<string, Set<string>>();
  /* PRD #2737 — each page's buttons and their latest presses. */
  const pageButtons = new Map<string, ReadonlyMap<string, FleetPageButtonPress>>();
  const pageViews = new Map<string, string>();
  const lines = new Map<string, { control: FleetControlIdentity; turn: number; text: string; line?: string }>();
  const listeners = new Set<() => void>();
  let changes = 0;
  let seq = 0;
  let turns = 0;
  let learned = 0;
  const changed = () => {
    changes += 1;
    for (const listener of [...listeners]) listener();
  };
  /* `value` becomes what is kept of `page`, the one kept most recently. */
  const placePage = (page: string, value: ReadonlyMap<string, FleetPageButtonPress>) => {
    pageButtons.delete(page);
    pageButtons.set(page, value);
    for (const [oldest, kept] of [...pageButtons]) {
      if (pageButtons.size <= PAGE_BUTTONS_KEPT) break;
      if (oldest === page || [...kept.values()].some(fleetPressMayArrive)) continue;
      pageButtons.delete(oldest);
      pageViews.delete(oldest);
    }
  };
  const keepPageButtons = (page: string, value: ReadonlyMap<string, FleetPageButtonPress>) => {
    if (pageButtons.get(page) === value) return;
    placePage(page, value);
    /* A frame drawn now reads its buttons from here: an answer kept after its frame went shows at once. */
    changed();
  };
  /* The kept press of `requestId` changed, or let go of; answers whether one was kept. */
  const changeKept = (requestId: string, change: (press: FleetPageButtonPress, page: string) => FleetPageButtonPress | undefined): boolean => {
    let found = false;
    for (const [page, kept] of pageButtons) {
      const entry = [...kept].find(([, press]) => press.requestId === requestId);
      if (entry === undefined) continue;
      found = true;
      const [key, press] = entry;
      const now = change(press, page);
      if (now === press) continue;
      const next = new Map(kept);
      if (now === undefined) next.delete(key);
      else next.set(key, now);
      pageButtons.set(page, next);
    }
    return found;
  };
  const keptOf = (deckId: string, pane: string, agentId: string, incarnation: string | undefined): FleetKeptPress<FleetPageButtonPress>[] => [...pageButtons].flatMap(([page, kept]) => {
    const owner = kept.size === 0 ? undefined : pageOwner(page);
    return owner?.deckId === deckId && owner.pane === pane && owner.agentId === agentId && owner.incarnation === (incarnation ?? "")
      ? [...kept.values()].map((press) => ({ componentId: owner.componentId, press }))
      : [];
  });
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
      const removed = held(press) !== undefined && presses.delete(press.requestId);
      const warning = dropLost(press.deckId, press.requestId);
      if (removed || warning) changed();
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
      for (const press of uncertain) {
        presses.delete(press.requestId);
        /* The user checked it: it holds no button of a later view either. */
        for (const id of [press.requestId, ...(press.earlierRequestIds ?? [])]) {
          changeKept(id, () => undefined);
          letGo(id);
        }
      }
      /* The user checked: the control's line about an earlier send goes with its last warning (round 16). */
      if (uncertain.length > 0) {
        if (uncertain.length === all.length) clearLine(fleetControlKey(control));
        changed();
      }
      return uncertain.length > 0;
    },
    reconcile: (arrived, decks) => {
      let dirty = false;
      const fleetViews = notSent.read(arrived);
      /* `removed`: the user no longer has the deck. `undefined`: no listing of a deck the user still has, so its presses and lines stay. */
      const rowOf = (control: FleetControlIdentity) => {
        if (decks !== undefined && !decks.has(control.deckId)) return "removed" as const;
        const views = fleetViews?.[control.deckId];
        if (!views) return undefined;
        const row = views.dispatchers.find((entry) => entry.dispatcherPaneId === control.pane && entry.agentId === control.agentId);
        if (!row && views.stale !== undefined) return undefined;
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
            if (!sameFleetOutcome(kept, delivery)) {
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
      if (decks !== undefined) {
        for (const deckId of [...listings.keys()]) if (!decks.has(deckId)) {
          listings.delete(deckId);
          arrivals.delete(deckId);
          names.delete(deckId);
        }
        for (const page of [...pageButtons.keys()]) {
          const owner = pageOwner(page);
          if (owner === undefined || decks.has(owner.deckId)) continue;
          pageButtons.delete(page);
          pageViews.delete(page);
        }
        const kept = lostPresses.filter((entry) => decks.has(entry.deckId));
        if (kept.length !== lostPresses.length) {
          lostPresses = kept;
          dirty = true;
        }
      }
      /* As it arrived: an answer that changes how a listing reads makes it no later one. */
      for (const [deckId, views] of Object.entries(arrived ?? {})) {
        if (listings.get(deckId) === views) continue;
        listings.set(deckId, views);
        const called = names.get(deckId) ?? new Map<string, string>();
        for (const row of views.dispatchers) called.set(nameKey(row.dispatcherPaneId, row.agentId, row.incarnation), row.name);
        names.set(deckId, called);
        const before = arrivals.get(deckId);
        arrivals.set(deckId, new Map(views.dispatchers.map((row) => {
          const key = agentKey(row.dispatcherPaneId, row.agentId);
          const arrived = before?.get(key);
          return [key, arrived !== undefined && (arrived.row === row || row.stale !== undefined) ? arrived : { row, at: Date.now() }];
        })));
        /* A press the deck took and this listing may lack reads by when the listing arrived (`FleetPageButtonPress.sentAt`): drawn again, since nothing else here may have changed. */
        for (const [page, kept] of pageButtons) if (pageOwner(page)?.deckId === deckId && [...kept.values()].some((press) => press.answer === "sent" && press.listed !== true && press.settled === undefined)) dirty = true;
      }
      /*
       * Issue #2620, PRD #2737 (issue #2876) — what may have reached a dispatcher that has since stopped. It stopped when
       * its deck's listing comes from another daemon process, or no longer has its agent in its pane (another took it, or
       * it was closed). A listing the deck did not answer (`stale`, the one before it) or none at all says neither. Each
       * press kept here that was not settled then becomes a warning, once: it may have arrived before that (review D6).
       * One the new listing carries does not: its own line says where it is.
       */
      const listedIn = (views: FleetViews) => new Set(views.dispatchers.flatMap((row) => row.deliveries.map((delivery) => delivery.requestId)));
      for (const [page, kept] of [...pageButtons]) {
        const owner = pageOwner(page);
        const views = owner === undefined ? undefined : fleetViews?.[owner.deckId];
        if (owner === undefined || views === undefined || views.stale !== undefined) continue;
        const row = views.dispatchers.find((entry) => entry.dispatcherPaneId === owner.pane && entry.agentId === owner.agentId);
        if (row !== undefined && !otherProcess(owner.incarnation, row.incarnation)) continue;
        const listed = listedIn(views);
        const open = [...kept.values()].filter((press) => fleetPressMayArrive(press) && !listed.has(press.requestId));
        const agentName = names.get(owner.deckId)?.get(nameKey(owner.pane, owner.agentId, owner.incarnation));
        if (warn(open.map((press) => {
          const button = fleetPressButton(press);
          return { deckId: owner.deckId, dispatcherPaneId: owner.pane, agentId: owner.agentId, incarnation: owner.incarnation, ...(agentName ? { agentName } : {}), requestId: press.requestId, sourceComponentId: owner.componentId, ...(button !== undefined ? { button } : {}), ...(press.decision !== undefined ? { decision: press.decision } : {}), text: press.text };
        }))) dirty = true;
        pageButtons.delete(page);
        pageViews.delete(page);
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
      /*
       * PRD #2737 (issue #2876) — a press this listing shows on its way, or not confirmed, that none is kept of: this app
       * pressed it before it started, or another window did. It is kept as any other, so it holds the buttons that send
       * its text. The deck does not say which button of a page it was made on, so on a page it holds each that sends it,
       * and the other choices of its decision when those buttons agree on one (`listedDecision`). One already delivered in
       * the view shown is kept for its decision, which holds until the next view.
       *
       * PRD #3014 — one already delivered that names no decision is kept too, as `followed`, for the needs-you line under
       * the page: only when it is first seen in the view it was made in, while the agent is busy or waits on the user, and
       * only until the agent has finished with it. It holds nothing. An agent first seen doing neither has finished with
       * what it was sent.
       */
      for (const [deckId, views] of Object.entries(fleetViews ?? {})) {
        for (const row of views.dispatchers) {
          const incarnation = row.incarnation;
          const engaged = fleetDispatcherBusy(row.status) || fleetDispatcherBlocked(row.status) !== undefined;
          const known = new Set(keptOf(deckId, row.dispatcherPaneId, row.agentId, incarnation).map(({ press }) => press.requestId));
          for (const delivery of row.deliveries) {
            const { requestId, sourceComponentId, text, revision, sentAt } = delivery;
            const seen = seenIds.delete(requestId);
            rememberId(seenIds, requestId);
            /* A message typed in the Fleet view of an older app is in the deck's list under an id of its own; no button sent it. */
            if (known.has(requestId) || clearedIds.has(requestId) || sourceComponentId === FLEET_MESSAGE_SOURCE_ID) continue;
            const decision = listedDecision(row, delivery);
            const arrived = !fleetListedMayArrive(delivery);
            if (arrived && !fleetListedDelivered(delivery)) continue;
            const followed = arrived && decision === undefined;
            if (followed && (seen || !engaged || !row.view || row.view.revision !== revision)) continue;
            const page = fleetPageKey(deckId, row.dispatcherPaneId, row.agentId, incarnation, sourceComponentId);
            const key = fleetStructuredKey(requestId);
            const pressedAt = Date.parse(sentAt);
            /* A listing names the revision only: in any but the one shown, the press is an earlier view's. */
            const view = row.view && row.view.revision === revision ? `${row.view.viewId}\u0000${revision}` : `\u0000${revision ?? ""}`;
            placePage(page, new Map(pageButtons.get(page) ?? []).set(key, { key, requestId, text, ...(decision !== undefined ? { decision } : {}), view, answer: "sent", listed: true, learned: learned += 1, ...(followed ? { followed: true as const } : {}), ...(arrived && !engaged ? { answered: true as const } : {}), ...(Number.isNaN(pressedAt) ? {} : { pressedAt }) }));
            dirty = true;
          }
          /* The oldest learned that this listing no longer has go past the bound ({@link LEARNED_KEPT}); what this app pressed itself never does. */
          const all = keptOf(deckId, row.dispatcherPaneId, row.agentId, incarnation).filter(({ press }) => press.learned !== undefined);
          if (all.length <= LEARNED_KEPT) continue;
          const listed = new Set(row.deliveries.map(({ requestId }) => requestId));
          const gone = all.filter(({ press }) => !listed.has(press.requestId)).sort((a, b) => a.press.learned! - b.press.learned!);
          for (const { press } of gone.slice(0, all.length - LEARNED_KEPT)) changeKept(press.requestId, () => undefined);
          dirty = true;
        }
      }
      /*
       * PRD #2737 (PR #2918) — what this listing shows of each page's presses, whether or not its Brief is open: that the
       * deck listed it and how it settled, which outlive the ledger dropping it, then what the dispatcher did with a
       * delivered one (seen busy or waiting on the user, then answered for good once it stops).
       */
      for (const [page, value] of [...pageButtons]) {
        const owner = pageOwner(page);
        const views = owner === undefined ? undefined : fleetViews?.[owner.deckId];
        const row = views?.dispatchers.find((entry) => entry.dispatcherPaneId === owner?.pane && entry.agentId === owner.agentId);
        if (!row || otherProcess(owner?.incarnation, row.incarnation)) continue;
        const view = row.view ? `${row.view.viewId}\u0000${row.view.revision}` : "";
        pageViews.set(page, view);
        let next = fleetPageListing(value, row.deliveries, row.status, view);
        /* A structured view's press the deck took, whose view is gone, and which the listing lacks: the deck takes a press only in the view it shows, and lists it as it takes it, so this listing is the later one and nothing more is known of it. It holds nothing. One Check again heard of was taken some time before, so the deck may have dropped it from its list since: it stays, not confirmed. A page's own press stays marked instead (`FLEET_PAGE_UNLISTED_MS`). */
        const over = [...next].filter(([, press]) => fleetPressButton(press) === undefined && press.answer === "sent" && press.checked !== true && press.listed !== true && press.view !== view && view !== "");
        if (over.length > 0) next = new Map([...next].filter((entry) => !over.some(([key]) => key === entry[0])));
        /* One only followed goes once the agent has finished with it. */
        const finished = [...next.values()].some((press) => press.followed === true && press.answered === true);
        if (finished) next = new Map([...next].filter(([, press]) => press.followed !== true || press.answered !== true));
        if (next === value) continue;
        if (finished && next.size === 0) {
          pageButtons.delete(page);
          pageViews.delete(page);
        } else pageButtons.set(page, next);
        dirty = true;
      }
      if (dirty) changed();
    },
    lineOf: (control) => lines.get(fleetControlKey(control))?.line,
    takenOf: (control) => taken.get(fleetControlKey(control))?.requestIds ?? [],
    failureOf: (control, requestId) => taken.get(fleetControlKey(control))?.failures.get(requestId),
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
    dismissLost: (deckId, requestId) => { if (dropLost(deckId, requestId)) changed(); },
    endedNotSent: (deckId, requestId, state, listed) => {
      warnNoMore(requestId);
      dropLost(deckId, requestId);
      /* Its delivery as the deck last listed it, or as a listing already showed it not sent, so its line keeps its text, its time and why it failed; one no listing at hand has is made up from what was pressed, with the time of the press. */
      const failed = [...taken.values()].map((entry) => entry.failures.get(requestId)).find((failure) => failure !== undefined);
      const pressed = [...pageButtons.values()].flatMap((page) => [...page.values()]).find((press) => press.requestId === requestId);
      const known = listed ?? listings.get(deckId)?.dispatchers.flatMap((row) => row.deliveries).find((delivery) => delivery.requestId === requestId) ?? failed
        ?? { requestId, sourceComponentId: "", text: pressed?.text ?? "", sentAt: new Date(pressed?.pressedAt ?? pressed?.sentAt ?? Date.now()).toISOString(), state: "not_delivered" as const };
      const ended = fleetNotSentDelivery(known, state, known.failReason ?? failed?.failReason);
      notSent.hear(requestId, state, ended.failReason);
      /* As a listing that says so settles it (`fleetPageListing`), so it holds nothing with no listing at all. */
      changeKept(requestId, (press, page) => {
        const stage = fleetPageListedStage(press, ended);
        const settled: FleetPageButtonPress = { ...press, listed: true, ...(stage !== undefined ? { settled: stage } : {}) };
        const notSentView = fleetPageNotSentView(settled, pageViews.get(page) ?? "");
        return notSentView === undefined ? settled : { ...settled, notSentView };
      });
      /* A structured control's taken press marks it pressed, and holds its decision, until its non-delivery is known. */
      for (const entry of taken.values()) if (entry.requestIds.includes(requestId)) entry.failures.set(requestId, { ...ended, sourceComponentId: entry.control.sourceComponentId });
      changed();
    },
    asListed: notSent.read,
    receiptDismissed: (deckId, requestId) => dismissedReceipts.get(deckId)?.has(requestId) === true,
    pageButtons: (page) => pageButtons.get(page),
    keepPageButtons,
    keepPress: (page, press) => keepPageButtons(page, new Map(pageButtons.get(page) ?? []).set(press.key, press)),
    changeKept: (requestId, change) => { if (changeKept(requestId, change)) changed(); },
    clearKept: (requestId) => {
      letGo(requestId);
      changeKept(requestId, () => undefined);
      changed();
    },
    cleared: (requestId) => clearedIds.has(requestId),
    keptOf,
    listedAt: (deckId, dispatcher) => {
      const rows = arrivals.get(deckId);
      if (dispatcher !== undefined) return rows?.get(agentKey(dispatcher.dispatcherPaneId, dispatcher.agentId))?.at;
      return rows === undefined || rows.size === 0 ? undefined : Math.max(...[...rows.values()].map(({ at }) => at));
    },
    listingsOf: (briefViews, fleet) => {
      const entries = Object.entries(briefViews ?? {});
      const connected = new Set(fleet.filter(({ connection }) => connection.status === "connected").map(({ connection }) => connection.deckId));
      const decks = new Set([...Object.keys(briefs), ...fleet.flatMap(({ connection: { deckId } }) => (deckId === undefined ? [] : [deckId]))]);
      const next = Object.fromEntries([...decks].flatMap((deckId) => {
        const before = briefs[deckId];
        const dispatchers = entries.filter(([key]) => key.startsWith(agentKey(deckId, ""))).map(([, row]) => row);
        if (before === undefined && dispatchers.length === 0) return [];
        const stale = connected.has(deckId) ? undefined : "this daemon is not answering";
        const same = before !== undefined && before.stale === stale && before.dispatchers.length === dispatchers.length && before.dispatchers.every((row, at) => row === dispatchers[at]);
        return [[deckId, same ? before : { deckId, dispatchers, ...(stale !== undefined ? { stale } : {}) }]];
      }));
      const ids = Object.keys(next);
      if (ids.length !== Object.keys(briefs).length || ids.some((deckId) => next[deckId] !== briefs[deckId])) briefs = next;
      return briefs;
    },
    pageView: (page) => pageViews.get(page),
    dismissReceipt: (deckId, requestId) => {
      const ids = dismissedReceipts.get(deckId) ?? new Set<string>();
      if (ids.has(requestId)) return;
      ids.add(requestId);
      dismissedReceipts.set(deckId, ids);
      warnNoMore(requestId);
      changed();
    },
  };
}
