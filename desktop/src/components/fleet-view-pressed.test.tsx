import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { BriefOverview as AgentOverview } from "../test/briefView";
import { FLEET_CONTROL_UNCERTAIN } from "./FleetView";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { DECK, PANE, SENT_AT, fleetRuntime, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

beforeEach(() => { window.localStorage.clear(); setDashboardFilter(clearDashboardFilter()); });
afterEach(() => { cleanup(); window.localStorage.clear(); });

const START = "Start this decision";
const HOLD = "Hold this decision";
const OTHER = "Act on another decision";

function deferred() {
  let resolve!: (result: { messageId: string }) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<{ messageId: string }>((accept, refuse) => { resolve = accept; reject = refuse; });
  return { promise, resolve, reject };
}

function decisionViews(kind: "Card" | "Item" = "Card") {
  const group = (id: string, actions: string[]) => kind === "Item"
    ? { id, component: kind, reference: `${id}-ref`, summary: id, recommendation: "Choose an action", actions, details: [] }
    : { id, component: kind, children: actions };
  const messages = messagesWith([
    group("first", ["start", "hold"]), group("second", ["other"]),
    { id: "first-ref", component: "AgentRef", agent: "fleet-dispatcher" },
    { id: "second-ref", component: "AgentRef", agent: "fleet-dispatcher" },
    { id: "start", component: "PromptButton", agent: "dispatcher", text: START },
    { id: "hold", component: "PromptButton", agent: "dispatcher", text: HOLD },
    { id: "other", component: "PromptButton", agent: "dispatcher", text: OTHER },
  ]);
  (messages[1] as { updateComponents: { components: { children?: string[] }[] } }).updateComponents.components[0].children = ["first", "second"];
  const views = fleetViews(messages);
  Object.assign(views.dispatchers[0].view!, { catalogVersion: 2 });
  return views;
}

function nestedDecisionViews(kind: "Card" | "Item") {
  const views = decisionViews(kind);
  const nodes = (views.dispatchers[0].view!.messages[1] as { updateComponents: { components: Record<string, unknown>[] } }).updateComponents.components;
  nodes[0].children = ["outer"];
  nodes.push(
    { id: "outer", component: "Card", children: ["outer-start", "outer-hold", "first", "second"] },
    { id: "outer-start", component: "PromptButton", agent: "dispatcher", text: "Act on outer decision" },
    { id: "outer-hold", component: "PromptButton", agent: "dispatcher", text: "Hold outer decision" },
    { id: "other-hold", component: "PromptButton", agent: "dispatcher", text: "Hold another decision" },
  );
  nodes.find((node) => node.id === "second")![kind === "Card" ? "children" : "actions"] = ["other", "other-hold"];
  return views;
}

function draw(views = decisionViews()) {
  const runtime = fleetRuntime(views);
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  return { runtime, update: (current: FleetViews) => drawn.rerender(tree(current)) };
}

const button = (text = START) => within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByRole("button", { name: text });
const click = async (text = START) => { await act(async () => { fireEvent.click(button(text)); }); };
function withDelivery(views: FleetViews, requestId: string, state: "queued" | "delivered" | "not_delivered") {
  const next = structuredClone(views);
  next.dispatchers[0].deliveries = [{ requestId, sourceComponentId: "start", text: START, sentAt: SENT_AT, state }];
  if (state === "not_delivered") Object.assign(next.dispatchers[0].deliveries[0], { detail: "dispatcher closed before delivery" });
  return next;
}

describe("desktop/fleet-view — pressed decisions", () => {
  /// Scenario: Start loses its reply on a Card or Item, so Hold stays disabled while another decision stays usable. Clearing the warning or observing non-delivery releases the choices; a queued or delivered listing keeps them held without sending Hold.
  it.each((["Card", "Item"] as const).flatMap((kind) => (["dismiss", "not_delivered", "queued", "delivered"] as const).map((outcome) => ({ kind, outcome }))))("desktop/fleet-view/032: an uncertain $kind decision holds siblings until $outcome settles it", async ({ kind, outcome }) => {
    const views = decisionViews(kind);
    const { runtime, update } = draw(views);
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck's answer was lost"));
    await click();
    const warning = await screen.findByTestId("fleet-view-uncertain-start");
    expect(warning).toHaveTextContent(FLEET_CONTROL_UNCERTAIN);
    expect(button()).toBeDisabled();
    expect(button(HOLD), "an unanswered Start may already be queued, so Hold must stay disabled").toBeDisabled();
    expect(button(OTHER)).toBeEnabled();
    await click(HOLD);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);

    if (outcome === "dismiss") {
      await act(async () => { fireEvent.click(within(warning).getByRole("button", { name: "I checked, clear this" })); });
    } else {
      update(withDelivery(views, runtime.sendFleetControl.mock.calls[0][0].requestId, outcome));
    }
    await waitFor(() => expect(screen.queryByTestId("fleet-view-uncertain-start")).toBeNull());
    for (const label of [START, HOLD]) {
      if (outcome === "dismiss" || outcome === "not_delivered") expect(button(label)).toBeEnabled();
      else expect(button(label)).toBeDisabled();
    }
    if (outcome === "not_delivered") expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).toHaveTextContent(/Not sent.*dispatcher closed before delivery/);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: press Start while the deck's reply remains unresolved and try Hold on the same Card or Item. The sibling is immediately disabled while another decision stays usable; refusal releases both choices, and acceptance holds them until a newer view arrives.
  it.each(["Card", "Item"] as const)("desktop/fleet-view/032: an in-flight %s press holds siblings through acceptance and releases on refusal", async (kind) => {
    const views = decisionViews(kind);
    const { runtime, update } = draw(views);
    const refused = deferred();
    runtime.sendFleetControl.mockImplementationOnce(() => refused.promise);
    await click();
    expect(button()).toBeDisabled();
    expect(button(HOLD), "the first unresolved send must immediately hold its decision's sibling").toBeDisabled();
    expect(button(OTHER)).toBeEnabled();
    await click(HOLD);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    await act(async () => { refused.reject(new Error("dispatcher closed before delivery")); });
    expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).toHaveTextContent(/Not sent.*dispatcher closed before delivery/);
    expect(button()).toBeEnabled();
    expect(button(HOLD)).toBeEnabled();

    const accepted = deferred();
    runtime.sendFleetControl.mockImplementationOnce(() => accepted.promise);
    await click();
    expect(button(HOLD)).toBeDisabled();
    await act(async () => { accepted.resolve({ messageId: "m-deferred-press" }); });
    expect(button()).toHaveAttribute("aria-pressed", "true");
    expect(button(HOLD)).toBeDisabled();
    update(structuredClone(views));
    expect(button(HOLD)).toBeDisabled();
    const newer = structuredClone(views);
    newer.dispatchers[0].view!.revision += 1;
    update(newer);
    await waitFor(() => expect(button()).toBeEnabled());
    expect(button(HOLD)).toBeEnabled();
    expect(button()).not.toHaveAttribute("aria-pressed", "true");
  });

  /// Scenario: an outer Card has its own two buttons and two nested Card or Item decisions with two buttons each. Pressing in either direction holds only the chosen decision's buttons and leaves all buttons of the other decisions usable.
  it.each([["Card", "nested"], ["Card", "outer"], ["Item", "nested"], ["Item", "outer"]] as const)("desktop/fleet-view/032: nested %s decisions stay independent after a %s press", async (kind, direction) => {
    const { runtime } = draw(nestedDecisionViews(kind));
    await click(direction === "nested" ? START : "Act on outer decision");
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const held = direction === "nested" ? [START, HOLD] : ["Act on outer decision", "Hold outer decision"];
    const free = direction === "nested" ? ["Act on outer decision", "Hold outer decision", OTHER, "Hold another decision"] : [START, HOLD, OTHER, "Hold another decision"];
    for (const label of held) expect(button(label), `${direction} press holds ${label}`).toBeDisabled();
    for (const label of free) expect(button(label), `${direction} press leaves the independent ${label} usable`).toBeEnabled();
    await click(free[0]);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: expand an Item whose details contain a direct prompt and a separate Card with two choices. Pressing an Item action, the direct detail prompt or a Card choice holds only that decision's buttons; all other decisions remain usable and can send their own action.
  it.each(["action", "detail", "card"] as const)("desktop/fleet-view/032: Item actions and details remain independent after a %s press", async (direction) => {
    const views = decisionViews("Item");
    const nodes = (views.dispatchers[0].view!.messages[1] as { updateComponents: { components: Record<string, unknown>[] } }).updateComponents.components;
    nodes.find((node) => node.id === "first")!.details = ["detail-prompt", "detail-card"];
    nodes.push(
      { id: "detail-prompt", component: "PromptButton", agent: "dispatcher", text: "Ask for more detail" },
      { id: "detail-card", component: "Card", children: ["detail-start", "detail-hold"] },
      { id: "detail-start", component: "PromptButton", agent: "dispatcher", text: "Start the detail decision" },
      { id: "detail-hold", component: "PromptButton", agent: "dispatcher", text: "Hold the detail decision" },
    );
    const { runtime } = draw(views);
    const item = screen.getByText("first", { exact: true }).closest(".fleet-item")! as HTMLElement;
    fireEvent.click(within(item).getByRole("button", { name: /details/i }));
    const groups = {
      action: [START, HOLD],
      detail: ["Ask for more detail"],
      card: ["Start the detail decision", "Hold the detail decision"],
    };
    await click(groups[direction][0]);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    for (const [group, labels] of Object.entries(groups)) {
      for (const label of labels) {
        if (group === direction) expect(button(label), `${direction} holds its own ${label}`).toBeDisabled();
        else expect(button(label), `${direction} leaves the independent ${group} choice ${label} usable`).toBeEnabled();
      }
    }
    expect(button(OTHER)).toBeEnabled();
    await click(direction === "action" ? groups.detail[0] : START);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: press Start and observe its queued receipt and then delivery in the same revision. Its accessible pressed mark and disabled state remain, with its shown wording unchanged and no claim that work is in progress.
  it.each(["queued", "delivered"] as const)("desktop/fleet-view/030: a %s press remains visibly pressed and disabled", async (state) => {
    const views = decisionViews();
    const { runtime, update } = draw(views);
    await click();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    update(withDelivery(views, runtime.sendFleetControl.mock.calls[0][0].requestId, state));
    await waitFor(() => expect(screen.getByTestId("fleet-view-delivery-start")).toHaveTextContent(state));
    expect(button()).toHaveTextContent(START);
    expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).not.toHaveTextContent(/working on it/i);
    expect(button()).toHaveAttribute("aria-pressed", "true");
    expect(button()).toBeDisabled();
    await click();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a delivered Start decision remains on screen when a newer revision arrives with identical controls. The new revision clears the pressed mark and enables the same choice again, despite the older delivery remaining in the ledger.
  it("desktop/fleet-view/031: a newer view revision clears the pressed decision", async () => {
    const views = decisionViews();
    const { runtime, update } = draw(views);
    await click();
    const delivered = withDelivery(views, runtime.sendFleetControl.mock.calls[0][0].requestId, "delivered");
    update(delivered);
    expect(button()).toHaveAttribute("aria-pressed", "true");
    expect(button()).toBeDisabled();
    const newer = structuredClone(delivered);
    newer.dispatchers[0].view!.revision += 1;
    update(newer);
    await waitFor(() => expect(button()).toBeEnabled());
    expect(button()).not.toHaveAttribute("aria-pressed", "true");
    expect(button(HOLD)).toBeEnabled();
    await click();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetControl.mock.calls[1][0]).toEqual(expect.objectContaining({ revision: 8 }));
  });

  /// Scenario: press Start among two actions on the same Item or card and have its delivery settle. Hold on that decision is disabled and sends nothing, while a different Item or card can still send its own action.
  it.each(["Card", "Item"] as const)("desktop/fleet-view/032: only the pressed %s's choices are locked", async (kind) => {
    const views = decisionViews(kind);
    const { runtime, update } = draw(views);
    expect(button(HOLD)).toBeEnabled();
    expect(button(OTHER)).toBeEnabled();
    await click();
    update(withDelivery(views, runtime.sendFleetControl.mock.calls[0][0].requestId, "delivered"));
    expect(button(HOLD)).toBeDisabled();
    expect(button(HOLD)).not.toHaveAttribute("aria-pressed", "true");
    expect(button(OTHER)).toBeEnabled();
    await click(HOLD);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    await click(OTHER);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetControl.mock.calls[1][0].sourceComponentId).toBe("other");
  });

  /// Scenario: Start is refused by the deck or accepted but not delivered. Fleet shows Not sent with the reason and leaves both choices enabled, even after sixteen later messages evict the non-delivery; a fresh press is still possible.
  it.each(["refused", "not_delivered"] as const)("desktop/fleet-view/033: a %s press leaves its decision usable", async (outcome) => {
    const views = decisionViews();
    const { runtime, update } = draw(views);
    if (outcome === "refused") runtime.sendFleetControl.mockRejectedValueOnce(new Error("dispatcher closed before delivery"));
    await click();
    if (outcome === "not_delivered") update(withDelivery(views, runtime.sendFleetControl.mock.calls[0][0].requestId, "not_delivered"));
    await waitFor(() => expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).toHaveTextContent(/Not sent.*dispatcher closed before delivery/));
    expect(button()).not.toHaveAttribute("aria-pressed", "true");
    expect(button()).toBeEnabled();
    expect(button(HOLD)).toBeEnabled();
    if (outcome === "not_delivered") {
      const evicted = structuredClone(views);
      evicted.dispatchers[0].deliveries = Array.from({ length: 16 }, (_, index) => ({
        requestId: `later-message-${index}`, sourceComponentId: "fleet-view-message", text: `Later message ${index}`,
        sentAt: SENT_AT, state: "delivered" as const,
      }));
      update(evicted);
      expect(button(), "a known failed press must not lock again when its ledger entry ages out").toBeEnabled();
      expect(button(HOLD)).toBeEnabled();
      expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).toHaveTextContent(/Not sent.*dispatcher closed before delivery/);
    }
    await click();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetControl.mock.calls[1][0].requestId).not.toBe(runtime.sendFleetControl.mock.calls[0][0].requestId);
  });

  /// Scenario: Start's answer is lost, so its current Not confirmed warning holds that button with explicit Check again and clear choices. Clearing sends nothing and makes it usable, without presenting the uncertain send as a confirmed press or work in progress.
  it("desktop/fleet-view/034: an unconfirmed press keeps explicit resend and clear handling", async () => {
    const { runtime } = draw();
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck's answer was lost"));
    await click();
    const warning = await screen.findByTestId("fleet-view-uncertain-start");
    expect(warning).toHaveTextContent(FLEET_CONTROL_UNCERTAIN);
    expect(button()).toBeDisabled();
    expect(button()).not.toHaveAttribute("aria-pressed", "true");
    expect(within(warning).getByRole("button", { name: /Check again/ })).toBeEnabled();
    expect(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).not.toHaveTextContent(/working on it/i);
    await act(async () => { fireEvent.click(within(warning).getByRole("button", { name: "I checked, clear this" })); });
    expect(button()).toBeEnabled();
    expect(screen.queryByTestId("fleet-view-uncertain-start")).toBeNull();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });
});
