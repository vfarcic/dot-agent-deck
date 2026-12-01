import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_CONTROL_UNCERTAIN, FLEET_CONTROL_UNCERTAIN_TYPED, FLEET_MESSAGE_SOURCE_ID } from "./FleetView";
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
  const runtime = Object.assign(fleetRuntime(views), { cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined) });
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

  /// Scenario: a message from "Message the dispatcher" waits while there is text in the dispatcher's input box: its receipt says so with a Cancel, and the line the deck adds under every press is shown under the field.
  it("a waiting message says why and can be cancelled, and the updated-view line is shown", async () => {
    const { runtime } = draw(withDeliveries([{ requestId: "fleet-m", sourceComponentId: FLEET_MESSAGE_SOURCE_ID, text: "Start the next issue", sentAt: SENT_AT, state: "queued", messageId: "t-m", revision: 7, route: "typed", typedState: "waiting", waitReason: "input_not_empty" }]));
    const receipts = within(dispatcher()).getByTestId(`fleet-view-message-receipt-${PANE}`);
    expect(receipts).toHaveTextContent("Waiting: you have text in its input box.");
    await act(async () => { fireEvent.click(within(receipts).getByRole("button", { name: "Cancel" })); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-m", DECK);
    expect(within(dispatcher()).getByTestId(`fleet-view-updated-line-${PANE}`)).toHaveTextContent(FLEET_UPDATED_VIEW_LINE);
  });

  /// Scenario: a typed press's answer is lost. Its warning offers Check again and no "I checked, clear this"; Check again sends the same request id, and voice's "I checked" points at Check again and sends nothing.
  it("a typed press whose answer was lost offers only Check again, under the same request id", async () => {
    const { runtime } = draw(fleetViews());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck's answer was lost", true));
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: CONTROL_TEXT })); });
    const warning = await within(dispatcher()).findByTestId("fleet-view-uncertain-send-control");
    expect(warning).toHaveTextContent(FLEET_CONTROL_UNCERTAIN_TYPED);
    expect(warning.textContent).not.toContain(FLEET_CONTROL_UNCERTAIN);
    expect(within(warning).queryByRole("button", { name: "I checked, clear this" })).toBeNull();
    await act(async () => { fireEvent.click(within(warning).getByRole("button", { name: /Check again/ })); });
    await waitFor(() => expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2));
    const [[first], [again]] = runtime.sendFleetControl.mock.calls;
    expect(again.requestId).toBe(first.requestId);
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
