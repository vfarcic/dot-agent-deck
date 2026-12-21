import type { FleetMessageState, FleetSentMessage, FleetSentOutcome } from "../components/FleetView";
import type { FleetDelivery, FleetViews } from "../types";
import { sameFleetOutcome } from "./fleetNotSent";

/** Issue #2616 — one dispatcher's message field: what is typed, and its sends' state. */
export interface FleetMessageEntry extends FleetMessageState {
  draft: string;
  /** PRD #2737 (issue #2876) — the message whose answer is awaited: it may already have reached the dispatcher when that stops ({@link fleetMessagesOpen}). */
  inFlight?: { requestId: string; text: string };
  /** Issue #2616 (review round 4, R4-B1) — the request whose text `recover` offers, so a later listing showing that request delivered withdraws the offer. */
  recoverRequestId?: string;
}

/** Issue #2616 (review round 2, B2) — past this many followed messages, the oldest handled ones go first. */
const MESSAGES_FOLLOWED = 32;

/** Issue #2616 — a followed message whose outcome needs nothing more from the field: delivered, or not delivered and already put back or offered. */
const handledMessage = (message: FleetSentMessage) => message.outcome?.state === "delivered" || (message.outcome?.state === "not_delivered" && message.settled === true);

/**
 * Issue #2616 (review round 2, B2; round 3, R3-B1) — `sent` followed beside
 * every message the field already follows, never in place of one. Past
 * `MESSAGES_FOLLOWED`, only handled messages are dropped, oldest first: a
 * message with no outcome yet, or a failure still waiting for the Restore
 * slot, is never dropped, so it stays recoverable however many follow it.
 * What bounds those is the user: one send at a time per field, each typed.
 */
export function followAlso(followed: readonly FleetSentMessage[] | undefined, sent: FleetSentMessage): readonly FleetSentMessage[] {
  const all = [...(followed ?? []), sent];
  while (all.length > MESSAGES_FOLLOWED) {
    const oldest = all.findIndex(handledMessage);
    if (oldest === -1) break;
    all.splice(oldest, 1);
  }
  return all;
}

/** Issue #2616 (review round 4, R4-B1) — the definitive outcome a delivery listing states, or `undefined` while it is still on its way. */
function listedOutcome({ state, sentAt, detail, route, inboxReason, typedState, failReason }: FleetDelivery): FleetSentOutcome | undefined {
  if (state !== "delivered" && state !== "not_delivered") return undefined;
  return { state, sentAt, ...(detail !== undefined ? { detail } : {}), ...(route !== undefined ? { route } : {}), ...(inboxReason !== undefined ? { inboxReason } : {}), ...(typedState !== undefined ? { typedState } : {}), ...(failReason !== undefined ? { failReason } : {}) };
}

/** The key of one dispatcher's field: its deck, pane and agent, and the daemon process that listed it (audit round 2, N1). */
export function fleetMessageKey(deckId: string, pane: string, agentId: string, incarnation: string | undefined): string {
  return `${deckId}\u0000${pane}\u0000${agentId}\u0000${incarnation ?? ""}`;
}

/**
 * PRD #2737 (issue #2876) — the messages of one field that may have reached its dispatcher and that no listing settled:
 * the one whose answer is awaited, and each followed one with no outcome, whether its answer was lost or the deck took it
 * and has not listed it delivered or not delivered since.
 */
export function fleetMessagesOpen(entry: FleetMessageEntry): { requestId: string; text: string }[] {
  return [...(entry.sent ?? []).filter((sent) => sent.outcome === undefined), ...(entry.inFlight !== undefined ? [entry.inFlight] : [])];
}

/** What a {@link fleetMessageKey} names. */
export function fleetMessageOwner(key: string): { deckId: string; pane: string; agentId: string; incarnation: string } {
  const [deckId, pane, agentId, incarnation] = key.split("\u0000");
  return { deckId, pane, agentId, incarnation };
}

/**
 * Issue #2616 — each field's messages, reconciled with the deck's ledger as
 * listings arrive, each by its own request id (review findings R4 and R6, and
 * round 2's B2: a second send never makes the field forget the first). A
 * listing that shows the request whose answer was lost settles "Not
 * confirmed": the deck took it. One that shows a message not delivered puts
 * its exact text back into an empty field; a field holding something newer
 * keeps it, and offers "Restore message" instead. While a send is in flight,
 * or another failed message already waits behind "Restore message", the
 * non-delivery waits its turn rather than replace either. Each non-delivery
 * is handled once, and a message is no longer followed once it is handled
 * and the dispatcher's view has moved past it. The latest delivered or
 * not-delivered outcome a listing shows is kept with its request (round 3,
 * R3-B1), so a failure still waiting for the Restore slot is offered when the
 * slot frees even after the ledger's rolling window has dropped it. A later
 * listing replaces it (round 4, R4-B1): the inbox records a late
 * acknowledgement after MaxDeliver, so a message listed not delivered can be
 * listed delivered next, and then it is neither offered nor shown as Not
 * sent, and an offer already standing for that request is withdrawn.
 *
 * A field of a daemon process the deck's listing no longer names is dropped
 * (audit round 2, N1), and so is every field of a deck the user no longer
 * has (`decks`, when the membership is known). Answers `current` itself when
 * nothing changed.
 */
