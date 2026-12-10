import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_CONTROL_UNCERTAIN, FLEET_CONTROL_UNCERTAIN_TYPED, FLEET_MESSAGE_SOURCE_ID, FLEET_MESSAGE_UNCONFIRMED_TYPED, fleetForgottenWords, fleetRestartLostWords } from "./FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_UPDATED_VIEW_LINE } from "../lib/typedDelivery";
import { domIdentity } from "../lib/displayText";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import { CONTROL_TEXT, DECK, HTML_PROMPT, PANE, SENT_AT, VIEW_ID, fleetRuntime, fleetViews, htmlPageViews, messagesWith, type FleetViews } from "../test/fleetView";

/*
 * Issue #2620 — the Fleet view once the deck types a press into the
 * dispatcher's input box: each press and message says where it is (waiting
 * and why, delivered, not sent and why, cancelled) and how it went; a waiting
 * one has Cancel; a lost answer to a typed press offers Check again, which
 * asks about the same press, and no "I checked, clear this"; and a press an
 * older daemon took into its inbox reads as it always did.
 */

beforeEach(() => { window.localStorage.clear(); setDashboardFilter(clearDashboardFilter()); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); window.localStorage.clear(); });

type Delivery = FleetViews["dispatchers"][number]["deliveries"][number] & Record<string, unknown>;

function withDeliveries(deliveries: Delivery[]): FleetViews {
  const views = fleetViews();
  views.dispatchers[0].deliveries = deliveries;
  return views;
}

const pressed = (typed: Record<string, unknown>, state: Delivery["state"] = "queued"): Delivery => ({ requestId: "fleet-1", sourceComponentId: "send-control", text: CONTROL_TEXT, sentAt: SENT_AT, state, messageId: "t-1", revision: 7, ...typed });

function draw(views: FleetViews) {
  const runtime = Object.assign(fleetRuntime(views), {
    cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined),
    sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })),
  });
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return { runtime, update: (current: FleetViews) => drawn.rerender(tree(current)) };
}

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);

function twoButtonPage(a: string, b: string) {
  const views = htmlPageViews();
  views.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: `<button id="a" data-fleet-prompt="${a}">A</button><button id="b" data-fleet-prompt="${b}">B</button>` }]);
  return views;
}

