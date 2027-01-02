import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { BellRing, Check, CircleHelp, Clock, Eye, FlaskConical, GitMerge, Package, Pause, Pin, Play, RefreshCw, SquareTerminal, TriangleAlert, X, type LucideIcon } from "lucide-react";
import { GitMergeIcon, IssueClosedIcon, IssueOpenedIcon, QuestionIcon, type Icon } from "@primer/octicons-react";

import { exactTextString } from "../lib/exactText";
import { cardStatusClass, cardStatusLabel } from "../lib/statusWords";
import { checkedRefLabels, isCommitUrl, openableReference, referenceView } from "../lib/checkedReferences";
import { DISPLAY_LIMITS, clampAfter, clampText, codePointPrefix, displayActivity, displayText, displayTitle, domIdentity, quotedText, sanitizeText } from "../lib/displayText";
import { agentPageNeedsNative, agentPageOwnPress, agentPageSend, type AgentPagePlace, type AgentPageSendCallback } from "../lib/agentPage";
import { appAgentPageNative } from "../lib/agentPageApp";
import { FLEET_LIMITS, FLEET_PREPROCESS_MARGIN, FLEET_TOO_LONG, fleetLeadingCommandProblem, fleetProse, fleetTypedProblem } from "../lib/fleetLimits";
import { FLEET_PAGE_MAX_DECISION, FLEET_PAGE_MAX_TEXT, FLEET_PAGE_PREVIEW, fleetPageButtons, fleetPageMessage, fleetPageChoiceButton, fleetPageOpenTitle, fleetPagePressed, fleetPageSends, fleetPageTarget, fleetPageTargetKey, fleetPageTargetKeyValid, fleetPageTooLarge, isFleetPage, type FleetPageButton, type FleetPageButtonAt, type FleetPageChoice } from "../lib/fleetPage";
import { FLEET_REFUSED_STALE_VIEW, newFleetRequestId } from "../lib/bridge";
import type { FleetForgotten, FleetLostPress } from "../lib/fleetPresses";
import { fleetDispatcherBlocked, fleetDispatcherBusy, fleetListedUnconfirmed, fleetListedWaiting, fleetPageDeliveredPast } from "../lib/fleetPageAnswer";
import { fleetListedDeliveries } from "../lib/fleetNotSent";
import { fleetPressButton, fleetPressHolding, fleetPressOnButton, fleetStructuredKey, type FleetKeptPress, type FleetPressedButton } from "../lib/fleetPressHold";
import { FLEET_PAGE_NOT_CONFIRMED, FLEET_PAGE_SENDING, fleetPageListedStage, fleetPageListing, fleetPageNotSentPast, fleetPageNotSentView, fleetPressTaken, type FleetPagePressAnswer, type FleetPagePressStage, type FleetPageStage, type FleetPressAnswered } from "../lib/fleetPageListing";
import { commandsOnDeck } from "../lib/cliProgram";
import { inboxHandoffUncertainWords, typedRouteWords, typedStatus } from "../lib/typedDelivery";
import { reportRefusal } from "../lib/appControls";
import { linkAnswers, type LinkAnswer } from "../lib/githubLinks";
import type { CheckedRef, FleetDelivery, FleetDispatcher, FleetViewRequestAnswer, FleetViews } from "../types";
import { OVERLAY_LAYER, useNoOverlayAbove } from "../hooks/useInertBackground";
import { AgentPageHost } from "./AgentPageHost";
import { BRIEF_SCROLL_REGION, BriefPageFrame, type FleetPageMarks, type FleetPageReport, type FleetPagesHeld } from "./BriefPageFrame";
import { ExactText, ExactTextNote, IssueLabelChip } from "./ExactText";
import { SendReview } from "./SendReview";
import { Prose } from "./Prose";
import { PullRequestBadge } from "./PullRequestBadge";

/*
 * PRD #2557, PRD #3014 — what the Brief tab of an agent's pane draws: the line
 * the deck writes (who composed the page, when, whether it was asked and has
 * not answered) and the page the agent composed, drawn with the app's own
 * components. The page is the agent's A2UI messages exactly as it sent
 * them; this file only DRAWS them. It draws the catalog's components and
 * nothing else (an unknown type, or a child id that names nothing, draws
 * nothing), every string as text (never markup), and the deck's own facts
 * wherever a DeckRef or AgentRef names a pull request, issue, CI or agent.
 * A page designed in HTML is drawn by `BriefPageFrame`, or by `AgentPageHost`
 * when it runs scripts (PRD #3038). The names here keep
 * the wire's: a "dispatcher" is the agent whose Brief it is, and `fleet` the
 * feature's name on the wire and in what a page may write.
 */

/** The components a view may use: the catalog `dot-agent-deck fleet catalog` prints. */
const FLEET_VIEW_COMPONENTS = [
  "Text", "Column", "Row", "List", "Card", "Divider", "Icon", "Stat", "Chip", "Progress", "Chart", "Board", "Lane", "Timeline",
  "DeckRef", "AgentRef", "ChoicePicker", "TextField", "PromptButton",
  /* Catalog version 2 (issue #2616). */
  "Item",
  /* Catalog version 3 (PRD #2737): a page the dispatcher designs in HTML. */
  "HtmlPage",
  /* Catalog version 4 (PRD #3038): such a page with scripts of its own. */
  "ScriptPage",
] as const;
/**
 * Issue #2616: what the desktop puts in place of a component its catalog does
 * not know (`FLEET_PLACEHOLDER_COMPONENT` in `dto.rs`). The deck's own, not
 * the view's: it is drawn as this sentence and nothing else.
 */
export const FLEET_PLACEHOLDER_COMPONENT = "NeedsNewerApp";
export const FLEET_PLACEHOLDER_TEXT = "This part needs a newer version of the app.";
const KNOWN = new Set<string>([...FLEET_VIEW_COMPONENTS, FLEET_PLACEHOLDER_COMPONENT]);

/** PRD #3014 — whom an open Brief's Refresh asks: the agent as its deck listed it when the Brief was opened, and who hears the deck's answer, `undefined` when it gave none. */
export interface FleetRefreshBy {
  agentId: string;
  incarnation: string | undefined;
  /** Whether this is still the Brief's latest attempt to have a page: an earlier one's answer says nothing. */
  current: () => boolean;
  answered: (answer: FleetViewRequestAnswer | undefined) => void;
}

/** What a press of a view's control or Refresh does, bound by the overview to the deck it is on. */
export interface FleetDeckControls {
  /** The deck these are of: agents of two decks can have one pane and agent id (PRD #3038), and a command is spelled for its machine. */
  deckId?: string;
  /** Ask the dispatcher for a fresh view (Refresh). Answers why not, or `undefined`. */
  refresh: (dispatcher: FleetDispatcher, by?: FleetRefreshBy) => string | undefined;
  /** PRD #3014 — whether the deck said, since this Brief was opened, that it asked the agent for a page and has no answer yet. */
  askedForPage?: boolean;
  /** PRD #3014 — whether no answer can be waited for whatever was asked: the deck is silent or could not be read, the agent has no pane, or the latest attempt failed. */
  pageOutOfReach?: boolean;
  /** PRD #3014 — whether Refresh can ask the agent now, and no asking of this Brief is still unanswered by the deck. */
  canAskForPage?: boolean;
  /**
   * Send a pressed control's exact text to its dispatcher, with what the user
   * chose or typed at each of its placeholders' paths (`values`): the deck
   * fills the button's text with them and sends only when that is `text`.
   * Answers why not, or `undefined`.
   */
  /**
   * `ownButton`: a page press the page keeps by its button and guards itself, so no press of another button of the page
   * holds it (PRD #2737). `heard` is told what the deck answered; it is not called for a press refused before it was sent.
   * `decision`: what a page's press answers, which the deck keeps with it (PRD #3038).
   */
  press: (dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues, requestId?: string, ownButton?: boolean, heard?: (answered: FleetPressAnswered) => void, decision?: string) => Promise<string | undefined>;
  /**
   * PRD #2737 — where a press is in the deck's answer by its own request id:
   * awaiting it (`sending`), or its answer was lost (`uncertain`). `undefined`
   * once neither: answered, refused, or its warning cleared.
   */
  pressPhaseFor?: (dispatcher: FleetDispatcher, requestId: string) => "sending" | "uncertain" | undefined;
  /** PRD #2737 — open a deck target a dispatcher's page names (`agent:<agent id>`, `pr:<number>`, `issue:<number>`), from the deck's own checked fact for it: the agent's pane, or the issue or pull request in the user's browser. Answers why not, or `undefined`. */
  openTarget?: (dispatcher: FleetDispatcher, target: string) => LinkAnswer;
  /** PRD #2737 — each button of a dispatcher's page and its latest press, as the frame last kept them: they outlive the overview, so a press that may still reach the dispatcher keeps its mark and its button sends nothing twice. */
  pageButtonsFor?: (dispatcher: FleetDispatcher, componentId: string) => ReadonlyMap<string, FleetPageButtonPress> | undefined;
  keepPageButtons?: (dispatcher: FleetDispatcher, componentId: string, buttons: ReadonlyMap<string, FleetPageButtonPress>) => void;
  /**
   * PRD #2737 (issue #2876) — the dispatcher's kept presses, of every page and structured button, each with where it is
   * now: what may still reach the dispatcher holds the buttons that send its text, whatever view is shown by then.
   */
  keptPressesFor?: (dispatcher: FleetDispatcher) => readonly FleetKeptPressStage[];
  /** The user checked a kept press and clears it ("I checked, clear this"): it holds no button any more, also while the deck still lists it. Sends nothing. */
  clearKeptPress?: (requestId: string) => void;
  /** Whether the user let go of a press that way, or pressed its text again: a line that it is not confirmed is drawn no more. */
  pressCleared?: (requestId: string) => boolean;
  /** The kept press that holds a structured view's button now sending `text`, if any. */
  pressHeldFor?: (dispatcher: FleetDispatcher, sourceComponentId: string, text: string) => FleetKeptPressStage | undefined;
  /** The view (`viewId` and revision) the deck's last listing showed for a page with presses kept, whether or not Brief was drawn. */
  pageViewFor?: (dispatcher: FleetDispatcher, componentId: string) => string | undefined;
  /** Why the last Refresh of this dispatcher did not ask it, until dismissed or a Refresh asks it. Its own, never those of another agent or daemon process in its pane. */
  noticeFor?: (dispatcher: FleetDispatcher) => string | undefined;
  dismissNotice?: (dispatcher: FleetDispatcher) => void;
  /**
   * Check again, after a press of the control was not confirmed: the deck is
   * asked what it answered that press's request id, and nothing is sent,
   * whatever it answers (issue #2620, review D1). Answers why not, or
   * `undefined`. `heard` is told what the deck answered about the press: not
   * called when it was not asked, and `uncertain` when it cannot say.
   */
  sendAgain?: (dispatcher: FleetDispatcher, sourceComponentId: string, requestId?: string, heard?: (answered: FleetPressAnswered) => void) => Promise<string | undefined>;
  /**
   * Issue #2620 (review D1) — Press again, after the deck could not account
   * for the control's unconfirmed press: exactly the text and values that
   * press sent, as a new press with a new request id, which the dispatcher
   * may get twice. The user's deliberate choice. Answers why not, or
   * `undefined`.
   */
  pressAgain?: (dispatcher: FleetDispatcher, sourceComponentId: string, requestId?: string) => Promise<string | undefined>;
  /** Issue #2620, PRD #2737 — the presses not confirmed when their dispatcher stopped (the deck restarted, another agent took its pane, or it was closed): each may or may not have reached it (review D6). */
  restartLost?: () => readonly FleetLostPress[];
  /** Issue #2620 — the user checked one of {@link restartLost}: it goes. Sends nothing. */
  dismissRestartLost?: (requestId: string) => void;
  /**
   * PRD #2737 (PR #2759 review) — whether the user dismissed the kept outcome
   * of an earlier press of a dispatcher's page that was not sent, by its
   * request id, and the dismissal itself, which sends nothing. One not
   * confirmed is let go of with {@link clearKeptPress}, so no line goes while
   * its press still holds a button.
   */
  pageReceiptDismissed?: (dispatcher: FleetDispatcher, requestId: string) => boolean;
  dismissPageReceipt?: (dispatcher: FleetDispatcher, requestId: string) => void;
  /**
   * Issue #2620 (review D6) — Press again on a press of {@link restartLost}:
   * the control of the view now shown that has exactly its text, pressed with
   * `values` as a new press with a new request id, which the dispatcher may
   * get twice. The user's deliberate choice. Its warning goes once the press
   * leaves. `viaPage` presses a page's own button, so that button is marked
   * and held as by any other press of it. Answers why not, or `undefined`.
   */
  pressRestartLost?: (dispatcher: FleetDispatcher, requestId: string, sourceComponentId: string, text: string, values: FleetControlValues, viaPage?: FleetPressText) => Promise<string | undefined>;
  /**
   * The user checked and clears the control's unconfirmed presses ("I checked,
   * clear this"): nothing is sent and the warning goes. The button can be
   * pressed afresh unless a press of it was confirmed sent, which keeps it
   * pressed until the dispatcher's next view. Answers why not, or `undefined`.
   * PRD #2737 — with `requestId`, only that press: a page's buttons are
   * independent, so each of its unconfirmed presses is cleared on its own.
   * So do Check again and Press again with `requestId`.
   */
  dismissUncertain?: (dispatcher: FleetDispatcher, sourceComponentId: string, requestId?: string) => string | undefined;
  /**
   * Issue #2620 — Cancel a press the deck has not typed yet (its delivery's
   * typed state is `waiting`): nothing of it is sent. Answers why not, or
   * `undefined`.
   */
  cancelPress?: (delivery: FleetDelivery) => Promise<string | undefined>;
  /** Whether a control's presses in the view shown are awaiting an answer or unconfirmed; `undefined` when neither. */
  pressStateFor?: (dispatcher: FleetDispatcher, sourceComponentId: string) => FleetPressState | undefined;
  /** Why the control's latest press was not sent, until its next press starts. */
  lineFor?: (dispatcher: FleetDispatcher, sourceComponentId: string) => string | undefined;
  /**
   * Issue #2616 — whether the control was pressed in the view shown and the
   * deck took the press (`pressed`), or another control of the same decision
   * was (`held`). Either keeps it disabled until the dispatcher sends a newer
   * view; a press the listing shows not delivered holds nothing.
   */
  decisionFor?: (dispatcher: FleetDispatcher, sourceComponentId: string) => FleetDecisionState | undefined;
  /**
   * Issue #2616 (PR #2622 review) — the non-delivery a listing once showed for
   * the control's latest taken press, kept after the deck's ledger drops it:
   * its receipt still says Not sent and why.
   */
  retainedFailureFor?: (dispatcher: FleetDispatcher, sourceComponentId: string) => FleetDelivery | undefined;
  /** Issue #2616 — open what a checked DeckRef or AgentRef names: the issue, pull request or CI page in the user's browser, or the agent's pane. Why not is the dispatcher's notice (`noticeFor`). */
  openReference?: (dispatcher: FleetDispatcher, componentId: string) => void;
  /** Issue #2616 — whether an Item's details are shown. */
  itemExpanded?: (dispatcher: FleetDispatcher, itemId: string) => boolean;
  /** Issue #2616 — show or hide an Item's details. Answers why not, or `undefined`. */
  toggleItem?: (dispatcher: FleetDispatcher, itemId: string) => string | undefined;
  /** PRD #3014 — set while the agent waits for the user in its terminal: goes there. The progress area then says so, once something of this page was pressed. */
  openTerminal?: () => void;
  /** PRD #2737 — open the web page a button of a dispatcher's page names in the user's browser (`http` and `https` only). Answers why not, or `undefined`. */
  openWebPage?: (url: string) => Promise<string | undefined>;
}

/** Issue #2616 — a control's decision in the view shown: it was pressed, or another control of its decision was. */
export interface FleetDecisionState {
  pressed: boolean;
  held: boolean;
  /**
   * PR #2622 review — `held` only because another control of the decision
   * has a press in flight or not confirmed, none taken: it works again once
   * that press is refused, shown not delivered or cleared by the user.
   */
  waiting?: boolean;
}

/**
 * Issue #2620 (review D1) — what a press says once Check again asked the deck
 * and it could not say whether it was sent: what to check, and that Press
 * again sends it as a new one.
 */
export function fleetForgottenWords(forgotten: FleetForgotten): string {
  const why = forgotten === "restarted"
    ? "the deck restarted since, so it can't say whether this was sent"
    : forgotten === "unsupported"
      ? "this deck's daemon can't be asked about it, and Brief does not list it"
      : "the deck has no record of it: it never reached the deck, or the deck no longer remembers it";
  return `Still not confirmed: ${why}. Check the agent's terminal. Press again sends it as a new press, which the agent may then get twice; “I checked, clear this” clears this warning and sends nothing.`;
}

/**
 * Compatibility: the `sourceComponentId` of a message an older desktop sent
 * from its Fleet view (`MESSAGE_SOURCE_ID` in `src/fleet_view.rs`), which this
 * one no longer sends. The deck still lists such a delivery, and refuses the
 * id as a component id, so it never names a control: nothing here draws it.
 */
export const FLEET_MESSAGE_SOURCE_ID = "fleet-view-message";

/** Issue #2616 — what a press says when it would contradict a decision already taken in the view shown. */
export function fleetDecisionTaken(text: string): string {
  return `Nothing was sent: this decision was already pressed (${quotedText(text)} is part of it). Its buttons work again when the agent sends an updated view.`;
}

/** PR #2622 review — what a press of a control says while another choice of its decision waits for the deck's answer, or was not confirmed. */
export function fleetDecisionWaiting(text: string): string {
  return `Nothing was sent: another choice of this decision (${quotedText(text)} is part of it) is still waiting to be confirmed, and the agent may get it. Its buttons work again if that press turns out not sent, or once you check and choose “I checked, clear this”.`;
}

/** A control's presses in the view shown: one awaits its answer (`sending`), or one's answer did not arrive (`uncertain`). */
export interface FleetPressState {
  sending: boolean;
  /** PRD #2737 — exactly the text of the press in flight, which a page's progress shows. */
  sendingText?: string;
  uncertain: boolean;
  /** Exactly the text the latest unconfirmed press sent: what its Check again sends. */
  uncertainText?: string;
  /** Issue #2620 — that press went the typed way: Check again settles it, and it offers no "I checked, clear this" while the deck can answer for it. */
  typed?: boolean;
  /** Issue #2620 (review D1) — Check again asked the deck, and it could not say whether that press was sent. */
  forgotten?: FleetForgotten;
  /** PRD #2737 — every unconfirmed press of the control, oldest first: a page answers for each on its own. */
  uncertainPresses?: readonly FleetUncertainPress[];
}

/** PRD #2737 — one unconfirmed press: its request id, exactly its text, and what the deck could say of it. */
export interface FleetUncertainPress {
  requestId: string;
  text: string;
  typed?: boolean;
  forgotten?: FleetForgotten;
}

/**
 * What a control says when a press's answer did not arrive (none came in
 * time, or the connection broke after it was sent): it was not refused, and
 * the deck may have sent it (rounds 11, 13, 14 and 15 of the 2026-11-28
 * review). Its button stays disabled for this view. When that press, or a
 * later press of the same text, is confirmed sent, the warning goes and the
 * button counts as pressed: it and the rest of its decision stay held until
 * the dispatcher's next view. The user's {@link FLEET_DISMISS_UNCERTAIN}
 * clears the warning and sends nothing. Send again sends that press's own
 * text as a new press, which may arrive twice. No timer clears it.
 */
export const FLEET_CONTROL_UNCERTAIN = "Not confirmed: the deck's answer did not arrive, so this may have been sent. If it was, it shows below as sent and the button stays pressed until the agent sends an updated view. Check again asks the deck about this same press and sends nothing. If you checked and want to press the button afresh, choose “I checked, clear this”: it clears this warning and sends nothing.";

/** Issue #2620 — the same for a press that went the typed way: Check again settles it. */
export const FLEET_CONTROL_UNCERTAIN_TYPED = "Not confirmed: the deck's answer did not arrive, so this may have been sent. If it was, it shows below as sent and the button stays pressed until the agent sends an updated view. Check again asks the deck about this same press and sends nothing.";

/** PRD #3038 — what a page with scripts hears of either: it can show no more than this, and the whole of it is under the page. */
const FLEET_PAGE_UNCERTAIN_TOLD = "Not confirmed: this may have been sent. See the note under this page.";

/** Issue #2620 — the label of the Check again an unconfirmed press offers: it asks the deck about that same press by its request id and sends nothing (review D1). What follows it is the text the press sent. */
const FLEET_SEND_AGAIN = "Check again";
/** Issue #2620 (review D1) — the label of the Press again a press the deck could not account for offers: a new press of the same text. */
const FLEET_PRESS_AGAIN = "Press again";
/** The label of the dismissal an unconfirmed press offers: the user checked, and wants the button back without sending. */
const FLEET_DISMISS_UNCERTAIN = "I checked, clear this";

/** What pressing a button says while its last press is unconfirmed: nothing is sent, and how to ask the deck about it. */
export function fleetPressUncertain(text: string): string {
  return `Nothing was sent: the last press of ${quotedText(text)} was not confirmed, so it may have been sent. If it was, it shows under the button as sent. To ask the deck about it, press Check again: that sends nothing.`;
}

/** What a control sends besides its text: the value at each placeholder's path. */
export type FleetControlValues = Record<string, string | string[]>;

/** The text of a PromptButton a view shows, as its dispatcher and component id name it. */
interface FleetControlOnScreen {
  dispatcher: FleetDispatcher;
  sourceComponentId: string;
  /** The finished text, placeholders filled; `undefined` while one is empty (the button is disabled). */
  text: string | undefined;
  /** The values that text was filled with, by path. */
  values: FleetControlValues;
  /**
   * The button's text was longer than Brief draws, so `text` is its start
   * (round 7 of the 2026-11-28 review, S2). A view the deck accepts never has one.
   */
  cut: boolean;
  /** Issue #2616 (PR #2622 review) — it is inside an Item's details that are closed, so it is not drawn. */
  hidden?: boolean;
}

/** Issue #2616 (PR #2622 review) — whether an Item's details are open, as the Brief draws them. */
type FleetItemOpen = (dispatcher: FleetDispatcher, itemId: string) => boolean;

/**
 * Issue #2616 (PR #2622 review) — whether `id` is drawn inside the details of
 * an Item whose details are closed, at any depth: it is in the page but not
 * shown, so nothing acts on it and it never makes a shown one ambiguous.
 * Without `open` nothing is hidden.
 */
function behindClosedDetails(view: ParsedView, id: string, open: ((itemId: string) => boolean) | undefined): boolean {
  if (open === undefined) return false;
  let steps = 0;
  let from = id;
  for (let at = view.parentOf.get(id); at !== undefined && steps <= FLEET_LIMITS.depth + 1; from = at, at = view.parentOf.get(at), steps += 1) {
    const node = view.byId.get(at);
    if (node === undefined) return false;
    if (node.component === "Item" && !open(at) && itemParts(view, node).details.includes(from)) return true;
  }
  return false;
}

/** `{ hidden: true }` for an entry {@link behindClosedDetails}, else nothing. */
const hiddenFlag = (view: ParsedView, id: string, dispatcher: FleetDispatcher, open: FleetItemOpen | undefined): { hidden?: true } => (behindClosedDetails(view, id, open && ((itemId) => open(dispatcher, itemId))) ? { hidden: true } : {});

type Component = Record<string, unknown> & { id: string; component: string };

const ICONS: Record<string, LucideIcon> = {
  bell: BellRing, alert: TriangleAlert, check: Check, clock: Clock, merge: GitMerge, pause: Pause, question: CircleHelp,
  terminal: SquareTerminal, flask: FlaskConical, package: Package, eye: Eye, pin: Pin, play: Play, x: X,
};
const ISSUE_ICON: Record<string, Icon> = { open: IssueOpenedIcon, closed: IssueClosedIcon, merged: GitMergeIcon };
const TONES = new Set(["default", "muted", "info", "attention", "danger", "ok"]);
const VERDICT_WORDS: Record<string, { text: string; tone: string }> = {
  merged: { text: "merged", tone: "ok" },
  closed: { text: "closed", tone: "muted" },
  draft: { text: "draft", tone: "muted" },
  conflicts: { text: "conflicts with main", tone: "danger" },
  ci_failing: { text: "CI failing", tone: "danger" },
  changes_requested: { text: "changes requested", tone: "danger" },
  ci_running: { text: "CI running", tone: "info" },
  needs_person: { text: "needs a person", tone: "attention" },
  needs_review: { text: "needs review", tone: "attention" },
  ready_to_merge: { text: "ready to merge", tone: "ok" },
};
const MAIN_CI_WORDS: Record<string, { text: string; tone: string }> = {
  passing: { text: "passing", tone: "ok" },
  failing: { text: "failing", tone: "danger" },
  running: { text: "running", tone: "info" },
  none: { text: "no checks", tone: "muted" },
};
const DELIVERY_WORDS: Record<string, string> = {
  queued: "queued in the agent's inbox",
  delivered: "delivered",
  uncertain: "delivery uncertain",
  not_delivered: "not delivered",
};

