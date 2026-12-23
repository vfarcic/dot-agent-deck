/*
 * PRD #2737 (issue #2876, PR #2918 review) — the presses and messages the deck answered it cancelled or could not deliver,
 * and what a listing says of them. The deck cancels a press only while that waits to be typed, so nothing of a cancelled
 * one was sent. A failed one is less than that: its text may have been left in the input box, or handed to the agent
 * before that exited, which is why its words ask the user to check the pane. Neither is taken up again. So a listing
 * that shows one still on its way is older than the answer, however late it arrives, and is read as if it carried the
 * answer. A listing that says anything else of one (delivered, not confirmed) is no older one, and is believed.
 */
import type { FleetDelivery, FleetViews } from "../types";
import { fleetListedWaiting } from "./fleetPageAnswer";

/** How the deck ended a press or message it did not deliver, in its typed state's words. */
export type FleetNotSentState = "cancelled" | "failed";

/** `delivery` as a listing made after the deck's answer (`state`) shows it, with why it failed (`failReason`) when a listing said so: the answer itself does not. */
export function fleetNotSentDelivery(delivery: FleetDelivery, state: FleetNotSentState, failReason = delivery.failReason): FleetDelivery {
  const { waitReason: _reason, failReason: _why, ...rest } = delivery;
  return { ...rest, state: "not_delivered", typedState: state, ...(failReason !== undefined ? { failReason } : {}) };
}

/** What a line of a delivery that ended says ({@link sameFleetOutcome}). */
const OUTCOME_FIELDS = ["state", "sentAt", "detail", "text", "route", "inboxReason", "typedState", "failReason"] as const;
type FleetOutcomeFields = { [Field in (typeof OUTCOME_FIELDS)[number]]?: unknown };

/** Whether two records of one delivery's end say the same on its line: with one field that differs, the later one replaces the other. */
export function sameFleetOutcome(a: FleetOutcomeFields | undefined, b: FleetOutcomeFields): boolean {
  return a !== undefined && OUTCOME_FIELDS.every((field) => a[field] === b[field]);
}

/** The deliveries a listing brought, by the array {@link createFleetNotSent} answered in their place. */
const brought = new WeakMap<readonly FleetDelivery[], readonly FleetDelivery[]>();

/** The deliveries as their listing brought them: the same for as long as no other listing arrives. */
export function fleetListedDeliveries(deliveries: readonly FleetDelivery[]): readonly FleetDelivery[] {
  return brought.get(deliveries) ?? deliveries;
}

type Listings = Readonly<Record<string, FleetViews>>;

/** The answers heard, at most `kept` of them, and the listings as they read with them. */
export function createFleetNotSent(kept: number) {
  const ended = new Map<string, { state: FleetNotSentState; failReason?: string }>();
  /* What each listing last read as, so the same listing is the same object until an answer changes it. */
  const decks = new WeakMap<FleetViews, FleetViews>();
  const all = new WeakMap<Listings, Listings>();
  const deckNow = (views: FleetViews): FleetViews => {
    const before = decks.get(views) ?? views;
    let changed = false;
    /* Why one failed is known from a listing alone, so an older one that arrives behind it does not lose it. */
    for (const { requestId, failReason } of views.dispatchers.flatMap((row) => row.deliveries)) {
      const heard = failReason !== undefined ? ended.get(requestId) : undefined;
      if (heard !== undefined) heard.failReason = failReason;
    }
    const dispatchers = before.dispatchers.map((row) => {
      if (!row.deliveries.some((delivery) => ended.has(delivery.requestId) && fleetListedWaiting(delivery))) return row;
      changed = true;
      const deliveries = row.deliveries.map((delivery) => {
        const heard = ended.get(delivery.requestId);
        return heard !== undefined && fleetListedWaiting(delivery) ? fleetNotSentDelivery(delivery, heard.state, heard.failReason) : delivery;
      });
      brought.set(deliveries, fleetListedDeliveries(row.deliveries));
      return { ...row, deliveries };
    });
    const now = changed ? { ...before, dispatchers } : before;
    decks.set(views, now);
    return now;
  };
  return {
    /** The deck answered that it cancelled `requestId`, or could not deliver it; `failReason` when a listing already said why. */
    hear: (requestId: string, state: FleetNotSentState, failReason?: string) => {
      ended.set(requestId, { state, ...(failReason !== undefined ? { failReason } : {}) });
      for (const oldest of ended.keys()) {
        if (ended.size <= kept) break;
        ended.delete(oldest);
      }
    },
    /** `listings` with every answer heard so far; the same object while none changes it. */
    read: <T extends Listings | undefined>(listings: T): T => {
      if (listings === undefined) return listings;
      const before = all.get(listings) ?? listings;
      const now = Object.fromEntries(Object.entries(listings).map(([deckId, views]) => [deckId, deckNow(views)]));
      const same = Object.entries(now).every(([deckId, views]) => before[deckId] === views);
      const answer = same ? before : now;
      all.set(listings, answer);
      return answer as T;
    },
  };
}
