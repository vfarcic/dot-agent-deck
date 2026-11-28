import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { comparableWords, fleetControlsOnScreen } from "./FleetView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { clampAfter, clampText } from "../lib/displayText";
import * as limits from "../lib/fleetLimits";
import { PANE, fleetRuntime, fleetViews, messagesWith } from "../test/fleetView";
import { normalizeFleetViews } from "../lib/bridge";

/* Every call FleetView makes to the policy pass is recorded, with what it was given. */
vi.mock("../lib/fleetLimits", async (original) => {
  const actual = await original<typeof import("../lib/fleetLimits")>();
  return { ...actual, fleetProse: vi.fn(actual.fleetProse) };
});

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.mocked(limits.fleetProse).mockClear();
});
afterEach(() => { cleanup(); window.localStorage.clear(); });

const TWO_MIB = 2 * 1024 * 1024;
const codePoints = (text: string) => Array.from(text).length;

describe("desktop/fleet-view — view text is bounded before it is preprocessed (round 6 of the 2026-11-28 review, item 1)", () => {
  /// Scenario: a view from a daemon that let it through carries a 2 MiB Text and a 2 MiB Timeline entry. Fleet draws each cut to the catalog's bound with the elision marker, and the character-policy pass is never handed more than the bound plus its margin.
  it("a 2 MiB Text and Timeline entry reach the policy pass bounded", () => {
    const huge = "word ".repeat(TWO_MIB / 5);
    render(<AgentOverview runtime={fleetRuntime(fleetViews(messagesWith([
      { id: "big", component: "Text", text: huge },
      { id: "line", component: "Timeline", items: [{ time: "now", text: huge }] },
    ])))} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const dispatcher = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const calls = vi.mocked(limits.fleetProse).mock.calls;
    expect(calls.length, "the Text and the Timeline entry went through the policy pass").toBeGreaterThan(0);
    for (const [given] of calls) expect(codePoints(given)).toBeLessThanOrEqual(limits.FLEET_LIMITS.text + limits.FLEET_PREPROCESS_MARGIN);
    const text = dispatcher.querySelector(".fleet-text-run")?.textContent ?? "";
    expect(codePoints(text)).toBe(limits.FLEET_LIMITS.text + 1);
    expect(text.endsWith("…")).toBe(true);
    const entry = dispatcher.querySelector(".fleet-timeline-text")?.textContent ?? "";
    expect(codePoints(entry)).toBe(limits.FLEET_LIMITS.timelineText + 1);
    expect(entry.endsWith("…")).toBe(true);
  });

  /// Scenario: the bounded pass is given a 2 MiB string through a recording processor. The processor sees at most the bound plus the margin; a string cut before the pass still ends in the marker even when the pass drops characters; a short string is processed whole and unmarked.
  it("clampAfter hands its pass at most max + margin code points and marks any cut", () => {
    const pass = vi.fn((head: string) => head.replace(/x/g, ""));
    const shown = clampAfter("a".repeat(5) + "x".repeat(TWO_MIB), 10, pass, 4);
    expect(pass).toHaveBeenCalledTimes(1);
    expect(codePoints(pass.mock.calls[0][0])).toBe(14);
    expect(shown, "cut before the pass, so marked, though the pass left only five").toBe("aaaaa…");
    expect(clampAfter("a😀b", 10, pass, 4)).toBe("a😀b");
    expect(clampAfter("😀".repeat(20), 10, (head) => head, 4)).toBe(`${"😀".repeat(10)}…`);
    expect(clampText("😀".repeat(3), 2), "a surrogate pair is never split").toBe("😀😀…");
    expect(clampText("abc", 3)).toBe("abc");
  });

  /// Scenario: a ChoicePicker option is megabytes long. Voice compares no more than the sendable bound of it, and the cut text ends in a marker no spoken words compare as, so saying its start never matches it whole.
  it("voice compares a megabyte option only to the sendable bound, and never as whole", () => {
    const option = `merge ${"a".repeat(TWO_MIB)}`;
    const compared = comparableWords(option);
    expect(codePoints(compared)).toBeLessThanOrEqual(limits.FLEET_LIMITS.sentText + 2);
    expect(compared.endsWith(" …")).toBe(true);
    expect(comparableWords(compared.slice(0, -2))).not.toBe(compared);
  });

  /// Scenario: a PromptButton's text is longer than the catalog's bound. Voice fills the same bounded template the button draws, so what voice would press is what the button shows.
  it("voice fills the same bounded template the button draws", () => {
    const views = fleetViews(messagesWith([{ id: "long", component: "PromptButton", agent: "dispatcher", text: "y".repeat(limits.FLEET_LIMITS.text + 50) }]));
    const [control] = fleetControlsOnScreen(views.dispatchers as never, () => undefined);
    expect(control.text).toBe(`${"y".repeat(limits.FLEET_LIMITS.text)}…`);
    render(<AgentOverview runtime={fleetRuntime(views)} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    expect(within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByRole("button", { name: control.text }).textContent).toBe(control.text);
  });

  /// Scenario: the desktop's admission refused a dispatcher's view, so the listing carries no view and a short reason. Fleet shows that the deck could not draw the view and why, on that dispatcher's row, and draws nothing of the refused messages.
  it("a view the desktop refused is shown as a note with its reason", () => {
    const listed = fleetViews();
    const normalized = normalizeFleetViews({ ...listed, dispatchers: [{ ...listed.dispatchers[0], view: null, refused: "component `odd`: `Script` is not in the catalog" }] });
    expect(normalized?.dispatchers[0].refused).toBe("component `odd`: `Script` is not in the catalog");
    render(<AgentOverview runtime={fleetRuntime(normalized as never)} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const dispatcher = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const note = within(dispatcher).getByTestId("fleet-view-refused");
    expect(note.textContent).toContain("The deck could not draw this dispatcher's view: component `odd`: `Script` is not in the catalog");
    expect(within(dispatcher).queryByRole("button", { name: /Merge|Hold/ })).toBeNull();
  });
});
