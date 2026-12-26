import { act, cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FleetDeckBody, type FleetDeckControls } from "./FleetView";
import { useFleetView } from "../hooks/useFleetView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { DECK, PANE, fleetRuntime, fleetViews, messagesWith } from "../test/fleetView";
import type { FleetViews } from "../types";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
});
afterEach(() => { cleanup(); window.localStorage.clear(); });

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
    const runtime = fleetRuntime(fleetViews(messagesWith([{ id: "__proto__", component: "PromptButton", agent: "dispatcher", text: "Hold it" }])));
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("the deck refused it")).mockResolvedValueOnce({ messageId: "m-held" });
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    await act(async () => { fireEvent.click(within(view).getByRole("button", { name: "Hold it" })); });
    expect(within(view).getByRole("alert").textContent).toBe("Not sent: the deck refused it");
    await act(async () => { fireEvent.click(within(view).getByRole("button", { name: "Hold it" })); });
    expect(within(view).queryByRole("alert")).toBeNull();
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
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
  /// Scenario: in dispatcher A's view (revision 1) pick `merge` and type an answer; A is replaced in the same pane by dispatcher B, whose view is also revision 1 with the same paths but a new identity. B's values start from its own view, not A's.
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
  /// Scenario: mount the overview's Fleet state with Table on screen, switch to Fleet, back to Table, then unmount while Fleet is open. The backend is told closed, open, closed, and closed again on unmount; with the flag off (not shown) it is only ever told closed.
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

describe("desktop/fleet-view — options and literal braces are drawn and sent whole (round 10 of the 2026-11-28 review)", () => {
  /// Scenario: a ChoicePicker offers two options at the catalog's longest (200 characters) that differ only in their last character, shown as chips, beside a button "Ship {/pick}". Both chips show their whole text; picking the second makes the button show and send exactly it.
  it("an option at the catalog's maximum length is drawn whole, picks and sends exactly", async () => {
    const stem = "o".repeat(199);
    const [first, second] = [`${stem}1`, `${stem}2`];
    expect(second.length).toBe(200);
    const runtime = fleetRuntime(fleetViews(messagesWith([
      { id: "pick", component: "ChoicePicker", path: "/pick", options: [first, second], display: "chips", label: "Pick" },
      { id: "ship", component: "PromptButton", agent: "dispatcher", text: "Ship {/pick}" },
    ])) as never);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const view = within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`));
    expect(view.getByRole("button", { name: first }).textContent).toBe(first);
    fireEvent.click(view.getByRole("button", { name: second }));
    const ship = view.getByRole<HTMLButtonElement>("button", { name: `Ship ${second}` });
    expect(ship.disabled).toBe(false);
    await act(async () => { fireEvent.click(ship); });
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ sourceComponentId: "ship", text: `Ship ${second}`, values: { "/pick": second } }));
  });

  /// Scenario: a PromptButton's text holds `{/tmp/a.log}`, brace text the daemon keeps as literal because it is not a placeholder path. The button is enabled, shows the text as it is, and a click sends exactly it with no values.
  it("brace text the daemon treats as literal leaves the button enabled and is sent exactly", async () => {
    const text = "Tail {/tmp/a.log} and {/x y}";
    const runtime = fleetRuntime(fleetViews(messagesWith([{ id: "tail", component: "PromptButton", agent: "dispatcher", text }])) as never);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const button = within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByRole<HTMLButtonElement>("button", { name: text });
    expect(button.disabled).toBe(false);
    await act(async () => { fireEvent.click(button); });
    expect(runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ sourceComponentId: "tail", text, values: {} }));
  });
});
