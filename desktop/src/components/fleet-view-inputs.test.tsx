import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FleetDeckBody, resolveFleetPick, type FleetDeckControls, type FleetPickerOnScreen } from "./FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import { DECK, PANE, fleetRuntime, fleetViews, messagesWith } from "../test/fleetView";
import type { FleetDispatcher, FleetViews } from "../types";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
});
afterEach(() => { cleanup(); window.localStorage.clear(); });

const source = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
const rows = source.split(/^\[\[commands\]\]\s*$/m).slice(1).map((chunk) => {
  const value = (key: string) => chunk.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"))?.[1] ?? "";
  return { id: value("id"), invoke: value("invoke"), chunk };
});
const registry = VOICE_ACTIONS as unknown as Record<string, { voice: boolean; run: (context: Record<string, unknown>, target?: Record<string, unknown>) => unknown }>;

/** A picker on screen, for the resolver alone. */
function picker(componentId: string, options: string[], multiple = false): FleetPickerOnScreen {
  return { dispatcher: fleetViews().dispatchers[0] as unknown as FleetDispatcher, componentId, path: `/${componentId}`, options, multiple };
}

const controls = (press: FleetDeckControls["press"] = vi.fn(async () => undefined)): FleetDeckControls => ({ refresh: vi.fn(() => undefined), press });

describe("desktop/fleet-view — prototype-named ids (review of 2026-11-28, finding 1)", () => {
  /// Scenario: a view that slipped past the deck names a PromptButton, a DeckRef and an AgentRef with ids every JavaScript object already has (`__proto__`, `constructor`, `toString`), and the listing's facts are an empty object. Fleet draws them all without throwing, with no refusal under the button and both refs still checking.
  it("renders a view whose component ids are prototype names without throwing", () => {
    const views = fleetViews(messagesWith([
      { id: "__proto__", component: "PromptButton", agent: "dispatcher", text: "Hold #2523" }, // theme-invariant: a PR number in prompt text, not a colour.
      { id: "constructor", component: "DeckRef", kind: "pull_request", number: 2523 },
      { id: "toString", component: "AgentRef", agent: "coder" },
    ])) as unknown as FleetViews;
    expect(() => render(<FleetDeckBody views={views} unowned={null} controls={controls()} values={() => new Map()} setValue={() => undefined} />)).not.toThrow();
    const view = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const button = within(view).getByRole<HTMLButtonElement>("button", { name: "Hold #2523" }); // theme-invariant: a PR number in prompt text, not a colour.
    expect(button.disabled).toBe(false);
    expect(within(view).queryByRole("alert")).toBeNull();
    expect(within(view).getByTestId("fleet-view-ref-constructor").textContent).toContain("checking…");
    expect(within(view).getByTestId("fleet-view-ref-toString").textContent).toContain("checking…");
  });

  /// Scenario: press a PromptButton whose id is `__proto__` and have the deck refuse it. The refusal shows under that button, and a second press that succeeds clears it, without the renderer throwing.
  it("a refused press of a `__proto__` button shows its reason and clears on the next press", async () => {
    const views = fleetViews(messagesWith([{ id: "__proto__", component: "PromptButton", agent: "dispatcher", text: "Hold it" }])) as unknown as FleetViews;
    const press = vi.fn<FleetDeckControls["press"]>().mockResolvedValueOnce("Not sent: the deck refused it").mockResolvedValueOnce(undefined);
    render(<FleetDeckBody views={views} unowned={null} controls={controls(press)} values={() => new Map()} setValue={() => undefined} />);
    const view = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    await act(async () => { fireEvent.click(within(view).getByRole("button", { name: "Hold it" })); });
    expect(within(view).getByRole("alert").textContent).toBe("Not sent: the deck refused it");
    await act(async () => { fireEvent.click(within(view).getByRole("button", { name: "Hold it" })); });
    expect(within(view).queryByRole("alert")).toBeNull();
    expect(press).toHaveBeenCalledTimes(2);
  });
});

