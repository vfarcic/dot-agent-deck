import { act, cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { comparableWords, fleetControlsOnScreen, fleetPromptProblem, fleetPromptText } from "./FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { clampAfter, clampText } from "../lib/displayText";
import * as limits from "../lib/fleetLimits";
import { DECK, PANE, fleetRuntime, fleetViews, messagesWith } from "../test/fleetView";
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

/** A valid view: a field starting `ab`, and a button whose 2000-character text is `{/x}` 500 times, so it fills to 1000 characters as admitted. */
const REPEATS = 500;
const REPEATING = "{/x}".repeat(REPEATS);
function repeatingViews() {
  return fleetViews(messagesWith([
    { id: "x", component: "TextField", path: "/x", label: "Paste" },
    { id: "fill", component: "PromptButton", agent: "dispatcher", text: REPEATING },
  ], { "/x": "ab" }));
}

/** Every string `replace` and `join` return while `run` runs, by length: what a fill would have built. */
function longestBuilt(run: () => void): number {
  let longest = 0;
  const replace = String.prototype.replace;
  const join = Array.prototype.join;
  const replaceSpy = vi.spyOn(String.prototype, "replace").mockImplementation(function (this: string, ...args: unknown[]) {
    const out = (replace as (...a: unknown[]) => string).apply(this, args);
    longest = Math.max(longest, out.length);
    return out;
  });
  const joinSpy = vi.spyOn(Array.prototype, "join").mockImplementation(function (this: unknown[], separator?: string) {
    const out = join.call(this, separator);
    longest = Math.max(longest, out.length);
    return out;
  });
  try {
    run();
  } finally {
    replaceSpy.mockRestore();
    joinSpy.mockRestore();
  }
  return longest;
}

describe("desktop/fleet-view — a fill is bounded before it is built (round 9 of the 2026-11-28 review, S3)", () => {
  /// Scenario: an admitted view repeats a TextField's placeholder 500 times in one button, starting from `ab`. The user pastes 2 MiB into the field. Fleet draws without throwing, keeps the paste in the field, and the button is disabled and says the text is too long; voice's list of buttons has no text for it, and a voice press is refused rather than throwing.
  it("a 2 MiB paste into a field a button repeats 500 times renders, enumerates and refuses without throwing", async () => {
    const paste = "z".repeat(TWO_MIB);
    const views = repeatingViews();
    const [before] = fleetControlsOnScreen(views.dispatchers as never, () => undefined);
    expect(before.text, "the view as admitted fills to 1000 characters and is sendable").toBe("ab".repeat(REPEATS));

    const runtime = fleetRuntime(views);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    expect(() => fireEvent.change(within(view()).getByLabelText("Paste"), { target: { value: paste } })).not.toThrow();
    expect((within(view()).getByLabelText("Paste") as HTMLInputElement).value.length, "the paste is kept as typed").toBe(TWO_MIB);
    const button = view().querySelector<HTMLButtonElement>(".fleet-prompt-button");
    expect(button?.disabled).toBe(true);
    expect(button?.title).toBe(limits.FLEET_TOO_LONG);
    expect(within(view()).getByTestId("fleet-view-unsendable-fill").textContent).toBe(limits.FLEET_TOO_LONG);
    expect(codePoints(button?.textContent ?? "")).toBe(limits.FLEET_LIMITS.sentText + 1);

    const held = new Map<string, unknown>([["/x", paste]]);
    let controls: ReturnType<typeof fleetControlsOnScreen> = [];
    expect(() => { controls = fleetControlsOnScreen(views.dispatchers as never, () => held); }).not.toThrow();
    expect(controls).toHaveLength(1);
    expect(controls[0].text, "voice treats the button as the mouse does: nothing to send").toBeUndefined();
    expect(controls[0].values, "what the field holds is passed on whole, never cut").toEqual({ "/x": paste });

    const { result } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: views } } as never, shown: true, open: true }));
    act(() => { result.current.setValueFor(DECK)(PANE, "/x", paste); });
    let said: unknown;
    await act(async () => { said = await result.current.voice.pressFleetControl?.("zz"); });
    expect(typeof said).toBe("string");
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
  });

  /// Scenario: the same view with a 4000-character edit in the field. The button is too long to send and says so, and neither the drawing nor voice's list of buttons ever builds the two-million-character expansion: no string the fill builds is longer than a drawing of it reads.
  it("a 4000-character edit does not build the 2,000,000-character expansion", () => {
    const edit = "q".repeat(limits.FLEET_LIMITS.sentText);
    const held = new Map<string, unknown>([["/x", edit]]);
    const views = repeatingViews();
    const bound = 2 * limits.FLEET_LIMITS.sentText + 2;
    expect(longestBuilt(() => {
      expect(fleetPromptText(REPEATING, held)).toBeUndefined();
      expect(fleetPromptProblem(REPEATING, held)).toBe(limits.FLEET_TOO_LONG);
      expect(fleetControlsOnScreen(views.dispatchers as never, () => held)[0].text).toBeUndefined();
    })).toBeLessThanOrEqual(bound);

    const runtime = fleetRuntime(views);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const built = longestBuilt(() => { fireEvent.change(within(view()).getByLabelText("Paste"), { target: { value: edit } }); });
    expect(built, "the drawing builds no more than it shows").toBeLessThan(REPEATS * edit.length);
    expect(built).toBeLessThanOrEqual(bound);
    expect(view().querySelector<HTMLButtonElement>(".fleet-prompt-button")?.disabled).toBe(true);
    expect(within(view()).getByTestId("fleet-view-unsendable-fill").textContent).toBe(limits.FLEET_TOO_LONG);
  });

  /// Scenario: a button repeats a field twice and the field holds exactly half of what a control may send. The fill is exactly the bound, so it is built and sendable, not refused as too long.
  it("a fill of exactly the sendable bound is still sent", () => {
    const half = "😀".repeat(limits.FLEET_LIMITS.sentText / 2);
    const held = new Map<string, unknown>([["/x", half]]);
    expect(fleetPromptText("{/x}{/x}", held)).toBe(half + half);
    expect(fleetPromptText("{/x}{/x}!", held)).toBeUndefined();
    expect(fleetPromptProblem("{/x}{/x}!", held)).toBe(limits.FLEET_TOO_LONG);
  });
});

