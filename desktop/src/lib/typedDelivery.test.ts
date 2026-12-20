import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { deliverySentence, cardPressCancellable } from "./agentCards";
import { FleetControlUnanswered, isTypedUnanswered } from "./bridge";
import { FLEET_MESSAGE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE, FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE, cardTypedLedger, inboxHandoffUncertainWords, typedFailWords, typedRouteWords, typedStatus, typedWaitWords } from "./typedDelivery";

/*
 * Issue #2620 — what a press says once the deck types it into the agent's
 * input box (or hands it to the agent's integration): the words the Fleet
 * view and the agent cards share.
 */
describe("typed delivery words (issue #2620)", () => {
  /// Scenario: a press waits for each reason the daemon names; each reads as "Waiting:" and a plain reason the user can act on, and only a waiting press can be cancelled.
  it("says why a waiting press waits, in the user's words, and offers Cancel only while it waits", () => {
    const reasons: Record<string, RegExp> = {
      agent_busy: /the dispatcher is busy\. It is sent when the dispatcher is idle/,
      agent_not_ready: /at a prompt or a dialog/,
      input_not_empty: /you have text in its input box/,
      cannot_check_input: /can't check yet that its input box is empty, and keeps trying\. If it still can't after two minutes, it sends this to the dispatcher's inbox instead\./,
      paste_open: /paste/,
      cannot_type: /can't type into the dispatcher/,
      screen_not_recognised: /doesn't recognise its screen/,
      behind_earlier: /behind an earlier press/,
    };
    for (const [reason, words] of Object.entries(reasons)) {
      const status = typedStatus({ route: "typed", typedState: "waiting", waitReason: reason }, "the dispatcher");
      expect(status?.text, reason).toMatch(/^Waiting: /);
      expect(status?.text, reason).toMatch(words);
      expect(status?.cancellable, reason).toBe(true);
    }
    expect(typedWaitWords("a_reason_from_a_newer_deck", "the dispatcher")).toBe("Waiting.");
    // Issue #2736: the box may already be empty, so the line does not tell the user to clear it.
    expect(typedWaitWords("cannot_check_input", "the dispatcher")).not.toMatch(/clear|Submit/);
  });

  /// Scenario: a press is typing, handed over, delivered, typed but not confirmed, handed over but not confirmed, failed for each reason, and cancelled; each reads as its own words and none can be cancelled.
  it("says where a press is once it stopped waiting, and why one failed", () => {
    expect(typedStatus({ route: "typed", typedState: "typing" }, "the dispatcher")?.text).toBe("Typing into its input box…");
    expect(typedStatus({ route: "native", typedState: "typing" }, "the dispatcher")?.text).toBe("Handed to the dispatcher…");
    expect(typedStatus({ route: "typed", typedState: "delivered" }, "the dispatcher")?.text).toBe("Delivered");
    expect(typedStatus({ route: "typed", typedState: "unconfirmed" }, "the dispatcher")?.text).toBe("Typed, not confirmed — check its pane");
    expect(typedStatus({ route: "native", typedState: "unconfirmed" }, "the dispatcher")?.text).toBe("Not confirmed: it may have reached the dispatcher. Check its pane before you send it again.");
    expect(typedStatus({ route: "typed", typedState: "cancelled" }, "the dispatcher")?.text).toBe("Cancelled: nothing was sent");
    expect(typedFailWords("left_in_input", "the dispatcher")).toBe("Not sent: the text was left in its input box. Check its pane.");
    expect(typedFailWords("agent_gone", "the dispatcher")).toMatch(/the dispatcher exited or was replaced/);
    expect(typedFailWords("view_replaced", "the dispatcher")).toMatch(/newer view/);
    expect(typedFailWords("not_taken", "the dispatcher")).toMatch(/did not take it/);
    expect(typedFailWords("screen_not_recognised", "the dispatcher")).toMatch(/goes to its inbox/);
    for (const state of ["typing", "delivered", "unconfirmed", "failed", "cancelled"]) {
      expect(typedStatus({ route: "typed", typedState: state }, "x")?.cancellable, state).toBe(false);
    }
  });

  /// Scenario: the deck claims a typed press to post it to the agent's inbox because it couldn't check the box, and later that post ends without an answer, which the daemon reports on the inbox route as uncertain; the press reads as being sent to the inbox, never as typed into the box, can't be cancelled, and the uncertain end tells the user to check the inbox rather than calling it unsent, while an inbox delivery uncertain for a reason the inbox names keeps the inbox's words (issue #2736, third review: auditor S2; fourth review: auditor B1).
  it("says a press handed to the inbox is being sent there, not typed", () => {
    const handing = { route: "typed", typedState: "typing", inboxReason: "cannot_check_input" };
    expect(typedStatus(handing, "the dispatcher")).toEqual({ text: "Sending to the dispatcher's inbox…", cancellable: false });
    expect(typedRouteWords("typed", "cannot_check_input")).toMatch(/^going to its inbox: the deck couldn't check/);
    const ended = { route: "inbox", inboxReason: "cannot_check_input" };
    expect(typedStatus(ended, "the dispatcher"), "no typed state").toBeUndefined();
    const uncertain = inboxHandoffUncertainWords({ ...ended, state: "uncertain" }, "the dispatcher");
    expect(uncertain).toBe("Not confirmed: the deck couldn't check that its input box was empty, so it tried to send this to the dispatcher's inbox instead, and it may have reached it. Check its inbox before you send it again.");
    expect(uncertain).not.toMatch(/Not sent|Typed|pane/);
    expect(deliverySentence({ state: "uncertain", detail: null, route: "inbox", inbox_reason: "cannot_check_input" }, "Ada")).toBe("Not confirmed: the deck couldn't check that its input box was empty, so it tried to send this to Ada's inbox instead, and it may have reached it. Check its inbox before you send it again.");
    expect(inboxHandoffUncertainWords({ ...ended, state: "uncertain", detail: "out_of_attempts" }, "Ada"), "the inbox's own reason").toBeUndefined();
    expect(inboxHandoffUncertainWords({ ...ended, state: "queued" }, "Ada")).toBeUndefined();
    expect(inboxHandoffUncertainWords({ route: "inbox", inboxReason: "no_input_signal", state: "uncertain" }, "Ada")).toBeUndefined();
    expect(deliverySentence({ state: "queued", detail: null, route: "typed", typed_state: "typing", inbox_reason: "cannot_check_input" }, "Ada")).toBe("Sending to Ada's inbox… (going to its inbox: the deck couldn't check that this agent's input box was empty for two minutes)");
    expect(cardPressCancellable({ route: "typed", typed_state: "typing", inbox_reason: "cannot_check_input" })).toBe(false);
  });

  /// Scenario: a press made with an inbox verb carries no typed state, so it keeps the inbox's words; each route reads as how the press reached its agent, the inbox route with why.
  it("names the route a press took, and leaves an inbox verb's press to the inbox words", () => {
    expect(typedStatus({}, "the dispatcher")).toBeUndefined();
    expect(typedStatus({ route: "inbox" }, "the dispatcher")).toBeUndefined();
    expect(typedRouteWords("typed")).toBe("typed into its input box");
    expect(typedRouteWords("native")).toBe("sent as your message");
    expect(typedRouteWords("inbox")).toMatch(/^sent to its inbox: the deck can't type into this agent/);
    expect(typedRouteWords(undefined)).toBeUndefined();
  });

  /// Scenario: the daemon says why a press went to the agent's inbox; each reason reads as what happened and, for an OpenCode or Pi agent started with an earlier deck's integration, how to fix it, and a reason this build does not know reads the general sentence (issue #2620, ruling 1).
  it("says why a press went to the inbox, and how to fix an older integration", () => {
    const outdated = typedRouteWords("inbox", "integration_outdated");
    expect(outdated).toMatch(/^sent to its inbox: this agent was started with the deck's OpenCode plugin or Pi extension from an earlier release\./);
    expect(outdated).toMatch(/Restart it from the deck to update it/);
    expect(outdated).toMatch(/dot-agent-deck hooks install --agent opencode/);
    expect(typedRouteWords("inbox", "integration_not_connected")).toMatch(/is not connected to the deck/);
    expect(typedRouteWords("inbox", "no_input_signal")).toMatch(/can't see whether this agent's input box is empty/);
    expect(typedRouteWords("inbox", "screen_not_recognised")).toMatch(/doesn't recognise this agent's screen/);
    expect(typedRouteWords("inbox", "cannot_check_input")).toMatch(/^sent to its inbox: the deck couldn't check that this agent's input box was empty for two minutes/);
    expect(typedRouteWords("inbox", "a_reason_from_a_newer_deck")).toBe("sent to its inbox: the deck can't type into this agent");
    expect(cardTypedLedger({ route: "inbox", inbox_reason: "integration_outdated" })).toEqual({ route: "inbox", inboxReason: "integration_outdated" });
    expect(deliverySentence({ state: "queued", detail: null, route: "inbox", inbox_reason: "integration_outdated" })).toMatch(/\(sent to its inbox: this agent was started with the deck's OpenCode plugin/);
  });

  /// Scenario: a card's delivery in snake_case reads in the same words as a Fleet press, with the card's name as the agent, and a card press made with the inbox verb keeps "Queued for the agent".
  it("reads a card's delivery in the same words", () => {
    const waiting = { state: "queued" as const, detail: null, route: "typed", typed_state: "waiting", wait_reason: "agent_busy" };
    expect(cardTypedLedger(waiting)).toEqual({ route: "typed", typedState: "waiting", waitReason: "agent_busy" });
    expect(deliverySentence(waiting, "checkout-retry")).toBe("Waiting: checkout-retry is busy. It is sent when checkout-retry is idle. (typed into its input box)");
    expect(cardPressCancellable(waiting)).toBe(true);
    expect(deliverySentence({ state: "delivered", detail: null, route: "native", typed_state: "delivered" })).toBe("Delivered (sent as your message)");
    expect(cardPressCancellable({ route: "native", typed_state: "delivered" })).toBe(false);
    expect(deliverySentence({ state: "queued", detail: null })).toBe("Queued for the agent");
    expect(deliverySentence({ state: "queued", detail: null, route: "inbox" })).toMatch(/^Queued for the agent \(sent to its inbox/);
  });

  /// Scenario: the four lines the desktop shows under the view are the very lines the daemon types under a press and under a message, for a page and for a view without one.
  it("shows the daemon's own lines for a press and for a message", () => {
    const daemon = readFileSync(resolve("../src/fleet_view_store.rs"), "utf8");
    const line = (name: string) => new RegExp(`pub const ${name}: &str =\\s*"([^"]+)";`).exec(daemon)?.[1];
    expect(line("PRESS_VIEW_LINE")).toBe(FLEET_PRESS_VIEW_LINE);
    expect(line("PRESS_WHOLE_VIEW_LINE")).toBe(FLEET_PRESS_WHOLE_VIEW_LINE);
    expect(line("MESSAGE_VIEW_LINE")).toBe(FLEET_MESSAGE_VIEW_LINE);
    expect(line("MESSAGE_WHOLE_VIEW_LINE")).toBe(FLEET_MESSAGE_WHOLE_VIEW_LINE);
  });

  /// Scenario: the backend marks an unanswered press that went the typed way; the bridge's error says so, so the press offers Check again and no "I checked, clear this".
  it("tells a typed press's lost answer from an inbox one's", () => {
    expect(isTypedUnanswered(new FleetControlUnanswered("lost", true))).toBe(true);
    expect(isTypedUnanswered(new FleetControlUnanswered("lost"))).toBe(false);
    expect(isTypedUnanswered(new Error("lost"))).toBe(false);
    const backend = readFileSync(resolve("src-tauri/src/lib.rs"), "utf8");
    expect(backend).toMatch(/const FLEET_TYPED_UNANSWERED: &str = "\(typed\)";/);
  });
});
