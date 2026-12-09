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
  /// Scenario: inspect the registry entry used by an agent-designed page's bridge. The dynamic page action has a written no_voice reason because its buttons have no fixed spoken names; messages keep their existing voice-enabled command row.
  it("desktop/fleet-view/024: dynamic page buttons have an explicit voice decision", async () => {
    const actions = VOICE_ACTIONS as unknown as Record<string, { voice: boolean; no_voice?: string; run: (context: Record<string, unknown>, target?: Record<string, unknown>) => unknown }>;
    const pageAction = actions.pressFleetPageAction;
    expect(pageAction, "the iframe bridge dispatches through VOICE_ACTIONS.pressFleetPageAction").toBeDefined();
    expect(pageAction.voice).toBe(false);
    expect(pageAction.no_voice).toMatch(/agent|page|dynamic|declarative/i);
    expect(pageAction.no_voice!.trim().length).toBeGreaterThan(20);
    expect(actions.messageFleetDispatcher.voice).toBe(true);
    expect(rows.filter((row) => row.invoke === "messageFleetDispatcher").map((row) => row.id)).toEqual(["message_fleet_dispatcher"]);
    const send = vi.fn();
    await actions.messageFleetDispatcher.run({ messageFleetDispatcher: send }, { text: CONTROL_TEXT });
    expect(send).toHaveBeenCalledWith(CONTROL_TEXT, undefined);
  });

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

  /// Scenario: inspect the registry and embedded command table for message, message restoration, message warning dismissal, checked-reference opening and Item details. Each control is voice enabled with one command on the overview, so the click controls have spoken counterparts.
  it.each([
    ["messageFleetDispatcher", "message_fleet_dispatcher"],
    ["restoreFleetMessage", "restore_fleet_message"],
    ["dismissFleetMessageWarning", "dismiss_fleet_message_warning"],
    ["openFleetReference", "open_fleet_reference"],
    ["toggleFleetItem", "toggle_fleet_item"],
  ])("desktop/fleet-view/024: %s is voice-enabled with its %s row", (action, rowId) => {
    expect(registry[action]?.voice, `${action} must be voice: true`).toBe(true);
    expect(registry[action]).not.toHaveProperty("no_voice");
    const matched = rows.filter((row) => row.invoke === action);
    expect(matched.map((row) => row.id)).toEqual([rowId]);
    expect(matched[0].chunk).toMatch(/screens\s*=\s*\[[^\]]*"overview"/);
  });

  /// Scenario: inspect the command offered for dictating a Fleet message with one dispatcher or several shown. It accepts an optional agent reference named agent and keeps the dictated text as a reply_text slice rather than a generated paraphrase.
  it("desktop/fleet-view/024: a message command can name its dispatcher as well as dictate text", () => {
    const row = rows.find((row) => row.id === "message_fleet_dispatcher")!;
    expect(row.chunk).toMatch(/\[\[commands\.params\]\]\s*\n\s*name\s*=\s*"agent"\s*\n\s*kind\s*=\s*"agent_ref"/);
    const agent = row.chunk.split("[[commands.params]]").find((param) => /name\s*=\s*"agent"/.test(param))!;
    expect(agent, "an unnamed single dispatcher must reach the frontend fallback").toMatch(/optional\s*=\s*true/);
    expect(row.chunk).toMatch(/\[\[commands\.params\]\]\s*\n\s*name\s*=\s*"text"\s*\n\s*kind\s*=\s*"reply_text"/);
  });

  /// Scenario: inspect the spoken restore and message warning dismissal commands. Each accepts an optional dispatcher target and no message text, changing only the selected field without sending a replacement.
  it.each([["restore_fleet_message", "restoreFleetMessage"], ["dismiss_fleet_message_warning", "dismissFleetMessageWarning"]])("desktop/fleet-view/024: %s takes only an optional dispatcher target", (id, invoke) => {
    const row = rows.find((row) => row.id === id);
    expect(row, `${id} has a native voice row`).toBeDefined();
    expect(row!.invoke).toBe(invoke);
    const params = row!.chunk.split("[[commands.params]]").slice(1);
    expect(params).toHaveLength(1);
    expect(params[0]).toMatch(/name\s*=\s*"agent"/);
    expect(params[0]).toMatch(/kind\s*=\s*"agent_ref"/);
    expect(params[0]).toMatch(/optional\s*=\s*true/);
  });
});