describe("desktop/fleet-view — an ambiguous option is refused, not skipped (review of 2026-11-28)", () => {
  /// Scenario: picker A offers `merge!` and `merge?`, picker B offers `merge`; the user says "merge". Both of A's options read as "merge", so nothing is picked and the refusal names them, rather than B being picked.
  it("refuses when one picker has two options that read the same, though another picker has one", () => {
    const refused = resolveFleetPick([picker("a", ["merge!", "merge?"]), picker("b", ["merge"])], "merge");
    expect(refused).toEqual({ refused: expect.stringMatching(/fits 2 options of one choice.*“merge!” and “merge\?”.*nothing was picked/) });
  });

  /// Scenario: picker A offers `Merge` and `merge`, picker B offers `merge`; the user says "merge". Nothing is picked.
  it("refuses options that differ only in case", () => {
    expect(resolveFleetPick([picker("a", ["Merge", "merge"]), picker("b", ["merge"])], "merge")).toEqual({ refused: expect.stringContaining("fits 2 options") });
  });

  /// Scenario: a multiple picker offers `alpha and beta`, `ALPHA AND BETA`, `alpha` and `beta`; the user says "alpha and beta". The whole words fit two options, so nothing is picked, rather than splitting on "and" and picking alpha and beta.
  it("refuses an ambiguous whole option instead of splitting it on “and”", () => {
    expect(resolveFleetPick([picker("p", ["alpha and beta", "ALPHA AND BETA", "alpha", "beta"], true)], "alpha and beta")).toEqual({ refused: expect.stringContaining("fits 2 options") });
  });

  /// Scenario: the same pickers without the ambiguity still resolve: a single option, and "and" splitting into two options of one multiple picker.
  it("still resolves unambiguous picks", () => {
    expect(resolveFleetPick([picker("a", ["merge!", "hold"]), picker("b", ["rebase"])], "merge")).toMatchObject({ picker: { componentId: "a" }, options: ["merge!"] });
    expect(resolveFleetPick([picker("p", ["alpha", "beta"], true)], "alpha and beta")).toMatchObject({ picker: { componentId: "p" }, options: ["alpha", "beta"] });
  });
});

/** A dispatcher's view with a single-choice picker, a multiple one and a typed answer, at `revision` with identity `viewId`. */
function inputViews(viewId: string, revision = 1): FleetViews {
  const views = fleetViews(messagesWith([
    { id: "how", component: "ChoicePicker", path: "/how", options: ["hold", "merge"], display: "chips", label: "How" },
    { id: "picks", component: "ChoicePicker", path: "/picks", options: ["alpha", "beta", "gamma"], multiple: true, label: "Which" },
    { id: "note", component: "TextField", path: "/note", label: "Note" },
    { id: "go", component: "PromptButton", agent: "dispatcher", text: "Do {/how}: {/note}" },
    { id: "send", component: "PromptButton", agent: "dispatcher", text: "Ship {/picks}" },
  ], { "/how": "hold", "/picks": ["gamma"], "/note": "as planned" })) as unknown as FleetViews;
  const [row] = views.dispatchers;
  return { ...views, dispatchers: [{ ...row, view: row.view ? { ...row.view, viewId, revision } : null }] };
}