describe("desktop/fleet-view — typed delivery (issue #2620)", () => {
  /// Scenario: accept page press A, then report that it failed, was not confirmed, or lost its view while B is sending or a newer page arrives. The dock keeps A's own text and outcome beside B's progress, including when both buttons send identical text.
  it.each([
    ["failed", "B pending"], ["unconfirmed", "B pending"], ["view_replaced", "B pending"],
    ["failed", "new revision"], ["unconfirmed", "new revision"], ["view_replaced", "new revision"],
  ] as const)("desktop/fleet-view/041: A's %s receipt survives %s", async (outcome, change) => {
    const text = "The same instruction from either button";
    const views = twoButtonPage(text, text);
    const { runtime, update } = draw(views);
    const press = async (actionId: string) => {
      const iframe = dispatcher().querySelector("iframe")!;
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId, text } })); });
    };
    await press("a");
    const requestId = runtime.sendFleetControl.mock.calls[0][0].requestId;
    const waiting = structuredClone(views);
    const delivery: Delivery = { requestId, sourceComponentId: "page", text, sentAt: SENT_AT, state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy", messageId: "t-page-a", revision: 7 };
    waiting.dispatchers[0].deliveries = [delivery];
    update(waiting);
    expect(dispatcher()).toHaveTextContent(/Waiting: the dispatcher is busy/);
    let finish: ((value: { messageId: string }) => void) | undefined;
    if (change === "B pending") {
      runtime.sendFleetControl.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
      await press("b");
      expect(runtime.sendFleetControl.mock.calls[1][0].requestId).not.toBe(requestId);
    }
    const next = structuredClone(waiting);
    next.dispatchers[0].deliveries = [{ ...delivery, state: outcome === "unconfirmed" ? "uncertain" : "not_delivered", typedState: outcome === "unconfirmed" ? "unconfirmed" : "failed", failReason: outcome === "view_replaced" ? "view_replaced" : "left_in_input" } as Delivery];
    if (change === "new revision") next.dispatchers[0].view!.revision++;
    update(next);
    const dock = dispatcher().querySelector(".fleet-dock")! as HTMLElement;
    try {
      if (change === "B pending") expect(dock).toHaveTextContent(/Sending to/);
      const receipt = within(dock).queryAllByRole("status").find((entry) => (outcome === "unconfirmed" ? /not confirmed/i : /Not sent/i).test(entry.textContent ?? ""));
      expect(receipt, `A's ${outcome} outcome must remain visible after ${change}, matched by requestId`).toBeDefined();
      expect(receipt!).toHaveTextContent(text);
      expect(receipt!).toHaveTextContent(outcome === "view_replaced" ? /newer view first/ : outcome === "unconfirmed" ? /not confirmed/i : /text was left in its input box/);
    } finally {
      if (finish) await act(async () => { finish!({ messageId: "t-page-b" }); });
    }
  });

  /// Scenario: page press A is reported not sent, by a daemon that lists its revision or an older one that does not, and the frame's dock shows that outcome with a Dismiss. Clicking Dismiss hides the line and sends nothing; it stays hidden when a later press B is refused before the deck lists it, and after the Dashboard is left and drawn again.
  it.each(["with a revision", "without a revision"] as const)("desktop/fleet-view/041: Dismiss hides a kept page outcome for good (%s)", async (kind) => {
    const textA = "Button A was left in the input box";
    const views = twoButtonPage(textA, "Button B is refused");
    const runtime = Object.assign(fleetRuntime(views), {
      cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined),
      sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })),
    });
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    let drawn = render(tree(views));
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const pressPage = async (text: string, actionId: string) => {
      const iframe = dispatcher().querySelector("iframe")!;
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId, text } })); });
    };
    await pressPage(textA, "a");
    const requestId = runtime.sendFleetControl.mock.calls[0][0].requestId;
    const failed = structuredClone(views);
    const delivery = { requestId, sourceComponentId: "page", text: textA, sentAt: SENT_AT, state: "not_delivered", route: "typed", typedState: "failed", failReason: "left_in_input", messageId: "t-page-a", ...(kind === "with a revision" ? { revision: 7 } : {}) } as Delivery;
    failed.dispatchers[0].deliveries = [delivery];
    drawn.rerender(tree(failed));
    const dock = () => dispatcher().querySelector(".fleet-dock")! as HTMLElement;
    expect(dock()).toHaveTextContent(textA);
    await act(async () => { fireEvent.click(within(dock()).getByRole("button", { name: "Dismiss" })); });
    expect(dock(), "Dismiss hides A's outcome").not.toHaveTextContent(textA);
    expect(runtime.sendFleetControl, "Dismiss sends nothing").toHaveBeenCalledTimes(1);
    expect(runtime.cancelTypedPress).not.toHaveBeenCalled();
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("the dispatcher's pane is gone"));
    await pressPage("Button B is refused", "b");
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(dock()).toHaveTextContent(/the dispatcher's pane is gone/);
    expect(dock(), "a later refused press must not bring A's dismissed outcome back").not.toHaveTextContent(textA);
    drawn.unmount();
    drawn = render(tree(structuredClone(failed)));
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    expect(dock(), "leaving the Dashboard and coming back keeps A dismissed").not.toHaveTextContent(textA);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: press page button A while the dispatcher is busy, then button B. A's waiting text and its own working Cancel stay beside B's sending or delivered progress in the frame's dock.
  it.each(["sending", "delivered"] as const)("desktop/fleet-view/041: an earlier page press keeps its waiting receipt and Cancel while B is %s", async (stage) => {
    const views = twoButtonPage("Button A waits for the dispatcher", "Button B has separate progress");
    const { runtime, update } = draw(views);
    const pressPage = async (text: string, actionId: string) => {
      const iframe = dispatcher().querySelector("iframe")!;
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId, text } })); });
    };
    await pressPage("Button A waits for the dispatcher", "a");
    const requestId = runtime.sendFleetControl.mock.calls[0][0].requestId;
    const waiting = structuredClone(views);
    const delivery: Delivery = { requestId, sourceComponentId: "page", text: "Button A waits for the dispatcher", sentAt: SENT_AT, state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy", messageId: "t-page-a", revision: 7 };
    waiting.dispatchers[0].deliveries = [delivery];
    update(waiting);
    expect(within(dispatcher()).getByRole("button", { name: "Cancel" })).toBeVisible();
    let finish!: (value: { messageId: string }) => void;
    runtime.sendFleetControl.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await pressPage("Button B has separate progress", "b");
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    if (stage === "delivered") {
      await act(async () => { finish({ messageId: "t-page-b" }); });
      const next = structuredClone(waiting);
      next.dispatchers[0].deliveries.push({ ...delivery, requestId: runtime.sendFleetControl.mock.calls[1][0].requestId, text: "Button B has separate progress", messageId: "t-page-b", state: "delivered", typedState: "delivered" } as Delivery);
      update(next);
    }
    const dock = dispatcher().querySelector(".fleet-dock")! as HTMLElement;
    expect(dock).toHaveTextContent("Button B has separate progress");
    expect(dock, "pressing B must not hide A's waiting receipt").toHaveTextContent("Button A waits for the dispatcher");
    expect(dock).toHaveTextContent(/waiting: the dispatcher is busy/i);
    const cancel = within(dock).getByRole("button", { name: "Cancel" });
    await act(async () => { fireEvent.click(cancel); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-page-a", DECK);
    if (stage === "sending") await act(async () => { finish({ messageId: "t-page-b" }); });
  });

  /// Scenario: press page button A and then B before A's send answers, or after its answer was lost. B sends nothing, and the frame's dock explains the early refusal instead of swallowing it.
  it.each(["sending", "uncertain"])("desktop/fleet-view/041: an early page press refusal is visible (%s)", async (stage) => {
    const { runtime } = draw(twoButtonPage("Button A", "Button B"));
    let finish!: (value: { messageId: string }) => void;
    if (stage === "sending") runtime.sendFleetControl.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    else runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the answer was lost", true));
    const press = async (text: string) => {
      const iframe = dispatcher().querySelector("iframe")!;
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", actionId: text === "Button A" ? "a" : "b", kind: "prompt", text } })); });
    };
    await press("Button A");
    await press("Button B");
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const dock = dispatcher().querySelector(".fleet-dock")! as HTMLElement;
    const refusal = within(dock).queryByRole("alert");
    expect(refusal, "the early press refusal must appear in the dock").not.toBeNull();
    expect(refusal).toBeVisible();
    expect(refusal).toHaveTextContent(stage === "sending" ? /nothing was sent.*still waiting/i : /nothing was sent|not confirmed|check/i);
    if (stage === "sending") await act(async () => { finish({ messageId: "t-a" }); });
  });

  /// Scenario: press page button A, then B while A is still sending or after A's answer was lost, so the dock shows B's early refusal. Once A's send answers, or the user clears A's unconfirmed press, the refusal leaves the dock instead of lingering over A's receipt.
  it.each(["sending", "uncertain"])("desktop/fleet-view/041: an early page press refusal goes once the earlier press is no longer %s", async (stage) => {
    const { runtime } = draw(twoButtonPage("Button A", "Button B"));
    let finish!: (value: { messageId: string }) => void;
    if (stage === "sending") runtime.sendFleetControl.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    else runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the answer was lost", false));
    const press = async (text: string) => {
      const iframe = dispatcher().querySelector("iframe")!;
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", actionId: text === "Button A" ? "a" : "b", kind: "prompt", text } })); });
    };
    await press("Button A");
    await press("Button B");
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("fleet-view-page-refused-page"), "B's early refusal is shown first").not.toBeNull();
    if (stage === "sending") await act(async () => { finish({ messageId: "t-a" }); });
    else await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: /I checked, clear this/i })); });
    await waitFor(() => expect(screen.queryByTestId("fleet-view-page-refused-page"), "the refusal described A's earlier state and goes with it").toBeNull());
  });

  /// Scenario: press the page's declared prompt through the injected iframe bridge while the deck's answer is pending. The frame immediately shows Sending and the exact text, then the real waiting reason or delivered receipt; a lost answer offers Check again, and an unknown press offers an explicit new press or dismissal without automatically sending twice.
  it.each(["waiting", "delivered", "no-answer"] as const)("desktop/fleet-view/038: an HTML page press shows sending then %s in the frame", async (outcome) => {
    const views = htmlPageViews();
    const { runtime, update } = draw(views);
    const iframe = dispatcher().querySelector("iframe");
    expect(iframe, "the page must exist before its bridge can send a press").not.toBeNull();
    const page = new DOMParser().parseFromString(iframe!.getAttribute("srcdoc")!, "text/html");
    expect(page.querySelector("#hold")!.getAttribute("title"), "hover shows the exact prompt").toBe(HTML_PROMPT);
    let resolve!: (value: { messageId: string }) => void;
    let reject!: (reason: Error) => void;
    runtime.sendFleetControl.mockImplementationOnce(() => new Promise((accept, refuse) => { resolve = accept; reject = refuse; }));
    const registry = VOICE_ACTIONS as unknown as Record<string, { run: (...args: unknown[]) => unknown }>;
    expect(registry.pressFleetPageAction, "HTML buttons use the action registry").toBeDefined();
    const action = vi.spyOn(registry.pressFleetPageAction, "run");
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        source: iframe!.contentWindow, origin: "null",
        data: { type: "dot-agent-deck:fleet-action", componentId: "page", actionId: "hold", kind: "prompt", text: HTML_PROMPT },
      }));
    });
    expect(action).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl).toHaveBeenCalledExactlyOnceWith({ dispatcherPaneId: PANE, revision: 7, viewId: VIEW_ID, sourceComponentId: "page", text: HTML_PROMPT, values: {}, requestId: expect.any(String) });
    const stage = within(dispatcher()).getByRole("status");
    expect(stage).toHaveTextContent(/sending/i);
    expect(stage).toHaveTextContent(HTML_PROMPT.replace(/\s+/g, " "));
    expect(stage.closest(".fleet-surface"), "delivery progress belongs to the deck's frame").toBeNull();
    const requestId = runtime.sendFleetControl.mock.calls[0][0].requestId;
    if (outcome === "no-answer") {
      await act(async () => { reject(new FleetControlUnanswered("the deck did not answer", true)); });
      const warning = within(dispatcher()).getByRole("status");
      expect(warning).toHaveTextContent(/not confirmed|no answer/i);
      expect(warning).toHaveTextContent(HTML_PROMPT.replace(/\s+/g, " "));
      runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
      await act(async () => { fireEvent.click(within(warning).getByRole("button", { name: /check again/i })); });
      expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
      expect(within(dispatcher()).getByRole("button", { name: /press again|send again/i })).toBeVisible();
      await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: /clear this|dismiss/i })); });
      expect(within(dispatcher()).queryByText(/not confirmed|no answer/i)).toBeNull();
      expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    } else {
      await act(async () => { resolve({ messageId: "t-html-press" }); });
      const next = structuredClone(views);
      next.dispatchers[0].deliveries = [{ requestId, sourceComponentId: "page", text: HTML_PROMPT, sentAt: SENT_AT, state: outcome === "delivered" ? "delivered" : "queued", route: "typed", typedState: outcome, ...(outcome === "waiting" ? { waitReason: "agent_busy" } : {}), messageId: "t-html-press", revision: 7 } as Delivery];
      update(next);
      const receipt = within(dispatcher()).getByRole("status");
      expect(receipt).toHaveTextContent(outcome === "waiting" ? /waiting: the dispatcher is busy/i : /delivered/i);
      expect(receipt).toHaveTextContent(HTML_PROMPT.replace(/\s+/g, " "));
      expect(receipt.closest(".fleet-surface")).toBeNull();
      expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    }
  });

  /// Scenario: a press waits because the dispatcher is busy. Its receipt says it is typed into its input box and is waiting because the dispatcher is busy, with a Cancel; pressing Cancel asks the deck to cancel that delivery on its daemon.
  it("a press made while the dispatcher is busy says it waits and why, and can be cancelled", async () => {
    const { runtime } = draw(withDeliveries([pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy" })]));
    const receipt = within(dispatcher()).getByTestId("fleet-view-delivery-send-control");
    expect(receipt).toHaveTextContent("typed into its input box");
    expect(receipt).toHaveTextContent("Waiting: the dispatcher is busy. It is sent when the dispatcher is idle.");
    await act(async () => { fireEvent.click(within(receipt).getByRole("button", { name: "Cancel" })); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-1", DECK);
  });

  /// Scenario: the same press once delivered, once its text was left in the input box, and once cancelled; each reads as its own state, with no Cancel.
  it("a press that stopped waiting reads as delivered, not sent and why, or cancelled", () => {
    const { update } = draw(withDeliveries([pressed({ route: "typed", typedState: "delivered" }, "delivered")]));
    const receipt = () => within(dispatcher()).getByTestId("fleet-view-delivery-send-control");
    expect(receipt()).toHaveTextContent("Delivered");
    expect(within(receipt()).queryByRole("button", { name: "Cancel" })).toBeNull();
    update(withDeliveries([pressed({ route: "typed", typedState: "failed", failReason: "left_in_input" }, "not_delivered")]));
    expect(receipt()).toHaveTextContent("Not sent: the text was left in its input box. Check its pane.");
    update(withDeliveries([pressed({ route: "typed", typedState: "cancelled" }, "not_delivered")]));
    expect(receipt()).toHaveTextContent("Cancelled: nothing was sent");
    expect(within(receipt()).queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  /// Scenario: an older daemon took the press into the dispatcher's inbox, with no typed state; its receipt reads as it always did.
  it("a press an older daemon took reads as the inbox's", () => {
    draw(withDeliveries([pressed({})]));
    expect(within(dispatcher()).getByTestId("fleet-view-delivery-send-control")).toHaveTextContent("queued in the dispatcher's inbox");
  });

  /// Scenario: the dispatcher is one the deck cannot type into, so the press went to its inbox; the receipt says so and why.
  it("a press the deck sent to the dispatcher's inbox says why", () => {
    draw(withDeliveries([pressed({ route: "inbox" })]));
    expect(within(dispatcher()).getByTestId("fleet-view-delivery-send-control")).toHaveTextContent("sent to its inbox: the deck can't type into this agent");
  });

  /// Scenario: the dispatcher runs the deck's OpenCode plugin or Pi extension from an earlier release, so its press went to its inbox; the receipt says that and how to update it (issue #2620, ruling 1).
  it("a press sent to the inbox because the integration is older says so and how to fix it", () => {
    draw(withDeliveries([pressed({ route: "inbox", inboxReason: "integration_outdated" })]));
    const receipt = within(dispatcher()).getByTestId("fleet-view-delivery-send-control");
    expect(receipt).toHaveTextContent("sent to its inbox: this agent was started with the deck's OpenCode plugin or Pi extension from an earlier release.");
    expect(receipt).toHaveTextContent("Restart it from the deck to update it");
    expect(receipt).toHaveTextContent("dot-agent-deck hooks install --agent opencode");
  });

  /// Scenario: a message from "Message the dispatcher" waits while there is text in the dispatcher's input box: its receipt says so with a Cancel, and the line the deck adds under every press is shown under the field.
  it("a waiting message says why and can be cancelled, and the updated-view line is shown", async () => {
    const { runtime } = draw(withDeliveries([{ requestId: "fleet-m", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: "Start the next issue", sentAt: SENT_AT, state: "queued", messageId: "t-m", revision: 7, route: "typed", typedState: "waiting", waitReason: "input_not_empty" }]));
    const receipts = within(dispatcher()).getByTestId(`fleet-view-message-receipt-${PANE}`);
    expect(receipts).toHaveTextContent("Waiting: you have text in its input box.");
    await act(async () => { fireEvent.click(within(receipts).getByRole("button", { name: "Cancel" })); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-m", DECK);
    expect(within(dispatcher()).getByTestId(`fleet-view-updated-line-${PANE}`)).toHaveTextContent(FLEET_UPDATED_VIEW_LINE);
  });

  /// Scenario: a typed press's answer is lost. Its warning offers Check again and no "I checked, clear this"; Check again asks the deck about the same request id and sends nothing (review D1); the deck answers that it took the press, and the warning goes.
  it("a typed press whose answer was lost offers only Check again, which asks the deck and sends nothing", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck's answer was lost", true));
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: CONTROL_TEXT })); });
    const warning = await within(dispatcher()).findByTestId("fleet-view-uncertain-send-control");
    expect(warning).toHaveTextContent(FLEET_CONTROL_UNCERTAIN_TYPED);
    expect(warning.textContent).not.toContain(FLEET_CONTROL_UNCERTAIN);
    expect(warning.textContent).not.toMatch(/never sent twice/);
    expect(within(warning).queryByRole("button", { name: "I checked, clear this" })).toBeNull();
    await act(async () => { fireEvent.click(within(warning).getByRole("button", { name: /Check again/ })); });
    await waitFor(() => expect(within(dispatcher()).queryByTestId("fleet-view-uncertain-send-control")).toBeNull());
    const [[first]] = runtime.sendFleetControl.mock.calls;
    expect(runtime.typedPressStatus).toHaveBeenCalledWith(first.requestId, DECK, undefined);
    expect(runtime.sendFleetControl, "Check again sends nothing").toHaveBeenCalledTimes(1);
  });

  /// Scenario: a typed press's answer is lost and Check again finds the deck has no record of it (review D1). Nothing is sent; the warning says the deck cannot account for it, drops Check again, and offers Press again and "I checked, clear this". Press again sends the same text and values as a new press with a new request id.
  it("a press the deck no longer knows offers Press again, a new press, and never resends by itself", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: CONTROL_TEXT })); });
    const warning = () => within(dispatcher()).getByTestId("fleet-view-uncertain-send-control");
    await act(async () => { fireEvent.click(within(await within(dispatcher()).findByTestId("fleet-view-uncertain-send-control")).getByRole("button", { name: /Check again/ })); });
    await waitFor(() => expect(warning()).toHaveTextContent(fleetForgottenWords("unknown", "press")));
    expect(runtime.sendFleetControl, "the lookup sent nothing").toHaveBeenCalledTimes(1);
    expect(within(warning()).queryByRole("button", { name: /Check again/ })).toBeNull();
    expect(within(warning()).getByRole("button", { name: "I checked, clear this" })).toBeTruthy();
    await act(async () => { fireEvent.click(within(warning()).getByRole("button", { name: /Press again/ })); });
    await waitFor(() => expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2));
    const [[first], [again]] = runtime.sendFleetControl.mock.calls;
    expect(again.requestId, "Press again is a new press").not.toBe(first.requestId);
    expect({ ...again, requestId: first.requestId }).toEqual(first);
    await waitFor(() => expect(within(dispatcher()).queryByTestId("fleet-view-uncertain-send-control")).toBeNull());
  });

  /// Scenario: a typed press's answer is lost, and its Check again times out before the deck answers (review D4). The press stays unconfirmed and keeps its typed mark, so it still offers Check again and no "I checked, clear this", and says it was not checked.
  it("a Check again that times out keeps the press typed and unconfirmed", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockRejectedValueOnce(new Error("the deck did not answer within 5s"));
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: CONTROL_TEXT })); });
    await act(async () => { fireEvent.click(within(await within(dispatcher()).findByTestId("fleet-view-uncertain-send-control")).getByRole("button", { name: /Check again/ })); });
    await waitFor(() => expect(within(dispatcher()).getByTestId("fleet-view-not-sent-send-control")).toHaveTextContent(/^Not checked: the deck did not answer within 5s/));
    const warning = within(dispatcher()).getByTestId("fleet-view-uncertain-send-control");
    expect(warning).toHaveTextContent(FLEET_CONTROL_UNCERTAIN_TYPED);
    expect(within(warning).queryByRole("button", { name: "I checked, clear this" })).toBeNull();
    expect(runtime.fleetPresses!.all()).toEqual([expect.objectContaining({ state: "uncertain", typed: true })]);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: by voice, a press the deck could not account for is pressed afresh by saying its text: a new press with a new request id, the user's deliberate choice (review D1).
  it("voice: pressing a button whose last press the deck could not account for presses it afresh", async () => {
    const views = fleetViews();
    const runtime = fleetRuntime(views);
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "restarted" });
    const rendered = renderHook(() => useFleetView({ runtime: runtime as never, shown: true, open: true }));
    const row = views.dispatchers[0] as never;
    await act(async () => { await rendered.result.current.controlsFor(DECK).press(row, "send-control", CONTROL_TEXT, {}); });
    let said: string | undefined;
    await act(async () => { said = await rendered.result.current.voice.sendFleetControlAgain!(CONTROL_TEXT); });
    expect(said).toBe(fleetForgottenWords("restarted", "press"));
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    await act(async () => { said = await rendered.result.current.voice.pressFleetControl!(CONTROL_TEXT); });
    expect(said).toBeUndefined();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetControl.mock.calls[1][0].requestId).not.toBe(runtime.sendFleetControl.mock.calls[0][0].requestId);
  });

  /// Scenario: by voice, "I checked" on a typed press's warning sends nothing and says to check again; "cancel" with a waiting press's words cancels that press.
  it("voice: I checked defers to Check again on a typed press, and cancel names a waiting press by its words", async () => {
    const views = withDeliveries([pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy" })]);
    const runtime = Object.assign(fleetRuntime(views), { cancelTypedPress: vi.fn(async () => undefined) });
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    const fresh = fleetViews();
    const rendered = renderHook(({ current }) => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: current } } as never, shown: true, open: true }), { initialProps: { current: fresh } });
    await act(async () => { await rendered.result.current.controlsFor(DECK).press(fresh.dispatchers[0] as never, "send-control", CONTROL_TEXT, {}); });
    let said: string | undefined;
    act(() => { said = rendered.result.current.voice.dismissFleetUncertain!(CONTROL_TEXT) as string | undefined; });
    expect(said).toMatch(/check .* again/i);
    rendered.rerender({ current: views });
    await act(async () => { said = await rendered.result.current.voice.cancelFleetPress!(CONTROL_TEXT); });
    expect(said).toBeUndefined();
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-1", DECK);
    await act(async () => { said = await rendered.result.current.voice.cancelFleetPress!("something else"); });
    expect(said).toMatch(/Nothing was cancelled/);
  });
});

