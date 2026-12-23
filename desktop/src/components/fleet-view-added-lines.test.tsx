import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { fleetMessageLine, fleetPressLine } from "../lib/fleetViewLines";
import { FLEET_MESSAGE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE, FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE } from "../lib/typedDelivery";
import { CONTROL_TEXT, DECK, HTML_PAGE, PANE, fleetRuntime, fleetViews, htmlPageViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

/*
 * PRD #2737 — the lines the deck adds under a press and under a message, shown under the message box: only those that fit
 * the view on screen. The daemon's own choice is in `tests/e2e_fleet_added_line.rs`.
 */

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

const BESIDE = { id: "beside", component: "PromptButton", agent: "dispatcher", text: "Hold the release" };
const PAGE = { id: "page", component: "HtmlPage", html: HTML_PAGE };
const ALL = [FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE, FLEET_MESSAGE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE];

const tree = (views: FleetViews) => <AgentOverview runtime={{ ...fleetRuntime(views), fleetViews: { [DECK]: views } } as never} onNavigate={() => undefined} />;
const box = () => within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByTestId(`fleet-view-updated-line-${PANE}`);
/** Which of the deck's four lines the box shows. */
const shown = () => ALL.filter((line) => box().textContent!.includes(line));

function draw(views: FleetViews) {
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return drawn;
}

describe("desktop/fleet-view — the lines under the message box fit the view (PRD #2737)", () => {
  /// Scenario: draw a dispatcher whose view is a page it designed. The box shows the press and message lines that update sections, and never names `--file`.
  it("a page shows the lines that update its sections", () => {
    draw(htmlPageViews());
    expect(shown()).toEqual([FLEET_PRESS_VIEW_LINE, FLEET_MESSAGE_VIEW_LINE]);
    expect(box()).toHaveTextContent("Every press ends with this one:");
    expect(box()).not.toHaveTextContent("--file");
  });

  /// Scenario: draw a dispatcher whose view is built from the deck's own parts. The box shows the press and message lines that send the whole view, and never names `--sections`.
  it("a view without a page shows the lines that send the whole view", () => {
    draw(fleetViews());
    expect(shown()).toEqual([FLEET_PRESS_WHOLE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE]);
    expect(box()).not.toHaveTextContent("--sections");
  });

  /// Scenario: draw a dispatcher that has sent no view yet. There is nothing to press, so the box shows only the message line that sends the whole view.
  it("a dispatcher with no view shows only the message line", () => {
    const views = fleetViews();
    delete (views.dispatchers[0] as { view?: unknown }).view;
    draw(views);
    expect(shown()).toEqual([FLEET_MESSAGE_WHOLE_VIEW_LINE]);
    expect(box()).not.toHaveTextContent("Every press");
  });

  /// Scenario: draw a view with a page and a button of the deck's own beside it. The box says which line each of the two gets, since a section update cannot change the button beside the page.
  it("a button beside a page has its own line", () => {
    draw(fleetViews(messagesWith([PAGE, BESIDE])));
    expect(shown()).toEqual([FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE, FLEET_MESSAGE_VIEW_LINE]);
    expect(box()).toHaveTextContent(`Every press on the page ends with this one: “${FLEET_PRESS_VIEW_LINE}” A press of any other button ends with this one: “${FLEET_PRESS_WHOLE_VIEW_LINE}”`);
  });

  /// Scenario: the dispatcher replaces its structured view with a page while the box is on screen. The box changes to the page's lines.
  it("the lines follow a new view", () => {
    const { rerender } = draw(fleetViews());
    expect(shown()).toContain(FLEET_PRESS_WHOLE_VIEW_LINE);
    rerender(tree(htmlPageViews()));
    expect(shown()).toEqual([FLEET_PRESS_VIEW_LINE, FLEET_MESSAGE_VIEW_LINE]);
  });

  /// Scenario: draw a dispatcher whose page the deck says has no element a section update could replace (no element with an id, say). The box shows the lines that send the whole view, and never names `--sections`.
  it("a page with no section the deck would accept shows the lines that send the whole view", () => {
    const views = htmlPageViews();
    (views.dispatchers[0].view as { pageSections?: boolean }).pageSections = false;
    draw(views);
    expect(shown()).toEqual([FLEET_PRESS_WHOLE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE]);
    expect(box()).not.toHaveTextContent("--sections");
    const messages = views.dispatchers[0].view!.messages;
    expect(fleetPressLine(messages, "page", false)).toBe(FLEET_PRESS_WHOLE_VIEW_LINE);
    expect(fleetMessageLine(messages, false)).toBe(FLEET_MESSAGE_WHOLE_VIEW_LINE);
    expect(fleetPressLine(messages, "page", true)).toBe(FLEET_PRESS_VIEW_LINE);
    expect(fleetPressLine(messages, "page")).toBe(FLEET_PRESS_VIEW_LINE);
  });

  /// Scenario: choose the line for a press and a message as the preview does, over a page with a button beside it, a view without a page, no view, and messages that are not a view.
  it("a press's line goes by what was pressed, a message's by whether there is a page", () => {
    const mixed = messagesWith([PAGE, BESIDE]);
    expect(fleetPressLine(mixed, "page")).toBe(FLEET_PRESS_VIEW_LINE);
    expect(fleetPressLine(mixed, "beside")).toBe(FLEET_PRESS_WHOLE_VIEW_LINE);
    expect(fleetMessageLine(mixed)).toBe(FLEET_MESSAGE_VIEW_LINE);
    const plain = messagesWith([{ ...BESIDE, text: CONTROL_TEXT }]);
    expect(fleetPressLine(plain, "beside")).toBe(FLEET_PRESS_WHOLE_VIEW_LINE);
    for (const messages of [plain, undefined, null, "page", [null, 3, { updateComponents: { components: "page" } }]]) {
      expect(fleetMessageLine(messages)).toBe(FLEET_MESSAGE_WHOLE_VIEW_LINE);
    }
  });
});
