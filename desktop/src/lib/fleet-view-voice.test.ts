import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { VOICE_ACTIONS } from "./voiceActions";
import { CONTROL_TEXT, PANE } from "../test/fleetView";

const source = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
const rows = source.split(/^\[\[commands\]\]\s*$/m).slice(1).map((chunk) => {
  const value = (key: string) => chunk.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"))?.[1] ?? "";
  return { id: value("id"), invoke: value("invoke"), chunk };
});
const registry = VOICE_ACTIONS as unknown as Record<string, { voice: boolean; run: (context: Record<string, unknown>, target?: Record<string, unknown>) => unknown }>;

describe("desktop/fleet-view — voice contract", () => {
  /// Scenario: inspect the production registry and the table embedded by Tauri. Switching to Fleet, refreshing a dispatcher and pressing a prompt by its text are voice-enabled dashboard actions with command rows.
  it.each([
    ["setOverviewMode", "set_overview_mode"],
    ["refreshFleetView", "refresh_fleet_view"],
    ["pressFleetControl", "press_fleet_control"],
  ])("desktop/fleet-view/011: %s is voice-enabled with its %s row", (action, rowId) => {
    expect(registry[action]?.voice, `${action} must be voice: true`).toBe(true);
    const matched = rows.filter((row) => row.invoke === action);
    expect(matched.map((row) => row.id)).toEqual([rowId]);
    expect(matched[0].chunk).toMatch(/screens\s*=\s*\[[^\]]*"overview"/);
    if (action === "setOverviewMode") {
      expect(matched[0].chunk).toMatch(/kind\s*=\s*"overview_mode"/);
      expect(matched[0].chunk).toMatch(/\bfleet\b/i);
    }
  });

  /// Scenario: dispatch the resolved Fleet voice actions through the registry. Fleet reaches the shared mode setter, Refresh names the dispatcher, and the control sends the same text the button displays.
  it("desktop/fleet-view/012: the registry routes Fleet, Refresh and the exact control text", async () => {
    const setOverviewMode = vi.fn();
    const refreshFleetView = vi.fn();
    const pressFleetControl = vi.fn();
    const context = { setOverviewMode, refreshFleetView, pressFleetControl };
    registry.setOverviewMode.run(context, { overviewMode: "fleet" });
    expect(setOverviewMode).toHaveBeenCalledWith("fleet");
    expect(registry.refreshFleetView, "refresh action is implemented").toBeDefined();
    expect(registry.pressFleetControl, "prompt action is implemented").toBeDefined();
    await registry.refreshFleetView.run(context, { dispatcherPaneId: PANE });
    await registry.pressFleetControl.run(context, { text: CONTROL_TEXT });
    expect(refreshFleetView).toHaveBeenCalledWith(PANE);
    expect(pressFleetControl).toHaveBeenCalledWith(CONTROL_TEXT);
  });

  /// Scenario: the view switch is dispatched with no view heard. Without the Fleet view's members (the experimental flag off, so the dashboard publishes none) the refusal names only the table and the cards, as before Fleet existed; with them it names the fleet as the third view.
  it("the view switch's unheard refusal names the fleet only while the Fleet view is shown", () => {
    const refusal = (context: Record<string, unknown>) => {
      const reportRefused = vi.fn();
      registry.setOverviewMode.run({ setOverviewMode: vi.fn(), reportRefused, ...context }, {});
      return reportRefused.mock.calls[0]?.[0] as string;
    };
    expect(refusal({})).toBe("Say whether you want the table or the cards.");
    expect(refusal({})).not.toMatch(/fleet/i);
    expect(refusal({ refreshFleetView: vi.fn() })).toBe("Say whether you want the table, the cards or the fleet.");
  });

  /// Scenario: inspect the registry and embedded command table for message, checked-reference opening and Item details. Each control is voice enabled with one command on the overview, so the new click controls have spoken counterparts.
  it.each([
    ["messageFleetDispatcher", "message_fleet_dispatcher"],
    ["openFleetReference", "open_fleet_reference"],
    ["toggleFleetItem", "toggle_fleet_item"],
  ])("desktop/fleet-view/024: %s is voice-enabled with its %s row", (action, rowId) => {
    expect(registry[action]?.voice, `${action} must be voice: true`).toBe(true);
    const matched = rows.filter((row) => row.invoke === action);
    expect(matched.map((row) => row.id)).toEqual([rowId]);
    expect(matched[0].chunk).toMatch(/screens\s*=\s*\[[^\]]*"overview"/);
  });

  /// Scenario: inspect the command offered for dictating a Fleet message while several dispatchers are shown. It accepts an agent reference named agent, resolved like other agent targets, and keeps the dictated text as a reply_text slice rather than a generated paraphrase.
  it("desktop/fleet-view/024: a message command can name its dispatcher as well as dictate text", () => {
    const row = rows.find((row) => row.id === "message_fleet_dispatcher")!;
    expect(row.chunk).toMatch(/\[\[commands\.params\]\]\s*\n\s*name\s*=\s*"agent"\s*\n\s*kind\s*=\s*"agent_ref"/);
    expect(row.chunk).toMatch(/\[\[commands\.params\]\]\s*\n\s*name\s*=\s*"text"\s*\n\s*kind\s*=\s*"reply_text"/);
  });
});