describe("desktop/fleet-view — messages after review (issue #2620, D1–D3)", () => {
  const field = () => within(dispatcher()).getByRole("textbox", { name: "Message the dispatcher" });
  const sendMessage = async (text: string) => {
    fireEvent.change(field(), { target: { value: text } });
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: "Send" })); });
  };
  const warning = () => within(dispatcher()).queryByTestId(`fleet-view-message-unconfirmed-${PANE}`);
  const message = (requestId: string, text: string, revision: number, typed: Record<string, unknown>): Delivery => ({ requestId, sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text, sentAt: SENT_AT, state: "queued", messageId: `t-${requestId}`, revision, route: "typed", ...typed });

  /// Scenario: a typed message's answer is lost and Check again cannot reach the deck (review D2). The message keeps its Not confirmed warning, its typed mark and its Check again, and the field says it was not checked; nothing is sent.
  it("a failed message check keeps the message unconfirmed and typed", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockRejectedValueOnce(new Error("unreachable"));
    await sendMessage("Start the next issue");
    await waitFor(() => expect(warning()).toHaveTextContent(FLEET_MESSAGE_UNCONFIRMED_TYPED));
    await act(async () => { fireEvent.click(within(warning()!).getByRole("button", { name: "Check again" })); });
    await waitFor(() => expect(within(dispatcher()).getByTestId(`fleet-view-message-not-sent-${PANE}`)).toHaveTextContent(/^Not checked: unreachable/));
    expect(warning()).toHaveTextContent(FLEET_MESSAGE_UNCONFIRMED_TYPED);
    expect(within(warning()!).getByRole("button", { name: "Check again" })).toBeTruthy();
    const [entry] = [...runtime.fleetPresses!.messages.snapshot().values()];
    expect(entry.sent).toEqual([expect.objectContaining({ unconfirmed: true, typed: true, text: "Start the next issue" })]);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a typed message's answer is lost; Check again asks the deck (review D1). When the deck took it the warning goes; when it has no record, the warning says so and offers Send again, which sends the same text as a new message with a new request id. Check again itself never sends.
  it("Check again on a message asks and sends nothing; Send again is a new message", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("lost", true)).mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted" }).mockResolvedValueOnce({ outcome: "unknown" });
    await sendMessage("First message");
    await act(async () => { fireEvent.click(within(await waitFor(() => warning()!)).getByRole("button", { name: "Check again" })); });
    await waitFor(() => expect(warning()).toBeNull());
    const [[first]] = runtime.sendFleetViewMessage.mock.calls;
    expect(runtime.typedPressStatus).toHaveBeenLastCalledWith(first.requestId, DECK, undefined);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);

    await sendMessage("Second message");
    await act(async () => { fireEvent.click(within(await waitFor(() => warning()!)).getByRole("button", { name: "Check again" })); });
    await waitFor(() => expect(warning()).toHaveTextContent(fleetForgottenWords("unknown", "message")));
    expect(warning()).toHaveTextContent("Second message");
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
    await act(async () => { fireEvent.click(within(warning()!).getByRole("button", { name: "Send again" })); });
    await waitFor(() => expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(3));
    const [, [second], [again]] = runtime.sendFleetViewMessage.mock.calls;
    expect(again.text).toBe("Second message");
    expect(again.requestId, "Send again is a new message").not.toBe(second.requestId);
    await waitFor(() => expect(warning()).toBeNull());
  });

  /// Scenario: two typed messages lose their answers (review D7). Check again asks about the newer one and the deck has no record of it; the field still offers Check again for the older one, and pressing it asks the deck about the older message, not the newer one again. Nothing is sent.
  it("Check again moves on to the older unanswered message once the newer one is unaccounted for", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("lost", true)).mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" }).mockResolvedValueOnce({ outcome: "accepted" });
    await sendMessage("Earlier message");
    await sendMessage("Later message");
    const [[earlier], [later]] = runtime.sendFleetViewMessage.mock.calls;
    await act(async () => { fireEvent.click(within(await waitFor(() => warning()!)).getByRole("button", { name: "Check again" })); });
    expect(runtime.typedPressStatus).toHaveBeenLastCalledWith(later.requestId, DECK, undefined);
    await waitFor(() => expect(warning()).toHaveTextContent("Later message"));
    await act(async () => { fireEvent.click(within(warning()!).getByRole("button", { name: "Check again" })); });
    expect(runtime.typedPressStatus).toHaveBeenCalledTimes(2);
    expect(runtime.typedPressStatus, "the next check asks about the older message").toHaveBeenLastCalledWith(earlier.requestId, DECK, undefined);
    await waitFor(() => expect(within(warning()!).queryByRole("button", { name: "Check again" })).toBeNull());
    const [entry] = [...runtime.fleetPresses!.messages.snapshot().values()];
    expect(entry.sent?.find((sent) => sent.requestId === earlier.requestId)).not.toHaveProperty("unconfirmed");
    expect(entry.sent?.find((sent) => sent.requestId === later.requestId)).toEqual(expect.objectContaining({ unconfirmed: true, forgotten: "unknown" }));
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: by voice, "check my message again" with two unanswered typed messages (review D7): the first check asks about the newer one, which the deck has no record of; the second asks about the older one; a third finds nothing left to check. Nothing is sent.
  it("voice: check my message again moves on to the older unanswered message", async () => {
    const views = fleetViews();
    const runtime = Object.assign(fleetRuntime(views), { sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })) });
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("lost", true)).mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" }).mockResolvedValueOnce({ outcome: "accepted" });
    const rendered = renderHook(() => useFleetView({ runtime: runtime as never, shown: true, open: true }));
    const row = views.dispatchers[0] as never;
    await act(async () => { await rendered.result.current.controlsFor(DECK).message!.send(row, "Earlier message"); });
    await act(async () => { await rendered.result.current.controlsFor(DECK).message!.send(row, "Later message"); });
    const [[earlier], [later]] = runtime.sendFleetViewMessage.mock.calls;
    let said: string | undefined;
    await act(async () => { said = await rendered.result.current.voice.checkFleetMessageAgain!(); });
    expect(said).toBe(fleetForgottenWords("unknown", "message"));
    expect(runtime.typedPressStatus).toHaveBeenLastCalledWith(later.requestId, DECK, undefined);
    await act(async () => { said = await rendered.result.current.voice.checkFleetMessageAgain!(); });
    expect(said).toBeUndefined();
    expect(runtime.typedPressStatus).toHaveBeenLastCalledWith(earlier.requestId, DECK, undefined);
    await act(async () => { said = await rendered.result.current.voice.checkFleetMessageAgain!(); });
    expect(said).toMatch(/nothing/i);
    expect(runtime.typedPressStatus).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: two messages wait while the dispatcher is busy, and a third waits from a view the dispatcher has since replaced (review D3). Each keeps its own receipt, showing its own text, with its own Cancel; Cancel on the older one cancels that one.
  it("every waiting message keeps its receipt, text and Cancel across later sends and newer views", async () => {
    const views = withDeliveries([
      message("m-old", "From the older view", 6, { typedState: "waiting", waitReason: "agent_busy" }),
      message("m-1", "First waiting message", 7, { typedState: "waiting", waitReason: "agent_busy" }),
      message("m-2", "Second waiting message", 7, { typedState: "waiting", waitReason: "behind_earlier" }),
    ]);
    const { runtime } = draw(views);
    const receipts = within(dispatcher()).getByTestId(`fleet-view-message-receipt-${PANE}`);
    for (const text of ["From the older view", "First waiting message", "Second waiting message"]) expect(receipts).toHaveTextContent(text);
    const cancels = within(receipts).getAllByRole("button", { name: "Cancel" });
    expect(cancels).toHaveLength(3);
    await act(async () => { fireEvent.click(cancels[0]); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-m-old", DECK);
  });
});

