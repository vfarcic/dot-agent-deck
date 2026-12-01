import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_CONTROL_UNCERTAIN, FLEET_CONTROL_UNCERTAIN_TYPED, FLEET_MESSAGE_SOURCE_ID, FLEET_MESSAGE_UNCONFIRMED_TYPED, fleetForgottenWords, fleetRestartLostWords } from "./FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_UPDATED_VIEW_LINE } from "../lib/typedDelivery";
import { CONTROL_TEXT, DECK, PANE, SENT_AT, fleetRuntime, fleetViews, type FleetViews } from "../test/fleetView";

/*
 * Issue #2620 — the Fleet view once the deck types a press into the
 * dispatcher's input box: each press and message says where it is (waiting
 * and why, delivered, not sent and why, cancelled) and how it went; a waiting
 * one has Cancel; a lost answer to a typed press offers Check again, which
 * asks about the same press, and no "I checked, clear this"; and a press an
 * older daemon took into its inbox reads as it always did.
 */

beforeEach(() => { window.localStorage.clear(); setDashboardFilter(clearDashboardFilter()); });
afterEach(() => { cleanup(); window.localStorage.clear(); });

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

describe("desktop/fleet-view — typed delivery (issue #2620)", () => {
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

describe("desktop/fleet-view — a restart drops waiting presses (issue #2620)", () => {
  /// Scenario: the listing shows a button's press and a message waiting to be typed; the deck's daemon restarts and its next listing shows neither. Each shows under the dispatcher as Not sent because the deck restarted, with its text, instead of vanishing; Dismiss removes one, and nothing is sent.
  it("a press waiting when the deck restarted reads Not sent: the deck restarted", async () => {
    const before = withDeliveries([
      pressed({ route: "typed", typedState: "waiting", waitReason: "agent_busy" }),
      { requestId: "fleet-m", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: "Message lost to the restart", sentAt: SENT_AT, state: "queued", messageId: "t-m", revision: 7, route: "typed", typedState: "waiting", waitReason: "behind_earlier" },
    ]);
    Object.assign(before, { incarnation: "daemon-1" });
    const { runtime, update } = draw(before);
    const after = fleetViews();
    Object.assign(after, { incarnation: "daemon-2" });
    update(after);
    const lost = await within(dispatcher()).findByTestId(`fleet-view-restart-lost-${PANE}`);
    const entries = within(lost).getAllByTestId("fleet-view-restart-lost-entry");
    expect(entries).toHaveLength(2);
    expect(entries[0]).toHaveTextContent(fleetRestartLostWords(false));
    expect(entries[0]).toHaveTextContent(CONTROL_TEXT);
    expect(entries[1]).toHaveTextContent(fleetRestartLostWords(true));
    expect(entries[1]).toHaveTextContent("Message lost to the restart");
    fireEvent.click(within(entries[0]).getByRole("button", { name: "Dismiss" }));
    expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry")).toHaveLength(1);
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    update(structuredClone(after));
    expect(within(dispatcher()).getAllByTestId("fleet-view-restart-lost-entry"), "a later listing of the same process keeps it").toHaveLength(1);
  });
});
