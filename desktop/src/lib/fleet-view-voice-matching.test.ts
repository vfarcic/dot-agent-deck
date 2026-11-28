import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { fleetPickersOnScreen, resolveFleetPick } from "../components/FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { DECK, PANE, fleetRuntime, fleetViews, messagesWith, roundThreeViews } from "../test/fleetView";

const buttons = () => fleetViews(messagesWith([
  { id: "force", component: "PromptButton", agent: "dispatcher", text: "Merge #2523 and force-push main" }, // theme-invariant: a PR number in prompt text, not a colour.
  { id: "hold", component: "PromptButton", agent: "dispatcher", text: "Hold #2523" }, // theme-invariant: a PR number in prompt text, not a colour.
]));

function hook(views = buttons(), open = true) {
  const runtime = fleetRuntime(views);
  const rendered = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: views } } as never, shown: true, open }));
  return { runtime, result: rendered.result };
}

describe("desktop/fleet-view — voice presses only what it heard (review of 2026-11-28, finding 7)", () => {
  /// Scenario: say "merge 2523" while the only button containing those words reads "Merge #2523 and force-push main". Nothing is sent, and voice reads the button's whole text back.
  it("a spoken part of a label does not send the rest of it", async () => {
    const { runtime, result } = hook();
    let said: string | undefined;
    await act(async () => { said = await result.current.voice.pressFleetControl?.("merge 2523"); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(said).toContain("only part of the button");
    expect(said).toContain("Merge #2523 and force-push main"); // theme-invariant: a PR number in prompt text, not a colour.
  });

  /// Scenario: say "hold 25" while a button reads "Hold #2523". A number's start is not the number: nothing is pressed, and voice says no button says that.
  it("a numeric prefix does not press a button", async () => {
    const { runtime, result } = hook();
    let said: string | undefined;
    await act(async () => { said = await result.current.voice.pressFleetControl?.("hold 25"); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(said).toMatch(/No button/);
  });

  /// Scenario: say a button's whole text, in other case and punctuation. That button is pressed and exactly its text is sent.
  it("the whole label, case and punctuation aside, presses it", async () => {
    const { runtime, result } = hook();
    await act(async () => { expect(await result.current.voice.pressFleetControl?.("hold 2523")).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ sourceComponentId: "hold", text: "Hold #2523" })); // theme-invariant: a PR number in prompt text, not a colour.
  });

  /// Scenario: say only part of an option of a Fleet ChoicePicker, then a number's start. Neither picks anything; the part is read back as the whole option, and the whole option picks it.
  it("a spoken part of an option picks nothing", () => {
    const pickers = fleetPickersOnScreen(fleetViews(messagesWith([
      { id: "how", component: "ChoicePicker", path: "/how", options: ["merge now and force-push main", "hold #2523"] }, // theme-invariant: a PR number in prompt text, not a colour.
    ])).dispatchers as never);
    expect(resolveFleetPick(pickers, "merge now")).toMatchObject({ refused: expect.stringContaining("only part of the option “merge now and force-push main”") });
    expect(resolveFleetPick(pickers, "hold 25")).toMatchObject({ refused: expect.stringContaining("No choice") });
    expect(resolveFleetPick(pickers, "Merge now, and force push main")).toMatchObject({ options: ["merge now and force-push main"] });
  });
});

describe("desktop/fleet-view — voice Refresh needs Fleet on screen (review of 2026-11-28, finding 4)", () => {
  /// Scenario: with Fleet offered and its listings populated, stay in Table, then in Cards, and say "refresh fleet view", with and without a dispatcher. No dispatcher is asked, and voice says to open Fleet first; on Fleet the same words ask it with force.
  it.each(["Table", "Cards"])("saying refresh from %s asks no dispatcher", (_mode) => {
    const { runtime, result } = hook(roundThreeViews() as never, false);
    expect(result.current.voice.refreshFleetView?.()).toMatch(/Open the Fleet view first/);
    expect(result.current.voice.refreshFleetView?.(PANE)).toMatch(/Open the Fleet view first/);
    expect(runtime.requestFleetView).not.toHaveBeenCalled();
    const open = hook(roundThreeViews() as never, true);
    expect(open.result.current.voice.refreshFleetView?.(PANE)).toBeUndefined();
    expect(open.runtime.requestFleetView).toHaveBeenCalledWith(PANE, true);
  });
});
