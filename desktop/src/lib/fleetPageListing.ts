/*
 * PRD #2737 (PR #2918 review) — what one listing of the deck shows of a page's presses, and what is kept of it on each
 * press. The press store (`fleetPresses.reconcile`, on every listing it is given, whether or not Fleet is drawn) and the
 * frame (`FleetPage`, while it is drawn) both record a listing through {@link fleetPageListing}, so a press settled
 * while the user is away reads as it would have with Fleet open.
 */
import type { FleetDelivery } from "../types";
import { fleetListedDelivered, fleetPageAnswers, type FleetPageAnswerable } from "./fleetPageAnswer";
import { DISPLAY_LIMITS, codePointPrefix, displayText } from "./displayText";
import { typedFailWords, typedStatus, typedWaitWords } from "./typedDelivery";

/**
 * PRD #2737 — where a page press is, as the frame draws it on the button pressed: an icon and a colour for each stage,
 * and words on the button only where the user must act (the maintainer's decision of 2026-12-19 on PR #2918).
 */
export type FleetPageStage = "sending" | "waiting" | "needs-you" | "working" | "finished-no-update" | "delivered" | "not-sent" | "not-confirmed";

export interface FleetPagePressStage {
  stage: FleetPageStage;
  /** What the button itself says: empty where its icon and colour say it, and the short reason where the user must act. */
  words: string;
  /** Why, in full: the button's accessible description, and the dock's hover preview. */
  reason: string;
  /** A press the deck took but no longer lists, so nothing can say where it is: the user clears it under the page. */
  forgotten?: true;
  /** A press the dispatcher took (delivered): its stage says what the dispatcher does with it, never that it is still on its way. */
  taken?: true;
}

/** The settled stages: a listing that showed one is remembered once the deck's ledger drops the press. */
const SETTLED_STAGES = new Set<FleetPageStage>(["delivered", "not-sent"]);

/**
 * The wait reasons only the user can clear, which no wait ends: a prompt or dialog in the pane, a draft in its input box,
 * a pane the deck cannot type into, a screen it does not recognise. Every other wait ends on its own (a busy dispatcher,
 * an earlier press, an open paste, a box the deck cannot check yet, which goes to the inbox within two minutes).
 */
const NEEDS_YOU_REASONS = new Set(["agent_not_ready", "input_not_empty", "cannot_type", "screen_not_recognised"]);

/** The first sentence of a stage's words, without its full stop: what fits on a button. */
function firstSentence(words: string): string {
  const end = words.indexOf(". ");
  return (end < 0 ? words : words.slice(0, end)).replace(/\.$/, "");
}

export const FLEET_PAGE_SENDING: FleetPagePressStage = { stage: "sending", words: "", reason: "Sending: waiting for the deck's answer." };
export const FLEET_PAGE_NOT_CONFIRMED: FleetPagePressStage = { stage: "not-confirmed", words: "Not confirmed", reason: "Not confirmed: the deck's answer was lost, so it may have reached the dispatcher. Check its pane before you press again." };
const DELIVERED: FleetPagePressStage = { stage: "delivered", words: "", reason: "Delivered to the dispatcher." };

/** The most characters a button's own words take: a page's button holds a line or two of them. */
const BUTTON_WORDS_MAX = 120;

/**
 * A press that was not sent, for `reason`: the button says why in the reason's first part, up to its first sentence or
 * semicolon, cut when that is long (issue #3007). The whole reason is the button's description, and is in the dock.
 */
function notSentStage(reason: string): FleetPagePressStage {
  const first = firstSentence(reason.split("; ")[0]);
  const { head, cut } = codePointPrefix(first, BUTTON_WORDS_MAX);
  return { stage: "not-sent", words: cut ? `${head.trimEnd()}…` : first, reason };
}

