import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { VOICE_ACTIONS } from "./voiceActions";
import { fleetPickersOnScreen, resolveFleetPick } from "../components/FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { DECK, PANE, VIEW_ID, fleetRuntime, fleetViews, messagesWith } from "../test/fleetView";
import type { FleetViews } from "../types";

const source = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
const rows = source.split(/^\[\[commands\]\]\s*$/m).slice(1).map((chunk) => {
  const value = (key: string) => chunk.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"))?.[1] ?? "";
  return { id: value("id"), invoke: value("invoke"), chunk };
});
const registry = VOICE_ACTIONS as unknown as Record<string, { voice: boolean; run: (context: Record<string, unknown>, target?: Record<string, unknown>) => unknown }>;

/** A view with a single-choice picker, a multiple one, a TextField, and buttons that use them. */
function pickerViews(): FleetViews {
  return fleetViews(messagesWith([
    { id: "how", component: "ChoicePicker", path: "/how", options: ["hold", "merge"], display: "chips", label: "How" },
    { id: "picks", component: "ChoicePicker", path: "/picks", options: ["alpha", "beta", "gamma"], multiple: true, label: "Which" },
    { id: "placement", component: "ChoicePicker", path: "/placement", options: ["a third segment", "rows and columns"], display: "dropdown" },
    { id: "go", component: "PromptButton", agent: "dispatcher", text: "Do {/how} now" },
    { id: "send", component: "PromptButton", agent: "dispatcher", text: "Ship {/picks}" },
  ], { "/picks": ["gamma"] })) as unknown as FleetViews;
}

describe("desktop/fleet-view — picking a choice by voice (CLAUDE.md rule 23)", () => {
  /// Scenario: inspect the production registry and the table embedded by Tauri. Picking a Fleet choice is a voice-enabled dashboard action with its own command row, and the registry routes the spoken option and reports a refusal.
  it("pickFleetChoice is voice-enabled with its pick_fleet_choice row and routes the words", () => {
    expect(registry.pickFleetChoice?.voice).toBe(true);
    const matched = rows.filter((row) => row.invoke === "pickFleetChoice");
    expect(matched.map((row) => row.id)).toEqual(["pick_fleet_choice"]);
    expect(matched[0].chunk).toMatch(/screens\s*=\s*\[[^\]]*"overview"/);
    expect(matched[0].chunk).toMatch(/kind\s*=\s*"card_action"/);
    const pickFleetChoice = vi.fn(() => "No choice on the Fleet view offers “x”, so nothing was picked.");
    const reportRefused = vi.fn();
    registry.pickFleetChoice.run({ pickFleetChoice, reportRefused }, { text: "merge" });
    expect(pickFleetChoice).toHaveBeenCalledWith("merge");
    expect(reportRefused).toHaveBeenCalledWith("No choice on the Fleet view offers “x”, so nothing was picked.");
  });

  /// Scenario: resolve spoken picks against the pickers a view shows. A unique option resolves to its picker, several options of a multiple picker resolve together, an option with "and" in its text is picked whole, and an option nobody offers, one two pickers offer, or two options for a single-choice picker are refused.
  it("resolves spoken options against the pickers on screen and refuses what is not one picker's", () => {
    const pickers = fleetPickersOnScreen(pickerViews().dispatchers);
    expect(pickers.map((picker) => picker.componentId)).toEqual(["how", "picks", "placement"]);
    const pick = (spoken: string) => resolveFleetPick(pickers, spoken);
    expect(pick("Merge")).toMatchObject({ picker: { componentId: "how" }, options: ["merge"] });
    expect(pick("alpha and beta")).toMatchObject({ picker: { componentId: "picks" }, options: ["alpha", "beta"] });
    expect(pick("rows and columns")).toMatchObject({ picker: { componentId: "placement" }, options: ["rows and columns"] });
    expect(pick("delete everything")).toMatchObject({ refused: expect.stringContaining("No choice") });
    expect(pick("hold and merge")).toMatchObject({ refused: expect.stringContaining("one option") });
    const twice = fleetPickersOnScreen([...pickerViews().dispatchers, { ...pickerViews().dispatchers[0], dispatcherPaneId: "pane-other" }]);
    expect(resolveFleetPick(twice, "merge")).toMatchObject({ refused: expect.stringContaining("2 choices") });
  });

  /// Scenario: with Fleet open, pick by voice, then press the button by voice. The picks fill the button's text (a multiple picker keeps what was already chosen), and the press sends exactly that text with the values it was filled with and the view it was made in.
  it("a voice pick fills the button a voice press then sends, with its values and view", async () => {
    const runtime = fleetRuntime(pickerViews() as never);
    const { result } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: pickerViews() } } as never, shown: true, open: true }));
    act(() => { expect(result.current.voice.pickFleetChoice?.("merge")).toBeUndefined(); });
    act(() => { expect(result.current.voice.pickFleetChoice?.("alpha")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/how")).toBe("merge");
    expect(result.current.valuesFor(DECK)(PANE).get("/picks")).toEqual(["alpha", "gamma"]);
    expect(result.current.voice.pickFleetChoice?.("omega")).toMatch(/No choice/);
    await act(async () => { expect(await result.current.voice.pressFleetControl?.("do merge now")).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ dispatcherPaneId: PANE, viewId: VIEW_ID, sourceComponentId: "go", text: "Do merge now", values: { "/how": "merge" } }));
    await act(async () => { expect(await result.current.voice.pressFleetControl?.("ship alpha and gamma")).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenLastCalledWith(expect.objectContaining({ sourceComponentId: "send", text: "Ship alpha and gamma", values: { "/picks": ["alpha", "gamma"] } }));
  });
});