function reconcileFleetMessages(current: ReadonlyMap<string, FleetMessageEntry>, fleetViews: Readonly<Record<string, FleetViews>> | undefined, decks?: ReadonlySet<string>): ReadonlyMap<string, FleetMessageEntry> {
  let next: Map<string, FleetMessageEntry> | undefined;
  for (const [key, entry] of current) {
    const { deckId, pane, agentId, incarnation } = fleetMessageOwner(key);
    const listedBy = fleetViews?.[deckId]?.incarnation;
    if ((decks !== undefined && !decks.has(deckId)) || (listedBy !== undefined && listedBy !== incarnation)) {
      next ??= new Map(current);
      next.delete(key);
      continue;
    }
    if ((entry.sent === undefined || entry.sent.length === 0) && entry.recoverRequestId === undefined) continue;
    const row = fleetViews?.[deckId]?.dispatchers.find((listed) => listed.dispatcherPaneId === pane && listed.agentId === agentId && (listed.incarnation ?? listedBy ?? "") === incarnation);
    if (row === undefined) continue;
    const revision = row.view?.revision ?? 0;
    let changed = entry;
    /* The offer outlives its followed request once the view moves past it (review round 5, B1), so it is checked against the row's own listing: delivered after all withdraws it, whatever is still followed. */
    if (changed.recoverRequestId !== undefined) {
      const offered = row.deliveries.find((listed) => listed.requestId === changed.recoverRequestId);
      if (offered !== undefined && listedOutcome(offered)?.state === "delivered") {
        const { recover: _recover, recoverRequestId: _id, ...rest } = changed;
        changed = rest;
      }
    }
    if (entry.sent === undefined || entry.sent.length === 0) {
      if (changed !== entry) {
        next ??= new Map(current);
        next.set(key, changed);
      }
      continue;
    }
    const followed: FleetSentMessage[] = [];
    for (const sent of entry.sent) {
      const delivery = row.deliveries.find((listed) => listed.requestId === sent.requestId);
      let now = sent;
      if (delivery !== undefined) {
        /* Listed: the deck took it, so this request's own warning goes (round 3, R3-B2); another request's stays. */
        if (now.unconfirmed === true) {
          const { unconfirmed: _, typed: _typed, forgotten: _forgotten, ...rest } = now;
          now = rest;
        }
        /* The latest definitive outcome is kept with the request, so the ledger's rolling window dropping it later undoes nothing (round 3, R3-B1), while a later listing still corrects it (round 4, R4-B1). */
        const outcome = listedOutcome(delivery);
        if (outcome !== undefined && !sameFleetOutcome(now.outcome, outcome)) now = { ...now, outcome };
      }
      /* Delivered after all (round 4, R4-B1): the offer to restore this same request is withdrawn; what the field holds stays. */
      if (now.outcome?.state === "delivered" && changed.recoverRequestId === now.requestId) {
        const { recover: _recover, recoverRequestId: _id, ...rest } = changed;
        changed = rest;
      }
      if (now.outcome === undefined) {
        followed.push(now);
        continue;
      }
      if (now.outcome.state === "not_delivered" && now.settled !== true && !changed.sending) {
        if (changed.draft === "") {
          changed = { ...changed, draft: now.text };
          now = { ...now, settled: true };
        } else if (changed.draft === now.text) {
          now = { ...now, settled: true };
        } else if (changed.recover === undefined) {
          /* The offer names its request (round 4, R4-B1). Another failure with the same text waits rather than share it: restoring puts that text in the field, which settles it, and a delivery withdrawing this offer leaves it to take the slot. */
          changed = { ...changed, recover: now.text, recoverRequestId: now.requestId };
          now = { ...now, settled: true };
        }
      }
      if (handledMessage(now) && revision > now.revision) continue;
      followed.push(now);
    }
    if (followed.length !== entry.sent.length || followed.some((sent, index) => sent !== entry.sent![index])) changed = { ...changed, sent: followed };
    if (changed !== entry) {
      next ??= new Map(current);
      next.set(key, changed);
    }
  }
  return next ?? current;
}

/**
 * Issue #2616 (PR #2622 review) — every dispatcher's "Message the dispatcher"
 * field (drafts, followed sends and their outcomes, the Restore message
 * offer, the Not confirmed warnings), held by the deck runtime rather than by
 * the overview, so leaving the Dashboard and coming back keeps them, and a
 * listing that arrives meanwhile is reconciled whether or not the overview
 * is drawn: a message that fails while the user is away is offered by
 * Restore message on their return. Nothing here sends anything.
 */
export interface FleetMessageStore {
  subscribe: (listener: () => void) => () => void;
  /** Every field, by {@link fleetMessageKey}: the same map until something changes, for `useSyncExternalStore`. */
  snapshot: () => ReadonlyMap<string, FleetMessageEntry>;
  /** Change one field; an absent field starts empty. */
  update: (key: string, change: (entry: FleetMessageEntry) => FleetMessageEntry) => void;
  /** Reconcile every field with a listing ({@link reconcileFleetMessages}). */
  reconcile: (fleetViews: Readonly<Record<string, FleetViews>> | undefined, decks?: ReadonlySet<string>) => void;
}

export function createFleetMessageStore(): FleetMessageStore {
  let fields: ReadonlyMap<string, FleetMessageEntry> = new Map();
  const listeners = new Set<() => void>();
  const replace = (next: ReadonlyMap<string, FleetMessageEntry>) => {
    if (next === fields) return;
    fields = next;
    for (const listener of [...listeners]) listener();
  };
  return {
    subscribe: (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    snapshot: () => fields,
    update: (key, change) => {
      const next = new Map(fields);
      next.set(key, change(fields.get(key) ?? { draft: "", sending: false }));
      replace(next);
    },
    reconcile: (fleetViews, decks) => replace(reconcileFleetMessages(fields, fleetViews, decks)),
  };
}