/** `words` with its first letter in capitals: words on a button read as a state, not as part of the button's text. */
function capitalised(words: string): string {
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** A waiting press: needs-you, with its short reason on the button, when only the user can clear the wait; else waiting, with no words. */
function waitingStage(reason: string | undefined): FleetPagePressStage {
  const full = typedWaitWords(reason, "the dispatcher");
  return reason !== undefined && NEEDS_YOU_REASONS.has(reason)
    ? { stage: "needs-you", words: capitalised(firstSentence(full).replace(/^Waiting: /, "")), reason: full }
    : { stage: "waiting", words: "", reason: full };
}

/** What the deck has answered a page press so far. */
export type FleetPagePressAnswer = "sending" | "sent" | "uncertain" | "refused";

/** What the deck answered one press, in the desktop's terms: taken, its answer lost (so it may have been sent), or refused, with why and the deck's code for it when it gave one. */
export interface FleetPressAnswered {
  answer: "sent" | "uncertain" | "refused";
  why?: string;
  code?: string;
  /** Check again heard it, so the deck took the press some time before: `delivered` when it said so too, else `taken`. */
  checked?: "delivered" | "taken";
}

/**
 * What the deck's word that it took a press leaves on the press ({@link FleetPressAnswered} `sent`), for a page's button
 * and a structured one alike. Heard by Check again, one delivered is settled, also when no listing shows it any more; any
 * other is marked `checked`, so a later listing without it reads as the deck having dropped it.
 */
export function fleetPressTaken<T extends FleetPageListable & { sentAt?: number; checked?: true }>(press: T, { checked }: FleetPressAnswered): T {
  return { ...press, answer: "sent", sentAt: Date.now(), ...(checked === "delivered" ? { settled: DELIVERED } : checked === "taken" ? { checked: true as const } : {}) };
}

/** Why a press or message the deck took was not sent after all, from its typed state as Check again heard it; `undefined` for any other state, and for none (an older daemon, or a deck that no longer holds it). */
export function fleetTypedNotSent(typedState: string | undefined): string | undefined {
  if (typedState === "cancelled") return "Not sent: cancelled before anything was typed.";
  return typedState === "failed" ? "Not sent: the deck could not deliver it. Check the dispatcher's pane before you send it again." : undefined;
}

/** Why a press was not sent, as its button says it: the reason given for it, cleaned as the deck's other text is. */
function refusedReason(why: string | undefined): string {
  const shown = displayText(why ?? "", DISPLAY_LIMITS.title).trim();
  if (shown === "") return "Not sent: the deck refused it.";
  return /^(?:Not sent|Nothing was sent)\b/.test(shown) ? shown : `Not sent: ${shown}`;
}

/**
 * The stage a listing shows a press in (`listed`, its delivery there): its typed state as the deck lists it (waiting and
 * why, typing, delivered, not sent and why, not confirmed), or Not sent when it was refused (`refusedWhy`), listed or not.
 * `undefined` when the deck did not refuse it and the listing does not carry it: the listing says nothing of it.
 */
export function fleetPageListedStage(press: Pick<FleetPageListable, "answer" | "refusedWhy">, listed: FleetDelivery | undefined): FleetPagePressStage | undefined {
  if (press.answer === "refused") return notSentStage(refusedReason(press.refusedWhy));
  if (listed !== undefined) {
    /* One rule with `fleetPageAnswers`: a typed state this build does not know reads by its `state`. */
    if (fleetListedDelivered(listed)) return DELIVERED;
    switch (listed.typedState) {
      case "waiting": return waitingStage(listed.waitReason);
      case "typing": return { ...FLEET_PAGE_SENDING, reason: `Sending: ${typedStatus(listed, "the dispatcher")?.text ?? "Typing into its input box…"}` };
      case "failed": return notSentStage(typedFailWords(listed.failReason, "the dispatcher"));
      case "cancelled": return { stage: "not-sent", words: "Not sent: cancelled", reason: "Not sent: cancelled before anything was typed." };
      case "unconfirmed": {
        const text = typedStatus(listed, "the dispatcher")?.text ?? "";
        return text.startsWith("Not confirmed") ? { ...FLEET_PAGE_NOT_CONFIRMED, reason: text } : { ...FLEET_PAGE_NOT_CONFIRMED, reason: "Not confirmed: it was typed into the dispatcher's input box, but the deck could not confirm it was submitted. Check its pane." };
      }
      default: break;
    }
    if (listed.state === "not_delivered") return notSentStage(listed.detail ? refusedReason(listed.detail) : "Not sent.");
    if (listed.state === "uncertain") return FLEET_PAGE_NOT_CONFIRMED;
    if (listed.state === "queued") return { stage: "waiting", words: "", reason: "Waiting in the dispatcher's inbox." };
    /* A state this build does not know, from a newer deck: the press is listed, so it is neither dropped nor settled. It reads as on its way, in the deck's own words where it has some, and its button sends nothing twice. */
    const text = typedStatus(listed, "the dispatcher")?.text;
    return text ? { ...FLEET_PAGE_SENDING, reason: `Sending: ${text}` } : FLEET_PAGE_SENDING;
  }
  return undefined;
}

/** Whether a press may still reach its dispatcher, by its own record: the deck did not refuse it, and no listing showed it delivered or not sent. A dispatcher that stops while one may gives the user a warning about it (`fleetPresses.reconcile`). */
export function fleetPressMayArrive(press: Pick<FleetPageListable, "answer" | "settled">): boolean {
  return press.answer !== "refused" && press.settled === undefined;
}

/** What a page press must carry for a listing to be recorded on it: the fields of the Fleet view's `FleetPageButtonPress` this reads and writes. */
export interface FleetPageListable extends FleetPageAnswerable {
  answer: FleetPagePressAnswer;
  /** Why it was refused (`answer` `refused`), as given: cleaned where it is shown. */
  refusedWhy?: string;
  /** The deck refused it because the dispatcher had already replaced the view it was pressed in, by the refusal's code. */
  viewReplaced?: true;
  /** Whether a listing of the deck has shown the press. */
  listed?: true;
  settled?: FleetPagePressStage;
  /** The view shown when the press was first seen not sent: a later view clears its mark. */
  notSentView?: string;
}

/**
 * The view a press not sent is first seen so in: the one already recorded, else the view shown (`view`). `undefined`
 * while no page can show it: there is no view to draw, or the deck refused the press because the view it was made in was
 * already replaced and that view is still the one shown, so the replacing one, which has to say so, is yet to come.
 */
export function fleetPageNotSentView(press: Pick<FleetPageListable, "notSentView" | "viewReplaced" | "view">, view: string): string | undefined {
  if (press.notSentView !== undefined) return press.notSentView;
  return view === "" || (press.viewReplaced === true && view === press.view) ? undefined : view;
}

/** Whether a press that was not sent is past: the view shown (`view`) is another than the one shown when that was first seen. No view at all clears nothing. */
export function fleetPageNotSentPast(press: Pick<FleetPageListable, "notSentView">, view: string): boolean {
  return view !== "" && press.notSentView !== undefined && press.notSentView !== view;
}

/**
 * One listing recorded on a page's presses (`status` the dispatcher's, `view` its view now, as `viewId` NUL revision).
 * A press the listing carries is marked `listed`, and keeps the stage shown as `settled` when it is a settled one; an
 * unsettled stage is not kept, and takes away a settled one an earlier listing showed. A press the listing does not carry
 * keeps both as they were.
 *
 * A press that was not sent (listed so, last listed so before the deck dropped it, or refused by the deck, which never
 * lists it) records the view shown when that is first seen ({@link fleetPageNotSentView}), and is dropped once another
 * view is shown. The view it was pressed in does not count: the deck fails a waiting typed press because a new view
 * arrived, and that view is the one that says so. A refusal's view is recorded as it arrives (`FleetPage`), and here when
 * no page could show it then.
 *
 * What the dispatcher does with the delivered ones is recorded last ({@link fleetPageAnswers}), which reads `settled` for
 * a press the deck no longer lists. Answers `presses` itself when nothing changed.
 */
export function fleetPageListing<T extends FleetPageListable>(presses: ReadonlyMap<string, T>, deliveries: readonly FleetDelivery[], status: string, view: string): ReadonlyMap<string, T> {
  let next: Map<string, T> | undefined;
  for (const [key, press] of presses) {
    const listed = deliveries.find((delivery) => delivery.requestId === press.requestId);
    const stage = fleetPageListedStage(press, listed);
    let kept = press;
    if (listed !== undefined) {
      const settled = stage !== undefined && SETTLED_STAGES.has(stage.stage) ? { stage: stage.stage, words: stage.words, reason: stage.reason } : undefined;
      if (press.listed !== true || press.settled?.stage !== settled?.stage || press.settled?.words !== settled?.words || press.settled?.reason !== settled?.reason) {
        kept = { ...press, listed: true };
        if (settled !== undefined) kept.settled = settled;
        else delete kept.settled;
      }
    }
    const notSent = (stage ?? kept.settled)?.stage === "not-sent";
    const past = notSent && fleetPageNotSentPast(kept, view);
    const firstSeen = notSent ? fleetPageNotSentView(kept, view) : undefined;
    if (firstSeen !== kept.notSentView && firstSeen !== undefined) kept = { ...kept, notSentView: firstSeen };
    else if (!notSent && kept.notSentView !== undefined) {
      kept = { ...kept };
      delete kept.notSentView;
    }
    if (kept === press && !past) continue;
    next ??= new Map(presses);
    if (past) next.delete(key);
    else next.set(key, kept);
  }
  return fleetPageAnswers(next ?? presses, deliveries, status, view);
}