describe("desktop/fleet-view — input belongs to the view it was made in (review of 2026-11-28)", () => {
  /// Scenario: in dispatcher A's view (revision 1) pick `merge` and type an answer; A is replaced in the same pane by dispatcher B, whose view is also revision 1 with the same paths but a new identity. B shows its own starting values, and a voice press sends B's values and identity only.
  it("a replacing view at the same revision starts from its own values", async () => {
    const runtime = fleetRuntime(inputViews("view-a") as never);
    let listing = inputViews("view-a");
    const { result, rerender } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: listing } } as never, shown: true, open: true }));
    act(() => {
      result.current.setValueFor(DECK)(PANE, "/how", "merge");
      result.current.setValueFor(DECK)(PANE, "/note", "private to A");
    });
    expect(result.current.valuesFor(DECK)(PANE).get("/note")).toBe("private to A");
    listing = inputViews("view-b");
    rerender();
    expect([...result.current.valuesFor(DECK)(PANE)]).toEqual([]);
    await act(async () => { expect(await result.current.voice.pressFleetControl?.("do hold as planned")).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ viewId: "view-b", sourceComponentId: "go", text: "Do hold: as planned", values: { "/how": "hold", "/note": "as planned" } }));
    expect(await result.current.voice.pressFleetControl?.("do merge private to a")).toMatch(/No button/);
  });

  /// Scenario: draw dispatcher A's view, pick `merge` with the mouse and type an answer, then replace A with B at the same revision. The chips and the field show B's starting values, and B's button shows its own text.
  it("the drawn controls show the replacing view's own values", () => {
    const runtime = fleetRuntime(inputViews("view-a") as never);
    const { rerender } = render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    fireEvent.click(within(view()).getByRole("button", { name: "merge" }));
    fireEvent.change(within(view()).getByLabelText("Note"), { target: { value: "private to A" } });
    expect(within(view()).getByRole("button", { name: "Do merge: private to A" })).toBeTruthy();
    rerender(<AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: inputViews("view-b") } } as never} onNavigate={() => undefined} />);
    expect(within(view()).getByRole("button", { name: "hold" }).getAttribute("aria-pressed")).toBe("true");
    expect(within(view()).getByLabelText<HTMLInputElement>("Note").value).toBe("as planned");
    expect(within(view()).getByRole("button", { name: "Do hold: as planned" })).toBeTruthy();
  });
});