describe("desktop/fleet-view — a field cannot start a button's text with a command (issue #2620, decision 4; PR #2639 review)", () => {
  /** The view the two cases draw: a button whose text starts with a TextField's value, from a daemon that types its presses (`typed`) or an older one. */
  function leadingFieldViews(typed: boolean) {
    const views = fleetViews(messagesWith([
      { id: "x", component: "TextField", path: "/x", label: "Paste" },
      { id: "go", component: "PromptButton", agent: "dispatcher", text: "{/x} please" },
    ], { "/x": "start" }));
    if (typed) views.dispatchers = views.dispatchers.map((row) => ({ ...row, typedPresses: true }));
    return views;
  }

  /// Scenario: against a daemon that advertises typed presses, a view's button text starts with a TextField's value (`{/x} please`). The user types `/cost`, then `  !ls`, then `#tag` into the field: each time the button is disabled, says it would start with that character, which the dispatcher's input box runs as a command, and nothing is sent on a click. Typing `cost` makes it sendable again; a `/` later in the text is fine.
  it("disables the button and says why while the field's value starts it with /, ! or #", () => {
    const runtime = fleetRuntime(leadingFieldViews(true));
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const button = () => view().querySelector<HTMLButtonElement>(".fleet-prompt-button");
    for (const [typed, leader] of [["/cost", "/"], ["  !ls", "!"], ["#tag", "#"]]) {
      fireEvent.change(within(view()).getByLabelText("Paste"), { target: { value: typed } });
      const why = limits.fleetLeadingCommandProblem(`${typed} please`);
      expect(why, typed).toContain(`start with ${leader}`);
      expect(button()?.disabled, typed).toBe(true);
      expect(button()?.title, typed).toBe(why);
      expect(within(view()).getByTestId("fleet-view-unsendable-go").textContent, typed).toBe(why);
      fireEvent.click(button()!);
      expect(runtime.sendFleetControl, typed).not.toHaveBeenCalled();
      expect(fleetPromptText("{/x} please", new Map([["/x", typed]]), true), typed).toBeUndefined();
    }
    fireEvent.change(within(view()).getByLabelText("Paste"), { target: { value: "cost /now" } });
    expect(button()?.disabled).toBe(false);
    expect(within(view()).queryByTestId("fleet-view-unsendable-go")).toBeNull();
    expect(fleetPromptProblem("{/x} please", new Map([["/x", "cost /now"]]), true)).toBeUndefined();
  });

  /// Scenario: against an older daemon, which does not advertise typed presses and takes a Fleet press as an inbox message, the user types `/src/app` into the field that begins the button's text. The button stays enabled with no reason under it, and a click sends exactly `/src/app please` through the Fleet control verb, as it did before typed delivery.
  it("leaves the button as it was against a daemon that does not type presses", async () => {
    const runtime = fleetRuntime(leadingFieldViews(false));
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const button = () => view().querySelector<HTMLButtonElement>(".fleet-prompt-button");
    fireEvent.change(within(view()).getByLabelText("Paste"), { target: { value: "/src/app" } });
    expect(button()?.disabled).toBe(false);
    expect(within(view()).queryByTestId("fleet-view-unsendable-go")).toBeNull();
    expect(fleetPromptText("{/x} please", new Map([["/x", "/src/app"]]))).toBe("/src/app please");
    expect(fleetPromptProblem("{/x} please", new Map([["/x", "/src/app"]]))).toBeUndefined();
    await act(async () => {
      fireEvent.click(button()!);
    });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(vi.mocked(runtime.sendFleetControl).mock.calls[0][0]).toMatchObject({ sourceComponentId: "go", text: "/src/app please" });
  });

  /// Scenario: a listing from a daemon that advertises typed presses is read by the bridge: every dispatcher row carries the mark its buttons check; a listing without it marks no row.
  it("stamps the typed-presses mark of a listing on each of its rows", () => {
    const listing = { ...leadingFieldViews(false), typedPresses: true };
    const typed = normalizeFleetViews(listing);
    expect(typed?.typedPresses).toBe(true);
    expect(typed?.dispatchers.every((row) => row.typedPresses === true)).toBe(true);
    const older = normalizeFleetViews(leadingFieldViews(false));
    expect(older?.typedPresses).toBeUndefined();
    expect(older?.dispatchers.some((row) => row.typedPresses !== undefined)).toBe(false);
  });
});