describe("desktop/fleet-view — a restart after a press was last seen waiting (issue #2620, review D6)", () => {
  const waitingBefore = () => {
    const before = withDeliveries([
      pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy" }),
      { requestId: "fleet-m", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: "Message waiting at the restart", sentAt: SENT_AT, state: "queued", messageId: "t-m", revision: 7, route: "typed", typedState: "waiting", waitReason: "behind_earlier" },
    ]);
    Object.assign(before, { incarnation: "daemon-1" });
    return before;
  };
  const restarted = () => {
    const after = fleetViews();
    Object.assign(after, { incarnation: "daemon-2" });
    return after;
  };
  const entries = async () => within(await within(dispatcher()).findByTestId(`fleet-view-restart-lost-${PANE}`)).getAllByTestId("fleet-view-restart-lost-entry");

  /// Scenario: the listing shows a button's press and a message waiting to be typed, and the deck's next listing comes from a restarted daemon that lists neither. Whether the restart dropped them or the old daemon typed them after that listing, unseen, the app gets the same two listings, so each reads Not confirmed: the deck restarted after it was last seen waiting, it may or may not have reached the dispatcher, check its pane; never Not sent. Dismiss removes one, and nothing is sent.
  it.each([
    ["the restart dropped them"],
    ["the old daemon typed them after the last listing the app saw, before it restarted"],
  ])("a press last seen waiting before a restart stays unconfirmed (%s)", async () => {
    const { runtime, update } = draw(waitingBefore());
    const after = restarted();
    update(after);
    const [press, message] = await entries();
    expect(press).toHaveTextContent(fleetRestartLostWords(false));
    expect(press).toHaveTextContent(CONTROL_TEXT);
    expect(message).toHaveTextContent(fleetRestartLostWords(true));
    expect(message).toHaveTextContent("Message waiting at the restart");
    for (const entry of [press, message]) {
      expect(entry).toHaveTextContent("may or may not have reached the dispatcher");
      expect(entry).toHaveTextContent("Check the dispatcher's pane");
      expect(entry).not.toHaveTextContent(/Not sent/);
      expect(entry).toHaveClass("is-uncertain");
    }
    fireEvent.click(within(press).getByRole("button", { name: "Dismiss" }));
    expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry")).toHaveLength(1);
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    update(structuredClone(after));
    expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry"), "a later listing of the same process keeps it").toHaveLength(1);
  });

  /// Scenario: after the restart, the press's warning offers Press again, which presses the button of the view now shown that has exactly its text, as a new press with a new request id; the message's offers Send again, which sends its text as a new message with a new request id. Each warning goes once its send leaves; nothing is sent before the user presses either.
  it.each(["structured", "HTML page"])("desktop/fleet-view/045: Press again and Send again resend after restart (%s)", async (kind) => {
    const before = waitingBefore();
    const after = restarted();
    if (kind === "HTML page") {
      before.dispatchers[0].view = twoButtonPage(CONTROL_TEXT, "Another instruction").dispatchers[0].view;
      after.dispatchers[0].view = twoButtonPage(CONTROL_TEXT, "Another instruction").dispatchers[0].view;
      before.dispatchers[0].deliveries[0].sourceComponentId = "page";
    }
    const { runtime, update } = draw(before);
    update(after);
    const [press] = await entries();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(within(press).getByRole("button", { name: `Press again: ${CONTROL_TEXT}` })); });
    await waitFor(() => expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1));
    const [[sent]] = runtime.sendFleetControl.mock.calls;
    expect(sent.text).toBe(CONTROL_TEXT);
    expect(sent.sourceComponentId).toBe(kind === "HTML page" ? "page" : "send-control");
    expect(sent.requestId, "Press again is a new press").not.toBe("fleet-1");
    await waitFor(() => expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry")).toHaveLength(1));
    const [message] = await entries();
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(within(message).getByRole("button", { name: "Send again" })); });
    await waitFor(() => expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1));
    const [[again]] = runtime.sendFleetViewMessage.mock.calls;
    expect(again.text).toBe("Message waiting at the restart");
    expect(again.requestId, "Send again is a new message").not.toBe("fleet-m");
    await waitFor(() => expect(within(dispatcher()).queryByTestId(`fleet-view-restart-lost-${PANE}`)).toBeNull());
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a press of a dispatcher's page is last seen waiting before a restart, and the dispatcher republishes the page with that button now sending a different prompt. The warning offers no Press again, only Dismiss, and nothing is sent.
  it("desktop/fleet-view/045: no Press again when the republished page's button sends a different prompt", async () => {
    const before = waitingBefore();
    before.dispatchers[0].view = twoButtonPage(CONTROL_TEXT, "Another instruction").dispatchers[0].view;
    before.dispatchers[0].deliveries[0].sourceComponentId = "page";
    const after = restarted();
    after.dispatchers[0].view = twoButtonPage(`${CONTROL_TEXT}, but changed`, "Another instruction").dispatchers[0].view;
    const { runtime, update } = draw(before);
    update(after);
    const [press] = await entries();
    expect(press).toHaveTextContent(CONTROL_TEXT);
    expect(within(press).queryByRole("button", { name: /Press again/ })).toBeNull();
    expect(within(press).getByRole("button", { name: "Dismiss" })).toBeTruthy();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
  });

  /// Scenario: several presses of a dispatcher's page are last seen waiting before a restart, so several warnings ask which of the page's buttons each pressed. The page is parsed for its buttons once, not again for each warning, each keystroke in the message field or each later listing of the same page.
  it("desktop/fleet-view/045: the page's buttons are read once for every warning and keystroke", async () => {
    const unique = "Only the cache test's page sends this";
    const before = waitingBefore();
    before.dispatchers[0].view = twoButtonPage(unique, "Another instruction").dispatchers[0].view;
    before.dispatchers[0].deliveries = [0, 1, 2].map((at) => ({ ...before.dispatchers[0].deliveries[0], requestId: `fleet-page-${at}`, sourceComponentId: "page", text: unique, messageId: `t-page-${at}` }));
    const after = restarted();
    after.dispatchers[0].view = twoButtonPage(unique, "Another instruction").dispatchers[0].view;
    const { update } = draw(before);
    const html = (after.dispatchers[0].view!.messages[1] as { updateComponents: { components: { html?: string }[] } }).updateComponents.components[1].html;
    const parse = vi.spyOn(DOMParser.prototype, "parseFromString");
    update(after);
    const warnings = await entries();
    expect(warnings).toHaveLength(3);
    for (const warning of warnings) expect(within(warning).getByRole("button", { name: `Press again: ${unique}` })).toBeTruthy();
    const field = within(dispatcher()).getByRole("textbox", { name: "Message the dispatcher" });
    for (const draft of ["a", "ab", "abc", "abcd"]) fireEvent.change(field, { target: { value: draft } });
    update(structuredClone(after));
    expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry")).toHaveLength(3);
    expect(parse.mock.calls.filter(([source]) => source === html), "the page's buttons must be read at most once, not per warning, keystroke or listing").toHaveLength(1);
  });

  /// Scenario: after the restart, the view now shown has no button with the press's text; the warning offers no Press again, only Dismiss, and nothing is sent.
  it("no Press again when the view now shown has no button with that text", async () => {
    const before = withDeliveries([pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy", text: "A button the new view does not have" })]);
    Object.assign(before, { incarnation: "daemon-1" });
    const { runtime, update } = draw(before);
    update(restarted());
    const [press] = await entries();
    expect(press).toHaveTextContent("A button the new view does not have");
    expect(within(press).queryByRole("button", { name: /Press again/ })).toBeNull();
    expect(within(press).getByRole("button", { name: "Dismiss" })).toBeTruthy();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
  });
});