describe("desktop/fleet-view — unpicking by voice (review of 2026-11-28)", () => {
  /// Scenario: inspect the production registry and the Tauri command table. Unpicking a Fleet choice is a voice-enabled dashboard action with its own unpick_fleet_choice row, and the registry routes the spoken words and reports a refusal.
  it("unpickFleetChoice is voice-enabled with its unpick_fleet_choice row and routes the words", () => {
    expect(registry.unpickFleetChoice?.voice).toBe(true);
    const matched = rows.filter((row) => row.invoke === "unpickFleetChoice");
    expect(matched.map((row) => row.id)).toEqual(["unpick_fleet_choice"]);
    expect(matched[0].chunk).toMatch(/screens\s*=\s*\[[^\]]*"overview"/);
    expect(matched[0].chunk).toMatch(/kind\s*=\s*"card_action"/);
    const unpickFleetChoice = vi.fn(() => "“x” is not picked, so nothing changed.");
    const reportRefused = vi.fn();
    registry.unpickFleetChoice.run({ unpickFleetChoice, reportRefused }, { text: "gamma" });
    expect(unpickFleetChoice).toHaveBeenCalledWith("gamma");
    expect(reportRefused).toHaveBeenCalledWith("“x” is not picked, so nothing changed.");
  });

  /// Scenario: with Fleet open, the dispatcher picked `gamma` to start with; say "pick alpha", then "unpick gamma". Gamma is taken out though the dispatcher chose it, alpha stays, and a voice press sends only alpha.
  it("unpicks an option the view started with, and the press sends what is left", async () => {
    const runtime = fleetRuntime(inputViews("view-a") as never);
    const { result } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: inputViews("view-a") } } as never, shown: true, open: true }));
    act(() => { expect(result.current.voice.pickFleetChoice?.("alpha")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/picks")).toEqual(["alpha", "gamma"]);
    act(() => { expect(result.current.voice.unpickFleetChoice?.("gamma")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/picks")).toEqual(["alpha"]);
    expect(result.current.voice.unpickFleetChoice?.("gamma")).toMatch(/“gamma” is not picked/);
    expect(result.current.voice.unpickFleetChoice?.("omega")).toMatch(/No choice/);
    await act(async () => { expect(await result.current.voice.pressFleetControl?.("ship alpha")).toBeUndefined(); });
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ sourceComponentId: "send", text: "Ship alpha", values: { "/picks": ["alpha"] } }));
  });

  /// Scenario: with Fleet open, say "clear which" (the multiple choice's label) and the choice holds nothing, so its button needs a pick again; then "unpick hold" empties the single choice, and "clear picks" is refused while no choice has anything picked.
  it("clears a choice by its label, unpicks a single choice, and “clear picks” names what it would clear", () => {
    const runtime = fleetRuntime(inputViews("view-a") as never);
    const { result } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: inputViews("view-a") } } as never, shown: true, open: true }));
    expect(result.current.voice.unpickFleetChoice?.("picks")).toMatch(/2 choices on the Fleet view have options picked/);
    act(() => { expect(result.current.voice.unpickFleetChoice?.("which")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/picks")).toEqual([]);
    act(() => { expect(result.current.voice.unpickFleetChoice?.("hold")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/how")).toBe("");
    expect(result.current.voice.unpickFleetChoice?.("picks")).toBe("No choice on the Fleet view has anything picked, so nothing changed.");
    act(() => { expect(result.current.voice.pickFleetChoice?.("beta")).toBeUndefined(); });
    act(() => { expect(result.current.voice.unpickFleetChoice?.("picks")).toBeUndefined(); });
    expect(result.current.valuesFor(DECK)(PANE).get("/picks")).toEqual([]);
  });

  /// Scenario: unpicking follows a pick's ambiguity rule: an option two of one choice's options read as, or words that are both a choice's label and an option, change nothing.
  it("refuses an ambiguous unpick", () => {
    const views = fleetViews(messagesWith([
      { id: "p", component: "ChoicePicker", path: "/p", options: ["Merge", "merge", "hold"], multiple: true, label: "hold" },
    ], { "/p": ["Merge", "merge", "hold"] })) as unknown as FleetViews;
    const runtime = fleetRuntime(views as never);
    const { result } = renderHook(() => useFleetView({ runtime: { ...runtime, fleetViews: { [DECK]: views } } as never, shown: true, open: true }));
    expect(result.current.voice.unpickFleetChoice?.("merge")).toMatch(/fits 2 options/);
    expect(result.current.voice.unpickFleetChoice?.("hold")).toMatch(/both a choice's label and an option/);
    expect(result.current.valuesFor(DECK)(PANE).size).toBe(0);
  });
});

describe("desktop/fleet-view — a button's tooltip names its real recipient (review of 2026-11-28)", () => {
  /// Scenario: a PromptButton's informational `agent` says `unit-coder`. Its tooltip says the text goes to the dispatcher that composed the view, by that dispatcher's name, and does not name `unit-coder`.
  it("says the text goes to the composing dispatcher, not the informational agent", () => {
    const views = fleetViews(messagesWith([{ id: "go", component: "PromptButton", agent: "unit-coder", text: "Merge it" }])) as unknown as FleetViews;
    render(<FleetDeckBody views={views} unowned={null} controls={controls()} values={() => new Map()} setValue={() => undefined} />);
    const title = screen.getByRole("button", { name: "Merge it" }).getAttribute("title") ?? "";
    expect(title).toBe("Sends exactly this text to Fleet dispatcher, the dispatcher that composed this view");
    expect(title).not.toContain("unit-coder");
  });
});

describe("desktop/fleet-view — the backend is told whether Fleet is open (round-2 report, item 7)", () => {
  /// Scenario: mount the overview's Fleet state with Table on screen, switch to Fleet, back to Cards, then unmount while Fleet is open. The backend is told closed, open, closed, and closed again on unmount; with the flag off (not shown) it is only ever told closed.
  it("says open only while Fleet is on screen", () => {
    const fleetViewOpen = vi.fn();
    const runtime = { ...fleetRuntime(), fleetViewOpen };
    const { rerender, unmount } = renderHook(({ open, shown }) => useFleetView({ runtime: runtime as never, shown, open }), { initialProps: { open: false, shown: true } });
    expect(fleetViewOpen.mock.calls).toEqual([[false]]);
    rerender({ open: true, shown: true });
    expect(fleetViewOpen.mock.calls).toEqual([[false], [true]]);
    rerender({ open: false, shown: true });
    expect(fleetViewOpen.mock.calls).toEqual([[false], [true], [false], [false]]);
    rerender({ open: true, shown: true });
    unmount();
    expect(fleetViewOpen.mock.calls).toEqual([[false], [true], [false], [false], [true], [false]]);
    fleetViewOpen.mockClear();
    const hidden = renderHook(() => useFleetView({ runtime: runtime as never, shown: false, open: true }));
    hidden.unmount();
    expect(fleetViewOpen.mock.calls.every(([open]) => open === false)).toBe(true);
  });
});
