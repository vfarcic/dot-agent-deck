/**
 * Issue #2620 — what a press says once the deck types it into the agent's
 * input box (or hands it to the agent's integration) instead of posting it to
 * the agent's inbox: the route it took, where it is now, why it waits, and
 * why it failed, in the words the Fleet view and the agent cards both show.
 * The daemon's words come from `src/typed_delivery.rs` (`Route`,
 * `TypedState`, `WaitReason`, `FailReason`); a word this build does not know
 * reads as the plain state.
 */

/** The typed-delivery fields of one press, as the Fleet listing (camelCase) and the cards (snake_case, through {@link cardTypedLedger}) carry them. */
export interface TypedLedger {
  route?: string;
  inboxReason?: string;
  typedState?: string;
  waitReason?: string;
  failReason?: string;
  typedText?: string;
}

/** A card delivery's typed fields as the cards spell them. */
export interface CardTypedFields {
  route?: string;
  inbox_reason?: string;
  typed_state?: string;
  wait_reason?: string;
  fail_reason?: string;
  typed_text?: string;
}

/** A card delivery's typed fields as {@link TypedLedger}. */
export function cardTypedLedger(delivery: CardTypedFields): TypedLedger {
  return {
    ...(delivery.route !== undefined ? { route: delivery.route } : {}),
    ...(delivery.inbox_reason !== undefined ? { inboxReason: delivery.inbox_reason } : {}),
    ...(delivery.typed_state !== undefined ? { typedState: delivery.typed_state } : {}),
    ...(delivery.wait_reason !== undefined ? { waitReason: delivery.wait_reason } : {}),
    ...(delivery.fail_reason !== undefined ? { failReason: delivery.fail_reason } : {}),
    ...(delivery.typed_text !== undefined ? { typedText: delivery.typed_text } : {}),
  };
}

/**
 * Issue #2620 — the line the deck adds under a press of a page's button
 * (`PRESS_VIEW_LINE` in `src/fleet_view_store.rs`, which a test reads), as the
 * fixture bridge delivers it. Which of the four lines goes out:
 * `fleetViewLines.ts`.
 */
export const FLEET_PRESS_VIEW_LINE = "Before you do this, send the section holding this button again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --sections <path>, where the file holds that section's HTML. What you send replaces the whole section, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work, read the page again with dot-agent-deck fleet get, and send this section with the result together with every other section the outcome changed (where one of them holds another, only the outer one, with both changes); only then may you change or remove the button.";

/** PRD #2737 — the line under a press of any other button (`PRESS_WHOLE_VIEW_LINE` there). */
export const FLEET_PRESS_WHOLE_VIEW_LINE = "Before you do this, send the whole view again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --file <path>. What you send replaces the whole view, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work and send the whole view again with the result; only then may you change or remove the button.";

/** PRD #2737 — the line under a message to a dispatcher with a page (`MESSAGE_VIEW_LINE` there). */
export const FLEET_MESSAGE_VIEW_LINE = "Answer with dot-agent-deck fleet send --reply <text>, and update the sections it changes with dot-agent-deck fleet send --sections <path>.";

/** PRD #2737 — the line under a message to a dispatcher whose view has no page, or that has none yet (`MESSAGE_WHOLE_VIEW_LINE` there). */
export const FLEET_MESSAGE_WHOLE_VIEW_LINE = "Answer with dot-agent-deck fleet send --reply <text>, and if it changes the view, send the whole view again with dot-agent-deck fleet send --file <path>.";

/**
 * How the press reached its agent, as a phrase; `undefined` for a press made
 * with an inbox verb. On the inbox route it says why (ruling 1), from the
 * daemon's `inboxReason`; a daemon that gives none, or a reason this build
 * does not know, reads the general sentence.
 */
export function typedRouteWords(route: string | undefined, inboxReason?: string): string | undefined {
  switch (route) {
    // Issue #2736: a typed press the deck is posting to the inbox, because it couldn't check the box, was never typed.
    case "typed": return inboxReason === "cannot_check_input" ? "going to its inbox: the deck couldn't check that this agent's input box was empty for two minutes" : "typed into its input box";
    case "native": return "sent as your message";
    case "inbox": return `sent to its inbox: ${inboxReasonWords(inboxReason)}`;
    default: return undefined;
  }
}

/** Why a press went to the agent's inbox, and what the user can do about it. */
export function inboxReasonWords(reason: string | undefined): string {
  switch (reason) {
    case "integration_outdated":
      return "this agent was started with the deck's OpenCode plugin or Pi extension from an earlier release. Restart it from the deck to update it; for OpenCode, run dot-agent-deck hooks install --agent opencode first if its presses still go to its inbox after the restart";
    case "integration_not_connected":
      return "the deck's OpenCode plugin or Pi extension in this agent is not connected to the deck. Restart it from the deck if this keeps happening";
    case "no_input_signal":
      return "the deck can't see whether this agent's input box is empty, so it can't type into it";
    case "screen_not_recognised":
      return "the deck doesn't recognise this agent's screen, so it can't type into it";
    case "cannot_check_input":
      return "the deck couldn't check that this agent's input box was empty for two minutes, so it sent it to its inbox instead of typing it";
    default:
      return "the deck can't type into this agent";
  }
}

