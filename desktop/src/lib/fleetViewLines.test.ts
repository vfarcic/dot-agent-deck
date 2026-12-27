import { describe, expect, it } from "vitest";
import { fleetMessageLine, fleetPressLine } from "./fleetViewLines";
import { FLEET_MESSAGE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE, FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE } from "./typedDelivery";
import { CONTROL_TEXT, HTML_PAGE, messagesWith } from "../test/fleetView";

/*
 * PRD #2737 — which line the fixture bridge adds under a press and under a message, by the view it is for. The daemon's
 * own choice is in `tests/e2e_fleet_added_line.rs`.
 */

const BESIDE = { id: "beside", component: "PromptButton", agent: "dispatcher", text: "Hold the release" };
const PAGE = { id: "page", component: "HtmlPage", html: HTML_PAGE };

describe("desktop/fleet-view — the line added under a press or a message fits the view (PRD #2737)", () => {
  /// Scenario: choose the lines for a page the deck says has no element a section update could replace (no element with an id, say), then for one it says has, and one from a deck that does not say. The first is sent whole, the others by section.
  it("a page with no section the deck would accept is sent whole", () => {
    const messages = messagesWith([PAGE]);
    expect(fleetPressLine(messages, "page", false)).toBe(FLEET_PRESS_WHOLE_VIEW_LINE);
    expect(fleetMessageLine(messages, false)).toBe(FLEET_MESSAGE_WHOLE_VIEW_LINE);
    expect(fleetPressLine(messages, "page", true)).toBe(FLEET_PRESS_VIEW_LINE);
    expect(fleetPressLine(messages, "page")).toBe(FLEET_PRESS_VIEW_LINE);
  });

  /// Scenario: choose the line for a press and a message as the deck does, over a page with a button beside it, a view without a page, no view, and messages that are not a view.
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
