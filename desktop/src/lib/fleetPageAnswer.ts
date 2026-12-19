/*
 * PRD #2737 (PR #2918, round 3) — what a dispatcher does with a page press it took, read from its deck-checked status on
 * every listing: the first stretch it is busy or waits on the user after the delivery, and the moment that stretch ends,
 * when the press is answered for good. The press store records both on each listing (`fleetPresses.reconcile`), whether
 * or not Fleet is drawn, and the frame records them too while it is; the frame reads them to draw the button.
 */
import type { FleetDelivery } from "../types";

/** The dispatcher statuses that are work under way (the daemon's words, `statusWords.ts`). */
const BUSY_STATUSES = new Set(["running", "thinking", "working", "compacting"]);

/** The dispatcher statuses that wait on the user: what a pressed button says, and why in full. */
const BLOCKED_STATUSES: Record<string, { words: string; reason: string }> = {
  waiting_for_input: { words: "The dispatcher is asking you something in its pane", reason: "Delivered: the dispatcher is asking you something in its pane. Answer it there." },
  error: { words: "The dispatcher stopped with an error", reason: "Delivered: the dispatcher stopped with an error. Check its pane." },
};

/** Whether the dispatcher is working now, by its deck-checked status. */
export function fleetDispatcherBusy(status: string): boolean {
  return BUSY_STATUSES.has(status.toLowerCase());
}

/** What the dispatcher waits on the user for, by its deck-checked status; `undefined` when it waits on nothing. */
export function fleetDispatcherBlocked(status: string): { words: string; reason: string } | undefined {
  const key = status.toLowerCase();
  return Object.prototype.hasOwnProperty.call(BLOCKED_STATUSES, key) ? BLOCKED_STATUSES[key] : undefined;
}

/** What a page press must carry for its answer to be followed: the fields of the Fleet view's `FleetPageButtonPress` this reads and writes. */
export interface FleetPageAnswerable {
  requestId: string;
  /** The view (`viewId` and revision) the press was made in. */
  view: string;
  /** The settled stage a listing last showed, kept once the deck's ledger drops the press. */
  settled?: { stage: string };
  /** The dispatcher was seen busy or waiting on the user once the press was delivered. */
  worked?: true;
  /** That stretch ended: the press is answered for good, and never reads working or needs-you again. */
  answered?: true;
}

/** Whether the listing shows the press delivered, or a listing showed it delivered before the ledger dropped it. */
function delivered(press: FleetPageAnswerable, deliveries: readonly FleetDelivery[]): boolean {
  const listed = deliveries.find((delivery) => delivery.requestId === press.requestId);
  if (listed !== undefined) return listed.typedState === "delivered" || (listed.typedState === undefined && listed.state === "delivered");
  return press.settled?.stage === "delivered";
}

/**
 * One listing's word on a page's presses (`status` the dispatcher's, `view` its view now, as `viewId` NUL revision): a
 * delivered press is marked `worked` the first time the dispatcher is seen busy or waiting on the user, and `answered`
 * the first time it is seen otherwise after that. An answered press made in an older view than the one shown is
 * dropped: the newer view is the dispatcher's answer, and nothing is left to draw. Answers `presses` itself when
 * nothing changed. A turn that falls wholly between two listings is not seen.
 */
export function fleetPageAnswers<T extends FleetPageAnswerable>(presses: ReadonlyMap<string, T>, deliveries: readonly FleetDelivery[], status: string, view: string): ReadonlyMap<string, T> {
  const engaged = fleetDispatcherBusy(status) || fleetDispatcherBlocked(status) !== undefined;
  let next: Map<string, T> | undefined;
  for (const [key, press] of presses) {
    let kept: T | undefined = press;
    if (press.answered === true) {
      if (press.view !== view) kept = undefined;
    } else if (delivered(press, deliveries)) {
      if (engaged && press.worked !== true) kept = { ...press, worked: true };
      else if (!engaged && press.worked === true) kept = press.view !== view ? undefined : { ...press, answered: true };
    }
    if (kept === press) continue;
    next ??= new Map(presses);
    if (kept === undefined) next.delete(key);
    else next.set(key, kept);
  }
  return next ?? presses;
}