/** Why a waiting press waits, in the user's words; `who` is the receiving agent ("the dispatcher", or a card's name). */
export function typedWaitWords(reason: string | undefined, who: string): string {
  switch (reason) {
    case "agent_busy": return `Waiting: ${who} is busy. It is sent when ${who} is idle.`;
    case "agent_not_ready": return `Waiting: ${who} is at a prompt or a dialog in its pane. It is sent once that is answered.`;
    case "input_not_empty": return "Waiting: you have text in its input box. Submit or clear it in its pane, and this is sent.";
    case "cannot_check_input": return `Waiting: the deck can't check yet that its input box is empty, and keeps trying. If it still can't after two minutes, it sends this to ${who}'s inbox instead.`;
    case "paste_open": return "Waiting: a paste into its pane has not finished.";
    case "cannot_type": return `Waiting: the deck can't type into ${who} right now. Check its pane.`;
    case "screen_not_recognised": return "Waiting: the deck doesn't recognise its screen yet, so it can't type into it.";
    case "behind_earlier": return `Waiting: behind an earlier press to ${who}.`;
    default: return "Waiting.";
  }
}

/** Why a failed press was not sent, in the user's words. */
export function typedFailWords(reason: string | undefined, who: string): string {
  switch (reason) {
    case "agent_gone": return `Not sent: ${who} exited or was replaced before it was sent.`;
    case "view_replaced": return "Not sent: the dispatcher sent a newer view first. Press again in the new view if you still want it.";
    case "not_taken": return `Not sent: ${who} did not take it.`;
    case "left_in_input": return "Not sent: the text was left in its input box. Check its pane.";
    case "screen_not_recognised": return "Not sent: the deck doesn't recognise its screen, so it typed nothing. Press again and it goes to its inbox.";
    default: return "Not sent.";
  }
}

/** Where a typed or native press is now: what it says, and whether it can still be cancelled. */
export interface TypedStatus {
  text: string;
  /** Only a waiting press can be cancelled: the deck has typed nothing of it yet. */
  cancellable: boolean;
}

/** Issue #2736 — a typed press the deck is posting to the agent's inbox because it couldn't check the box: the daemon names the inbox reason beside the typed state. */
function handingToInbox(ledger: TypedLedger): boolean {
  return ledger.route === "typed" && ledger.inboxReason === "cannot_check_input";
}

/**
 * Issue #2736 (fourth review) — a press the deck posted, or was posting, to the agent's inbox because it couldn't check the box, whose delivery is uncertain with no detail saying why: the daemon reports a post that ended without an answer this way, on the inbox route in the ledger's `uncertain`, so it may or may not be in the inbox. The sentence names the route itself, so it is shown without the route's words. `undefined` for anything else.
 */
export function inboxHandoffUncertainWords(delivery: { route?: string; inboxReason?: string; state: string; detail?: string | null }, who: string): string | undefined {
  if (delivery.route !== "inbox" || delivery.inboxReason !== "cannot_check_input" || delivery.state !== "uncertain" || delivery.detail) return undefined;
  return `Not confirmed: the deck couldn't check that its input box was empty, so it tried to send this to ${who}'s inbox instead, and it may have reached it. Check its inbox before you send it again.`;
}

/** Where the press is now; `undefined` when it carries no typed state (an inbox press, or an older daemon's). */
export function typedStatus(ledger: TypedLedger, who: string): TypedStatus | undefined {
  switch (ledger.typedState) {
    case undefined: return undefined;
    case "waiting": return { text: typedWaitWords(ledger.waitReason, who), cancellable: true };
    case "typing": return { text: ledger.route === "native" ? `Handed to ${who}…` : handingToInbox(ledger) ? `Sending to ${who}'s inbox…` : "Typing into its input box…", cancellable: false };
    case "delivered": return { text: "Delivered", cancellable: false };
    // Ruling 8: a native press whose start the agent's integration cannot prove may have reached it, and is never sent again on its own.
    case "unconfirmed": return { text: ledger.route === "native" ? `Not confirmed: it may have reached ${who}. Check its pane before you send it again.` : "Typed, not confirmed — check its pane", cancellable: false };
    case "failed": return { text: typedFailWords(ledger.failReason, who), cancellable: false };
    case "cancelled": return { text: "Cancelled: nothing was sent", cancellable: false };
    default: return { text: ledger.typedState.replace(/_/g, " "), cancellable: false };
  }
}
