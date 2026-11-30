import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { DECK, PANE, SENT_AT, fleetRuntime, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

const MESSAGE_LABEL = "Message the dispatcher";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

describe("desktop/fleet-view — a message's latest outcome (issue #2616, review round 4)", () => {
  /// Scenario: A fails and occupies Restore message while B is listed not delivered (out of attempts) and waits behind it; the next listing shows B delivered, or still not delivered. After restoring A and B rolling out of the ledger, a delivered B is neither offered nor shown as Not sent, while a still-failed B is both.
  it.each(["delivered", "not_delivered"] as const)("desktop/fleet-view/023: a later %s listing decides B's recovery after eviction", async (later) => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-accepted" })) };
    const tree = (current: FleetViews = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const restore = () => within(article()).queryByRole("button", { name: "Restore message" });
    const firstText = "  Failed A — café.\nKeep A's spaces.  ";
    const secondText = "  Late B — résumé.\nKeep B's spaces too.  ";
    for (const text of [firstText, secondText]) {
      fireEvent.change(field(), { target: { value: text } });
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    }
    const draft = "Newer draft C must stay until I choose Restore.";
    fireEvent.change(field(), { target: { value: draft } });
    const listing = (bState: "delivered" | "not_delivered") => {
      const next = structuredClone(views);
      next.dispatchers[0].deliveries = runtime.sendFleetViewMessage.mock.calls.map(([request], index) => ({
        ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, revision: 7,
        ...(index === 0
          ? { state: "not_delivered" as const, detail: "A failed before delivery" }
          : bState === "delivered" ? { state: "delivered" as const } : { state: "not_delivered" as const, detail: "max_deliver" }),
      }));
      return next;
    };

    // A takes the Restore slot; B, out of attempts, waits behind it.
    drawn.rerender(tree(listing("not_delivered")));
    expect(field()).toHaveValue(draft);
    expect(restore()).toBeEnabled();
    expect(article()).toHaveTextContent(/Not sent: max_deliver/);

    // The inbox accepts a late acknowledgement after MaxDeliver: the next listing may say B was delivered.
    drawn.rerender(tree(listing(later)));
    expect(field()).toHaveValue(draft);
    await act(async () => { fireEvent.click(restore()!); });
    expect(field()).toHaveValue(firstText);

    // Sixteen later control deliveries roll both messages out of the ledger.
    const evicted = structuredClone(views);
    evicted.dispatchers[0].deliveries = Array.from({ length: 16 }, (_, index) => ({
      requestId: `later-control-${index}`, sourceComponentId: "unrelated-control", text: `Later control ${index}`,
      sentAt: SENT_AT, revision: 7, state: "delivered" as const,
    }));
    drawn.rerender(tree(evicted));
    expect(field()).toHaveValue(firstText);

    if (later === "delivered") {
      expect(restore(), "a message the deck later delivered must not be offered for restore").toBeNull();
      expect(article(), "a message the deck later delivered must not keep a Not sent line").not.toHaveTextContent(/Not sent: max_deliver/);
    } else {
      expect(article(), "a message still not delivered keeps its Not sent line after eviction").toHaveTextContent(/Not sent: max_deliver/);
      expect(restore(), "a message still not delivered is still offered after A is restored").not.toBeNull();
      await act(async () => { fireEvent.click(restore()!); });
      expect(field()).toHaveValue(secondText);
    }
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: B is listed not delivered (out of attempts) while a newer draft fills the field, so Restore message offers it; the next listing shows B delivered. The offer is withdrawn, the draft stays, and B's Not sent line is gone.
  it("desktop/fleet-view/023: a later delivery withdraws the offer to restore that message", async () => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-accepted" })) };
    const tree = (current: FleetViews = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const restore = () => within(article()).queryByRole("button", { name: "Restore message" });
    fireEvent.change(field(), { target: { value: "Late B." } });
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    const draft = "Newer draft C stays.";
    fireEvent.change(field(), { target: { value: draft } });
    const [[request]] = runtime.sendFleetViewMessage.mock.calls;
    const listing = (state: "delivered" | "not_delivered") => {
      const next = structuredClone(views);
      const delivery = { ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, revision: 7, state, ...(state === "not_delivered" ? { detail: "max_deliver" } : {}) };
      next.dispatchers[0].deliveries = [delivery];
      return next;
    };
    drawn.rerender(tree(listing("not_delivered")));
    expect(restore()).toBeEnabled();
    drawn.rerender(tree(listing("delivered")));
    expect(restore(), "a confirmed delivery withdraws the offer to restore the same message").toBeNull();
    expect(field()).toHaveValue(draft);
    expect(article()).not.toHaveTextContent(/Not sent: max_deliver/);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
  });

  /// Scenario: B is sent at revision 7 and listed not delivered (out of attempts) while a newer draft fills the field, so Restore message offers it; the dispatcher then publishes revision 8 with B still not delivered, and a later listing shows B delivered. The offer is withdrawn across the revision change and the newer draft stays.
  it("desktop/fleet-view/023: a later delivery withdraws the restore offer after the view has moved on", async () => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-accepted" })) };
    const tree = (current: FleetViews = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const restore = () => within(article()).queryByRole("button", { name: "Restore message" });
    fireEvent.change(field(), { target: { value: "Late B across revisions." } });
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    const draft = "Newer draft C stays across revisions.";
    fireEvent.change(field(), { target: { value: draft } });
    const [[request]] = runtime.sendFleetViewMessage.mock.calls;
    const listing = (state: "delivered" | "not_delivered", viewRevision: number) => {
      const next = structuredClone(views);
      next.dispatchers[0].view!.revision = viewRevision;
      const delivery = { ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, revision: 7, state, ...(state === "not_delivered" ? { detail: "max_deliver" } : {}) };
      next.dispatchers[0].deliveries = [delivery];
      return next;
    };
    drawn.rerender(tree(listing("not_delivered", 7)));
    expect(restore()).toBeEnabled();
    expect(field()).toHaveValue(draft);
    // The dispatcher publishes revision 8 while B is still listed not delivered: the offer stands.
    drawn.rerender(tree(listing("not_delivered", 8)));
    expect(restore()).toBeEnabled();
    expect(field()).toHaveValue(draft);
    // The inbox records B's late acknowledgement.
    drawn.rerender(tree(listing("delivered", 8)));
    expect(restore(), "a delivery after the view moved on still withdraws the offer to restore that message").toBeNull();
    expect(field()).toHaveValue(draft);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
  });
});
