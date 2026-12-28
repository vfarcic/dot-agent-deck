/*
 * PRD #2737 (PR #2918, round 3) — what a dispatcher does with a page press it took, read from its deck-checked status on
 * every listing: the first stretch it is busy or waits on the user after the delivery, and the moment that stretch ends,
 * when the press is answered for good. Both are recorded with the rest of what a listing shows (`fleetPageListing`), by
 * the press store on each listing, whether or not its Brief is open, and by the frame while it is.
 */
import type { FleetDelivery } from "../types";

/** The dispatcher statuses that are work under way (the daemon's words, `statusWords.ts`). */
const BUSY_STATUSES = new Set(["running", "thinking", "working", "compacting"]);

/** The dispatcher statuses that wait on the user: what a pressed button says, and why in full. */
const BLOCKED_STATUSES: Record<string, { words: string; reason: string }> = {
  waiting_for_input: { words: "The agent is asking you something in its terminal", reason: "Delivered: the agent is asking you something in its terminal. Answer it there." },
  blocked: { words: "The agent is blocked", reason: "Delivered: the agent is blocked. Check its terminal." },
  error: { words: "The agent stopped with an error", reason: "Delivered: the agent stopped with an error. Check its terminal." },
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
 * newer deck's) or none, its `state` does. `fleetPageListedStage` reads Delivered by this same rule.
 */
export function fleetListedDelivered(listed: FleetDelivery): boolean {
  if (listed.typedState === "delivered") return true;
  if (listed.typedState !== undefined && KNOWN_TYPED_STATES.has(listed.typedState)) return false;
  return listed.state === "delivered";
}

/**
 * Whether a listing shows a press still on its way: waiting to be typed, being typed, or, in a typed state this build does
 * not know or none, queued in the dispatcher's inbox.
 */
export function fleetListedWaiting(listed: FleetDelivery): boolean {
  if (listed.typedState === "waiting" || listed.typedState === "typing") return true;
  return (listed.typedState === undefined || !KNOWN_TYPED_STATES.has(listed.typedState)) && listed.state === "queued";
}

/**
 * Whether a listing shows a press the deck could not confirm: typed, or handed to the dispatcher's inbox, and it cannot
 * say whether the dispatcher got it. Only the user can settle one, with "I checked, clear this".
 */
export function fleetListedUnconfirmed(listed: FleetDelivery): boolean {
  if (listed.typedState === "unconfirmed") return true;
  return (listed.typedState === undefined || !KNOWN_TYPED_STATES.has(listed.typedState)) && listed.state === "uncertain";
}

/**
 * Whether what a listing shows may still reach its dispatcher, or may have: on its way, or not confirmed. A `state` this
 * build does not know is neither, so it starts no hold the user could not leave; a press this app made itself stays held
 * in it all the same (`fleetPageListedStage`).
 */
export function fleetListedMayArrive(listed: FleetDelivery): boolean {
  return fleetListedWaiting(listed) || fleetListedUnconfirmed(listed);
}

/** What a page press must carry for its answer to be followed: the fields of the Brief tab's `FleetPageButtonPress` this reads and writes. */
export interface FleetPageAnswerable {
  requestId: string;
  /** The view (`viewId` and revision) the press was made in. */
  view: string;
  /** When the user pressed, in milliseconds since the epoch: the latest of a dispatcher's delivered presses is the one it may be working on. */
  pressedAt?: number;
  /** The view shown when a listing first showed the press delivered, never an empty one: a later view is the dispatcher's answer to it. */
  deliveredView?: string;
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
 * The view a delivered press is answered against: the one shown when it was first seen delivered, or, while none is
 * recorded, `view`. A press first seen delivered while there was no view to draw (`""`) takes the next one shown, unless
 * the dispatcher was seen working on it meanwhile: then it is answered against the view it was pressed in, since the next
 * page may be what that work produced.
 */
export function fleetPageDeliveredView(press: FleetPageAnswerable, view: string): string {
  return press.deliveredView ?? (press.worked === true ? press.view : view);
}

/** Whether the view shown is newer than the one a delivered press is answered against. No view at all (`""`) is not a newer one. */
export function fleetPageDeliveredPast(press: FleetPageAnswerable, view: string): boolean {
  return view !== "" && fleetPageDeliveredView(press, view) !== view;
}

/** Whether `press` was pressed after `other`: by `pressedAt` when both carry one, else `press` comes later in the map and counts as later. */
function pressedLater(press: FleetPageAnswerable, other: FleetPageAnswerable): boolean {
  return press.pressedAt === undefined || other.pressedAt === undefined || press.pressedAt >= other.pressedAt;
}

/**
 * One listing's word on a page's presses (`status` the dispatcher's, `view` its view now, as `viewId` NUL revision).
 * A delivered press records the view shown when it is first seen delivered (`deliveredView`): a view newer than that is
 * the dispatcher's answer to it. On the typed route that is usually the view it was pressed in, since the deck fails a
 * waiting typed press once the view changes; a press handed to the inbox can be delivered in a later view. It is the view
 * at the first listing that shows the press delivered, not at the delivery itself: when the dispatcher's next page comes
 * before any listing does, that page is recorded, so it does not answer the press, and a later busy stretch can mark it.
 * A listing with no view to draw (`view` empty) is never recorded and answers nothing.
 * Only the newest of the delivered presses not yet answered (the one pressed last, `pressedAt`) may become `worked`:
 * an earlier one never seen worked is answered when a later one is delivered, since the dispatcher's next turn is not
 * known to be about it. The newest is marked `worked` the first time the dispatcher is seen busy or waiting on the user,
 * and `answered` the first time it is seen otherwise after that. A delivered press never seen worked is answered too
 * when the dispatcher is seen otherwise with a view newer than its `deliveredView` shown: that view answered it unseen.
 * An answered press whose `deliveredView` is older than the view shown is dropped: nothing is left to draw. Answers
 * `presses` itself when nothing changed. A turn that falls wholly between two listings is not seen.
 */
export function fleetPageAnswers<T extends FleetPageAnswerable>(presses: ReadonlyMap<string, T>, deliveries: readonly FleetDelivery[], status: string, view: string): ReadonlyMap<string, T> {
  const engaged = fleetDispatcherBusy(status) || fleetDispatcherBlocked(status) !== undefined;
  let newest: T | undefined;
  for (const press of presses.values()) {
    if (press.answered === true || !delivered(press, deliveries)) continue;
    if (newest === undefined || pressedLater(press, newest)) newest = press;
  }
  let next: Map<string, T> | undefined;
  for (const [key, press] of presses) {
    let kept: T | undefined = press;
    if (press.answered === true) {
      if (fleetPageDeliveredPast(press, view)) kept = undefined;
      else if (press.deliveredView === undefined && view !== "") kept = { ...press, deliveredView: view };
    } else if (delivered(press, deliveries)) {
      const past = fleetPageDeliveredPast(press, view);
      const seen = press.deliveredView === undefined && view !== "" ? { ...press, deliveredView: fleetPageDeliveredView(press, view) } : press;
      const answered = past ? undefined : { ...seen, answered: true as const };
      if (press.worked !== true && press !== newest) kept = answered;
      else if (engaged && press.worked !== true) kept = { ...seen, worked: true };
      else if (!engaged && (press.worked === true || past)) kept = answered;
      else kept = seen;
    }
    if (kept === press) continue;
    next ??= new Map(presses);
    if (kept === undefined) next.delete(key);
    else next.set(key, kept);
  }
  return next ?? presses;
}