/**
 * A record's own entry at `key`, or `undefined` (review of 2026-11-28,
 * finding 1): a view's ids and the deck's words are untrusted text, and a
 * plain object answers `__proto__`, `constructor` or `toString` with what
 * every object inherits rather than "absent". Every keyed lookup of such
 * text goes through this or a `Map`.
 */
function own<T>(record: Readonly<Record<string, T>> | undefined, key: string): T | undefined {
  return record !== undefined && record !== null && Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
}

const str = (value: unknown): string => (typeof value === "string" ? value : typeof value === "number" || typeof value === "boolean" ? String(value) : "");
/** The first `max` entries of a list the view gives, or none when it is not a list (review finding 8: every list the renderer walks is bounded). */
const bounded = (value: unknown, max: number): unknown[] => (Array.isArray(value) ? value.slice(0, max) : []);
const ids = (value: unknown, max: number = FLEET_LIMITS.children): string[] => bounded(value, max).filter((child): child is string => typeof child === "string");
const tone = (value: unknown): string => `tone-${TONES.has(str(value)) ? str(value) : "default"}`;
const oneOf = (value: unknown, allowed: readonly string[], fallback: string): string => (allowed.includes(str(value)) ? str(value) : fallback);
/**
 * A bounded run of the dispatcher's text, on one line: sanitised as
 * {@link displayText} does, but the sanitiser reads only the first `limit`
 * characters and a margin ({@link clampAfter}; round 6 of the 2026-11-28
 * review, item 1), so a malformed multi-megabyte label costs its bound.
 */
const words = (value: unknown, limit: number = DISPLAY_LIMITS.message): string => clampAfter(str(value), limit, sanitizeText, FLEET_PREPROCESS_MARGIN);
/**
 * The dispatcher's prose as the catalog allows it (review finding 6): up to
 * `limit` characters — the catalog's own bound, so a valid view is never cut
 * — with its line breaks and tabs kept (round 4: `git\tstatus` is not
 * `gitstatus`) and the joiners of an emoji or a word drawn as themselves;
 * only what the fleet character policy refuses is dropped ({@link fleetProse}).
 * The policy pass reads only the first `limit` characters and
 * {@link FLEET_PREPROCESS_MARGIN} more (round 6 of the 2026-11-28 review,
 * item 1): its one-character lookaround still sees past every character that
 * can be drawn, a malformed 2 MiB Text costs no more than a valid one, and
 * a text cut before the pass still ends in the elision marker.
 */
const prose = (value: unknown, limit: number): string => clampAfter(str(value), limit, fleetProse, FLEET_PREPROCESS_MARGIN);
/**
 * A PromptButton's text as the view gives it, to the catalog's bound: what
 * the button draws and what a press sends are filled from this one copy.
 * `cut` says the text was longer, as a flag rather than only the drawn `…`
 * (round 7 of the 2026-11-28 review, S2).
 */
const promptTemplate = (node: Component): { template: string; cut: boolean } => {
  const { head, cut } = codePointPrefix(str(node.text), FLEET_LIMITS.text);
  return { template: cut ? `${head}…` : head, cut };
};

