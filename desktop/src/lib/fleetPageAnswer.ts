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

/** The typed states this build knows; a listing in any other is read by its `state`. */
const KNOWN_TYPED_STATES = new Set(["waiting", "typing", "delivered", "failed", "cancelled", "unconfirmed"]);

/**
 * Whether a listing shows a press delivered: its typed state says so, or, in a typed state this build does not know (a
 * newer deck's) or none, its `state` does. The Fleet view's `pageListedStageOf` reads Delivered by this same rule.
 */
export function fleetListedDelivered(listed: FleetDelivery): boolean {
  if (listed.typedState === "delivered") return true;
  if (listed.typedState !== undefined && KNOWN_TYPED_STATES.has(listed.typedState)) return false;
  return listed.state === "delivered";
}

/** What a page press must carry for its answer to be followed: the fields of the Fleet view's `FleetPageButtonPress` this reads and writes. */
export interface FleetPageAnswerable {
  requestId: string;
  /** The view (`viewId` and revision) the press was made in. */
  view: string;
  /** When the deck answered that it took the press, in milliseconds since the epoch: the latest of a dispatcher's delivered presses is the one it may be working on. */
  sentAt?: number;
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
  if (listed !== undefined) return fleetListedDelivered(listed);
  return press.settled?.stage === "delivered";
}

/**
 * One listing's word on a page's presses (`status` the dispatcher's, `view` its view now, as `viewId` NUL revision).
 * Only the newest of the delivered presses not yet answered (the one the deck took last, `sentAt`) may become `worked`:
 * an earlier one never seen worked is answered when a later one is delivered, since the dispatcher's next turn is not
 * known to be about it. The newest is marked `worked` the first time the dispatcher is seen busy or waiting on the user,
 * and `answered` the first time it is seen otherwise after that. A delivered press never seen worked is answered too
 * when the dispatcher is seen otherwise with a view newer than the press's own shown: that view answered it unseen. An
 * answered press made in an older view than the one shown is dropped: nothing is left to draw. Answers `presses` itself
 * when nothing changed. A turn that falls wholly between two listings is not seen.
 */
export function fleetPageAnswers<T extends FleetPageAnswerable>(presses: ReadonlyMap<string, T>, deliveries: readonly FleetDelivery[], status: string, view: string): ReadonlyMap<string, T> {
  const engaged = fleetDispatcherBusy(status) || fleetDispatcherBlocked(status) !== undefined;
  let newest: T | undefined;
  for (const press of presses.values()) {
    if (press.answered === true || !delivered(press, deliveries)) continue;
    if (newest === undefined || (press.sentAt ?? -Infinity) >= (newest.sentAt ?? -Infinity)) newest = press;
  }
  let next: Map<string, T> | undefined;
  for (const [key, press] of presses) {
    let kept: T | undefined = press;
    if (press.answered === true) {
      if (press.view !== view) kept = undefined;
    } else if (delivered(press, deliveries)) {
      const answered = press.view !== view ? undefined : { ...press, answered: true as const };
      if (press.worked !== true && press !== newest) kept = answered;
      else if (engaged && press.worked !== true) kept = { ...press, worked: true };
      else if (!engaged && (press.worked === true || press.view !== view)) kept = answered;
    }
    if (kept === press) continue;
    next ??= new Map(presses);
    if (kept === undefined) next.delete(key);
    else next.set(key, kept);
  }
  return next ?? presses;
}