describe("desktop/fleet-view — Send again and Press again by voice (issue #2620, PR #2639 review)", () => {
  const commands = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
  const registry = VOICE_ACTIONS as unknown as Record<string, { voice: boolean; run: (context: Record<string, unknown>, target?: Record<string, unknown>) => unknown }>;

  /// Scenario: each new spoken row, "send my message again" and "press <text> again", names an entry of the action registry that voice can run, and running that entry calls the Fleet view's own handler with the dispatcher or the words heard, as the buttons do.
  it("the two rows reach the registry entries the buttons dispatch through", async () => {
    for (const [id, invoke] of [["send_fleet_message_again", "sendFleetMessageAgain"], ["press_fleet_control_again", "pressFleetControlAgain"]]) {
      expect(commands, id).toMatch(new RegExp(`id\\s*=\\s*"${id}"[\\s\\S]*?invoke\\s*=\\s*"${invoke}"`));
      expect(registry[invoke]?.voice, invoke).toBe(true);
    }
    const sendAgain = vi.fn(async () => undefined);
    await registry.sendFleetMessageAgain.run({ sendFleetMessageAgain: sendAgain }, { fleetDispatcher: { agentId: "a", deckId: DECK } });
    expect(sendAgain).toHaveBeenCalledWith({ agentId: "a", deckId: DECK });
    const pressAgain = vi.fn(async () => undefined);
    const reportRefused = vi.fn();
    await registry.pressFleetControlAgain.run({ pressFleetControlAgain: pressAgain, reportRefused }, { text: CONTROL_TEXT });
    expect(pressAgain).toHaveBeenCalledWith(CONTROL_TEXT);
    await registry.pressFleetControlAgain.run({ pressFleetControlAgain: pressAgain, reportRefused }, {});
    expect(pressAgain).toHaveBeenCalledTimes(1);
    expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/Say the text/));
  });

  /// Scenario: a typed message's answer is lost and Check again finds the deck has no record of it, so the field offers Send again. Saying "send my message again" sends the same text as a new message with a new request id, as the button does, and its warning goes; said again, nothing is sent and the app says there is nothing to send again.
  it("voice: send my message again resends the message the deck could not account for", async () => {
    const views = fleetViews();
    const runtime = Object.assign(fleetRuntime(views), { sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })) });
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("lost", true));
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
    const rendered = renderHook(() => useFleetView({ runtime: runtime as never, shown: true, open: true }));
    const row = views.dispatchers[0] as never;
    let said: string | undefined;
    await act(async () => { said = await rendered.result.current.voice.sendFleetMessageAgain!(); });
    expect(said, "nothing to send again yet").toMatch(/nothing was sent/);
    await act(async () => { await rendered.result.current.controlsFor(DECK).message!.send(row, "Lost message"); });
    await act(async () => { said = await rendered.result.current.voice.checkFleetMessageAgain!(); });
    expect(said).toBe(fleetForgottenWords("unknown", "message"));
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
    await act(async () => { said = await rendered.result.current.voice.sendFleetMessageAgain!(); });
    expect(said).toBeUndefined();
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
    const [[first], [again]] = runtime.sendFleetViewMessage.mock.calls;
    expect(again.text).toBe("Lost message");
    expect(again.requestId, "a new message").not.toBe(first.requestId);
    await act(async () => { said = await rendered.result.current.voice.sendFleetMessageAgain!(); });
    expect(said).toMatch(/nothing was sent/);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: a button's press and a message wait to be typed, and the deck's next listing comes from a restarted daemon. Saying "press" and the press's text "again" presses the button of the view now shown with that text as a new press, and its warning goes; saying "send my message again" sends the message's text as a new message, and its warning goes. Before either, nothing is sent.
  it("voice: press again and send my message again resend what was last seen waiting before a restart", async () => {
    const before = withDeliveries([
      pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy" }),
      { requestId: "fleet-m", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: "Message waiting at the restart", sentAt: SENT_AT, state: "queued", messageId: "t-m", revision: 7, route: "typed", typedState: "waiting", waitReason: "behind_earlier" },
    ]);
    Object.assign(before, { incarnation: "daemon-1" });
    const after = fleetViews();
    Object.assign(after, { incarnation: "daemon-2" });
    const runtime = Object.assign(fleetRuntime(before), { sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })) });
    const rendered = renderHook(({ views }) => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: views } } as never, shown: true, open: true }), { initialProps: { views: before } });
    rendered.rerender({ views: after });
    await waitFor(() => expect(rendered.result.current.controlsFor(DECK).restartLost?.()).toHaveLength(2));
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    let said: string | undefined;
    await act(async () => { said = await rendered.result.current.voice.pressFleetControlAgain!(CONTROL_TEXT); });
    expect(said).toBeUndefined();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const [[sent]] = runtime.sendFleetControl.mock.calls;
    expect(sent.text).toBe(CONTROL_TEXT);
    expect(sent.requestId, "a new press").not.toBe("fleet-1");
    await waitFor(() => expect(rendered.result.current.controlsFor(DECK).restartLost?.()).toHaveLength(1));
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    await act(async () => { said = await rendered.result.current.voice.sendFleetMessageAgain!(); });
    expect(said).toBeUndefined();
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
    const [[again]] = runtime.sendFleetViewMessage.mock.calls;
    expect(again.text).toBe("Message waiting at the restart");
    expect(again.requestId, "a new message").not.toBe("fleet-m");
    await waitFor(() => expect(rendered.result.current.controlsFor(DECK).restartLost?.()).toHaveLength(0));
    await act(async () => { said = await rendered.result.current.voice.pressFleetControlAgain!(CONTROL_TEXT); });
    expect(said, "no restart warning and no unconfirmed press: nothing is sent").toMatch(/Nothing was sent/);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });
});

