import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { comparableText, fleetPickersOnScreen, resolveFleetPick, sameWords, voiceUnsaidSymbol } from "../components/FleetView";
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

describe("desktop/fleet-view — a text cut short never matches by voice (round 7 of the 2026-11-28 review, S2)", () => {
  /// Scenario: a malformed button reads "Hold " then 1995 spaces then "and force push main", longer than Fleet draws, so the button shows only "Hold" and the cut. Say "hold": nothing is sent, and voice says the button is longer than it can compare and to use the mouse.
  it("a button whose text was cut is not pressed by the words of its start", async () => {
    const { runtime, result } = hook(fleetViews(messagesWith([
      { id: "long", component: "PromptButton", agent: "dispatcher", text: `Hold ${" ".repeat(1995)}and force push main` },
    ])));
    let said: string | undefined;
    await act(async () => { said = await result.current.voice.pressFleetControl?.("hold"); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(said).toContain("longer than voice can compare");
    expect(said).toContain("mouse or keyboard");
  });

  /// Scenario: a ChoicePicker offers two options over 4000 characters that share their first 4000 ("merge" then spaces) and differ after. Saying either whole option, or "merge", picks neither: the cut is a flag, so two cut texts never compare equal.
  it("two options longer than voice compares, sharing a prefix, do not match", () => {
    const prefix = `merge${" ".repeat(3995)}`;
    const first = `${prefix} squash the branch`;
    const second = `${prefix} rebase it`;
    expect(comparableText(first).cut && comparableText(second).cut).toBe(true);
    expect(comparableText(first).words).toBe(comparableText(second).words);
    expect(sameWords(comparableText(second).words, first), "a cut text is never matched whole").toBe(false);
    const pickers = fleetPickersOnScreen(fleetViews(messagesWith([
      { id: "how", component: "ChoicePicker", path: "/how", options: [first, second] },
    ])).dispatchers as never);
    for (const spoken of [first, second]) expect(resolveFleetPick(pickers, spoken)).toMatchObject({ refused: expect.stringContaining("No choice") });
    expect(resolveFleetPick(pickers, "merge")).toMatchObject({ refused: expect.stringContaining("longer than voice can compare") });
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

describe("desktop/fleet-view — voice does not drop a meaningful symbol (round 4 of the 2026-11-28 review, finding 6)", () => {
  const one = (text: string) => fleetViews(messagesWith([{ id: "only", component: "PromptButton", agent: "dispatcher", text }]));

  /// Scenario: the only button reads "Set retries −1" (a minus sign), "Approve amount ≠ 0", "Ship" with a flag, or "Retry -1"; say the same words without the symbol. Nothing is sent, and voice reads the whole text back and says to press it.
  it.each([
    ["set retries 1", "Set retries \u{2212}1", "\u{2212}"],
    ["approve amount 0", "Approve amount \u{2260} 0", "\u{2260}"],
    ["ship", "Ship \u{1F1EC}\u{1F1E7}", "\u{1F1EC}"],
    ["retry 1", "Retry -1", "-"],
    ["pay 5", "Pay $5", "$"],
    ["cap at 80", "Cap at 80%", "%"],
  ])("saying %s does not send %s", async (spoken, label, symbol) => {
    const { runtime, result } = hook(one(label));
    let said: string | undefined;
    await act(async () => { said = await result.current.voice.pressFleetControl?.(spoken); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(said).toContain(`The button “${label}”`);
    expect(said).toContain(`“${symbol}”`);
    expect(said).toContain("Press it with the mouse or keyboard");
  });

  /// Scenario: say "hold 2523" while the button reads "Hold #2523", and "force push main" while one reads "Force-push main". `#` and a hyphen inside a word are ordinary punctuation, so each is sent.
  it.each([["hold 2523", "Hold #2523"], ["force push main", "Force-push main"]])("saying %s still sends %s", async (spoken, label) => { // theme-invariant: a PR number in prompt text, not a colour.
    const { runtime, result } = hook(one(label));
    await act(async () => { expect(await result.current.voice.pressFleetControl?.(spoken)).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ text: label }));
  });

  /// Scenario: a ChoicePicker offers "−1" and "keep"; say "pick 1", then "pick keep". The first picks nothing and reads the option back; the second picks "keep".
  it("a spoken pick does not pick an option whose symbol it dropped", () => {
    const pickers = fleetPickersOnScreen(fleetViews(messagesWith([
      { id: "how", component: "ChoicePicker", path: "/how", options: ["\u{2212}1", "keep"] },
    ])).dispatchers as never);
    expect(resolveFleetPick(pickers, "1")).toMatchObject({ refused: expect.stringContaining("The option “\u{2212}1”") });
    expect(resolveFleetPick(pickers, "keep")).toMatchObject({ options: ["keep"] });
  });

  it("voiceUnsaidSymbol names what voice would drop, and nothing for ordinary punctuation", () => {
    expect(voiceUnsaidSymbol("Merge #2523, then force-push main.")).toBeUndefined(); // theme-invariant: a PR number in prompt text, not a colour.
    expect(voiceUnsaidSymbol("Run `git status`")).toBeUndefined();
    expect(voiceUnsaidSymbol("a < b")).toBe("<");
    expect(voiceUnsaidSymbol("x = 1")).toBe("=");
    expect(voiceUnsaidSymbol("1 + 1")).toBe("+");
    expect(voiceUnsaidSymbol("Option 1\u{FE0F}\u{20E3}")).toBe("\u{20E3}");
    expect(voiceUnsaidSymbol("Shipped \u{2764}\u{FE0F}")).toBe("\u{2764}");
  });
});
