import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { BriefOverview as AgentOverview } from "../test/briefView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { PANE, fleetRuntime, fleetViews } from "../test/fleetView";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
});
afterEach(() => { cleanup(); window.localStorage.clear(); });

const surface = { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } };

describe("desktop/fleet-view — the renderer draws a view as a tree", () => {
  /// Scenario: a view that slipped past the deck names one component under two parents, and layers of two components each naming both of the next layer. Fleet draws every component once, under its first parent, instead of once per path to it.
  it("draws a component shared by two parents once, and layered sharing does not multiply", () => {
    const layers = Array.from({ length: 30 }, (_, layer) => ["a", "b"].map((side) => ({
      id: `l${layer}${side}`, component: "Column", children: layer === 29 ? ["leaf"] : [`l${layer + 1}a`, `l${layer + 1}b`],
    }))).flat();
    const messages = [surface, { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
      { id: "root", component: "Column", children: ["a", "b", "l0a", "l0b"] },
      { id: "a", component: "Card", children: ["shared"] },
      { id: "b", component: "Card", children: ["shared"] },
      { id: "shared", component: "Text", text: "Drawn once" },
      ...layers,
      { id: "leaf", component: "Text", text: "The deepest leaf" },
    ] } }];
    render(<AgentOverview runtime={fleetRuntime(fleetViews(messages))} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const view = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    expect(within(view).getAllByText("Drawn once")).toHaveLength(1);
    expect(within(view).getAllByText("The deepest leaf")).toHaveLength(1);
  });
});