describe("desktop/fleet-view — the dock stays compact (PRD #2737, PR #2759 review)", () => {
  /// Scenario: a dispatcher's page has many earlier presses the deck reports not sent or not confirmed, each with a long multiline prompt, and a long message is waiting. Every kept outcome sits in the dock's own bounded, scrolling receipts area, the message box sits outside it, and each long text is clamped to a few lines while its exact full text stays in the DOM and in its title.
  it("desktop/fleet-view/046: many kept page outcomes scroll in a bounded area, clamped, and never take the message box", () => {
    const long = (n: number) => `Outcome ${n}: hold the release — keep café, $HOME and \`main\`.\n${Array.from({ length: 8 }, (_, line) => `Line ${line + 1} of the instruction that went out.`).join("\n")}`;
    const views = htmlPageViews();
    const revision = views.dispatchers[0].view!.revision;
    const outcomes: Delivery[] = Array.from({ length: 12 }, (_, n) => ({
      requestId: `fleet-page-${n}`, sourceComponentId: "page", text: long(n), sentAt: SENT_AT, route: "typed", messageId: `t-page-${n}`, revision,
      ...(n % 2 === 0 ? { state: "not_delivered", typedState: "failed", failReason: "left_in_input" } : { state: "uncertain", typedState: "unconfirmed" }),
    } as Delivery));
    const message = { requestId: "fleet-message-1", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: long(99), sentAt: SENT_AT, state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy", messageId: "t-message-1", revision } as Delivery;
    views.dispatchers[0].deliveries = [...outcomes, message];
    draw(views);
    const dock = dispatcher().querySelector(".fleet-dock") as HTMLElement;
    const receipts = within(dock).getByTestId(`fleet-view-dock-receipts-${domIdentity(PANE)}`);
    expect(receipts).toHaveClass("fleet-dock-receipts");
    const lines = within(receipts).getAllByTestId("fleet-view-delivery-page");
    expect(lines, "every kept outcome is drawn, inside the bounded area").toHaveLength(outcomes.length);
    const box = within(dock).getByTestId(`fleet-view-message-${domIdentity(PANE)}`);
    expect(receipts.contains(box), "the message box is outside the receipts' scroll area").toBe(false);
    expect(receipts.contains(within(dock).getByRole("textbox", { name: "Message the dispatcher" }))).toBe(false);
    lines.forEach((line, n) => {
      const text = line.querySelector(".fleet-delivery-text") as HTMLElement;
      expect(text, `outcome ${n}'s long prompt is clamped`).toHaveClass("is-clamped");
      expect(text.textContent, `outcome ${n}'s exact text stays in the DOM`).toBe(long(n));
      expect(text.title, `outcome ${n}'s exact text is its title`).toBe(long(n));
      expect(text.tabIndex, "a clamped text takes the keyboard's focus, which draws it whole").toBe(0);
    });
    const messageText = within(box).getByTestId(`fleet-view-message-receipt-${domIdentity(PANE)}`).querySelector(".fleet-delivery-text") as HTMLElement;
    expect(messageText).toHaveClass("is-clamped");
    expect(messageText.textContent).toBe(long(99));
    const css = readFileSync(resolve("src/styles.css"), "utf8");
    const rule = (selector: string) => new RegExp(`(^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} \\{([^}]*)\\}`).exec(css)?.[2] ?? "";
    expect(rule(".fleet-dock-receipts"), "the receipts area is bounded by a share of the window").toMatch(/max-height: \d+vh/);
    expect(rule(".fleet-dock-receipts")).toMatch(/overflow-y: auto/);
    expect(rule(".fleet-dock.has-page .fleet-message-receipts"), "the message box's own receipts are bounded too").toMatch(/max-height: \d+vh;[^}]*overflow-y: auto/);
    expect(rule(".fleet-delivery-text.is-clamped")).toMatch(/-webkit-line-clamp: 3/);
  });

  /// Scenario: a page press's outcome is short. It is drawn whole, with no clamp, title or extra focus stop.
  it("desktop/fleet-view/046: a short page outcome is not clamped", () => {
    const views = htmlPageViews();
    views.dispatchers[0].deliveries = [{ requestId: "fleet-page-short", sourceComponentId: "page", text: "Hold", sentAt: SENT_AT, state: "not_delivered", route: "typed", typedState: "failed", failReason: "left_in_input", messageId: "t-short", revision: views.dispatchers[0].view!.revision } as Delivery];
    draw(views);
    const text = within(dispatcher()).getByTestId("fleet-view-delivery-page").querySelector(".fleet-delivery-text") as HTMLElement;
    expect(text).not.toHaveClass("is-clamped");
    expect(text.hasAttribute("title")).toBe(false);
    expect(text.hasAttribute("tabindex")).toBe(false);
  });
});
