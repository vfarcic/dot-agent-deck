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

/** `delivery` as a listing made after the deck's answer (`state`) shows it. */
export function fleetNotSentDelivery(delivery: FleetDelivery, state: FleetNotSentState): FleetDelivery {
  const { waitReason: _reason, ...rest } = delivery;
  return { ...rest, state: "not_delivered", typedState: state };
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
  const ended = new Map<string, FleetNotSentState>();
  /* What each listing last read as, so the same listing is the same object until an answer changes it. */
  const decks = new WeakMap<FleetViews, FleetViews>();
  const all = new WeakMap<Listings, Listings>();
  const deckNow = (views: FleetViews): FleetViews => {
    const before = decks.get(views) ?? views;
    let changed = false;
    const dispatchers = before.dispatchers.map((row) => {
      if (!row.deliveries.some((delivery) => ended.has(delivery.requestId) && fleetListedWaiting(delivery))) return row;
      changed = true;
      const deliveries = row.deliveries.map((delivery) => {
        const state = ended.get(delivery.requestId);
        return state !== undefined && fleetListedWaiting(delivery) ? fleetNotSentDelivery(delivery, state) : delivery;
      });
      brought.set(deliveries, fleetListedDeliveries(row.deliveries));
      return { ...row, deliveries };
    });
    const now = changed ? { ...before, dispatchers } : before;
    decks.set(views, now);
    return now;
  };
  return {
    /** The deck answered that it cancelled `requestId`, or could not deliver it. */
    hear: (requestId: string, state: FleetNotSentState) => {
      ended.set(requestId, state);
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