/** `HH:MM` on this machine's clock, 24-hour; empty for a time that cannot be read. */
function fleetClock(iso: string | null | undefined): string {
  if (!iso) return "";
  const at = new Date(iso);
  return Number.isNaN(at.getTime()) ? "" : at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

/** "a, b and c", as a PromptButton fills a list into its text. */
function joined(value: unknown): string {
  const list = Array.isArray(value) ? bounded(value, FLEET_LIMITS.options).map(str).filter((entry) => entry !== "") : str(value) === "" ? [] : [str(value)];
  return list.length <= 1 ? (list[0] ?? "") : `${list.slice(0, -1).join(", ")} and ${list[list.length - 1]}`;
}

/** The longest placeholder path, the daemon's `MAX_PATH_CHARS` (`src/fleet_view.rs`). */
const MAX_PATH_CHARS = 64;

/** Whether `path` is a placeholder path as the daemon's `valid_path` reads one: `/` then letters, digits, `-`, `_` and single `/`s, at most {@link MAX_PATH_CHARS}. */
function validPath(path: string): boolean {
  return path.length > 1 && path.length <= MAX_PATH_CHARS && path.startsWith("/") && !path.endsWith("/") && !path.includes("//") && /^[A-Za-z0-9_/-]+$/.test(path.slice(1));
}

/**
 * A PromptButton's `{/path}` placeholders, in order, read exactly as the
 * daemon's `template_segments` reads them (`src/fleet_view.rs`): from each
 * `{/` to the first `}` after it, a placeholder only when the path between
 * is valid, and literal text otherwise — so `{/tmp/a.log}` is text the
 * button sends as it is, not a placeholder nothing can fill (round 10 of the
 * 2026-11-28 review). Both sides are checked against
 * `tests/fixtures/fleet_view/placeholders.json`.
 */
function placeholderRuns(template: string): { index: number; end: number; path: string }[] {
  const runs: { index: number; end: number; path: string }[] = [];
  for (let from = 0; ;) {
    const open = template.indexOf("{/", from);
    if (open < 0) break;
    const close = template.indexOf("}", open);
    if (close < 0) break;
    const path = template.slice(open + 1, close);
    if (validPath(path)) runs.push({ index: open, end: close + 1, path });
    from = close + 1;
  }
  return runs;
}

/** The paths of a PromptButton's placeholders, in order, as the daemon's `placeholders` lists them. */
export function fleetPlaceholders(template: string): string[] {
  return placeholderRuns(template).map((run) => run.path);
}

/** Code points in `value`, counted no further than `cap + 1`: a multi-megabyte value costs its cap. */
function codePointsUpTo(value: string, cap: number): number {
  /* Every code point is one or two UTF-16 units. */
  if (value.length > 2 * cap + 1) return cap + 1;
  let count = 0;
  for (let at = 0; at < value.length && count <= cap; at += (value.codePointAt(at) ?? 0) > 0xffff ? 2 : 1) count += 1;
  return count;
}

/**
 * A PromptButton's template with its placeholders filled, an empty value
 * written as `emptyAs` (round 9 of the 2026-11-28 review, S3). The filled
 * length is added up first, from the template's own text and each value's
 * length once per placeholder that uses it, and only a text a control may
 * send is built whole: a template that repeats a placeholder 500 times never
 * expands a pasted 2 MiB value 500 times, nor a 4000-character one into two
 * million. A longer fill is `tooLong`, and its `text` is only as much as a
 * drawing of it shows ({@link clampText} to `sentText` then marks the cut);
 * it is never sent.
 */
function fillTemplate(template: string, values: ReadonlyMap<string, unknown>, emptyAs: string): { text: string; tooLong: boolean; missing: boolean } {
  const limit = FLEET_LIMITS.sentText;
  /* Each path is filled once, however many placeholders repeat it. */
  const filled = new Map<string, { value: string; length: number; empty: boolean }>();
  const pieces: { value: string }[] = [];
  let missing = false;
  let length = 0;
  let last = 0;
  const add = (piece: { value: string; length: number }) => {
    pieces.push(piece);
    length = Math.min(length + piece.length, limit + 1);
  };
  for (const run of placeholderRuns(template)) {
    const literal = template.slice(last, run.index);
    add({ value: literal, length: codePointsUpTo(literal, limit) });
    const path = run.path;
    let piece = filled.get(path);
    if (piece === undefined) {
      const value = joined(values.get(path));
      piece = { value: value || emptyAs, length: codePointsUpTo(value || emptyAs, limit), empty: value === "" };
      filled.set(path, piece);
    }
    if (piece.empty) missing = true;
    add(piece);
    last = run.end;
  }
  const tail = template.slice(last);
  add({ value: tail, length: codePointsUpTo(tail, limit) });
  const tooLong = length > limit;
  if (!tooLong) return { text: pieces.map((piece) => piece.value).join(""), tooLong, missing };
  /* Past what a control sends: only as many units as `limit + 1` code points can take, which is all a drawing of it reads. */
  const budget = 2 * limit + 2;
  let shown = "";
  for (const { value } of pieces) {
    if (shown.length >= budget) break;
    shown += value.slice(0, budget - shown.length);
  }
  return { text: shown, tooLong, missing };
}

/**
 * Why a PromptButton's finished text cannot be sent, or `undefined` when it
 * can (review of 2026-11-28, blocker 1): it has a character that shows
 * nothing or reorders the text — typed or pasted into a TextField, or in the
 * label of a view from a daemon that let one through — or is longer than a
 * control may send, which is known before the text is built (round 9, S3).
 * The button then stays disabled and shows the text with every such
 * character as a marker; nothing is stripped from what it sends.
 *
 * With `typed` (the daemon advertises `typed-presses`, so the press is typed
 * into the dispatcher's input box), a text that would start with `/`, `!` or
 * `#` cannot be sent either ({@link fleetLeadingCommandProblem}; issue #2620,
 * decision 4). Without it the press is posted to the dispatcher's inbox,
 * framed as a message, where no leader runs anything, so the button works as
 * it did before (PR #2639 review).
 */
export function fleetPromptProblem(template: string, values: ReadonlyMap<string, unknown>, typed = false): string | undefined {
  const { text, tooLong } = fillTemplate(template, values, "");
  return tooLong ? FLEET_TOO_LONG : fleetTypedProblem(text, true) ?? (typed ? fleetLeadingCommandProblem(text) : undefined);
}

/**
 * A PromptButton's text with its `{/path}` placeholders filled, or
 * `undefined` while one it needs is empty or the text cannot be sent as it
 * shows ({@link fleetPromptProblem}, with the same `typed`).
 */
export function fleetPromptText(template: string, values: ReadonlyMap<string, unknown>, typed = false): string | undefined {
  const { text, tooLong, missing } = fillTemplate(template, values, "");
  return missing || tooLong || fleetTypedProblem(text, true) !== undefined || (typed && fleetLeadingCommandProblem(text) !== undefined) ? undefined : text;
}

/** The value at each of a PromptButton's placeholder paths, as the deck checks the text against them. */
export function fleetPromptValues(template: string, values: ReadonlyMap<string, unknown>): FleetControlValues {
  const out: FleetControlValues = {};
  for (const path of fleetPlaceholders(template)) {
    const value = values.get(path);
    if (Array.isArray(value)) out[path] = bounded(value, FLEET_LIMITS.options).map(str).filter((entry) => entry !== "");
    else if (str(value) !== "") out[path] = str(value);
  }
  return out;
}

/** The text a still-incomplete PromptButton shows: its placeholders as an ellipsis, built no longer than a drawing of it reads. */
function pendingText(template: string, values: ReadonlyMap<string, unknown>): string {
  return fillTemplate(template, values, "…").text;
}

/**
 * The containers whose children are drawn, and which children each draws:
 * the renderer's own rules (round 4 of the 2026-11-28 review, finding B), so
 * the admitted tree holds exactly what {@link Node} draws. A Text, a button
 * or any other leaf draws no children whatever its `children` says, and a
 * Board draws only Lanes.
 */
const CONTAINERS = new Set(["Column", "Row", "List", "Card", "Board", "Lane"]);
function drawsChild(parent: Component, child: Component): boolean {
  if (parent.component === "Board") return child.component === "Lane";
  /* Issue #2616 — an Item draws its reference only when it is a DeckRef or AgentRef, and only PromptButtons as its actions. */
  if (parent.component === "Item") {
    if (child.id === str(parent.reference)) return child.component === "DeckRef" || child.component === "AgentRef";
    if (ids(parent.actions).includes(child.id)) return child.component === "PromptButton";
  }
  return true;
}

/** The ids a component draws under it, in order: a container's `children`; an Item's reference, actions and details (issue #2616). */
function namedChildren(node: Component): string[] {
  if (node.component === "Item") return [str(node.reference), ...ids(node.actions), ...ids(node.details)].filter((id) => id !== "");
  return CONTAINERS.has(node.component) ? ids(node.children) : [];
}

/**
 * The parsed view: its components by id, its data model's starting values,
 * the one admitted tree that is drawn, and the components drawn, in the order
 * they are drawn.
 */
export interface ParsedView {
  byId: Map<string, Component>;
  data: Map<string, unknown>;
  /**
   * The parent each drawn component is drawn under: its first parent on a
   * breadth-first walk from `root`. A view is a tree and the deck refuses one
   * that is not, but the drawing does not rely on that: a component a second
   * parent also names is drawn only under the first.
   */
  parentOf: Map<string, string>;
  /**
   * The admitted tree (round 4 of the 2026-11-28 review, findings 8 and B):
   * each drawn container's children, each id at most once in the whole tree,
   * in the order the view first names them, and only children the container
   * draws (a Board's Lanes; nothing under a leaf). Drawing and the
   * controls on screen both walk this and nothing else, so a child named twice
   * is drawn once and a control the renderer does not draw is never pressed.
   */
  childrenOf: Map<string, string[]>;
  /**
   * Every component drawn, `root` first, in the order the view draws them (a
   * depth-first walk of {@link childrenOf}). Computed once, iteratively,
   * before anything is drawn, and bounded (review finding 8): at most
   * `FLEET_LIMITS.components` components, none deeper than
   * `FLEET_LIMITS.depth` below `root`, and the walk itself stops at that
   * budget. The controls on screen are found in this list, so a press reaches
   * exactly what is drawn.
   */
  drawn: string[];
  /** Whether part of the view was left out to stay within those bounds; Brief says so under the view. */
  cut: boolean;
}

/**
 * Read a dispatcher's messages; a message or component this build does not
 * know adds nothing. Bounded whatever it is given (review finding 8): at most
 * `FLEET_LIMITS.messages` messages and `FLEET_LIMITS.components` components
 * are read, and the drawn tree is built once, without recursion, within the
 * same component budget and `FLEET_LIMITS.depth`.
 */
export function parseFleetView(messages: readonly unknown[] | undefined): ParsedView {
  const byId = new Map<string, Component>();
  const data = new Map<string, unknown>();
  let cut = (messages?.length ?? 0) > FLEET_LIMITS.messages;
  let read = 0;
  for (const message of bounded(messages, FLEET_LIMITS.messages)) {
    if (typeof message !== "object" || message === null) continue;
    const record = message as Record<string, unknown>;
    const update = record.updateComponents as { components?: unknown } | undefined;
    if (update && Array.isArray(update.components)) {
      for (const component of update.components) {
        if (read >= FLEET_LIMITS.components) {
          cut = true;
          break;
        }
        read += 1;
        if (typeof component !== "object" || component === null) continue;
        const node = component as Record<string, unknown>;
        if (typeof node.id === "string" && typeof node.component === "string" && KNOWN.has(node.component)) byId.set(node.id, node as Component);
      }
    }
    const model = record.updateDataModel as { path?: unknown; value?: unknown } | undefined;
    if (model && typeof model.path === "string") data.set(model.path, model.value);
  }
  /* The admitted tree, breadth first: each component is admitted once, under
     the first parent that reaches it and draws it, at the shallowest depth;
     a child a parent names twice is listed once. */
  const parentOf = new Map<string, string>();
  const childrenOf = new Map<string, string[]>();
  const depthOf = new Map<string, number>();
  const queue = byId.has("root") ? ["root"] : [];
  depthOf.set("root", 0);
  for (let at = 0; at < queue.length; at++) {
    const id = queue[at];
    const node = byId.get(id) as Component;
    if (!CONTAINERS.has(node.component) && node.component !== "Item") continue;
    const depth = depthOf.get(id) ?? 0;
    const admitted: string[] = [];
    for (const child of namedChildren(node)) {
      const childNode = byId.get(child);
      if (child === "root" || parentOf.has(child) || childNode === undefined || !drawsChild(node, childNode)) continue;
      if (depth + 1 > FLEET_LIMITS.depth || queue.length >= FLEET_LIMITS.components) {
        cut = true;
        continue;
      }
      parentOf.set(child, id);
      depthOf.set(child, depth + 1);
      queue.push(child);
      admitted.push(child);
    }
    if (admitted.length > 0) childrenOf.set(id, admitted);
  }
  /* The order they are drawn in: depth first over that tree, with an explicit
     stack, and a visit budget on the walk itself. */
  const drawn: string[] = [];
  const stack = queue.length > 0 ? ["root"] : [];
  while (stack.length > 0) {
    if (drawn.length >= FLEET_LIMITS.components) {
      cut = true;
      break;
    }
    const id = stack.pop() as string;
    drawn.push(id);
    const kids = childrenOf.get(id) ?? [];
    for (let at = kids.length - 1; at >= 0; at--) stack.push(kids[at]);
  }
  return { byId, data, parentOf, childrenOf, drawn, cut };
}

/**
 * Issue #2616 — a dispatcher's messages parsed once per listing: the hook asks
 * for every button's decision, and each asking would otherwise parse the view
 * again. Keyed by the messages array, which a new listing replaces.
 */
const PARSED = new WeakMap<readonly unknown[], ParsedView>();
export function parsedFleetView(messages: readonly unknown[] | undefined): ParsedView {
  if (!Array.isArray(messages)) return parseFleetView(undefined);
  const cached = PARSED.get(messages);
  if (cached) return cached;
  const parsed = parseFleetView(messages);
  PARSED.set(messages, parsed);
  return parsed;
}

/**
 * Issue #2616 — the decision owner of `id` in a parsed view: the nearest Item
 * or Card it is drawn in, or `undefined` when it is in neither. An Item owns
 * only its `actions` (review round 2, S3): a button reached through the
 * Item's `details` belongs to the nearest Card or Item inside those details,
 * and is a decision of its own when there is none.
 */
function decisionOwner(view: ParsedView, id: string): string | undefined {
  let steps = 0;
  let from = id;
  for (let at = view.parentOf.get(id); at !== undefined && steps <= FLEET_LIMITS.depth + 1; from = at, at = view.parentOf.get(at), steps += 1) {
    const node = view.byId.get(at);
    if (node === undefined) return undefined;
    if (node.component === "Card") return at;
    if (node.component === "Item") return ids(node.actions).includes(from) ? at : undefined;
  }
  return undefined;
}

/**
 * Issue #2616 — the PromptButtons of the decision `buttonId` is part of in a
 * parsed view: every PromptButton whose decision owner is the same as its
 * own — an Item's `actions`, or a Card's buttons — so a decision stops where
 * a nested Item or Card starts its own, and membership reads the same from
 * every one of its buttons. Only itself when it has no owner, as a button
 * placed directly in an Item's `details` has none. A press of one holds the
 * others until the dispatcher's next view.
 */
export function fleetDecisionOf(view: ParsedView, buttonId: string): string[] {
  const owner = decisionOwner(view, buttonId);
  if (owner === undefined) return [buttonId];
  return promptButtons(view).map((button) => button.id).filter((id) => decisionOwner(view, id) === owner);
}

/** The children `node` draws: its admitted children ({@link ParsedView.childrenOf}). */
function drawnChildren(view: ParsedView, node: Component): string[] {
  return view.childrenOf.get(node.id) ?? [];
}

/** Every component of type `kind` a parsed view draws, in the order it draws them. */
function drawnOf(view: ParsedView, kind: string): Component[] {
  return view.drawn.flatMap((id) => {
    const node = view.byId.get(id);
    return node && node.component === kind ? [node] : [];
  });
}

/** Every page the agent designed that a parsed view draws, in the order it draws them. */
function drawnPages(view: ParsedView): Component[] {
  return view.drawn.flatMap((id) => {
    const node = view.byId.get(id);
    return node && isFleetPage(node) ? [node] : [];
  });
}

/** Every PromptButton a parsed view draws, reachable from its root, in the order it draws them. */
function promptButtons(view: ParsedView): Component[] {
  return drawnOf(view, "PromptButton");
}

/**
 * The controls the Briefs show across `dispatchers`, with the text each
 * would send given what the user picked (`values`, by dispatcher pane and
 * path).
 */
function fleetControlsOnScreen(dispatchers: readonly FleetDispatcher[], values: (dispatcherPaneId: string) => ReadonlyMap<string, unknown> | undefined, open?: FleetItemOpen): FleetControlOnScreen[] {
  return dispatchers.flatMap((dispatcher) => {
    const view = parsedFleetView(dispatcher.view?.messages);
    const picked = new Map(view.data);
    for (const [path, value] of values(dispatcher.dispatcherPaneId) ?? []) picked.set(path, value);
    return promptButtons(view).map((button) => {
      const { template, cut } = promptTemplate(button);
      return { dispatcher, sourceComponentId: button.id, text: fleetPromptText(template, picked, dispatcher.typedPresses === true), values: fleetPromptValues(template, picked), cut, ...hiddenFlag(view, button.id, dispatcher, open) };
    });
  });
}

/** A checked fact as the dashboard draws one, with the same badges. */
function asCardRef(id: string, fact: Record<string, unknown>): CheckedRef {
  const result = (typeof fact.result === "object" && fact.result !== null ? fact.result : {}) as Record<string, unknown>;
  return {
    field: id,
    kind: str(fact.kind),
    claim: str(fact.claim) || (typeof fact.number === "number" ? `#${fact.number}` : id),
    ...(typeof fact.repo === "string" ? { repo: fact.repo } : {}),
    ...(typeof fact.number === "number" ? { number: fact.number } : {}),
    ...(typeof fact.url === "string" ? { url: fact.url } : {}),
    result: { ...result, ...(typeof result.checkedAt === "string" ? { checked_at: result.checkedAt } : {}) },
  } as unknown as CheckedRef;
}

/** Issue #2616 — what a checked DeckRef or AgentRef opens, and the words that name it. Only ever the deck's own fact, never what the view says. */
export interface FleetReferenceTarget {
  kind: "pull_request" | "issue" | "main_ci" | "agent";
  /** The page the deck checked: a pull request, an issue, or the commit whose checks are the default branch's CI. */
  url?: string;
  number?: number;
  /** The agent an AgentRef resolved to, on the dispatcher's deck. */
  agentId?: string;
  /** What the opener is called: the checked title, else the kind and number, `main CI`, or the agent's name. */
  label: string;
}

/** A fact's field by either spelling: the desktop's camelCase or the wire's snake_case. */
function factField(fact: Record<string, unknown> | undefined, camel: string, snake: string): string {
  return str(fact?.[camel]) || str(fact?.[snake]);
}

/**
 * Issue #2616 — what the DeckRef or AgentRef `componentId` of a dispatcher's
 * view opens: a pull request or issue the deck checked, at the address it
 * checked; the commit page of the default branch's CI the deck checked; or
 * the live agent an AgentRef resolved to. `undefined` while it is not checked,
 * could not be checked, or names something that opens nothing.
 */
export function fleetReferenceOf(dispatcher: FleetDispatcher, view: ParsedView, componentId: string): FleetReferenceTarget | undefined {
  const node = view.byId.get(componentId);
  const fact = own(dispatcher.checkedRefs as Readonly<Record<string, Record<string, unknown> | undefined>>, componentId);
  if (!node || !fact || typeof fact !== "object") return undefined;
  if (node.component === "AgentRef") {
    const agentId = factField(fact, "agentId", "agent_id");
    if (agentId === "" || str(fact.status) === "not_found") return undefined;
    const name = str(fact.agent) || str(node.agent);
    return { kind: "agent", agentId, label: name || agentId };
  }
  if (node.component !== "DeckRef") return undefined;
  const result = (typeof fact.result === "object" && fact.result !== null ? fact.result : {}) as Record<string, unknown>;
  if (str(node.kind) === "main-ci") {
    const url = str(result.url);
    if (str(result.status) !== "checked" || !isCommitUrl(url)) return undefined;
    const branch = str(result.branch) || "main";
    return { kind: "main_ci", url, label: `${branch} CI` };
  }
  const ref = asCardRef(componentId, fact);
  if (!openableReference(ref)) return undefined;
  const kind = str(fact.kind) === "issue" ? "issue" : "pull_request";
  const title = str(result.title);
  const word = kind === "issue" ? "issue" : "pull request";
  return { kind, url: ref.url, number: ref.number, label: title || `${word} #${ref.number}` };
}

/** An Item's drawn parts: its reference (when drawn), actions and details, each once. */
function itemParts(view: ParsedView, node: Component): { reference: string | undefined; actions: string[]; details: string[] } {
  const kids = drawnChildren(view, node);
  const named = str(node.reference);
  const reference = named !== "" && kids.includes(named) ? named : undefined;
  const actions = ids(node.actions).filter((id) => id !== reference && kids.includes(id));
  const details = ids(node.details).filter((id) => id !== reference && !actions.includes(id) && kids.includes(id));
  return { reference, actions, details };
}

/** What a page button with no prompt, and a press again with no text, say: nothing is sent. */
const FLEET_PAGE_PRESS_EMPTY = "Nothing was sent: the button has no text.";
/** What a press a page's frame posted says when its key and text are no button of the page shown, nor of the one just before it. A press of that one, on a choice the page shown no longer has, is `fleetPageChoiceGone`. */
const FLEET_PAGE_PRESS_UNKNOWN = "Nothing was sent: that press matches no button of the page shown. Read the page, then choose again.";
/** What a press of a page's button with too long a decision name says. The daemon refuses a page with one; only a deck from before that limit lets it through. */
const FLEET_PAGE_DECISION_TOO_LONG = `Nothing was sent: the name of this button's decision is longer than ${FLEET_PAGE_MAX_DECISION} characters. Ask the agent for a shorter one.`;
const FLEET_PRESS_AGAIN_EMPTY = "Nothing was sent: the press has no text.";

/** A checked reference as a button that opens it: the deck's page or agent, never an address from the view. */
function ReferenceOpener({ componentId, target, ctx, children }: { componentId: string; target: FleetReferenceTarget; ctx: DrawContext; children: ReactNode }) {
  const what = target.kind === "agent" ? `the pane of ${displayText(target.label, DISPLAY_LIMITS.name)}` : target.kind === "main_ci" ? "the checks of the default branch's latest commit in your browser" : `${target.kind === "issue" ? "issue" : "pull request"} #${target.number ?? ""} in your browser`;
  return (
    <button
      type="button"
      className="fleet-ref-open"
      title={`Open ${what}`}
      onClick={() => { if (target.label) ctx.controls.openReference?.(ctx.dispatcher, componentId); }}
    >{children}</button>
  );
}

/** The deck's own fact for a pull request or issue a DeckRef names, with its verdict. */
function ReferenceFact({ id, node, fact }: { id: string; node: Component; fact: Record<string, unknown> | undefined }) {
  const kind = str(node.kind) === "issue" ? "issue" : "pull_request";
  const number = typeof node.number === "number" ? node.number : undefined;
  const detail = oneOf(node.detail, ["badge", "status", "full"], "full");
  if (!fact) return <span className="fleet-ref-text">{number !== undefined ? `#${number}` : ""} · checking…</span>;
  const ref = asCardRef(id, fact);
  const view = referenceView(ref);
  const result = ref.result as Record<string, unknown>;
  let badge: ReactNode;
  if ((view.status === "checked" || view.status === "stale") && "pullRequest" in view) {
    badge = <PullRequestBadge pullRequest={view.pullRequest} />;
  } else if ((view.status === "checked" || view.status === "stale") && "number" in view) {
    const StateIcon = own(ISSUE_ICON, view.state) ?? QuestionIcon;
    badge = <span className={`pr-badge issue-badge issue-state-${domIdentity(view.state)}`} role="img" aria-label={`Issue #${view.number}: ${view.state}`}><StateIcon className="pr-badge-state" size={11} aria-hidden="true" /><span className="pr-badge-number">#{view.number}</span></span>;
  } else {
    return <span className="fleet-ref-text" title={displayTitle(view.title)}>{"text" in view ? displayText(view.text, DISPLAY_LIMITS.name) : ""}</span>;
  }
  const verdict = kind === "pull_request" ? own(VERDICT_WORDS, str(result.verdict)) : { text: str(result.state), tone: str(result.state) === "open" ? "info" : "muted" };
  const labels = detail === "badge" ? [] : checkedRefLabels(ref);
  const review = str(result.review).replace(/_/g, " ");
  /*
   * Issue #2616 — the title GitHub gave it, as the deck checked it; never a
   * title the view supplies. A badge shows it too, cut to one short line with
   * the whole title kept in the text (so in the opener's accessible name) and
   * in its tooltip (review of 2026-11-30, finding R5: decision 4 has no badge
   * exception).
   */
  const title = displayText(str(result.title), DISPLAY_LIMITS.message);
  return (
    <>
      {badge}
      {title !== "" && <span className={detail === "badge" ? "fleet-ref-title is-compact" : "fleet-ref-title"} title={detail === "badge" ? displayTitle(str(result.title)) : undefined}>{title}</span>}
      {detail !== "badge" && verdict && verdict.text !== "" && <span className={`fleet-chip ${tone(verdict.tone)}`}>{verdict.text}</span>}
      {detail === "full" && kind === "pull_request" && review !== "" && <small className="fleet-ref-words">{review}</small>}
      {labels.map((label, at) => <IssueLabelChip key={`${label.name}-${at}`} label={label} testId="fleet-view-ref-label" />)}
      {view.status === "stale" && <small className="fleet-ref-words">may be out of date</small>}
    </>
  );
}

/** The deck's own fact for `main`'s CI. */
function MainCiFact({ fact }: { fact: Record<string, unknown> | undefined }) {
  const result = (fact?.result ?? {}) as Record<string, unknown>;
  const repo = str(fact?.repo);
  if (str(result.status) !== "checked") {
    const why = str(result.status) === "unavailable" ? str(result.reason).replace(/_/g, " ") || "not checked" : "checking…";
    return <span className="fleet-ref-text">main CI{repo ? ` (${displayText(repo, DISPLAY_LIMITS.name)})` : ""} · {why}</span>;
  }
  const state = own(MAIN_CI_WORDS, str(result.state)) ?? { text: str(result.state) || "unknown", tone: "muted" };
  return (
    <>
      <span className="fleet-ref-text">{displayText(str(result.branch) || "main", DISPLAY_LIMITS.name)} CI</span>
      <span className={`fleet-chip ${tone(state.tone)}`}>{state.text}</span>
      {result.stale === true && <small className="fleet-ref-words">may be out of date</small>}
    </>
  );
}

interface DrawContext {
  dispatcher: FleetDispatcher;
  /**
   * What makes this drawing's form controls its own on the page: the view's
   * id and an id unique to the drawn dispatcher. Radio buttons are grouped by
   * name across the whole document, and two daemons can each have a
   * dispatcher in the same pane with an input at the same path (review of
   * 2026-11-28, finding 3).
   */
  group: string;
  view: ParsedView;
  values: ReadonlyMap<string, unknown>;
  setValue: (path: string, value: unknown) => void;
  controls: FleetDeckControls;
  /** PRD #2737 — the page button under the pointer or focus, by page: what the frame's dock says it sends. */
  pageHover?: ReadonlyMap<string, FleetPageHovered>;
  setPageHover?: (componentId: string, hovered: FleetPageHovered | undefined) => void;
  /** PRD #2737 — why each pressed page button is where it is, by page and then by the button's key: what the hover preview says beside the text a button sends. */
  /** Each pressed button's reason, by key, with the text its press sent: the hover shows it only over a button that sends that text. */
  pageReasons?: ReadonlyMap<string, ReadonlyMap<string, PageReason>>;
  setPageReasons?: (componentId: string, reasons: ReadonlyMap<string, PageReason> | undefined) => void;
  /** PRD #2737 — a page press refused before anything was sent, by the page's component id, drawn in the dock. */
  pageRefused?: ReadonlyMap<string, string>;
  setPageRefused?: (componentId: string, why: string | undefined) => void;
  /** PRD #2737 — each page's frame and the preview drawn for it, by the page's component id, so the preview is placed beside the button it describes and the page's keys can scroll it. */
  pageElements?: FleetPageElements;
  /** PRD #2737 — a page button marked for review the user pressed, by the page's component id: the deck's confirm step, drawn in the dock. */
  pageReview?: ReadonlyMap<string, FleetPageReview>;
  setPageReview?: (componentId: string, review: FleetPageReview | undefined) => void;
  /** PRD #2737 — Brief already drew something else here (another view, or none) when this view came in: a page drawn for the first time now is one the user did not open Brief on. */
  arrived?: boolean;
  /** PRD #3014 — Terminal is the selected tab: this Brief is kept behind it, and nothing its page reports acts. */
  behind?: boolean;
}

/** PRD #2737 — press a page's button that sends exactly `text`, as if the user had: the one with the key `button` when it still sends it, else the first. Answers why nothing was sent, or the deck's answer as `press` does. */
type FleetPressText = (text: string, button?: string, decision?: string) => Promise<string | undefined>;

/** A dispatcher's page frames and their previews, by the page's component id. */
interface FleetPageElements {
  frames: Map<string, HTMLIFrameElement>;
  previews: Map<string, HTMLElement>;
  /** PRD #2737 — Press again on one of a page's unconfirmed presses, by its request id, through the page, so the new press is kept on its button: `false` when the page holds no such press. */
  pressAgain?: Map<string, (requestId: string) => boolean>;
  /** PRD #2737 (PR #2918 review) — the dock cleared one of a page's unconfirmed presses (`cleared`), or Check again asked the deck about it (`checked`, with its answer): the page lets go of it, or keeps on its button that the deck took or refused it. */
  pressSettled?: Map<string, (requestId: string, how: "cleared" | "checked", answered?: FleetPressAnswered) => void>;
  /** PRD #2737 — Press again on a press whose dispatcher stopped, through the page it is shown on. */
  pressText?: Map<string, FleetPressText>;
  /** PRD #2737 — each page whose frame went, with the frame's window and the last pages it held, until the view after the one that took it away: a click it posted as it went arrives once nothing of it is left to hear it. */
  gone: Map<string, { win: Window; pages: readonly (string | undefined)[]; seen?: true }>;
}

/** PRD #2737 — a page button under the pointer or focus: the exact prompt it sends, or the address it opens. */
/* `preview` names the preview the page asked for (PR #2759 review, deferred to PRD #2737): the frame's word about whether it scrolls names it back. */
/* `key` is the button's key in the page, by which the preview finds why a pressed button is where it is. */
type PageReason = { reason: string; text: string };
type FleetPageHovered = ({ kind: "prompt"; text: string } | { kind: "open"; url: string }) & { at?: FleetPageButtonAt; preview?: number; key?: string };

/** The latest delivery of the text a control sent. */
function latestDelivery(deliveries: readonly FleetDelivery[], sourceComponentId: string): FleetDelivery | undefined {
  return [...deliveries].reverse().find((delivery) => delivery.sourceComponentId === sourceComponentId);
}

/**
 * Issue #2620 — where a press is now, in words: the typed state
 * (waiting and why, typing, delivered, not confirmed, not sent and why,
 * cancelled) and the route it took when the deck typed it or handed it over;
 * a press made with an inbox verb keeps the inbox's words.
 */
function deliveryWords(delivery: FleetDelivery, deckId?: string): { route?: string; state: string; cancellable: boolean } {
  const said = typedRouteWords(delivery.route, delivery.inboxReason);
  const route = said === undefined ? undefined : commandsOnDeck(said, deckId);
  const typed = typedStatus(delivery, "the agent");
  if (typed !== undefined) return { ...(route !== undefined ? { route } : {}), state: typed.text, cancellable: typed.cancellable };
  const uncertain = inboxHandoffUncertainWords(delivery, "the agent");
  if (uncertain !== undefined) return { state: uncertain, cancellable: false };
  return { ...(route !== undefined ? { route } : {}), state: own(DELIVERY_WORDS, delivery.state) ?? delivery.state.replace(/_/g, " "), cancellable: false };
}

/** Issue #2620 — the Cancel of a press the deck has not typed yet, and why it was not cancelled. */
function CancelPress({ delivery, controls, testId }: { delivery: FleetDelivery; controls: FleetDeckControls | undefined; testId: string }) {
  const [why, setWhy] = useState<string | undefined>(undefined);
  const cancel = controls?.cancelPress;
  if (cancel === undefined) return null;
  return (
    <>
      <button
        type="button"
        className="button secondary compact fleet-cancel-press"
        data-testid={testId}
        title="Takes this press off the agent's queue: nothing of it is sent"
        onClick={() => {
          if (!delivery.text) return;
          void cancel(delivery).then(setWhy);
        }}
      >Cancel</button>
      {why !== undefined && <span className="fleet-delivery-why" role="alert">{displayText(why, DISPLAY_LIMITS.message)}</span>}
    </>
  );
}

/** How many lines, or characters, a sent text in the dock may take before it is drawn clamped (PR #2759 review). */
const FLEET_DOCK_TEXT_LINES = 3;
const FLEET_DOCK_TEXT_CHARS = 180;

/**
 * PRD #2737 (PR #2759 review) — a sent text, exactly as sent. In the dock
 * (`clamp`) a long one is drawn to its first few lines so the receipts never
 * crowd out the page; the whole text stays in the DOM
 * (what a screen reader reads), in its hover title, and is drawn in full while
 * the pointer is over it or it has the keyboard's focus.
 */
function SentText({ text, clamp = false }: { text: string; clamp?: boolean }) {
  const long = clamp && (text.length > FLEET_DOCK_TEXT_CHARS || text.split("\n").length > FLEET_DOCK_TEXT_LINES);
  return (
    <span
      className={`fleet-delivery-text${long ? " is-clamped" : ""}`}
      title={long ? exactTextString(text) : undefined}
      tabIndex={long ? 0 : undefined}
    ><ExactText text={text} /></span>
  );
}

/** "I checked, clear this" on one press the deck cannot confirm: sends nothing, and lets go of the press and of the buttons it holds. */
function ClearPress({ onClear, title = "Sends nothing. Use it once you have checked whether the agent got this text: the warning goes and the button works again." }: { onClear: () => void; title?: string }) {
  return <button type="button" className="button secondary compact fleet-dismiss-uncertain" title={title} onClick={onClear}>{FLEET_DISMISS_UNCERTAIN}</button>;
}

/** PRD #3038 — Press again on an unconfirmed text that a script of a page made up, so no button of the page sends it: the deck asks the user to confirm the exact text first. */
function PressOwnAgain({ text, onPress }: { text: string; onPress: () => void }) {
  const shown = clampText(text, FLEET_LIMITS.sentText);
  return (
    <button
      type="button"
      className="button secondary compact fleet-press-again"
      aria-label={`${FLEET_PRESS_AGAIN}: ${exactTextString(shown).replace(/\s+/g, " ").trim()}`}
      title="Asks you to confirm this text, then sends it to the agent as a new press. The first one was not confirmed, so the agent may get it twice."
      onClick={onPress}
    >{FLEET_PRESS_AGAIN}</button>
  );
}

/**
 * Whether `delivery` is a press that reads Not confirmed and holds the buttons that send its text until the user lets go
 * of it (issue #2876): its line offers "I checked, clear this". An older desktop's message holds no button.
 */
function pressNotConfirmed(delivery: FleetDelivery): boolean {
  return delivery.sourceComponentId !== FLEET_MESSAGE_SOURCE_ID && fleetListedUnconfirmed(delivery);
}

/** Whether the user already let go of a press the deck still lists as not confirmed: its line is drawn no more. One the deck lists otherwise since says so again. */
function pressLetGo(delivery: FleetDelivery, controls: FleetDeckControls): boolean {
  return pressNotConfirmed(delivery) && controls.pressCleared?.(delivery.requestId) === true;
}

/** The receipt of a sent text: the text exactly as sent, every invisible or reordering character as a marker (review of 2026-11-28, blocker 1). */
function DeliveryLine({ delivery, controls, onDismiss, onPressAgain, clamp = false }: { delivery: FleetDelivery; controls?: FleetDeckControls; onDismiss?: () => void; onPressAgain?: () => void; clamp?: boolean }) {
  const words = deliveryWords(delivery, controls?.deckId);
  const text = clampText(delivery.text, FLEET_LIMITS.sentText);
  const clear = pressNotConfirmed(delivery) ? controls?.clearKeptPress : undefined;
  return (
    <div className={`fleet-delivery is-${domIdentity(delivery.state)}`} role="status" data-testid={`fleet-view-delivery-${domIdentity(delivery.sourceComponentId)}`} data-typed-state={delivery.typedState} title={delivery.detail ? displayTitle(delivery.detail) : undefined}>
      {/* A state that ends its own sentence takes no colon before the text. */}
      <span className="fleet-delivery-state">Sent {fleetClock(delivery.sentAt)}{words.route !== undefined ? ` · ${words.route}` : ""} · {words.state}{/[.…]$/.test(words.state) ? "" : ":"}</span>
      <SentText text={text} clamp={clamp} />
      <ExactTextNote text={text} />
      {/* Issue #2616 — a press the dispatcher never got holds nothing: it says so, and why, and its control works again. */}
      {delivery.state === "not_delivered" && delivery.typedState === undefined && <span className="fleet-delivery-why">Not sent: {displayText(delivery.detail ?? "the agent did not get it", DISPLAY_LIMITS.message)}</span>}
      {/* Keyed by the press: why an earlier one was not cancelled is never said of the one drawn in its place. */}
      {words.cancellable && <CancelPress key={delivery.requestId} delivery={delivery} controls={controls} testId={`fleet-view-cancel-${domIdentity(delivery.sourceComponentId)}`} />}
      {onPressAgain !== undefined && <PressOwnAgain text={delivery.text} onPress={onPressAgain} />}
      {clear !== undefined && <ClearPress onClear={() => clear(delivery.requestId)} />}
      {clear === undefined && onDismiss !== undefined && <button type="button" className="fleet-restart-lost-dismiss" aria-label="Dismiss" title="Sends nothing. Use it once you have checked the agent's terminal." onClick={onDismiss}><X size={13} aria-hidden="true" /></button>}
    </div>
  );
}

/**
 * A PromptButton: its finished text, exactly as it is sent. The text is drawn
 * with {@link ExactText}, so a character that shows
 * nothing or reorders the text (a Unicode tag, a zero-width character, a bidi
 * override) is a visible marker rather than nothing, and the accessible name
 * reads the same markers (review of 2026-11-28, blocker 1). A text holding
 * a character the fleet character policy refuses ({@link fleetTypedProblem})
 * cannot be sent: the button stays disabled and says why. A joiner the
 * policy accepts (the ZWJ of `👨‍👩‍👧`) is drawn as a marker too, but the
 * button stays sendable.
 */
/** What a PromptButton and its receipt lines both read: the text it sends, and what the deck says about its latest press. */
function promptModel(node: Component, ctx: DrawContext) {
  const { template } = promptTemplate(node);
  const typed = ctx.dispatcher.typedPresses === true;
  const text = fleetPromptText(template, ctx.values, typed);
  const problem = text === undefined ? fleetPromptProblem(template, ctx.values, typed) : undefined;
  const shown = clampText(text ?? pendingText(template, ctx.values), FLEET_LIMITS.sentText);
  /* A press the ledger no longer lists keeps the non-delivery a listing showed for it (PR #2622 review). */
  const listed = latestDelivery(ctx.dispatcher.deliveries, node.id);
  const delivery = (listed !== undefined && pressLetGo(listed, ctx.controls) ? undefined : listed) ?? ctx.controls.retainedFailureFor?.(ctx.dispatcher, node.id);
  /* The deck's answer to the latest send of this control, when it was not sent (round 16: a new send clears it, and so do a settled press of its text and a dismissal). */
  const refusal = ctx.controls.lineFor?.(ctx.dispatcher, node.id);
  const state = ctx.controls.pressStateFor?.(ctx.dispatcher, node.id);
  /* Issue #2616 — a press the deck took holds this control, and the other controls of its decision, until the dispatcher's next view. */
  const decision = ctx.controls.decisionFor?.(ctx.dispatcher, node.id);
  /* What Send again sends: the unconfirmed press's own text, never what the inputs show now (round 15). */
  const again = state?.uncertainText === undefined ? undefined : clampText(state.uncertainText, FLEET_LIMITS.sentText);
  /* PRD #2737 (issue #2876) — the same text, pressed in an earlier view, may still reach the dispatcher. What this view's own press says comes first. */
  const own = decision !== undefined || state?.sending === true || state?.uncertain === true;
  const holding = text === undefined || own ? undefined : ctx.controls.pressHeldFor?.(ctx.dispatcher, node.id, text);
  return { template, text, problem, shown, delivery, refusal, state, decision, again, unsure: promptUnsure(node, ctx, state, decision), holding: holding && fleetHoldWhy(holding, fleetHoldWay(holding, ctx.dispatcher, ctx.controls.pressStateFor?.(ctx.dispatcher, holding.componentId))) };
}

/**
 * PRD #2737 (issue #2876) — why a PromptButton is held in the view it was pressed in, when the press that holds it (its
 * own, or that of another choice of its decision) is not confirmed: the user can let go of it, so its title says how,
 * rather than that only an updated view frees it. `undefined` when nothing there is not confirmed.
 */
function promptUnsure(node: Component, ctx: DrawContext, state: FleetPressState | undefined, decision: FleetDecisionState | undefined): string | undefined {
  if (state?.uncertain !== true && decision === undefined) return undefined;
  const view = fleetViewKey(ctx.dispatcher);
  const unconfirmed = (ids: readonly string[]) => (ctx.controls.keptPressesFor?.(ctx.dispatcher) ?? []).find(({ componentId, press, stage }) => ids.includes(componentId) && press.view === view && stage?.stage === "not-confirmed");
  const own = unconfirmed([node.id]);
  const other = own === undefined && decision?.held === true ? unconfirmed(fleetDecisionOf(ctx.view, node.id)) : undefined;
  const hold = own ?? other;
  if (hold === undefined) return undefined;
  const shown = quotedText(hold.press.text);
  const way = fleetHoldWay(hold, ctx.dispatcher, ctx.controls.pressStateFor?.(ctx.dispatcher, hold.componentId));
  const what = own !== undefined ? `your press of ${shown}` : `another choice of this decision, ${shown},`;
  return `Held: ${what} was not confirmed, so it may have reached the agent. ${way === "check" ? "“Check again” asks the deck about it." : `Once you have checked, “${FLEET_DISMISS_UNCERTAIN}” lets you press ${own !== undefined ? "it again" : "this button"}.`}`;
}

/**
 * A PromptButton. Where buttons sit side by side (an Item's actions, a Row, a
 * horizontal List) the container draws it `bare` and draws its receipt lines
 * under the whole row ({@link RowReceipts}), so a receipt never widens the
 * button's slot and shifts its siblings (issue #2616, the pressed-state
 * review). Elsewhere the lines are drawn under the button itself.
 */
function PromptButton({ node, ctx, bare = false }: { node: Component; ctx: DrawContext; bare?: boolean }) {
  const { template, text, problem, shown, decision, state, holding, unsure } = promptModel(node, ctx);
  const pressed = decision?.pressed === true;
  const held = !pressed && decision?.held === true;
  const taken = pressed || held;
  const press = () => ctx.controls.press(ctx.dispatcher, node.id, text ?? "", fleetPromptValues(template, ctx.values));
  return (
    <div className="fleet-prompt">
      <button
        type="button"
        className={`button ${node.primary === true ? "primary" : "secondary"} compact fleet-prompt-button${pressed ? " is-pressed" : held ? " is-held" : ""}`}
        /* A press in flight, or one not confirmed, holds the button: nothing is sent twice unless Send again says so. */
        disabled={text === undefined || state?.sending === true || state?.uncertain === true || taken || holding !== undefined}
        aria-pressed={pressed ? true : undefined}
        /* The text as the button shows it, markers included, whitespace collapsed as a browser computes a name; the button itself shows the text exactly, line breaks included. */
        aria-label={exactTextString(shown).replace(/\s+/g, " ").trim()}
        title={problem !== undefined ? problem : unsure !== undefined ? unsure : holding !== undefined ? holding : pressed ? "Pressed. It works again when the agent sends an updated view." : held && decision?.waiting === true ? "Another choice of this decision is waiting to be confirmed. It works again if that press turns out not sent, or once you clear its warning." : held ? "Another choice of this decision was pressed. It works again when the agent sends an updated view." : text === undefined ? "Choose or type what this needs first; the button then shows exactly the text it sends." : `Sends exactly this text to ${displayText(ctx.dispatcher.name, DISPLAY_LIMITS.name) || "the agent"}, the agent that composed this view`}
        onClick={() => { if (text) void press(); }}
      >{pressed && <Check className="fleet-prompt-pressed-mark" size={13} aria-hidden="true" />}<span className="fleet-prompt-text"><ExactText text={shown} /></span></button>
      <ExactTextNote text={shown} />
      {!bare && <PromptReceipts node={node} ctx={ctx} />}
    </div>
  );
}

/** A PromptButton's receipt lines: why it cannot send, a refusal, an unconfirmed press with its choices, and the latest delivery. */
function PromptReceipts({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const { problem, refusal, state, delivery, again, holding } = promptModel(node, ctx);
  return (
    <>
      {problem !== undefined && <div className="fleet-delivery is-not_delivered" role="alert" data-testid={`fleet-view-unsendable-${domIdentity(node.id)}`}>{problem}</div>}
      {refusal !== undefined && <div className="fleet-delivery is-not_delivered" role="alert" data-testid={`fleet-view-not-sent-${domIdentity(node.id)}`}>{refusal}</div>}
      {state?.uncertain === true && <UncertainPress id={node.id} state={state} again={again} ctx={ctx} />}
      {holding !== undefined && <div className="fleet-delivery is-uncertain" role="status" data-testid={`fleet-view-held-${domIdentity(node.id)}`}>{holding}</div>}
      {delivery && <DeliveryLine delivery={delivery} controls={ctx.controls} />}
    </>
  );
}

/**
 * An unconfirmed press of control `id` (a PromptButton, or PRD #2737's page):
 * what the deck could not confirm, and Check again, Press again or "I
 * checked, clear this" as the press's state allows. None of them sends the
 * text again except Press again, the user's deliberate new press.
 */
function UncertainPress({ id, state, again, ctx, requestId }: { id: string; state: FleetPressState; again: string | undefined; ctx: DrawContext; requestId?: string }) {
  const settled = requestId === undefined ? undefined : ctx.pageElements?.pressSettled?.get(id);
  const sendAgain = ctx.controls.sendAgain === undefined ? undefined : (dispatcher: FleetDispatcher, control: string) => ctx.controls.sendAgain!(dispatcher, control, requestId, settled && ((answered) => settled(requestId!, "checked", answered)));
  const viaPage = requestId === undefined ? undefined : ctx.pageElements?.pressAgain?.get(id);
  const pressAgain = ctx.controls.pressAgain === undefined ? undefined : (dispatcher: FleetDispatcher, control: string) => (viaPage?.(requestId!) === true ? Promise.resolve(undefined) : ctx.controls.pressAgain!(dispatcher, control, requestId));
  const dismiss = ctx.controls.dismissUncertain === undefined ? undefined : (dispatcher: FleetDispatcher, control: string) => {
    const why = ctx.controls.dismissUncertain!(dispatcher, control, requestId);
    if (why === undefined) settled?.(requestId!, "cleared");
    return why;
  };
  const forgotten = state.forgotten;
  return (
    <div className="fleet-delivery is-uncertain" role="status" data-testid={`fleet-view-uncertain-${domIdentity(id)}`} data-request-id={requestId} data-forgotten={forgotten}>
      <span>{forgotten !== undefined ? fleetForgottenWords(forgotten) : state.typed === true ? FLEET_CONTROL_UNCERTAIN_TYPED : FLEET_CONTROL_UNCERTAIN}</span>
      {forgotten === undefined && sendAgain !== undefined && again !== undefined && (
        <button
          type="button"
          className="button secondary compact fleet-send-again"
          disabled={state.sending}
          aria-label={`${FLEET_SEND_AGAIN}: ${exactTextString(again).replace(/\s+/g, " ").trim()}`}
          title="Asks the deck whether it took the press that was not confirmed, by that press's id. Sends nothing, whatever the deck answers."
          onClick={() => { if (state.uncertainText) void sendAgain(ctx.dispatcher, id); }}
        >{FLEET_SEND_AGAIN}: <ExactText text={again} /></button>
      )}
      {forgotten !== undefined && pressAgain !== undefined && again !== undefined && (
        <button
          type="button"
          className="button secondary compact fleet-press-again"
          disabled={state.sending}
          aria-label={`${FLEET_PRESS_AGAIN}: ${exactTextString(again).replace(/\s+/g, " ").trim()}`}
          title="Sends this text to the agent as a new press. The deck could not say whether the first one was sent, so the agent may get it twice."
          onClick={() => { if (state.uncertainText) void pressAgain(ctx.dispatcher, id); }}
        >{FLEET_PRESS_AGAIN}: <ExactText text={again} /></button>
      )}
      {(sendAgain !== undefined || pressAgain !== undefined) && again !== undefined && <ExactTextNote text={again} />}
      {dismiss !== undefined && (state.typed !== true || forgotten !== undefined) && (
        <button
          type="button"
          className="button secondary compact fleet-dismiss-uncertain"
          disabled={state.sending}
          title="Sends nothing. Use it once you have checked whether the agent got this text: the warning goes and the button works again."
          onClick={() => { if (state.uncertainText) dismiss(ctx.dispatcher, id); }}
        >{FLEET_DISMISS_UNCERTAIN}</button>
      )}
    </div>
  );
}

/** PRD #2737 — a press of one button of a dispatcher's page, or of a structured view: what it is kept by (a page's button, by its key in the page), the request, exactly its text, its decision, the view it was pressed in, and what the deck has answered so far. */
export interface FleetPageButtonPress {
  key: string;
  /** The page's button it was made on, when `key` is not that button's: a later press of the same button, with another text, took its place. */
  button?: string;
  requestId: string;
  text: string;
  decision?: string;
  /** The view (`viewId` and revision) the press was made in: a decision holds only within it. */
  view: string;
  answer: FleetPagePressAnswer;
  /** Why it was refused (`answer` `refused`), as given: its button's description says it (`fleetPageListedStage`). */
  refusedWhy?: string;
  /** The deck refused it because the dispatcher had already replaced the view it was pressed in (`fleetPageNotSentView`). */
  viewReplaced?: true;
  /** When the user pressed, in milliseconds since the epoch: which of a dispatcher's delivered presses is the latest (`fleetPageAnswers`). */
  pressedAt?: number;
  /** The view shown when a listing first showed the press delivered: a later view answers it (`fleetPageAnswers`). */
  deliveredView?: string;
  /** When the deck answered that it took the press (`answer` `sent`), in milliseconds since the epoch. */
  sentAt?: number;
  /** Check again heard that the deck took it, which may be long ago: a later listing without it says the deck has dropped it, not that it never was. */
  checked?: true;
  /** Learned from the deck's list, not pressed here: the order it was learned in, by which the press store bounds them. */
  learned?: number;
  /** Learned already delivered and with no decision: kept only to know whether the agent is still on it (`pressMayNeedUser`). It holds nothing. */
  followed?: true;
  /** Whether a listing of the deck has shown the press. */
  listed?: true;
  /** The settled stage (delivered or not sent) a listing last showed, kept once the deck's ledger drops the press. */
  settled?: FleetPagePressStage;
  /** The view shown when the press was first seen not sent: a later view clears its mark (`fleetPageListing`). */
  notSentView?: string;
  /** Whether the dispatcher was seen busy or waiting on the user once the press was delivered (`fleetPageAnswers`, run by the press store on every listing). */
  worked?: true;
  /** Whether that stretch ended: the press is answered for good, and never reads working or needs-you again. */
  answered?: true;
}
type PagePress = FleetPageButtonPress;
const NO_PRESSES: ReadonlyMap<string, PagePress> = new Map();

/**
 * How much later than a press the deck said it took a listing must arrive, still without it, before the frame stops
 * reading the press as on its way: the deck lists a press as it takes it, so a listing that much later and still missing
 * it means the deck's ledger dropped it (it keeps the latest only), or a daemon that has since restarted took it. A
 * listing asked for before the deck took the press may arrive after its answer, so any later listing is not enough. No
 * listing, or only an older one, says nothing, however long ago the press was.
 */
export const FLEET_PAGE_UNLISTED_MS = 60_000;

/** The stages in which a press may still reach the dispatcher: pressing its button again sends nothing. */
const UNSETTLED_STAGES = new Set<FleetPageStage>(["sending", "waiting", "needs-you", "not-confirmed"]);
/** The stages in which a press holds the other buttons of its decision: on its way, or taken. */
const HOLDING_STAGES = new Set<FleetPageStage>(["sending", "waiting", "needs-you", "working", "finished-no-update", "delivered", "not-confirmed"]);
/** Whether a press holds the other buttons of its decision, in the view it was made in. */
function holdsDecision(stage: FleetPagePressStage | undefined): boolean {
  return stage !== undefined && HOLDING_STAGES.has(stage.stage);
}
/** Whether a press is still on its way: pressing its button again sends nothing. A press the dispatcher took is not, whatever it shows now. */
function pageUnsettled(stage: FleetPagePressStage | undefined): boolean {
  return stage !== undefined && stage.taken !== true && UNSETTLED_STAGES.has(stage.stage);
}

/** Whether a press keeps its mark when the dispatcher sends a new view, by its stage in that view ({@link pageStageOf}): on its way, taken while the dispatcher works on it or waits on the user, or not sent and first seen so in that view. */
function pageOutlivesView(stage: FleetPagePressStage | undefined): boolean {
  return pageUnsettled(stage) || stage?.stage === "not-sent" || (stage?.taken === true && (stage.stage === "working" || stage.stage === "needs-you"));
}

/**
 * PRD #2737 — the stage of a page press as the deck lists it, `listingAt` being when the listing
 * shown arrived (`undefined` when not known): Sending until the deck lists
 * it, then its typed state as the deck lists it (waiting and why, delivered,
 * not sent, not confirmed), Not sent when the deck refused it, and Not
 * confirmed while its answer is lost. Once the deck no longer lists it, a
 * settled stage it last showed (delivered, not sent) stays; a press that was
 * on its way, or that the deck took and a listing arriving
 * {@link FLEET_PAGE_UNLISTED_MS} after still lacks, reads Not confirmed and
 * forgotten, which the user clears under the page. `undefined` once nothing
 * says anything about it (its Not confirmed warning was cleared). What the
 * dispatcher does with a delivered press is {@link pageStageOf}'s.
 */
function pageListedStageOf(press: PagePress, listed: FleetDelivery | undefined, phase: "sending" | "uncertain" | undefined, listingAt: number | undefined): FleetPagePressStage | undefined {
  const shown = fleetPageListedStage(press, listed);
  if (shown !== undefined) return shown;
  if (phase === "uncertain") return FLEET_PAGE_NOT_CONFIRMED;
  if (phase === "sending" || press.answer === "sending") return FLEET_PAGE_SENDING;
  if (press.settled !== undefined) return press.settled;
  /* Its answer was lost and nothing has settled it since: the deck no longer counts it in the view shown (a new revision), so the user clears it under the page. */
  if (press.answer === "uncertain") return { ...FLEET_PAGE_NOT_CONFIRMED, forgotten: true };
  if (press.answer !== "sent") return undefined;
  /* Listed once and missing now: the listing shown is later than the one that listed it. */
  if (press.listed === true) return { ...FLEET_PAGE_NOT_CONFIRMED, reason: "Not confirmed: the deck no longer lists this press, so it cannot say whether it reached the agent.", forgotten: true };
  if (press.sentAt === undefined || listingAt === undefined || (press.checked === true ? listingAt <= press.sentAt : listingAt - press.sentAt < FLEET_PAGE_UNLISTED_MS)) return FLEET_PAGE_SENDING;
  return { ...FLEET_PAGE_NOT_CONFIRMED, reason: "Not confirmed: the deck no longer lists this press, so it cannot say whether it reached the agent.", forgotten: true };
}

/**
 * PRD #2737 — the stage of a page press, with what the dispatcher does once it is delivered (the decisions of 2026-12-19
 * on PR #2918): during the first stretch after the delivery in which the dispatcher is busy or waits on the user,
 * Working, across its own updates of the page, or needs-you while it asks the user something in its pane, is blocked or
 * stopped with an error, whatever views arrived since. Once that stretch ends the press is answered for good (`answered`): a
 * view newer than the one it was first seen delivered in is the dispatcher's answer and the mark goes; with none it finished without an
 * update. A press the dispatcher was never seen busy on reads Delivered, or nothing once a newer view arrived. One that
 * was not sent reads so until a view newer than the one shown when that was first seen. `view` is the view shown now
 * (`viewId` and revision).
 */
function pageStageOf(press: PagePress, listed: FleetDelivery | undefined, phase: "sending" | "uncertain" | undefined, listingAt: number | undefined, status: string, view: string): FleetPagePressStage | undefined {
  const stage = pageListedStageOf(press, listed, phase, listingAt);
  if (stage?.stage === "not-sent" && fleetPageNotSentPast(press, view)) return undefined;
  if (stage?.stage !== "delivered") return stage;
  const finished: FleetPagePressStage = { stage: "finished-no-update", words: "Finished without an update: press Refresh", reason: "Finished without an update: the agent stopped working without sending a new view. Press Refresh to ask it for one.", taken: true };
  /* Answered against the view it was first seen delivered in; until that is recorded, the view shown now is it. */
  const past = fleetPageDeliveredPast(press, view);
  if (press.answered === true) return past ? undefined : press.worked === true ? finished : { ...stage, taken: true };
  if (fleetDispatcherBusy(status)) return { stage: "working", words: "", reason: "Delivered: the agent is working on it.", taken: true };
  const blocked = fleetDispatcherBlocked(status);
  if (blocked !== undefined) return { stage: "needs-you", ...blocked, taken: true };
  if (past) return undefined;
  if (press.worked === true) return finished;
  return { ...stage, taken: true };
}

/** PRD #2737 — {@link pageStageOf} for a press of `dispatcher`, as its listing shows it: `phase` is the deck's answer to the request, when awaited or lost, and `listingAt` when the listing arrived. */
export function fleetPageStageOf(press: PagePress, dispatcher: FleetDispatcher, phase: "sending" | "uncertain" | undefined, listingAt: number | undefined): FleetPagePressStage | undefined {
  const listed = dispatcher.deliveries.find((delivery) => delivery.requestId === press.requestId);
  return pageStageOf(press, listed, phase, listingAt, dispatcher.status, fleetViewKey(dispatcher));
}

/** The view a dispatcher shows now, as `viewId` NUL revision; `""` while it has none. */
function fleetViewKey(dispatcher: FleetDispatcher): string {
  return dispatcher.view ? `${dispatcher.view.viewId}\u0000${dispatcher.view.revision}` : "";
}

/** PRD #2737 (issue #2876) — a kept press and where it is now, as the deck's last listing shows it. */
export interface FleetKeptPressStage extends FleetKeptPress<FleetPageButtonPress> {
  stage: FleetPagePressStage | undefined;
}

/** Whether a press may still reach the dispatcher, or nothing can say whether it did: the button that sends its text again sends nothing. */
function mayStillArrive(stage: FleetPagePressStage | undefined): boolean {
  return stage?.forgotten === true || pageUnsettled(stage);
}

/**
 * PRD #2737 (issue #2876) — which of a dispatcher's `kept` presses holds the
 * button `pressed` in the view shown ({@link fleetPressHolding}). A pressed
 * button is still shown while the view draws one at its place that sends its
 * text: the page's button of its key, or the structured button of its
 * component with what the user chose or typed (`values`). In the view it was
 * pressed in a structured button is there whatever its inputs say since.
 */
export function fleetPressHeld(dispatcher: FleetDispatcher, values: ReadonlyMap<string, unknown> | undefined, kept: readonly FleetKeptPressStage[], pressed: FleetPressedButton): FleetKeptPressStage | undefined {
  const view = parsedFleetView(dispatcher.view?.messages);
  const viewKey = fleetViewKey(dispatcher);
  const stillSends = (componentId: string, press: PagePress): boolean => {
    const node = view.drawn.includes(componentId) ? view.byId.get(componentId) : undefined;
    if (isFleetPage(node)) return typeof node?.html === "string" && fleetPageButtons(node.html).some((button) => button.text === press.text && fleetPressOnButton(press, button.key));
    return node?.component === "PromptButton" && (press.view === viewKey || fleetControlsOnScreen([dispatcher], () => values).some((control) => control.sourceComponentId === componentId && control.text === press.text));
  };
  return fleetPressHolding(pressed, viewKey, kept, (entry: FleetKeptPressStage) => mayStillArrive(entry.stage), stillSends);
}

/**
 * PRD #2737 (issue #2876) — what ends a hold, as its words name it, so they name only a control drawn for that press: the
 * deck's answer is awaited (`answer`), Check again can still ask the deck about it (`check`), only "I checked, clear
 * this" settles it (`clear`), Cancel takes it off the dispatcher's queue (`cancel`), or it settles by itself (`wait`).
 */
type FleetHoldWay = "answer" | "check" | "clear" | "cancel" | "wait";

/** What ends the hold of a press of `dispatcher` now; `state` is what its component's presses say in the view shown, where Check again is drawn. */
export function fleetHoldWay({ press, stage }: FleetKeptPressStage, dispatcher: FleetDispatcher, state: FleetPressState | undefined): FleetHoldWay {
  const listed = dispatcher.deliveries.find((delivery) => delivery.requestId === press.requestId);
  if (stage?.stage === "not-confirmed") return listed === undefined && state?.uncertainPresses?.some((one) => one.requestId === press.requestId && one.forgotten === undefined) === true ? "check" : "clear";
  /* The deck said it took it, so no answer is awaited any more: the next listing says where it is. */
  if (listed === undefined) return press.answer === "sent" ? "wait" : "answer";
  return deliveryWords(listed).cancellable ? "cancel" : "wait";
}

/** What a press of a button says while an earlier press of its text may still reach the dispatcher (issue #2876), by where that press is and what ends its hold (`way`). `where` the user finds its warning: under the page, or under the view. */
export function fleetHoldRefusal({ press, stage }: FleetKeptPressStage, way: FleetHoldWay, where: "page" | "view"): string {
  const first = `your first press of ${quotedText(press.text)}`;
  switch (way) {
    case "answer": return `Nothing was sent: ${first} is still waiting for the deck's answer.`;
    case "cancel": return `Nothing was sent: ${first} is still waiting to reach the agent. Cancel it under the ${where} if you no longer want it.`;
    case "wait": return `Nothing was sent: ${first} is still waiting to reach the agent. This button works again once that press is settled.`;
    case "check": return fleetPressUncertain(press.text);
    case "clear": {
      const why = press.answer === "uncertain" && press.listed !== true
        ? `the deck's answer to ${first} was lost, so it may have reached the agent`
        : stage?.forgotten === true
          ? `the deck no longer lists ${first}, so it cannot say whether it reached the agent`
          : `the deck could not confirm ${first}, so it may have reached the agent`;
      return `Nothing was sent: ${why}. Once you have checked, “${FLEET_DISMISS_UNCERTAIN}” under the ${where} lets you press it again.`;
    }
  }
}

/** Why a structured view's button cannot be pressed while an earlier press of its text may still reach the dispatcher. Said under the button, which the user has not pressed. */
function fleetHoldWhy({ press }: FleetKeptPressStage, way: FleetHoldWay): string {
  const first = `Held: your earlier press of ${quotedText(press.text)}`;
  switch (way) {
    case "answer": return `${first} is still waiting for the deck's answer.`;
    case "check": return `${first} was not confirmed, so it may have reached the agent. “Check again” under the view asks the deck about it.`;
    case "clear": return `${first} was not confirmed, so it may have reached the agent. Once you have checked, “${FLEET_DISMISS_UNCERTAIN}” under the view lets you press it again.`;
    default: return `${first} is still waiting to reach the agent. This button works again once that press is settled.`;
  }
}

/** What Send in a page's confirm step, a click that landed on the page being replaced, and Press again say when the page shown now no longer has that choice (`fleetPageChoiceButton`): no button sends that text, or only one of another decision does. True of both. */
function fleetPageChoiceGone(text: string): string {
  return `Nothing was sent: the page changed before your press of ${quotedText(text)} went out, and its choices are not the same now. Read the page, then choose again.`;
}

/** What a press of a page's button says when the user had no time to read it: the page change that brought or changed it was on the screen a moment before (`early` in `FleetPageMessage`). */
function fleetPagePressEarly(text: string): string {
  return `Nothing was sent: the page changed just before your press of ${quotedText(text)}. Read the page, then choose again.`;
}

/** What the view that replaced a page has in its place: another page, one too large to draw, or none. */
type FleetPageAfter = "page" | "too-large" | "none";
/** How a sentence about a page that is gone ends, by what there is now. */
const FLEET_PAGE_NONE_AFTER: Readonly<Record<Exclude<FleetPageAfter, "page">, string>> = {
  "too-large": ", and the new page is too large to draw.",
  none: ", and the new view has no page.",
};

/** What the dock says when a new view closes a page's open confirm step. Of the view, not the page: any new view closes the step, one with the same page too. */
function fleetPageReviewClosed(text: string, now: FleetPageAfter): string {
  return `Nothing was sent: the agent updated its view while you were checking ${quotedText(text)}${now === "page" ? ". Read the page, then choose again." : FLEET_PAGE_NONE_AFTER[now]}`;
}

/** What a click on a page says that arrives once its frame is gone, with no page to draw in its place. */
function fleetPageGone(text: string, now: Exclude<FleetPageAfter, "page">): string {
  return `Nothing was sent: the page changed before your press of ${quotedText(text)} went out${FLEET_PAGE_NONE_AFTER[now]}`;
}

/** What a press of a page button says while another button of its decision holds it, by what ends that button's press (`way`). */
function fleetPageDecisionHeld({ press, stage }: FleetKeptPressStage, way: FleetHoldWay): string {
  if (stage?.taken === true) return fleetDecisionTaken(press.text);
  const other = `Nothing was sent: another choice of this decision (${quotedText(press.text)})`;
  switch (way) {
    case "check": return `${other} was not confirmed, so it may have reached the agent. “Check again” under the page asks the deck about it.`;
    case "clear": return `${other} was not confirmed, so it may have reached the agent. Once you have checked, “${FLEET_DISMISS_UNCERTAIN}” under the page lets you press this button.`;
    case "cancel": return `${other} is still on its way to the agent. Its buttons work again if that press turns out not sent or is cancelled.`;
    default: return `${other} is still on its way to the agent. Its buttons work again if that press turns out not sent.`;
  }
}

/** A deck target of a page, resolved from the deck's own checked fact: what it opens and what its badge says. */
export type FleetPageTargetFact =
  | { kind: "agent"; agentId: string; label: string; status: string }
  | { kind: "pull_request" | "issue"; url: string; number: number; label: string; result: Record<string, unknown>; stale: boolean };

/**
 * PRD #2737 — what a page's `data-fleet-open` or `data-fleet-ref` target
 * (`agent:<agent id>`, `pr:<number>`, `issue:<number>`) names, from the fact
 * the deck checked for exactly that target (`checkedRefs`, keyed by the
 * target as the page wrote it), or why it names nothing: never anything the
 * page itself says. `undefined` when `target` is not a deck target.
 */
export function fleetPageTargetOf(dispatcher: FleetDispatcher, target: string): FleetPageTargetFact | string | undefined {
  const parsed = fleetPageTarget(target);
  if (parsed === undefined) return undefined;
  /* As the deck keys its facts (PR #2918 review): the target without ASCII whitespace at either end. */
  const key = fleetPageTargetKey(target);
  const fact = own(dispatcher.checkedRefs as Readonly<Record<string, Record<string, unknown> | undefined>>, key);
  const named = quotedText(key, DISPLAY_LIMITS.name);
  /* The deck checks a target only when its whole key passes its id rule, so no other is opened: a space inside it, or a key over 64 characters, is refused here as there. */
  if (!fleetPageTargetKeyValid(key)) return `Nothing was opened: ${named} is not a target the deck reads (at most 64 letters, digits, “-”, “_”, “.” and “:”, with no space).`;
  if (parsed.kind === "agent") {
    if (parsed.value === "") return "Nothing was opened: the page names an agent with no id.";
    const agentId = fact && typeof fact === "object" ? factField(fact, "agentId", "agent_id") : "";
    if (agentId === "" || str(fact?.status) === "not_found") return `Nothing was opened: the deck has not found the agent ${named} names.`;
    /* The fact answers for this target only when its agent is the one the target names, matched as the deck matches it: by agent id, by name, by pane id, then by name in any case. */
    const agentName = str(fact?.agent);
    const wanted = parsed.value.trim();
    /* The fact's `agent` is the target's own value or the agent's display name: either matches here. */
    const ascii = (text: string) => text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
    const matches = wanted === agentId || wanted === agentName || wanted === factField(fact!, "paneId", "pane_id") || (agentName !== "" && ascii(wanted) === ascii(agentName));
    if (!matches) return `Nothing was opened: the deck has not found the agent ${named} names.`;
    return { kind: "agent", agentId, label: str(fact?.agent) || agentId, status: str(fact?.status) };
  }
  const word = parsed.kind === "pr" ? "pull request" : "issue";
  if (!/^[1-9]\d{0,9}$/.test(parsed.value)) return `Nothing was opened: ${named} does not name a ${word} number.`;
  const number = Number(parsed.value);
  const kind = parsed.kind === "pr" ? "pull_request" : "issue";
  if (!fact || typeof fact !== "object" || str(fact.kind) !== kind || fact.number !== number) return `Nothing was opened: the deck has not checked ${word} #${number}.`;
  const ref = asCardRef(key, fact);
  const result = ref.result as Record<string, unknown>;
  if (!openableReference(ref) || ref.url === undefined) return `Nothing was opened: the deck could not check ${word} #${number}.`;
  return { kind, url: ref.url, number, label: str(result.title) || `${word} #${number}`, result, stale: str(result.status) === "stale" || result.stale === true };
}

/** The tone of an agent's status, for its badge. */
function agentTone(status: string): string {
  const word = cardStatusClass(status);
  return word.includes("working") ? "info" : word.includes("needs") || word.includes("waiting") ? "attention" : word.includes("error") || word.includes("failed") ? "danger" : "muted";
}

/** PRD #2737 — the deck's badge for each deck target its checked facts name: the text the frame fills a `data-fleet-ref` with, its tone and its hover title. */
function fleetPageBadges(dispatcher: FleetDispatcher): Record<string, { text: string; tone: string; title: string }> {
  const badges: Record<string, { text: string; tone: string; title: string }> = {};
  for (const target of Object.keys(dispatcher.checkedRefs ?? {})) {
    const fact = fleetPageTargetOf(dispatcher, target);
    if (fact === undefined || typeof fact === "string") continue;
    if (fact.kind === "agent") {
      const status = cardStatusLabel(fact.status);
      const name = displayText(fact.label, DISPLAY_LIMITS.name);
      badges[target] = { text: `${name} · ${status}`, tone: agentTone(fact.status), title: `Agent ${name}: ${status}, as the deck reports it` };
      continue;
    }
    const state = str(fact.result.state);
    const verdict = fact.kind === "pull_request" ? own(VERDICT_WORDS, str(fact.result.verdict)) : undefined;
    const parts = [`#${fact.number}`, ...(state !== "" ? [state] : []), ...(verdict !== undefined && verdict.text !== state ? [verdict.text] : []), ...(fact.stale ? ["may be out of date"] : [])];
    const tone = verdict?.tone ?? (state === "open" ? "info" : "muted");
    badges[target] = { text: parts.join(" · "), tone, title: `${fact.kind === "issue" ? "Issue" : "Pull request"} #${fact.number}: ${displayText(fact.label, DISPLAY_LIMITS.message)}, as the deck checked it` };
  }
  return badges;
}

/** PRD #2737 — the deck's own confirm step for a page button marked `data-fleet-review`: the exact text, and Send or Cancel. */
interface FleetPageReview {
  text: string;
  send: () => void;
}

/**
 * PRD #2737 — a page the dispatcher designed (`HtmlPage`, `ScriptPage`): what
 * the deck keeps and says about its presses and links, around what draws it:
 * {@link BriefPageFrame}, which owns the sandbox and tells this component
 * what the user pressed, or, for a page with scripts (PRD #3038),
 * {@link AgentPageHost}, which asks the user about each text and address the
 * page wants sent or opened before it comes here. A press of
 * a page's prompt button sends exactly its declared text to this dispatcher,
 * through the same press as a PromptButton's, and the frame writes where the
 * press is on that button itself; pressing a button whose press may still
 * reach the dispatcher sends nothing, a button of a decision (`data-fleet-
 * decision`) holds the others while its press is on its way or taken, and a
 * button marked `data-fleet-review` sends only once the user confirms its
 * text in the deck's own step under the page. A link button opens its web
 * page in the user's browser, or a deck target (`agent:`, `pr:`, `issue:`)
 * from the deck's own fact; `data-fleet-ref` elements are filled with the
 * deck's badge for their target, and pressing one opens that target the same
 * way. The full record of each press is the frame's, in the dock
 * under the view ({@link PageProgress}); a link that did not open says why
 * here.
 */
function FleetPage({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const html = typeof node.html === "string" ? node.html : "";
  const tooLarge = useMemo(() => fleetPageTooLarge(html), [html]);
  const scripted = agentPageNeedsNative(node);
  const native = scripted ? appAgentPageNative() : undefined;
  /* A native view is drawn over everything of the app's, so it is hidden while a dialog is open over the pane. */
  const covered = !useNoOverlayAbove(OVERLAY_LAYER.pane);
  const [openWhy, setOpenWhy] = useState<string | undefined>(undefined);
  const [linkClicked] = useState(() => linkAnswers(setOpenWhy));
  const latest = useRef(ctx);
  latest.current = ctx;
  const view = ctx.dispatcher.view;
  const viewKey = view ? `${view.viewId}\u0000${view.revision}` : "";
  /*
   * Each button's latest press, by its key in the page. They are kept beside the deck's presses, which outlive this
   * frame, and read from there: an answer that arrives after the user left Brief is written there too (PR #2918 review),
   * so a frame drawn again shows it rather than a press still sending. Where they are kept, what is not there is gone: the
   * frame's own copy (`localPresses`) is for a caller that keeps none, so no press of a stopped dispatcher comes back from it.
   */
  const keptPresses = (now: DrawContext) => (now.controls.pageButtonsFor === undefined ? undefined : now.controls.pageButtonsFor(now.dispatcher, node.id) ?? NO_PRESSES);
  const [localPresses, setLocalPresses] = useState<ReadonlyMap<string, PagePress>>(() => keptPresses(ctx) ?? new Map());
  const presses = keptPresses(ctx) ?? localPresses;
  const pressesNow = useRef(presses);
  pressesNow.current = presses;
  /* Each change is read at once by the next press, before React draws it: a second click that arrives first still finds the first press on its button. */
  const replacePresses = (next: ReadonlyMap<string, PagePress>) => {
    if (next === pressesNow.current) return;
    pressesNow.current = next;
    latest.current.controls.keepPageButtons?.(latest.current.dispatcher, node.id, next);
    setLocalPresses(next);
  };
  const drawn = useRef(false);
  useEffect(() => {
    drawn.current = true;
    return () => { drawn.current = false; };
  }, []);
  /* What the deck answered a press, kept on it. A refusal keeps why, and records the view shown as it arrives, when that page can say so (`fleetPageNotSentView`): this frame's while it is drawn, else the one the store last saw listed, since this frame still holds the view it was last drawn with. */
  const pressAnswered = (press: PagePress, answered: FleetPressAnswered): PagePress => {
    const { answer, why, code } = answered;
    if (answer === "sent") return fleetPressTaken(press, answered);
    if (answer !== "refused") return { ...press, answer };
    const now = latest.current;
    const own = now.dispatcher.view ? `${now.dispatcher.view.viewId}\u0000${now.dispatcher.view.revision}` : "";
    const shown = drawn.current ? own : now.controls.pageViewFor?.(now.dispatcher, node.id) ?? own;
    const refused: PagePress = { ...press, answer, ...(why !== undefined ? { refusedWhy: why } : {}), ...(code === FLEET_REFUSED_STALE_VIEW ? { viewReplaced: true } : {}) };
    const notSentView = fleetPageNotSentView(refused, shown);
    return notSentView === undefined ? refused : { ...refused, notSentView };
  };
  const changePress = (key: string, change: (press: PagePress | undefined) => PagePress | undefined) => {
    const base = keptPresses(latest.current) ?? pressesNow.current;
    pressesNow.current = base;
    replacePresses(keyedSet(base, key, change(base.get(key))));
  };
  /* When the listing shown arrived, as this frame saw it come: each listing brings its own deliveries. One already shown when the frame was drawn arrived at a time it cannot know. */
  const listing = useRef<{ deliveries: readonly FleetDelivery[]; at: number | undefined }>({ deliveries: fleetListedDeliveries(ctx.dispatcher.deliveries), at: undefined });
  if (listing.current.deliveries !== fleetListedDeliveries(ctx.dispatcher.deliveries)) listing.current = { deliveries: fleetListedDeliveries(ctx.dispatcher.deliveries), at: Date.now() };
  const stageOf = (press: PagePress, now: DrawContext): FleetPagePressStage | undefined => fleetPageStageOf(press, now.dispatcher, now.controls.pressPhaseFor?.(now.dispatcher, press.requestId), listing.current.deliveries === fleetListedDeliveries(now.dispatcher.deliveries) ? listing.current.at : undefined);
  const stages = new Map<string, FleetPagePressStage>();
  for (const [key, press] of presses) {
    const stage = stageOf(press, ctx);
    if (stage !== undefined) stages.set(key, stage);
  }
  /*
   * What a listing shows of each press is kept on the press (`fleetPageListing`): that the deck listed it, a settled
   * stage, which stays once the deck's ledger drops it, and what the dispatcher does once it is delivered. The press store
   * records the same, by the same function, on every listing, whether or not this frame is drawn; recorded here too, so
   * this frame never waits on it.
   */
  useEffect(() => {
    replacePresses(fleetPageListing(pressesNow.current, ctx.dispatcher.deliveries, ctx.dispatcher.status, viewKey));
  }, [ctx.dispatcher.deliveries, ctx.dispatcher.status, viewKey]);
  /* A new view lets go of the presses that are over (`pageOutlivesView`), after the listing that brought it is recorded above, so a press that listing shows not sent keeps its mark on this view. */
  const shownView = useRef(viewKey);
  useEffect(() => {
    if (shownView.current === viewKey) return;
    shownView.current = viewKey;
    replacePresses(new Map([...pressesNow.current].filter(([, press]) => {
      const stage = stageOf(press, latest.current);
      return pageOutlivesView(stage);
    })));
  }, [viewKey, node.id]);
  /* The deck's marks on the page: each pressed button's stage, the decisions its presses hold, and the badges. */
  const holds = [...presses.values()].flatMap((press) => {
    const stage = stages.get(press.key);
    return press.decision !== undefined && press.view === viewKey && holdsDecision(stage) ? [{ decision: press.decision, except: press.button ?? press.key }] : [];
  });
  /* Each stage by the button pressed. Two presses may name one button, each with a text of its own (`keepApart`). */
  const marked = [...stages].map(([key, stage]) => ({ key: presses.get(key)?.button ?? key, stage, text: presses.get(key)?.text ?? "" }));
  const marks: FleetPageMarks = {
    /* With the text the press sent, so a mark kept across views lands only on a button that still sends it. */
    stages: marked.map(({ key, stage, text }) => ({ key, stage: stage.stage, words: stage.words, reason: stage.reason, text })),
    holds,
    refs: fleetPageBadges(ctx.dispatcher),
  };
  /* Why each pressed button is where it is, for the dock's hover preview, which names the button by its key. */
  const reasonsKey = JSON.stringify(marked.map(({ key, stage, text }) => [key, { reason: stage.reason, text }]));
  useEffect(() => {
    latest.current.setPageReasons?.(node.id, new Map(JSON.parse(reasonsKey) as [string, PageReason][]));
  }, [reasonsKey, node.id]);
  useEffect(() => () => latest.current.setPageReasons?.(node.id, undefined), [node.id]);
  const htmlNow = useRef(html);
  htmlNow.current = html;
  /* A refusal of an early press ("still waiting for the deck's answer", "was not confirmed") describes the earlier press's state: once that press stops sending or stops being uncertain, the refusal is stale and goes. */
  const pressState = ctx.controls.pressStateFor?.(ctx.dispatcher, node.id);
  const sending = pressState?.sending === true;
  const uncertain = pressState?.uncertain === true;
  const was = useRef({ sending, uncertain });
  useEffect(() => {
    if ((was.current.sending && !sending) || (was.current.uncertain && !uncertain)) latest.current.setPageRefused?.(node.id, undefined);
    was.current = { sending, uncertain };
  }, [sending, uncertain, node.id]);
  /* Every press kept of this dispatcher: this page's as they are now, before React draws them, and those of its other pages and structured views. */
  const keptOfAll = (now: DrawContext): FleetKeptPressStage[] => [
    ...[...pressesNow.current.values()].map((press) => ({ componentId: node.id, press, stage: stageOf(press, now) })),
    ...(now.controls.keptPressesFor?.(now.dispatcher) ?? []).filter((entry) => entry.componentId !== node.id),
  ];
  /* What ends the hold of one of those presses now. */
  const wayOut = (entry: FleetKeptPressStage, now: DrawContext) => fleetHoldWay(entry, now.dispatcher, now.controls.pressStateFor?.(now.dispatcher, entry.componentId));
  /*
   * The refusal the dock shows while another press holds a button (`why`), and the same words as that press gives them
   * now (`say`; `undefined` once it holds nothing). It goes as soon as the two differ: the press moved on, so a control
   * the refusal names may be gone from the screen.
   */
  const refusedOver = useRef<{ why: string; say: (now: DrawContext) => string | undefined } | undefined>(undefined);
  useEffect(() => {
    const over = refusedOver.current;
    if (over === undefined || over.say(latest.current) === over.why) return;
    refusedOver.current = undefined;
    if (latest.current.pageRefused?.get(node.id) === over.why) latest.current.setPageRefused?.(node.id, undefined);
  });
  /* A button whose id now sends another text is pressed while its last press may still arrive: that press keeps its record, its warning and its hold beside the new one. */
  const keepApart = (key: string, now: DrawContext) => {
    const was = pressesNow.current.get(key);
    if (was === undefined || !mayStillArrive(stageOf(was, now))) return;
    const apart = fleetStructuredKey(was.requestId);
    changePress(apart, () => ({ ...was, key: apart, button: key }));
  };
  /* The button of the page shown that is `choice`, the one with `key` first; for a text only a script of the page makes up, which no button declares, that text as it was asked for (PRD #3038). */
  const choiceNow = (choice: FleetPageChoice, key: string | undefined): FleetPageButton | undefined =>
    fleetPageChoiceButton(htmlNow.current, choice, key) ?? (scripted ? agentPageOwnPress(htmlNow.current, choice, key) : undefined);
  /* The deck's confirm step for a button marked for review: `send` runs only once the user chooses Send for exactly that text, with the button of the page shown then that is the same choice. The page may have changed while the step was open: a choice it no longer has sends nothing. */
  const confirmFirst = (choice: FleetPageChoice, key: string | undefined, send: (button: FleetPageButton) => void) => latest.current.setPageReview?.(node.id, {
    text: choice.text,
    send: () => {
      latest.current.setPageReview?.(node.id, undefined);
      const button = choiceNow(choice, key);
      if (button === undefined) { latest.current.setPageRefused?.(node.id, fleetPageChoiceGone(choice.text)); return; }
      send(button);
    },
  });
  /*
   * A press of one of the page's buttons, `key` in the page: nothing goes
   * while an earlier press of its text may still reach the dispatcher, made
   * on this button or on one that is gone (issue #2876, `fleetPressHeld`),
   * while another button of its decision holds it, or, for a button marked
   * for review, until the user confirms its text. Answers why nothing was
   * sent, the deck's answer, or `undefined` while the user confirms it. Why
   * nothing was sent is also drawn in the dock, unless the caller draws it
   * (`quiet`).
   */
  const pagePress = (key: string | undefined, text: string, decision: string | undefined, review: boolean, quiet = false): string | Promise<string | undefined> | undefined => {
    const now = latest.current;
    now.setPageRefused?.(node.id, undefined);
    refusedOver.current = undefined;
    const refuse = (why: string): string => {
      if (!quiet) now.setPageRefused?.(node.id, why);
      return why;
    };
    /* Refused over another press, in words that hold only as long as that press stays where it is. */
    const refuseOver = (holding: FleetKeptPressStage, holds: (stage: FleetPagePressStage | undefined) => boolean, words: (entry: FleetKeptPressStage, way: FleetHoldWay) => string): string => {
      const why = words(holding, wayOut(holding, now));
      refusedOver.current = {
        why,
        say: (later) => {
          const entry = keptOfAll(later).find(({ press }) => press.requestId === holding.press.requestId);
          return entry === undefined || !holds(entry.stage) ? undefined : words(entry, wayOut(entry, later));
        },
      };
      return refuse(why);
    };
    if (!text) return refuse(FLEET_PAGE_PRESS_EMPTY);
    /* The daemon refuses a press longer than a control may send: the frame refuses it first and says why, so the preview and the receipts always show the whole of what went out. */
    if (codePointPrefix(text, FLEET_LIMITS.sentText).cut) return refuse(FLEET_PAGE_TOO_LONG);
    if (decision !== undefined && codePointPrefix(decision, FLEET_PAGE_MAX_DECISION).cut) return refuse(FLEET_PAGE_DECISION_TOO_LONG);
    const holding = key === undefined ? undefined : fleetPressHeld(now.dispatcher, now.values, keptOfAll(now), { componentId: node.id, key, text });
    if (holding !== undefined) return refuseOver(holding, mayStillArrive, (entry, way) => fleetHoldRefusal(entry, way, "page"));
    const mine = key !== undefined ? pressesNow.current.get(key) : undefined;
    const mineStage = mine !== undefined ? stageOf(mine, now) : undefined;
    const currentView = fleetViewKey(now.dispatcher);
    /* A decision taken holds until the next view: its own button does not repeat it either, as an Item's does not. */
    if (decision !== undefined && mine !== undefined && mine.decision === decision && mine.view === currentView && holdsDecision(mineStage)) return refuseOver({ componentId: node.id, press: mine, stage: mineStage }, holdsDecision, fleetPageDecisionHeld);
    if (decision !== undefined) {
      for (const other of pressesNow.current.values()) {
        if (other.key === key || other.decision !== decision || other.view !== currentView) continue;
        const stage = stageOf(other, now);
        if (holdsDecision(stage)) return refuseOver({ componentId: node.id, press: other, stage }, holdsDecision, fleetPageDecisionHeld);
      }
    }
    if (review) {
      confirmFirst({ text, decision }, key, (button) => { void pressNow.current(button.key, text, button.decision, false); });
      return undefined;
    }
    now.setPageReview?.(node.id, undefined);
    const requestId = newFleetRequestId();
    if (key !== undefined) keepApart(key, now);
    if (key !== undefined) changePress(key, () => ({ key, requestId, text, ...(decision !== undefined ? { decision } : {}), view: currentView, answer: "sending", pressedAt: Date.now() }));
    const keep = (answer: FleetPressAnswered) => {
      if (key !== undefined) changePress(key, (press) => (press?.requestId === requestId ? pressAnswered(press, answer) : press));
    };
    let heard = false;
    const answered = now.controls.press(now.dispatcher, node.id, text, {}, requestId, key !== undefined, (answer) => {
      heard = true;
      keep(answer);
    }, ...(decision !== undefined ? [decision] : [])).then((why) => {
      /* The deck was never asked: the press was refused before it was sent, for the reason returned. */
      if (!heard) keep(why === undefined ? { answer: "sent" } : { answer: "refused", why });
      return why;
    });
    if (quiet) return answered;
    reportRefusal(answered, (why) => {
      /* A send's own answer is already drawn in the dock, as its line or its Not confirmed block; a press refused before it was sent says why here. */
      const after = latest.current;
      if (why === FLEET_CONTROL_UNCERTAIN || why === FLEET_CONTROL_UNCERTAIN_TYPED || why === after.controls.lineFor?.(after.dispatcher, node.id)) return;
      after.setPageRefused?.(node.id, why);
    });
    return answered;
  };
  const pressNow = useRef(pagePress);
  pressNow.current = pagePress;
  /* The button of the page shown that sends `text`: the one with the key `button` if it still does, else the first. */
  const buttonSending = (text: string, button: string | undefined) => {
    const sending = fleetPageButtons(htmlNow.current).filter((one) => one.text === text);
    return sending.find((one) => one.key === button) ?? sending[0];
  };
  /* Whether any of the page's buttons that send `text` is marked for review: Press again sends the text, whichever of them it presses, so the user confirms it first. So does every text of a page with scripts. */
  const textReviewed = (text: string) => scripted || fleetPageButtons(htmlNow.current).some((one) => one.text === text && one.review === true);
  /* Press again on a press whose dispatcher stopped: the page's button that sends its text, the one pressed then if it still does. One marked for review is confirmed first: no answer comes until the user sends it, and none if they cancel, so the caller's warning stays. */
  const pressTextNow = useRef<FleetPressText>(async () => undefined);
  pressTextNow.current = async (text, button, decision) => {
    const target = buttonSending(text, button) ?? choiceNow({ text, decision }, button);
    if (target === undefined) return fleetPageChoiceGone(text);
    const send = async (one: FleetPageButton) => pressNow.current(one.key, text, one.decision, false, true);
    if (!textReviewed(text)) return send(target);
    return new Promise((answer) => { confirmFirst(target, target.key, (one) => { answer(send(one)); }); });
  };
  /* Press again on one of this page's unconfirmed presses: its warning goes, then its button is pressed afresh, so the new press is kept, and guarded, on that button. One marked for review is confirmed first, and its warning stays until then. */
  const pressAgainNow = useRef<(requestId: string) => boolean>(() => false);
  /* The user checked one of this page's presses and clears it. */
  const clearPress = (press: PagePress) => {
    changePress(press.key, (one) => (one?.requestId === press.requestId ? undefined : one));
    latest.current.controls.clearKeptPress?.(press.requestId);
  };
  /* The dock's word about one of this page's unconfirmed presses: cleared, the press goes; checked, only the deck's own answer that it took or refused the press is kept on it: while it cannot say, or could not be asked, the press stays Not confirmed and holds its button, whatever view is shown by then. */
  const pressSettledNow = useRef<(requestId: string, how: "cleared" | "checked", answered?: FleetPressAnswered) => void>(() => undefined);
  pressSettledNow.current = (requestId, how, answered) => {
    const now = latest.current;
    const press = [...(keptPresses(now) ?? pressesNow.current).values()].find((one) => one.requestId === requestId);
    if (press === undefined) return;
    if (how === "cleared") { clearPress(press); return; }
    if (answered === undefined || answered.answer === "uncertain") return;
    changePress(press.key, (one) => (one?.requestId === requestId ? pressAnswered(one, answered) : one));
  };
  pressAgainNow.current = (requestId: string): boolean => {
    const now = latest.current;
    const press = [...pressesNow.current.values()].find((one) => one.requestId === requestId);
    if (press === undefined) return false;
    const again = (button: FleetPageButton) => {
      const later = latest.current;
      /* The answer still awaited here is let go of through its own warning, which can refuse. One of an earlier view, or that only the deck lists, has none. */
      const { pressStateFor } = later.controls;
      if (pressStateFor === undefined || pressStateFor(later.dispatcher, node.id)?.uncertainPresses?.some((one) => one.requestId === requestId) === true) {
        const why = later.controls.dismissUncertain?.(later.dispatcher, node.id, requestId);
        if (why !== undefined) { later.setPageRefused?.(node.id, why); return; }
        changePress(press.key, (one) => (one?.requestId === requestId ? undefined : one));
      } else clearPress(press);
      void pressNow.current(button.key, press.text, button.decision, false);
    };
    now.setPageRefused?.(node.id, undefined);
    const button = choiceNow(press, fleetPressButton(press));
    if (button === undefined) now.setPageRefused?.(node.id, fleetPageChoiceGone(press.text));
    else if (textReviewed(press.text)) confirmFirst(press, button.key, again);
    else again(button);
    return true;
  };
  /* What the frame heard from its page, but for its own height and scrolling. `held`: the pages its document holds, the one shown now or the one before it. */
  const heard = (message: FleetPageReport, held: FleetPagesHeld) => {
      const now = latest.current;
      /* The page of a Brief behind the terminal is out of the user's reach: nothing it reports is a press, a link followed or a button pointed at. */
      if (now.behind === true) return;
      if (message.kind === "hover") {
        now.setPageHover?.(node.id, message.hovered);
        return;
      }
      if (message.kind === "preview-scroll") {
        /* Page Down or Page Up on the focused button: its preview scrolls by what it shows above its sticky hint, less a line read again, so no line passes behind the hint unseen (PR #2759 review). */
        const preview = now.pageElements?.previews.get(node.id);
        if (preview) {
          const hint = preview.querySelector<HTMLElement>(".fleet-page-hover-more")?.offsetHeight ?? 0;
          preview.scrollTop += message.by * Math.max(preview.clientHeight - hint - FLEET_PREVIEW_OVERLAP, 1);
        }
        return;
      }
      if (message.kind === "prompt-too-long") {
        /* Longer than the frame reads from a page, so longer than a press may send: nothing goes out, and the dock says why. */
        now.setPageRefused?.(node.id, FLEET_PAGE_TOO_LONG);
        return;
      }
      if (message.kind === "open-too-long") {
        linkClicked()(FLEET_PAGE_OPEN_TOO_LONG);
        return;
      }
      if (message.kind === "prompt") {
        /* The dock's own words for an empty or too long text come from `pagePress`. */
        if (message.text === "" || codePointPrefix(message.text, FLEET_LIMITS.sentText).cut) {
          void pressNow.current(message.key, message.text, message.decision, false);
          return;
        }
        /* A button a page change brought, changed or moved a moment ago: the user pressed what was there before, or could not have read this one. */
        if (message.early === true) {
          now.setPageRefused?.(node.id, fleetPagePressEarly(message.text));
          return;
        }
        /* Any other press has to be of a button the page declares: of the page shown, or of the one being replaced, where the click may have landed. That one goes out as a press of the view shown now, so it is sent only if the page shown still has that choice, as from the confirm step, and as a press of the button that is it there: what the dispatcher withdrew never reaches it, and a click never answers a question the user had not read. A review mark of any of them counts, and one the message has. */
        const shown = fleetPagePressed(htmlNow.current, message);
        const before = shown ?? fleetPagePressed(held.now === undefined || held.now === htmlNow.current ? held.before : held.now, message);
        const target = shown ?? (before && fleetPageChoiceButton(htmlNow.current, before, message.key));
        if (target === undefined) {
          now.setPageRefused?.(node.id, before === undefined ? FLEET_PAGE_PRESS_UNKNOWN : fleetPageChoiceGone(message.text));
          return;
        }
        void pressNow.current(shown === undefined ? target.key : message.key, message.text, target.decision, message.review === true || before?.review === true || (shown === undefined && textReviewed(message.text)));
        return;
      }
      const answer = linkClicked();
      if (!message.url) {
        answer("Nothing was opened: the page named no address.");
        return;
      }
      /* A deck target opens in the app, from the deck's own fact; anything else is a web address, which only the user's browser opens. */
      if (fleetPageTarget(message.url) !== undefined) {
        reportRefusal(now.controls.openTarget?.(now.dispatcher, message.url) ?? FLEET_CANNOT_OPEN_TARGET, answer);
        return;
      }
      reportRefusal(now.controls.openWebPage?.(message.url) ?? Promise.resolve(FLEET_CANNOT_OPEN_PAGE), answer);
  };
  /* A text a page with scripts asked to send, which the user has read in full and confirmed in the deck's own question (`AgentPageHost`): that question says why it was not sent. */
  const sendAsked: AgentPageSendCallback = async (request) => {
    const result = await agentPageSend(html, ({ key, text, decision }) => pressNow.current(key, text, decision, false, true))(request);
    const uncertain = !result.ok && (result.reason === FLEET_CONTROL_UNCERTAIN || result.reason === FLEET_CONTROL_UNCERTAIN_TYPED);
    return uncertain ? { ...result, told: FLEET_PAGE_UNCERTAIN_TOLD } : result;
  };
  /* A place such a page asked to open, and the user agreed to. */
  const openAsked = async (place: AgentPagePlace): Promise<string | undefined> => {
    const { controls, dispatcher } = latest.current;
    if (place.kind === "web") return controls.openWebPage === undefined ? FLEET_CANNOT_OPEN_PAGE : controls.openWebPage(place.address);
    /* The deck keys its facts by the target as the page wrote it, whose kind may be in any case. */
    const { kind, value } = place.target;
    const written = Object.keys(dispatcher.checkedRefs ?? {}).find((key) => {
      const target = fleetPageTarget(key);
      return target?.kind === kind && target.value === value;
    });
    return controls.openTarget === undefined ? FLEET_CANNOT_OPEN_TARGET : controls.openTarget(dispatcher, written ?? `${kind}:${value}`);
  };
  const frameDrawn = (drawn: HTMLIFrameElement) => { latest.current.pageElements?.frames.set(node.id, drawn); };
  const frameGone = (drawn: HTMLIFrameElement, win: Window | undefined, held: FleetPagesHeld) => {
    const elements = latest.current.pageElements;
    if (elements?.frames.get(node.id) === drawn) elements.frames.delete(node.id);
    /* A document replaced takes its Sends to preview with it. Its refusal and its confirm step stay: they are of the view, and `DispatcherView` ends them with it. */
    latest.current.setPageHover?.(node.id, undefined);
    /* A click the page posted as its frame went arrives after it: `DispatcherView` hears it, where no page is left to. */
    if (win) elements?.gone.set(node.id, { win, pages: [held.now, held.before] });
  };
  useLayoutEffect(() => {
    const again = latest.current.pageElements?.pressAgain;
    const pressAgainHere = (requestId: string) => pressAgainNow.current(requestId);
    again?.set(node.id, pressAgainHere);
    const settledMap = latest.current.pageElements?.pressSettled;
    const settledHere = (requestId: string, how: "cleared" | "checked", answered?: FleetPressAnswered) => pressSettledNow.current(requestId, how, answered);
    settledMap?.set(node.id, settledHere);
    const textMap = latest.current.pageElements?.pressText;
    const pressTextHere: FleetPressText = (text, button, decision) => pressTextNow.current(text, button, decision);
    textMap?.set(node.id, pressTextHere);
    return () => {
      if (again?.get(node.id) === pressAgainHere) again.delete(node.id);
      if (settledMap?.get(node.id) === settledHere) settledMap.delete(node.id);
      if (textMap?.get(node.id) === pressTextHere) textMap.delete(node.id);
    };
  }, [node.id]);
  /* A page removed takes the rest: the dock never describes a button that is gone, unless the view that took it away says so (`DispatcherView`). */
  useLayoutEffect(() => () => {
    latest.current.setPageRefused?.(node.id, undefined);
    latest.current.setPageReview?.(node.id, undefined);
  }, [node.id]);
  const name = displayText(ctx.dispatcher.name, DISPLAY_LIMITS.name) || "the agent";
  /* A press the deck no longer lists, which nothing can place: it holds its button until the user clears it here. */
  const forgotten = [...presses.values()].flatMap((press): FleetKeptPressStage[] => {
    const stage = stages.get(press.key);
    return stage?.forgotten === true ? [{ componentId: node.id, press, stage }] : [];
  });
  return (
    <div className="fleet-page" data-testid={`fleet-view-page-${domIdentity(node.id)}`}>
      {native !== undefined
        ? <AgentPageHost
            /* The page itself and not its version: a new version is merged into the open page, which keeps what the user typed. */
            page={{ key: JSON.stringify([ctx.controls.deckId ?? "", ctx.dispatcher.dispatcherPaneId, ctx.dispatcher.agentId, ctx.dispatcher.incarnation ?? "", node.id]), html }}
            visible={ctx.behind !== true}
            obscured={covered}
            native={native}
            onSend={sendAsked}
            onOpen={openAsked}
            marks={marks}
          />
        : scripted
        ? <p className="fleet-empty" role="note" data-testid={`fleet-view-page-needs-app-${domIdentity(node.id)}`}>This page runs scripts, so it is shown only in the DOT Deck desktop app. Open this agent&apos;s Brief there.</p>
        : <BriefPageFrame componentId={node.id} html={html} name={name} brought={ctx.arrived === true} marks={marks} onReport={heard} onDrawn={frameDrawn} onGone={frameGone} />}
      {!tooLarge && openWhy !== undefined && <div className="fleet-delivery is-not_delivered" role="alert" data-testid={`fleet-view-page-open-${domIdentity(node.id)}`}>{displayText(openWhy, DISPLAY_LIMITS.message)}</div>}
      <UnplacedPresses kept={forgotten} name={name} again={(press) => (fleetOwnText(node, press) ? () => { pressAgainNow.current(press.requestId); } : undefined)} clear={clearPress} testId={`fleet-view-page-forgotten-${domIdentity(node.id)}`} />
    </div>
  );
}

/** PRD #3038 — whether `press` sent a text that only a script of the page `node` makes up: no button there presses it again, so its warning offers that. */
function fleetOwnText(node: Component, press: PagePress): boolean {
  return agentPageNeedsNative(node) && agentPageOwnPress(node.html as string, press, fleetPressButton(press)) !== undefined;
}

/** PRD #2737 (issue #2876) — the presses nothing can place, each with what is known of it and "I checked, clear this", which sends nothing and lets its button go. `again` answers what presses it again, where no button does. */
function UnplacedPresses({ kept, name, again, clear, testId }: { kept: readonly FleetKeptPressStage[]; name: string; again?: (press: PagePress) => (() => void) | undefined; clear: (press: PagePress) => void; testId: string }) {
  if (kept.length === 0) return null;
  /* Longer than a hold sentence quotes: two presses that begin alike are told apart here, where the user picks which to clear, and nothing follows the sentence but its button. */
  const text = (press: PagePress) => quotedText(press.text, DISPLAY_LIMITS.name);
  return (
    <ul className="fleet-page-forgotten" data-testid={testId}>
      {kept.map(({ press, stage }) => {
        const pressAgain = again?.(press);
        return (
        <li key={press.requestId} className="fleet-delivery is-uncertain" role="status">
          {stage?.forgotten !== true
            ? <>Not confirmed: the deck could not confirm your press of {text(press)}, so it may have reached {name}. Check its terminal.</>
            : press.answer === "uncertain"
            ? <>Not confirmed: the deck's answer to your press of {text(press)} was lost, so nothing can say whether it reached {name}. If it did, {name} answers it in this view.</>
            : <>Not confirmed: the deck no longer lists your press of {text(press)}, so it cannot say whether it reached {name}. If it did, {name} answers it in this view.</>}{" "}
          {pressAgain !== undefined && <PressOwnAgain text={press.text} onPress={pressAgain} />}{" "}
          <ClearPress onClear={() => clear(press)} />
        </li>
        );
      })}
    </ul>
  );
}

/**
 * PRD #2737 — the deck's own confirm step for a page button marked
 * `data-fleet-review`, drawn in the dock and never in the page, so no page
 * can draw one of its own: the exact text the button sends, Send, which sends
 * it once, and Cancel, which sends nothing. Escape cancels it too.
 */
function PageReview({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const review = ctx.pageReview?.get(node.id);
  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => { if (review !== undefined) cancel.current?.focus(); }, [review]);
  if (review === undefined) return null;
  const name = displayText(ctx.dispatcher.name, DISPLAY_LIMITS.name) || "the agent";
  const shown = clampText(review.text, FLEET_LIMITS.sentText);
  const close = () => ctx.setPageReview?.(node.id, undefined);
  return (
    <div
      className="fleet-page-review"
      role="alertdialog"
      aria-label={`Confirm before sending to ${name}`}
      data-testid={`fleet-view-page-review-${domIdentity(node.id)}`}
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        event.stopPropagation();
        close();
      }}
    >
      <SendReview
        asks={agentPageNeedsNative(node) ? `Check this before it is sent to ${name}:` : `The page asks you to check this before it is sent to ${name}:`}
        text={shown}
        cancel={cancel}
        onCancel={close}
        accept={<button type="button" className="button primary compact" title={`Sends exactly this text to ${name}`} onClick={() => review.send()}>Send this text</button>}
      />
    </div>
  );
}

/** What a press of a page's button says when its prompt is longer than a press may send, which the daemon refuses too. */
const FLEET_PAGE_TOO_LONG = `Nothing was sent: this button's prompt is longer than ${FLEET_LIMITS.sentText} characters, more than a press may send. Ask the agent for a shorter one.`;
const FLEET_PAGE_OPEN_TOO_LONG = `Nothing was opened: the page's link or button names an address longer than ${FLEET_PAGE_MAX_TEXT} characters. Ask the agent for a shorter one.`;

/** What a page's link button with a deck target says when nothing on this screen can open one. */
const FLEET_CANNOT_OPEN_TARGET = "Nothing was opened: this window cannot open what the page names.";

/** What a page's link button says when nothing on this screen can open a web page. */
const FLEET_CANNOT_OPEN_PAGE = "This window cannot open a web page in your browser.";

/**
 * PRD #2737 — where a press of a dispatcher's page is now, drawn by the frame
 * under the view, never by the page: Sending while the deck has not answered,
 * then the deck's own stages (waiting and why, typed, delivered), or Not
 * confirmed with Check again, Press again and "I checked, clear this". Every
 * stage shows exactly the text that went out. A delivered press of an earlier
 * page is not shown: once the dispatcher sent a newer page, that page is its
 * answer. An earlier press still waiting to be typed keeps its line and its
 * Cancel, and one the deck reports not sent or not confirmed keeps its
 * outcome, each by its own request id, beside a later press and across new
 * pages, until the deck reports it otherwise or the user dismisses it (PR
 * #2759 review), or, not confirmed, clears it, which also lets go of the
 * buttons it holds (issue #2876): a newer press or page answers nothing
 * about it.
 */
function PageProgress({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const state = ctx.controls.pressStateFor?.(ctx.dispatcher, node.id);
  const refusal = ctx.controls.lineFor?.(ctx.dispatcher, node.id);
  /* Drawn up to `DISPLAY_LIMITS.title`: the app's longest refusal, its quoted text included (`quotedText`), fits whole, and its last sentence is the one that names the way out. */
  const early = ctx.pageRefused?.get(node.id);
  const revision = ctx.dispatcher.view?.revision;
  const listed = latestDelivery(ctx.dispatcher.deliveries, node.id);
  const delivery = listed !== undefined && (listed.revision === undefined || listed.revision === revision || fleetListedWaiting(listed)) ? listed : undefined;
  /* Every press of the page still waiting to be typed keeps its line and its Cancel, beside the newest press's progress: all the page's buttons are one control, so the newest press would otherwise hide an earlier one that has not gone out. So does every press the deck reports not sent or not confirmed, until the user dismisses or clears it, wherever it is drawn: such an outcome is never drawn again, not even as the latest press's stage. */
  const isDismissed = (entry: FleetDelivery) => pressLetGo(entry, ctx.controls) || (pageOutcomeKept(entry) && ctx.controls.pageReceiptDismissed?.(ctx.dispatcher, entry.requestId) === true);
  const drawnByStage = state?.sending === true || state?.uncertain === true || (delivery !== undefined && isDismissed(delivery)) ? undefined : delivery;
  const kept = ctx.dispatcher.deliveries.slice(-FLEET_LIMITS.deliveries).filter((entry) => entry.sourceComponentId === node.id && entry !== drawnByStage
    && (fleetListedWaiting(entry) || (pageOutcomeKept(entry) && !isDismissed(entry))));
  const dismiss = ctx.controls.dismissPageReceipt;
  /* PRD #3038 — an unconfirmed text of the page's own script, learned from the deck's list: no button of the page sends it, so its line offers Press again. */
  const againOf = (entry: FleetDelivery) => {
    const press = pressNotConfirmed(entry) ? ctx.controls.keptPressesFor?.(ctx.dispatcher).find((one) => one.press.requestId === entry.requestId)?.press : undefined;
    return press !== undefined && fleetOwnText(node, press) ? () => { ctx.pageElements?.pressAgain?.get(node.id)?.(entry.requestId); } : undefined;
  };
  const dismissOf = (entry: FleetDelivery) => dismiss !== undefined && pageOutcomeKept(entry) ? () => dismiss(ctx.dispatcher, entry.requestId) : undefined;
  const again = state?.uncertainText === undefined ? undefined : clampText(state.uncertainText, FLEET_LIMITS.sentText);
  const name = displayText(ctx.dispatcher.name, DISPLAY_LIMITS.name) || "the agent";
  /* A press in flight and another button's unconfirmed press are both drawn: the page's buttons are independent, so neither hides the other. */
  const inFlight = state?.sending === true && state.sendingText !== undefined
    ? (
      <div className="fleet-delivery is-sending" role="status" data-testid={`fleet-view-sending-${domIdentity(node.id)}`}>
        <span className="fleet-delivery-state">Sending to {name}…</span>
        <SentText text={clampText(state.sendingText, FLEET_LIMITS.sentText)} clamp />
      </div>
    )
    : null;
  const settledStage = state?.uncertain === true
    ? (
      <div className="fleet-page-uncertain">
        {/* One block for each unconfirmed press: the page's buttons are independent, so each is checked, pressed again or cleared on its own. */}
        {(state.uncertainPresses ?? []).length > 0
          ? state.uncertainPresses!.map((one) => (
            <UncertainPress
              key={one.requestId}
              id={node.id}
              requestId={one.requestId}
              state={{ sending: false, uncertain: true, uncertainText: one.text, ...(one.typed === true ? { typed: true } : {}), ...(one.forgotten !== undefined ? { forgotten: one.forgotten } : {}) }}
              again={clampText(one.text, FLEET_LIMITS.sentText)}
              ctx={ctx}
            />
          ))
          : <UncertainPress id={node.id} state={state} again={again} ctx={ctx} />}
      </div>
    )
    : null;
  const stage = inFlight === null && settledStage === null ? null : <>{inFlight}{settledStage}</>;
  /* The page's latest press is drawn last, in one list with the kept ones: a new view makes it a kept one, and the line stays the same element, with the user's focus on its button. */
  const lines = drawnByStage === undefined ? kept : [...kept, drawnByStage];
  if (stage === null && refusal === undefined && early === undefined && lines.length === 0) return null;
  return (
    <div className="fleet-page-progress" data-testid={`fleet-view-page-progress-${domIdentity(node.id)}`}>
      {lines.map((entry) => <DeliveryLine key={entry.requestId} delivery={entry} controls={ctx.controls} onDismiss={dismissOf(entry)} onPressAgain={againOf(entry)} clamp />)}
      {stage}
      {/* Last: the receipts open at their foot, so why the press just made was not sent is in view however many earlier outcomes are kept (issue #3007). */}
      {early !== undefined && early !== refusal && <PageRefused id={node.id} why={early} />}
      {refusal !== undefined && <div className="fleet-delivery is-not_delivered" role="alert" data-testid={`fleet-view-not-sent-${domIdentity(node.id)}`}>{refusal}</div>}
    </div>
  );
}

/** PRD #2737 — why nothing of a page press was sent, in the dock. */
function PageRefused({ id, why }: { id: string; why: string }) {
  return <div className="fleet-delivery is-not_delivered" role="alert" data-testid={`fleet-view-page-refused-${domIdentity(id)}`}>{displayText(why, DISPLAY_LIMITS.title)}</div>;
}

/** How long a page button's preview stays once the pointer has left the page, so the pointer can reach the preview and scroll it (PR #2759 review). */
const FLEET_PREVIEW_GRACE_MS = 500;
/** The tallest a page button's preview is drawn, as a share of the window. */
const FLEET_PREVIEW_SHARE = 0.6;
/** The room kept between a preview and the button it describes, and the edge of the view, in CSS pixels. */
const FLEET_PREVIEW_GAP = 6;
/** How much of what a preview showed is shown again after a Page Down or Page Up, about a line, in CSS pixels. */
const FLEET_PREVIEW_OVERLAP = 20;

/**
 * Where a page button's preview is drawn, laid over the page and the dock and
 * never adding to the dock's height. Its foot stays at the dock's foot and its
 * top rises as far as the text needs, up to {@link FLEET_PREVIEW_SHARE} of the
 * window, but never over the button it describes: when the text does not fit
 * between that button and the dock's foot and more room is above the button,
 * it is drawn above the button instead. A button whose place is not known
 * keeps the preview within the dock. A text longer than its room scrolls.
 */
function placePreview(preview: HTMLElement, dock: HTMLElement, region: HTMLElement | null, frame: HTMLIFrameElement | undefined, at: FleetPageButtonAt | undefined) {
  /* Uncapping the preview to measure it clamps its scroll to the top: where the user scrolled it is put back, so a receipt that moves the dock never resets it (Qodo on PR #2759, deferred to PRD #2737). */
  const scrolled = preview.scrollTop;
  preview.style.top = "";
  preview.style.maxHeight = "none";
  const natural = preview.offsetHeight;
  const dockBox = dock.getBoundingClientRect();
  const viewTop = Math.max(region?.getBoundingClientRect().top ?? 0, 0) + FLEET_PREVIEW_GAP;
  /* Never over the line that takes the user to the terminal, the dock's last. */
  const floor = (dock.querySelector(".fleet-terminal-needs-you")?.getBoundingClientRect().top ?? dockBox.bottom) - 4;
  const cap = window.innerHeight * FLEET_PREVIEW_SHARE;
  const frameBox = frame?.getBoundingClientRect();
  const button = frame && frameBox && at ? { top: frameBox.top + frame.clientTop + at.top, bottom: frameBox.top + frame.clientTop + at.bottom } : undefined;
  const dockTop = dockBox.top + 8;
  const belowTop = Math.max(viewTop, button ? button.bottom + FLEET_PREVIEW_GAP : dockTop);
  const below = floor - belowTop;
  const above = button ? button.top - FLEET_PREVIEW_GAP - viewTop : 0;
  let top: number;
  let height: number;
  if (natural <= Math.min(below, cap) || below >= above || button === undefined) {
    height = Math.max(0, Math.min(natural, cap, below));
    top = Math.max(belowTop, Math.min(dockTop, floor - height));
  } else {
    height = Math.max(0, Math.min(natural, cap, above));
    top = button.top - FLEET_PREVIEW_GAP - height;
  }
  preview.style.top = `${top - dockBox.top}px`;
  preview.style.maxHeight = `${height}px`;
  preview.scrollTop = scrolled;
}

/**
 * PRD #2737 — the exact text of the page button under the pointer or focus,
 * drawn by the frame over the page and the dock, so what a press sends is read
 * whole before it is pressed, however many receipts the dock keeps. It is
 * laid over them rather than added to the dock: a dock that grew as the
 * pointer reached a button would rise over that button and take its press, so
 * the preview is never drawn over the button either ({@link placePreview}).
 * A text longer than even that room scrolls, and stays readable (PR #2759
 * review): the preview stays a moment after the pointer leaves the page, and
 * for as long as the pointer is on it, so the pointer can scroll it; and
 * while the button has the keyboard's focus, Page Down and Page Up scroll it
 * (the page's bridge), and the preview says so.
 */
function PagePreview({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const reported = ctx.pageHover?.get(node.id);
  /* What the page last reported, held for the grace period after it reports nothing, and while the pointer is on the preview. */
  const [seen, setSeen] = useState(reported);
  const [held, setHeld] = useState<FleetPageHovered | undefined>(undefined);
  /* What was reported when this preview was drawn for a new revision of the view belongs to the page it replaced, whose frame is clearing it: never held. */
  const [replaced] = useState(reported);
  if (seen !== reported) {
    setSeen(reported);
    setHeld(reported === undefined && seen !== replaced ? seen : undefined);
  }
  const inside = useRef(false);
  useEffect(() => {
    if (held === undefined || reported !== undefined) return;
    const timer = window.setTimeout(() => { if (!inside.current) setHeld(undefined); }, FLEET_PREVIEW_GRACE_MS);
    return () => window.clearTimeout(timer);
  }, [held, reported]);
  const hovered = reported ?? held;
  const [more, setMore] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const elements = ctx.pageElements;
  /* The preview last placed: a new one starts at its top, the same one keeps where the user scrolled it. */
  const placedFor = useRef<FleetPageHovered | undefined>(undefined);
  useLayoutEffect(() => {
    const preview = box.current;
    if (!preview) return;
    if (placedFor.current !== hovered) {
      preview.scrollTop = 0;
      placedFor.current = hovered;
    }
    elements?.previews.set(node.id, preview);
    const region = preview.closest<HTMLElement>(BRIEF_SCROLL_REGION);
    const place = () => {
      const frame = elements?.frames.get(node.id);
      if (preview.parentElement) placePreview(preview, preview.parentElement, region, frame, hovered?.at);
      const scrollable = preview.scrollHeight > preview.clientHeight + 1;
      setMore(scrollable);
      /* The word names the preview it measured, so the page never takes it for another's. */
      frame?.contentWindow?.postMessage({ type: FLEET_PAGE_PREVIEW, scrollable, ...(hovered?.preview !== undefined ? { preview: hovered.preview } : {}) }, "*");
    };
    place();
    region?.addEventListener("scroll", place, { passive: true });
    window.addEventListener("resize", place);
    /* A receipt that grows or shrinks the dock moves its top, which the preview is placed from: it is placed again, so it never comes to cover its button (PR #2759 review). The preview itself never sizes the dock. */
    const dock = typeof ResizeObserver === "function" ? preview.parentElement : null;
    const observer = dock ? new ResizeObserver(place) : undefined;
    if (dock) observer?.observe(dock);
    return () => {
      observer?.disconnect();
      region?.removeEventListener("scroll", place);
      window.removeEventListener("resize", place);
      if (elements?.previews.get(node.id) === preview) elements.previews.delete(node.id);
      elements?.frames.get(node.id)?.contentWindow?.postMessage({ type: FLEET_PAGE_PREVIEW, scrollable: false, ...(hovered?.preview !== undefined ? { preview: hovered.preview } : {}) }, "*");
    };
  }, [hovered, more, elements, node.id]);
  if (hovered === undefined) return null;
  const name = displayText(ctx.dispatcher.name, DISPLAY_LIMITS.name) || "the agent";
  /* A pressed button's preview says first where its press is: the button shows that as an icon and a colour. */
  /* As the bridge draws a kept mark: only over a button that sends what was pressed, never one that took its id since. */
  const pressed = hovered.key !== undefined ? ctx.pageReasons?.get(node.id)?.get(hovered.key) : undefined;
  const reason = pressed !== undefined && (pressed.text === "" || (hovered.kind === "prompt" && hovered.text === pressed.text)) ? pressed.reason : undefined;
  return (
    <div
      ref={box}
      className="fleet-page-hover"
      data-testid={`fleet-view-page-hover-${domIdentity(node.id)}`}
      onMouseEnter={() => { inside.current = true; }}
      onMouseLeave={() => {
        inside.current = false;
        if (reported === undefined) setHeld(undefined);
      }}
    >
      {reason !== undefined && <span className="fleet-page-hover-stage" data-testid={`fleet-view-page-hover-stage-${domIdentity(node.id)}`}>{reason}</span>}
      {hovered.kind === "prompt"
        ? <><span className="fleet-page-hover-label">Sends to {name}:</span><span className="fleet-delivery-text"><ExactText text={hovered.text} /></span></>
        : fleetPageTarget(hovered.url) !== undefined
        ? <span className="fleet-page-hover-label">{displayText(fleetPageOpenTitle(fleetPageTargetKey(hovered.url)), DISPLAY_LIMITS.message)}</span>
        : <><span className="fleet-page-hover-label">Opens in your browser:</span><span className="fleet-delivery-text">{displayText(hovered.url, FLEET_LIMITS.sentText)}</span></>}
      {more && <span className="fleet-page-hover-more" data-testid={`fleet-view-page-hover-more-${domIdentity(node.id)}`}>Longer than this box: scroll it, or press Page Down and Page Up while the button has focus.</span>}
    </div>
  );
}

/** Whether the deck reports a page's press not sent or not confirmed: an outcome the dock keeps until the user dismisses or clears it. */
function pageOutcomeKept(delivery: FleetDelivery): boolean {
  return fleetListedUnconfirmed(delivery) || delivery.typedState === "failed" || (delivery.typedState === undefined && delivery.state === "not_delivered");
}

/** Whether `id` is a PromptButton, which a side-by-side container draws bare. */
function isPromptButton(view: ParsedView, id: string): boolean {
  return view.byId.get(id)?.component === "PromptButton";
}

/** Whether a PromptButton has any receipt line to draw. */
function hasReceipt(node: Component, ctx: DrawContext): boolean {
  const { problem, refusal, state, delivery, holding } = promptModel(node, ctx);
  return problem !== undefined || holding !== undefined || refusal !== undefined || state?.uncertain === true || delivery !== undefined;
}

/** The receipt lines of the PromptButtons among `ids`, under the row they sit in, in the row's order; nothing when none has one. */
function RowReceipts({ ids: row, ctx }: { ids: readonly string[]; ctx: DrawContext }) {
  const prompts = row.flatMap((id) => {
    const node = ctx.view.byId.get(id);
    return node && node.component === "PromptButton" && hasReceipt(node, ctx) ? [node] : [];
  });
  if (prompts.length === 0) return null;
  return <div className="fleet-row-receipts">{prompts.map((node) => <PromptReceipts key={node.id} node={node} ctx={ctx} />)}</div>;
}

/*
 * A ChoicePicker. Each option is drawn whole up to the catalog's bound for an
 * option (`FLEET_LIMITS.option`, the daemon's `MAX_SHORT_CHARS`), so two
 * options the daemon accepts never look alike (round 10 of the 2026-11-28
 * review); only text past that bound, from a daemon that let it through, is
 * clamped on screen. What a pick sets, and so what a button sends, is always
 * the option itself.
 */
function ChoicePicker({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const path = str(node.path);
  const options = ids(node.options, FLEET_LIMITS.options);
  const multiple = node.multiple === true;
  const display = oneOf(node.display, ["checkboxes", "chips", "dropdown"], multiple ? "checkboxes" : "dropdown");
  const current = ctx.values.get(path);
  const chosen = new Set(Array.isArray(current) ? current.map(str) : str(current) === "" ? [] : [str(current)]);
  const label = node.label === undefined ? undefined : words(node.label, DISPLAY_LIMITS.name);
  const pick = (option: string) => {
    if (!multiple) return chosen.has(option) ? "" : option;
    const next = new Set(chosen);
    if (next.has(option)) next.delete(option);
    else next.add(option);
    return options.filter((candidate) => next.has(candidate));
  };
  if (display === "dropdown" && !multiple) {
    return (
      <label className="fleet-field">
        {label !== undefined && <span className="fleet-input-label">{label}</span>}
        <select className="fleet-select" value={[...chosen][0] ?? ""} onChange={(event) => { if (event.target.value) ctx.setValue(path, event.target.value); }}>
          <option value="" disabled>Choose…</option>
          {options.map((option) => <option key={option} value={option}>{words(option, FLEET_LIMITS.option)}</option>)}
        </select>
      </label>
    );
  }
  if (display === "chips") {
    return (
      <div className="fleet-picker is-chips" role="group" aria-label={label}>
        {label !== undefined && <span className="fleet-input-label" aria-hidden="true">{label}</span>}
        {options.map((option) => (
          <button key={option} type="button" className={`fleet-choice-chip${chosen.has(option) ? " is-chosen" : ""}`} aria-pressed={chosen.has(option)} onClick={() => { if (option) ctx.setValue(path, pick(option)); }}>
            {chosen.has(option) && <Check size={11} aria-hidden="true" />}<span>{words(option, FLEET_LIMITS.option)}</span>
          </button>
        ))}
      </div>
    );
  }
  return (
    <fieldset className="fleet-picker is-checkboxes">
      {label !== undefined && <legend className="fleet-input-label">{label}</legend>}
      {options.map((option) => (
        <label key={option} className="fleet-check">
          <input type={multiple ? "checkbox" : "radio"} name={`${ctx.group}:${path}`} checked={chosen.has(option)} onChange={() => { if (option) ctx.setValue(path, pick(option)); }} />
          <span>{words(option, FLEET_LIMITS.option)}</span>
        </label>
      ))}
    </fieldset>
  );
}

/**
 * A TextField. What is typed or pasted is kept as it is, never cleaned
 * behind the user's back; when it could not be sent — longer than a control
 * may send, a line break in a one-line field, or a character that shows
 * nothing or reorders the text (review of 2026-11-28, blocker 1) — the field
 * says why, and every button that uses it stays disabled and shows the
 * character as a marker.
 */
function TextField({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const path = str(node.path);
  const value = str(ctx.values.get(path));
  const multiline = node.multiline === true;
  const problem = value === "" ? undefined : fleetTypedProblem(value, multiline);
  const problemId = `${ctx.group}:${path}:problem`;
  const placeholder = node.placeholder === undefined ? undefined : words(node.placeholder, DISPLAY_LIMITS.name);
  const common = {
    className: `fleet-text${problem !== undefined ? " is-invalid" : ""}`,
    placeholder,
    value,
    "aria-invalid": problem !== undefined,
    "aria-describedby": problem !== undefined ? problemId : undefined,
  };
  return (
    <div className="fleet-field-group">
      <label className="fleet-field">
        {node.label !== undefined && <span className="fleet-input-label">{words(node.label, DISPLAY_LIMITS.name)}</span>}
        {multiline
          ? <textarea {...common} rows={3} onChange={(event) => ctx.setValue(path, event.target.value)} />
          : <input {...common} onChange={(event) => ctx.setValue(path, event.target.value)} />}
      </label>
      {problem !== undefined && <small className="fleet-field-problem" role="alert" id={problemId} data-testid={`fleet-view-field-problem-${domIdentity(node.id)}`}>{problem}</small>}
    </div>
  );
}

/**
 * Issue #2616 — an Item: the decision about one thing, drawn as the deck's
 * checked reference to it, a one-line summary, the dispatcher's
 * recommendation, the actions beside them, and details the user opens with
 * Details (closed at first). The view says what each part is; this only
 * places them.
 */
function Item({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const [openHere, setOpenHere] = useState(false);
  const { reference, actions, details } = itemParts(ctx.view, node);
  const held = ctx.controls.itemExpanded !== undefined && ctx.controls.toggleItem !== undefined;
  const expanded = held ? ctx.controls.itemExpanded?.(ctx.dispatcher, node.id) === true : openHere;
  const toggle = (): string | undefined => {
    if (held) return ctx.controls.toggleItem?.(ctx.dispatcher, node.id);
    setOpenHere((open) => !open);
    return undefined;
  };
  const named = reference === undefined ? undefined : fleetReferenceOf(ctx.dispatcher, ctx.view, reference);
  const label = named?.label ?? words(node.summary, DISPLAY_LIMITS.name);
  const detailsId = `${ctx.group}:${node.id}:details`;
  return (
    <section className="fleet-item" data-testid={`fleet-view-item-${domIdentity(node.id)}`}>
      {reference !== undefined && <div className="fleet-item-ref"><Node id={reference} ctx={ctx} /></div>}
      <p className="fleet-item-summary"><Prose text={prose(node.summary, FLEET_LIMITS.text)} /></p>
      {node.recommendation !== undefined && str(node.recommendation) !== "" && <p className="fleet-item-recommendation"><Prose text={prose(node.recommendation, FLEET_LIMITS.text)} /></p>}
      {actions.length > 0 && <div className="fleet-item-actions">{actions.map((id) => <Node key={id} id={id} ctx={ctx} bare />)}</div>}
      {actions.length > 0 && <RowReceipts ids={actions} ctx={ctx} />}
      {details.length > 0 && (
        <>
          <button
            type="button"
            className="button secondary compact fleet-item-toggle"
            aria-expanded={expanded}
            aria-controls={detailsId}
            title={expanded ? "Hide the details" : "Show the details"}
            onClick={() => { if (label) toggle(); }}
          >Details</button>
          {/* Closed details draw nothing (PR #2622 review): what is inside them is not on the page. */}
          <div className="fleet-item-details" id={detailsId} hidden={!expanded} data-testid={`fleet-view-item-details-${domIdentity(node.id)}`}>
            {expanded && details.map((id) => <Node key={id} id={id} ctx={ctx} />)}
          </div>
        </>
      )}
    </section>
  );
}

/** PRD #3038 — whether a page is drawn in a native view, which needs a place that does not scroll: not among the other components, but beside them (`DispatcherView`). */
function drawnNative(node: Component): boolean {
  return agentPageNeedsNative(node) && appAgentPageNative() !== undefined;
}

/** The components that only place others: with nothing in them they show nothing. */
const PLACES_ONLY = new Set(["Column", "Row", "List"]);

/**
 * One component and what it draws. Only components the parse admitted to the
 * drawn tree are drawn, each once (`ParsedView.childrenOf`, bounded in size
 * and depth), so the recursion is as deep and as wide as that tree and no
 * more (review finding 8; round 4).
 */
function Node({ id, ctx, bare = false }: { id: string; ctx: DrawContext; bare?: boolean }): ReactNode {
  const node = ctx.view.byId.get(id);
  if (!node || (id !== "root" && !ctx.view.parentOf.has(id))) return null;
  const children = (list: string[]) => list.map((child) => <Node key={child} id={child} ctx={ctx} />);
  /* Only this node's admitted children (`ParsedView.childrenOf`): each drawn once, and only those it draws. */
  const kids = drawnChildren(ctx.view, node);
  const gap = `gap-${oneOf(node.gap, ["s", "m", "l"], "m")}`;
  const facts = ctx.dispatcher.checkedRefs as Readonly<Record<string, Record<string, unknown> | undefined>>;
  switch (node.component) {
    case "Text": {
      const variant = oneOf(node.variant, ["h1", "h2", "h3", "body", "caption", "quote"], "body");
      const Tag = variant === "h1" || variant === "h2" || variant === "h3" ? variant : variant === "quote" ? "blockquote" : "p";
      return <Tag className={`fleet-text-run v-${variant} ${tone(node.tone)}`}><Prose text={prose(node.text, FLEET_LIMITS.text)} /></Tag>;
    }
    case "Column": return <div className={`fleet-column ${gap}`}>{children(kids)}</div>;
    case "Row": {
      const row = (
        <div className={`fleet-row ${gap} align-${oneOf(node.align, ["start", "center", "end"], "center")}${node.wrap === false ? " no-wrap" : ""}`}>
          {kids.map((child) => {
            const weight = Number(ctx.view.byId.get(child)?.weight);
            return <div key={child} className="fleet-cell" style={weight > 0 ? { flex: `${weight} 1 0`, minWidth: 0 } : undefined}><Node id={child} ctx={ctx} bare={isPromptButton(ctx.view, child)} /></div>;
          })}
        </div>
      );
      /* Issue #2616 — buttons side by side keep their slots: their receipts go under the row. */
      return kids.some((child) => isPromptButton(ctx.view, child)) ? <div className="fleet-row-block">{row}<RowReceipts ids={kids} ctx={ctx} /></div> : row;
    }
    case "List": {
      const horizontal = oneOf(node.direction, ["vertical", "horizontal"], "vertical") === "horizontal";
      const list = <div className={`fleet-list dir-${horizontal ? "horizontal" : "vertical"}`}>{kids.map((child) => <div key={child} className="fleet-list-item"><Node id={child} ctx={ctx} bare={horizontal && isPromptButton(ctx.view, child)} /></div>)}</div>;
      return horizontal && kids.some((child) => isPromptButton(ctx.view, child)) ? <div className="fleet-row-block">{list}<RowReceipts ids={kids} ctx={ctx} /></div> : list;
    }
    case "Card": return <section className={`fleet-card ${tone(node.tone)}`}>{children(kids)}</section>;
    case "Divider": return <hr className="fleet-divider" />;
    case "Icon": {
      /* The class names the icon the catalog drew, or `unknown`: never the view's own word (review finding 9). */
      const name = str(node.name);
      const known = own(ICONS, name) !== undefined ? name : undefined;
      const Glyph = (known !== undefined ? own(ICONS, known) : undefined) ?? CircleHelp;
      return <Glyph size={14} className={`fleet-icon icon-${known ?? "unknown"}`} aria-hidden="true" />;
    }
    case "Stat": return <div className={`fleet-stat ${tone(node.tone)}`}><strong>{words(node.value, DISPLAY_LIMITS.name)}</strong><span>{words(node.label, DISPLAY_LIMITS.name)}</span></div>;
    case "Chip": return <span className={`fleet-chip ${tone(node.tone)}`}>{words(node.text, DISPLAY_LIMITS.name)}</span>;
    case "Progress": {
      const max = Number(node.max) > 0 ? Number(node.max) : 1;
      const value = Math.max(0, Math.min(max, Number(node.value) || 0));
      return (
        <div className={`fleet-progress ${tone(node.tone)}`}>
          <div className="fleet-progress-head"><span>{words(node.label, DISPLAY_LIMITS.name)}</span><small>{value} of {max}</small></div>
          <div className="fleet-progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={max} aria-valuenow={value} aria-label={words(node.label, DISPLAY_LIMITS.name) || undefined}><i style={{ width: `${(value / max) * 100}%` }} /></div>
        </div>
      );
    }
    case "Chart": {
      const data = bounded(node.data, FLEET_LIMITS.chartPoints).filter((row): row is Record<string, unknown> => typeof row === "object" && row !== null);
      const title = node.title === undefined ? undefined : words(node.title, DISPLAY_LIMITS.name);
      if (str(node.kind) === "donut") {
        const total = data.reduce((sum, row) => sum + Math.max(0, Number(row.value) || 0), 0) || 1;
        let offset = 0;
        return (
          <figure className="fleet-chart is-donut">
            {title !== undefined && <figcaption>{title}</figcaption>}
            <div className="fleet-donut-body">
              <svg viewBox="0 0 42 42" width="112" height="112" aria-hidden="true">
                <circle className="fleet-donut-track" cx="21" cy="21" r="15.9155" />
                {data.map((row, at) => {
                  const share = (Math.max(0, Number(row.value) || 0) / total) * 100;
                  const arc = <circle key={at} className={`fleet-donut-arc ${tone(row.tone)}`} cx="21" cy="21" r="15.9155" strokeDasharray={`${share} ${100 - share}`} strokeDashoffset={25 - offset} />;
                  offset += share;
                  return arc;
                })}
              </svg>
              <ul>{data.map((row, at) => <li key={at}><i className={`fleet-dot ${tone(row.tone)}`} />{words(row.label, DISPLAY_LIMITS.name)} <strong>{words(row.value, DISPLAY_LIMITS.name)}</strong></li>)}</ul>
            </div>
          </figure>
        );
      }
      const top = Math.max(1, ...data.map((row) => Number(row.value) || 0));
      return (
        <figure className="fleet-chart is-bar">
          {title !== undefined && <figcaption>{title}</figcaption>}
          {data.map((row, at) => (
            <div key={at} className="fleet-bar-row">
              <span className="fleet-bar-label">{words(row.label, DISPLAY_LIMITS.name)}</span>
              <span className="fleet-bar-track"><i className={tone(row.tone)} style={{ width: `${(Math.max(0, Number(row.value) || 0) / top) * 100}%` }} /></span>
              <strong>{words(row.value, DISPLAY_LIMITS.name)}</strong>
            </div>
          ))}
        </figure>
      );
    }
    case "Board": {
      const lanes = kids.filter((child) => ctx.view.byId.get(child)?.component === "Lane");
      return <div className="fleet-board" style={{ gridTemplateColumns: `repeat(${Math.max(1, lanes.length)}, minmax(0, 1fr))` }}>{children(lanes)}</div>;
    }
    case "Lane":
      return (
        <section className={`fleet-lane ${tone(node.tone)}`}>
          <header><span>{words(node.title, DISPLAY_LIMITS.name)}</span><b>{kids.length}</b></header>
          <div className="fleet-lane-body">{children(kids)}</div>
        </section>
      );
    case "Timeline": {
      const items = bounded(node.items, FLEET_LIMITS.timelineItems).filter((item): item is Record<string, unknown> => typeof item === "object" && item !== null);
      return <ol className="fleet-timeline">{items.map((item, at) => <li key={at}><i className={`fleet-dot ${tone(item.tone)}`} /><time>{words(item.time, DISPLAY_LIMITS.name)}</time><span className="fleet-timeline-text"><Prose text={prose(item.text, FLEET_LIMITS.timelineText)} /></span></li>)}</ol>;
    }
    case "DeckRef": {
      /* Issue #2616 — a reference the deck checked opens the page it checked. */
      const target = fleetReferenceOf(ctx.dispatcher, ctx.view, node.id);
      const fact = str(node.kind) === "main-ci" ? <MainCiFact fact={own(facts, node.id)} /> : <ReferenceFact id={node.id} node={node} fact={own(facts, node.id)} />;
      return (
        <span className="fleet-ref" data-testid={`fleet-view-ref-${node.id}`}>
          {target ? <ReferenceOpener componentId={node.id} target={target} ctx={ctx}>{fact}</ReferenceOpener> : fact}
        </span>
      );
    }
    case "AgentRef": {
      const fact = own(facts, node.id);
      const status = str(fact?.status);
      const target = fleetReferenceOf(ctx.dispatcher, ctx.view, node.id);
      const body = (
        <>
          <strong>{words(node.agent, DISPLAY_LIMITS.name)}</strong>
          {fact === undefined
            ? <small className="fleet-ref-words">checking…</small>
            : status === "not_found"
              ? <span className="fleet-chip tone-muted">not on this daemon</span>
              : <span className={`status-label ${cardStatusClass(status)}`}>{cardStatusLabel(status)}</span>}
        </>
      );
      return (
        <span className="fleet-agent" data-testid={`fleet-view-ref-${node.id}`}>
          {target ? <ReferenceOpener componentId={node.id} target={target} ctx={ctx}>{body}</ReferenceOpener> : body}
        </span>
      );
    }
    case "Item": return <Item node={node} ctx={ctx} />;
    case "ChoicePicker": return <ChoicePicker node={node} ctx={ctx} />;
    case "TextField": return <TextField node={node} ctx={ctx} />;
    case "PromptButton": return <PromptButton node={node} ctx={ctx} bare={bare} />;
    case "HtmlPage":
    case "ScriptPage": return drawnNative(node) ? null : <FleetPage node={node} ctx={ctx} />;
    case FLEET_PLACEHOLDER_COMPONENT: return <p className="fleet-text-run v-caption tone-muted fleet-needs-newer-app" data-testid={`fleet-view-needs-newer-app-${domIdentity(node.id)}`}>{FLEET_PLACEHOLDER_TEXT}</p>;
    default: return null;
  }
}

/** How often the header's age of a view is read again while the Brief is open. */
const FLEET_AGE_TICK_MS = 15_000;

/**
 * PRD #2737 — how old a view is, in the overview's own words ("just now",
 * "2m ago"), read again every {@link FLEET_AGE_TICK_MS} while it is drawn;
 * `undefined` when the view has no time the deck can honestly relate to now.
 */
function useViewAge(composedAt: string | null | undefined): { label: string; title: string } | undefined {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), FLEET_AGE_TICK_MS);
    return () => window.clearInterval(timer);
  }, []);
  if (!composedAt) return undefined;
  const at = Date.parse(composedAt);
  return Number.isFinite(at) ? displayActivity(at, Math.max(now, Date.now())) : undefined;
}

/** The line the deck writes above a dispatcher's view: who, when, how long ago, asked, not answering, and Refresh. */
function DeckLine({ dispatcher, controls }: { dispatcher: FleetDispatcher; controls: FleetDeckControls }) {
  const composed = fleetClock(dispatcher.view?.composedAt);
  const age = useViewAge(dispatcher.view?.composedAt);
  const asked = fleetClock(dispatcher.askedAt);
  const name = displayText(dispatcher.name, DISPLAY_LIMITS.name) || "agent";
  const notice = controls.noticeFor?.(dispatcher);
  return (
    <>
    <header className="fleet-deck-line" data-testid="fleet-view-header">
      <strong className="fleet-deck-line-name">{name}</strong>
      <span className={`status-label ${cardStatusClass(dispatcher.status)}`}>{cardStatusLabel(dispatcher.status)}</span>
      {composed !== "" ? <span className="fleet-deck-line-when">composed {composed}</span> : <span className="fleet-deck-line-when">no page yet</span>}
      {age !== undefined && <span className="fleet-deck-line-age" title={`This page was composed ${age.title}`} data-testid="fleet-view-age">{age.label}</span>}
      {asked !== "" && <span className="fleet-deck-line-when" title={`The deck asked ${name} for a fresh page. ${dispatcher.view ? "The one below is its last until that arrives." : "It shows below when it arrives."}`}>{dispatcher.view ? "update requested" : "page requested"} {asked}</span>}
      {dispatcher.notAnswering && <span className="fleet-chip tone-attention fleet-not-answering" title="Asked for a fresh page and has not sent one within 5 minutes. Its last page and its buttons stay usable.">not answering</span>}
      <button
        type="button"
        className="button secondary compact fleet-refresh"
        aria-label="Refresh"
        title={`Ask ${name} for a fresh page now`}
        onClick={() => controls.refresh(dispatcher)}
      ><RefreshCw size={13} aria-hidden="true" /><span>Refresh</span></button>
    </header>
    {notice !== undefined && (
      <div className="overview-banner fleet-notice" role="status" data-testid="fleet-view-notice">
        <span>{displayText(notice, DISPLAY_LIMITS.message)}</span>
        <button type="button" aria-label="Dismiss" onClick={() => controls.dismissNotice?.(dispatcher)}><X size={13} aria-hidden="true" /></button>
      </div>
    )}
    </>
  );
}

/**
 * Issue #2620 (review D6), PRD #2737 — what a press not confirmed when its
 * dispatcher stopped says. True whether the deck restarted, another agent took
 * the pane or the dispatcher was closed, and whether the agent now shown kept
 * the conversation or is another one: no listing says which.
 */
export function fleetRestartLostWords(): string {
  return "Not confirmed: the agent stopped before this press was confirmed, so it may or may not have got it. Check what it did before you press again; if it came back with its conversation, it may then get this twice:";
}

/**
 * Issue #2620 (review D6) — the button of the view now shown that Press again
 * on a press whose dispatcher stopped presses: one showing exactly
 * its text, the same control if the view still has it, else the only one.
 * A page the dispatcher designed (PRD #2737) is one control whose buttons
 * each send their `data-fleet-prompt`: it is a target when one of its
 * buttons sends exactly that text (PR #2759 review).
 * A text a page's script made up (PRD #3038) is on no button: its target is the
 * page of the same id, which has the user confirm it.
 * `undefined` when none, or more than one control, shows that text.
 */
function fleetRestartPressTarget(entry: FleetLostPress, dispatcher: FleetDispatcher, values: ReadonlyMap<string, unknown> | undefined): FleetControlOnScreen | undefined {
  const view = parsedFleetView(dispatcher.view?.messages);
  const pages = drawnPages(view)
    .filter((page) => typeof page.html === "string" && fleetPageSends(page.html, entry.text))
    .map((page): FleetControlOnScreen => ({ dispatcher, sourceComponentId: page.id, text: entry.text, values: {}, cut: false }));
  const same = [...fleetControlsOnScreen([dispatcher], () => values).filter((control) => !control.cut && control.text === entry.text), ...pages];
  const target = same.find((control) => control.sourceComponentId === entry.sourceComponentId) ?? (same.length === 1 ? same[0] : undefined);
  if (target !== undefined || same.length > 0) return target;
  const asked = drawnPages(view).find((page) => page.id === entry.sourceComponentId && agentPageNeedsNative(page) && agentPageOwnPress(page.html as string, entry, entry.button) !== undefined);
  return asked && { dispatcher, sourceComponentId: asked.id, text: entry.text, values: {}, cut: false };
}

/** Issue #2620 — one press not confirmed when its dispatcher stopped: its text, Press again where a dispatcher is shown in its pane, and a Dismiss that sends nothing. */
function RestartLostLine({ entry, dispatcher, values, controls, pageElements }: { entry: FleetLostPress; dispatcher?: FleetDispatcher; values?: ReadonlyMap<string, unknown>; controls: FleetDeckControls; pageElements?: FleetPageElements }) {
  const [why, setWhy] = useState<string | undefined>(undefined);
  const target = dispatcher !== undefined && controls.pressRestartLost !== undefined ? fleetRestartPressTarget(entry, dispatcher, values) : undefined;
  const shown = clampText(entry.text, FLEET_LIMITS.sentText);
  return (
    <div className="fleet-delivery is-uncertain" data-testid="fleet-view-restart-lost-entry">
      {entry.agentName !== undefined && <span>Pressed for {displayText(entry.agentName, DISPLAY_LIMITS.name)}, which had this pane before.</span>}
      <span>{fleetRestartLostWords()}</span>
      <span className="fleet-delivery-text"><ExactText text={shown} /></span>
      <ExactTextNote text={shown} />
      {dispatcher !== undefined && target?.text !== undefined && (
        <button
          type="button"
          className="button secondary compact fleet-press-again"
          aria-label={`${FLEET_PRESS_AGAIN}: ${exactTextString(shown).replace(/\s+/g, " ").trim()}`}
          title="Sends this text to the agent as a new press, with the button of the view now shown. The first one was not confirmed, so the agent may get it twice."
          onClick={() => {
            setWhy(undefined);
            reportRefusal(entry.text ? controls.pressRestartLost!(dispatcher, entry.requestId, target.sourceComponentId, target.text!, target.values, pageElements?.pressText?.get(target.sourceComponentId)) : FLEET_PRESS_AGAIN_EMPTY, setWhy);
          }}
        >{FLEET_PRESS_AGAIN}</button>
      )}
      {controls.dismissRestartLost !== undefined && (
        <button type="button" className="fleet-restart-lost-dismiss" aria-label="Dismiss" title="Sends nothing. Use it once you have checked the agent's terminal." onClick={() => controls.dismissRestartLost?.(entry.requestId)}><X size={13} aria-hidden="true" /></button>
      )}
      {why !== undefined && <span className="fleet-delivery-why" role="alert">{displayText(why, DISPLAY_LIMITS.message)}</span>}
    </div>
  );
}

/** Issue #2620 — the presses not confirmed when their dispatcher stopped, each with its text. */
function RestartLostLines({ entries, dispatcher, values, controls, pageElements, testId }: { entries: readonly FleetLostPress[]; dispatcher?: FleetDispatcher; values?: ReadonlyMap<string, unknown>; controls: FleetDeckControls; pageElements?: FleetPageElements; testId: string }) {
  if (entries.length === 0) return null;
  return (
    <div className="fleet-restart-lost" role="status" data-testid={testId}>
      {entries.map((entry) => <RestartLostLine key={entry.requestId} entry={entry} dispatcher={dispatcher} values={values} controls={controls} pageElements={pageElements} />)}
    </div>
  );
}

/**
 * PRD #3014 — the Dashboard's notice of a press not confirmed when its agent
 * stopped and whose pane is gone, so no Brief can show it: the agent, the
 * exact text and a Dismiss that sends nothing. `deck` names the deck when
 * there is more than one. No Press again: there is no agent to send it to.
 */
export function FleetLostPressBanner({ entry, deck, onDismiss }: { entry: FleetLostPress; deck?: string; onDismiss: () => void }) {
  const name = displayText(entry.agentName ?? "", DISPLAY_LIMITS.name) || "an agent";
  const shown = clampText(entry.text, FLEET_LIMITS.sentText);
  return (
    <div className="overview-banner fleet-lost-press" role="status" data-testid="overview-lost-press">
      <div>
        <span>Not confirmed: {name}{deck !== undefined ? ` on ${deck}` : ""} stopped before this press was confirmed, and its pane is gone. It may or may not have got it:</span>{" "}
        <span className="fleet-delivery-text"><ExactText text={shown} /></span>{" "}
        <ExactTextNote text={shown} />
      </div>
      <button type="button" aria-label="Dismiss" title="Sends nothing." onClick={onDismiss}><X size={13} aria-hidden="true" /></button>
    </div>
  );
}

/** `current` with `key` set to `value`, or removed when `value` is `undefined`; `current` itself when nothing changes. */
function keyedSet<T>(current: ReadonlyMap<string, T>, key: string, value: T | undefined): ReadonlyMap<string, T> {
  if (value === undefined ? !current.has(key) : current.get(key) === value) return current;
  const next = new Map(current);
  if (value === undefined) next.delete(key);
  else next.set(key, value);
  return next;
}

/**
 * PRD #3014 — whether a press may be why the agent now waits for the user: one
 * still on its way, or that the agent took and has not stopped working on
 * since, whatever pages it sent meanwhile. A press it finished with, or that
 * was not sent, is not. One made before the app started, or in another window,
 * is followed the same way from the first listing that shows it.
 */
function pressMayNeedUser(dispatcher: FleetDispatcher, controls: FleetDeckControls): boolean {
  return dispatcher.view !== null
    && (controls.keptPressesFor?.(dispatcher) ?? []).some(({ press, stage }) => press.answered !== true && stage !== undefined && stage.stage !== "not-sent");
}

/** One agent's Brief: the deck's line, then the page it composed. `arrived` when it came into a Brief the user already had open. */
function DispatcherView({ dispatcher, arrived, behind, controls, values, setValue }: { dispatcher: FleetDispatcher; arrived: boolean; behind: boolean; controls: FleetDeckControls; values: ReadonlyMap<string, unknown>; setValue: (path: string, value: unknown) => void }) {
  const view = useMemo(() => parsedFleetView(dispatcher.view?.messages), [dispatcher.view?.messages]);
  const instance = useId();
  const merged = useMemo(() => {
    const next = new Map(view.data);
    for (const [path, value] of values) next.set(path, value);
    return next;
  }, [values, view.data]);
  const [pageHover, setPageHoverMap] = useState<ReadonlyMap<string, FleetPageHovered>>(() => new Map());
  const setPageHover = (componentId: string, hovered: FleetPageHovered | undefined) => setPageHoverMap((current) => keyedSet(current, componentId, hovered));
  const [pageReasons, setPageReasonsMap] = useState<ReadonlyMap<string, ReadonlyMap<string, PageReason>>>(() => new Map());
  const setPageReasons = (componentId: string, reasons: ReadonlyMap<string, PageReason> | undefined) => setPageReasonsMap((current) => keyedSet(current, componentId, reasons !== undefined && reasons.size > 0 ? reasons : undefined));
  const pageElements = useRef<FleetPageElements>({ frames: new Map(), previews: new Map(), pressAgain: new Map(), pressSettled: new Map(), pressText: new Map(), gone: new Map() }).current;
  const viewKey = fleetViewKey(dispatcher);
  const [pageRefused, setPageRefusedMap] = useState<ReadonlyMap<string, string>>(() => new Map());
  const setPageRefused = (componentId: string, why: string | undefined) => setPageRefusedMap((current) => keyedSet(current, componentId, why));
  const [pageReview, setPageReviewMap] = useState<ReadonlyMap<string, FleetPageReview>>(() => new Map());
  const setPageReview = (componentId: string, review: FleetPageReview | undefined) => setPageReviewMap((current) => keyedSet(current, componentId, review));
  /* Whether a page drawn for the first time now came into what the user already had open: this dispatcher did, or it was drawn with another view, or with none yet. A page can then land where the user was about to click something else. */
  const [late] = useState(arrived);
  const drawnView = useRef<string | undefined>(undefined);
  const ctx: DrawContext = {
    behind,
    arrived: late || (drawnView.current !== undefined && drawnView.current !== viewKey),
    pageReview,
    setPageReview,
    pageHover,
    setPageHover,
    pageReasons,
    setPageReasons,
    pageRefused,
    setPageRefused,
    pageElements,
    dispatcher,
    group: `fleet:${domIdentity(dispatcher.view?.viewId ?? "")}:${instance}`,
    view,
    values: merged,
    setValue,
    controls,
  };
  /* A control's delivery is drawn under its button; one whose button the
     current view no longer has is listed after the view. */
  const pages = drawnPages(view);
  /* PRD #3038 — the pages in native views, and whether the view draws anything else: those fill the place left, and the rest scrolls in an area of its own. */
  const natives = pages.filter(drawnNative);
  const beside = view.cut || view.drawn.some((id) => {
    const node = view.byId.get(id);
    return node !== undefined && !PLACES_ONLY.has(node.component) && !natives.includes(node);
  });
  const composed = natives.length === 0 || beside
    ? <><Node id="root" ctx={ctx} />{view.cut && <p className="fleet-empty" role="note" data-testid="fleet-view-cut">Part of this view is not drawn: it is larger or deeper than Brief draws. Ask the agent for a smaller view.</p>}</>
    : null;
  const pageIds = new Set(pages.map((page) => page.id));
  /* What the view shown has for a page of the view before. */
  const pageAfter = (componentId: string): FleetPageAfter => {
    const page = pages.find(({ id }) => id === componentId) ?? pages[0];
    return page === undefined ? "none" : typeof page.html === "string" && fleetPageTooLarge(page.html) ? "too-large" : "page";
  };
  /* PRD #2737 — a new view is on the screen. What the dock said of the one before goes, and a confirm step it closes says so: the user was reading the text of a page that is gone. In a layout effect, so it is done before the next click is handled: an effect React runs later would erase what that click has just been told (PR #2918 review). */
  useLayoutEffect(() => {
    if (drawnView.current === viewKey) return;
    drawnView.current = viewKey;
    setPageHoverMap((current) => (current.size === 0 ? current : new Map()));
    setPageRefusedMap((current) => (current.size === 0 && pageReview.size === 0 ? current : new Map([...pageReview].map(([id, { text }]) => [id, fleetPageReviewClosed(text, pageAfter(id))]))));
    setPageReviewMap((current) => (current.size === 0 ? current : new Map()));
    /* The frames this view took away are kept until the next one. */
    for (const [id, page] of pageElements.gone) {
      if (page.seen === true) pageElements.gone.delete(id);
      else page.seen = true;
    }
  });
  /* Going to Terminal ends the preview and the confirm step, as leaving Brief always has: nothing is sent, and neither takes the keyboard back on return. */
  useLayoutEffect(() => {
    if (!behind) return;
    setPageHoverMap((current) => (current.size === 0 ? current : new Map()));
    setPageReviewMap((current) => (current.size === 0 ? current : new Map()));
  }, [behind]);
  /* A click a page posted as its frame was taken away, for a page too large to draw or a view with no page, arrives once that frame is gone: Chromium still names its window as the source, WebKit none. It is this page's when the page it held has that button. Nothing is sent, and the dock says why. A frame still drawn hears its own (`FleetPage`). */
  const lateClick = useRef<(event: MessageEvent) => void>(() => undefined);
  lateClick.current = (event) => {
    if (event.origin !== "null" || pageElements.gone.size === 0) return;
    const message = fleetPageMessage(event.data);
    if (message?.kind !== "prompt") return;
    for (const [id, page] of pageElements.gone) {
      if (pageElements.frames.has(id) || (event.source !== null && event.source !== page.win) || (event.data as { componentId?: unknown }).componentId !== id) continue;
      if (!page.pages.some((html) => fleetPagePressed(html, message) !== undefined)) continue;
      const now = pageAfter(id);
      setPageRefused(id, now === "page" ? fleetPageChoiceGone(message.text) : fleetPageGone(message.text, now));
    }
  };
  useEffect(() => {
    const listen = (event: MessageEvent) => lateClick.current(event);
    window.addEventListener("message", listen);
    return () => window.removeEventListener("message", listen);
  }, []);
  /* What was said of a page the view shown does not have: no page's own progress is there to draw it. */
  const refusedElsewhere = [...pageRefused].filter(([id]) => !pageIds.has(id));
  const promptIds = new Set(promptButtons(view).map((prompt) => prompt.id));
  /* A page draws every delivery of its own; a button, its latest one. */
  const drawnByControl = (delivery: FleetDelivery) => pageIds.has(delivery.sourceComponentId) || (promptIds.has(delivery.sourceComponentId) && latestDelivery(dispatcher.deliveries, delivery.sourceComponentId) === delivery);
  /* PRD #2737 (issue #2876) — each press not confirmed that no control shown here draws itself, with its way out: it holds the buttons that send its text until the user clears it. One whose answer was lost in the view shown is its button's own warning. */
  const unplaced = (controls.keptPressesFor?.(dispatcher) ?? []).filter(({ componentId, press, stage }) => {
    if (stage?.stage !== "not-confirmed" || pageIds.has(componentId)) return false;
    const listed = dispatcher.deliveries.find((delivery) => delivery.requestId === press.requestId);
    return listed !== undefined ? !drawnByControl(listed) : stage.forgotten === true || press.view !== viewKey;
  });
  const unplacedIds = new Set(unplaced.map(({ press }) => press.requestId));
  /* A message an older desktop sent is nothing of this page's. Of a control the view no longer has, the latest delivery; of any, every earlier one still on its way, with its Cancel. */
  const leftOver = dispatcher.deliveries.slice(-FLEET_LIMITS.deliveries).filter((delivery) => !drawnByControl(delivery) && delivery.sourceComponentId !== FLEET_MESSAGE_SOURCE_ID && !unplacedIds.has(delivery.requestId) && !pressLetGo(delivery, controls));
  const latestOf = new Map(leftOver.map((delivery) => [delivery.sourceComponentId, delivery]));
  const orphaned = leftOver.filter((delivery) => fleetListedWaiting(delivery) || (!promptIds.has(delivery.sourceComponentId) && latestOf.get(delivery.sourceComponentId) === delivery));
  return (
    <article className={`fleet-dispatcher${pages.length > 0 ? " has-page" : ""}${natives.length > 0 ? " has-native-page" : ""}${fleetBriefWaiting(dispatcher, controls) ? " is-waiting" : ""}`} data-testid={`fleet-view-dispatcher-${dispatcher.dispatcherPaneId}`} aria-label={`Brief of ${displayText(dispatcher.name, DISPLAY_LIMITS.name) || "the agent"}`}>
      <DeckLine dispatcher={dispatcher} controls={controls} />
      <RestartLostLines entries={(controls.restartLost?.() ?? []).filter((entry) => entry.dispatcherPaneId === dispatcher.dispatcherPaneId)} dispatcher={dispatcher} values={values} controls={controls} pageElements={pageElements} testId={`fleet-view-restart-lost-${domIdentity(dispatcher.dispatcherPaneId)}`} />
      {typeof dispatcher.refused === "string" && dispatcher.view === null
        ? <p className="fleet-empty" role="note" data-testid="fleet-view-refused">The deck could not draw this agent's view: {displayText(dispatcher.refused, DISPLAY_LIMITS.message)}. Press Refresh to ask it for a new one.</p>
        : dispatcher.view
        /* What the dispatcher composed is drawn anew for each publication (keyed by view id and revision), except a view with a page: its frame stays, and each later page is merged into it (PRD #2737). */
        ? <div className="fleet-surface" key={pages.length > 0 ? "page" : `${dispatcher.view.viewId}\u0000${dispatcher.view.revision}`}>{natives.length === 0 ? composed : <>{composed !== null && <div className="fleet-beside">{composed}</div>}{natives.map((page) => <FleetPage key={page.id} node={page} ctx={ctx} />)}</>}</div>
        : <BriefEmpty dispatcher={dispatcher} controls={controls} />}
      <UnplacedPresses kept={unplaced} name={displayText(dispatcher.name, DISPLAY_LIMITS.name) || "the agent"} clear={(press) => controls.clearKeptPress?.(press.requestId)} testId={`fleet-view-unplaced-${domIdentity(dispatcher.dispatcherPaneId)}`} />
      {orphaned.length > 0 && <div className="fleet-sent">{orphaned.map((delivery) => <DeliveryLine key={delivery.requestId} delivery={delivery} controls={controls} />)}</div>}
      {/* PRD #2737 — the frame's own dock, outside what the dispatcher composed: a page press's progress, kept in view as the page scrolls. However many outcomes it keeps, the progress scrolls in its own area of at most a share of the window, newest at the foot, so it never covers the page (PR #2759 review). */}
      <div className={`fleet-dock${pages.length > 0 ? " has-page" : ""}`}>
        {/* Keyed by the view's revision too: a preview held after the pointer left never describes a page the dispatcher has since replaced. */}
        {/* A page's confirm step replaces its Sends to preview: what it would send is what the step shows. */}
        {dispatcher.view && pages.filter((page) => !pageReview.has(page.id)).map((page) => <PagePreview key={`${page.id}\u0000${dispatcher.view?.viewId}\u0000${dispatcher.view?.revision}`} node={page} ctx={ctx} />)}
        {dispatcher.view && pages.map((page) => <PageReview key={page.id} node={page} ctx={ctx} />)}
        {dispatcher.view && pages.length > 0 && (
          <div className="fleet-dock-receipts" data-testid={`fleet-view-dock-receipts-${domIdentity(dispatcher.dispatcherPaneId)}`}>
            <div className="fleet-dock-receipts-list">{pages.map((page) => <PageProgress key={page.id} node={page} ctx={ctx} />)}</div>
          </div>
        )}
        {refusedElsewhere.map(([id, why]) => <PageRefused key={id} id={id} why={why} />)}
        {controls.openTerminal !== undefined && pressMayNeedUser(dispatcher, controls) && (
          <TerminalNeedsYou openTerminal={controls.openTerminal}>{displayText(dispatcher.name, DISPLAY_LIMITS.name) || "The agent"} needs you in its terminal.</TerminalNeedsYou>
        )}
      </div>
    </article>
  );
}

/** The agent waits for the user in its terminal: the words, and the way there. */
function TerminalNeedsYou({ openTerminal, children }: { openTerminal: () => void; children: ReactNode }) {
  return (
    <div className="fleet-terminal-needs-you" role="status" data-testid="brief-terminal-needs-you">
      <BellRing size={13} aria-hidden="true" />
      <span>{children}</span>
      <button type="button" className="button secondary compact" onClick={() => openTerminal()}>Open Terminal</button>
    </div>
  );
}

/** What a Brief says, and reads out, while its first page can still come. */
export const BRIEF_WAITING_WORDS = "Waiting for the agent's page…";

/**
 * PRD #3014 — whether a Brief with no page waits for one: the agent was asked,
 * and nothing says that its answer cannot come. It cannot while the agent waits
 * for the user in its terminal, nor is it waited for once the deck reports it
 * not answering. `dispatcher` is `undefined` until the deck's record of it is read.
 */
export function fleetBriefWaiting(dispatcher: FleetDispatcher | undefined, controls: FleetDeckControls): boolean {
  return (dispatcher === undefined || (dispatcher.view === null && typeof dispatcher.refused !== "string" && !dispatcher.notAnswering))
    && controls.pageOutOfReach !== true
    && controls.openTerminal === undefined
    && (controls.askedForPage === true || fleetClock(dispatcher?.askedAt) !== "");
}

/** What a Brief shows while its agent has sent no page: the wait for it, or why there is none and what to do. */
export function BriefEmpty({ dispatcher, controls }: { dispatcher?: FleetDispatcher; controls: FleetDeckControls }) {
  if (fleetBriefWaiting(dispatcher, controls)) {
    /* The words are read out by the Brief's own status, which stays in place as this comes and goes (`useBriefTab`). */
    return (
      <div className="brief-waiting" data-testid="brief-waiting" aria-hidden="true">
        <span className="brief-waiting-page"><i /><i /><i /><i /></span>
        <p>{BRIEF_WAITING_WORDS}</p>
      </div>
    );
  }
  if (controls.openTerminal !== undefined) {
    return <TerminalNeedsYou openTerminal={controls.openTerminal}>{displayText(dispatcher?.name ?? "", DISPLAY_LIMITS.name) || "The agent"} needs you in its terminal before it can send a page.</TerminalNeedsYou>;
  }
  const words = dispatcher?.notAnswering === true && controls.pageOutOfReach !== true
    ? "The agent has not sent the page it was asked for more than 5 minutes ago. Check its terminal, or press Refresh to ask again."
    : `This agent has not sent a page yet.${controls.canAskForPage === true ? " Press Refresh to ask it for one." : ""}`;
  return <p className="fleet-empty" role="note" data-testid="fleet-view-empty">{words}</p>;
}

/**
 * The Brief's body: the agent's page, or `empty` while there is no row for it.
 * `values` are what the user picked or typed in its inputs, by pane and path,
 * kept by the shell so a press sends the text the screen shows.
 */
export function FleetDeckBody({ views, empty, behind = false, controls, values, setValue }: {
  views: FleetViews;
  /** Whether the Brief is kept behind the terminal, out of the user's reach. */
  behind?: boolean;
  empty?: ReactNode;
  controls: FleetDeckControls;
  values: (dispatcherPaneId: string) => ReadonlyMap<string, unknown>;
  setValue: (dispatcherPaneId: string, path: string, value: unknown) => void;
}) {
  /* Whether the user already has this Brief open: a row that comes from then on came in while they look. */
  const open = useRef(false);
  useEffect(() => { open.current = true; }, []);
  return (
    <div className="fleet-view" data-testid="fleet-view">
      {views.stale !== undefined && (
        <p className="overview-banner fleet-notice" role="status" data-testid="fleet-view-stale">This may be out of date: the deck did not answer the last update ({displayText(views.stale, DISPLAY_LIMITS.message)}). It updates when the deck next answers.</p>
      )}
      {/* Issue #2620 — what was not confirmed when its dispatcher stopped, for a pane the deck no longer lists a dispatcher in. */}
      <RestartLostLines entries={(controls.restartLost?.() ?? []).filter((entry) => !views.dispatchers.some((row) => row.dispatcherPaneId === entry.dispatcherPaneId))} controls={controls} testId="fleet-view-restart-lost" />
      {views.dispatchers.length === 0 && empty}
      {views.dispatchers.map((dispatcher) => (
        <DispatcherView
          /* PRD #2737 — the frame (header, dock) stays mounted while the same agent of the same daemon process holds the pane: a dispatcher's first view, and every later publication with its new view id and revision, replace only what it composed (`.fleet-surface`, keyed by view id and revision), so what the header and the dock show keeps its place and its focus. */
          key={`${dispatcher.dispatcherPaneId}\u0000${dispatcher.agentId}\u0000${dispatcher.incarnation ?? ""}`}
          dispatcher={dispatcher}
          arrived={open.current}
          behind={behind}
          controls={controls}
          values={values(dispatcher.dispatcherPaneId)}
          setValue={(path, value) => setValue(dispatcher.dispatcherPaneId, path, value)}
        />
      ))}
    </div>
  );
}
