import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { OVERVIEW_MODE_STORAGE_KEY, readOverviewMode } from "../lib/agentCards";
import { ASKED_AT, COMPOSED_AT, CONTROL_TEXT, DECK, PANE, SENT_AT, VIEW_ID, clockAt, fleetRuntime, fleetViews, messagesWith, roundThreeViews, type FleetViews } from "../test/fleetView";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
});
afterEach(() => { cleanup(); window.localStorage.clear(); });

const openFleet = () => fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const draw = (runtime = fleetRuntime()) => render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);

describe("desktop/fleet-view — the dispatcher's view on the dashboard", () => {
  /// Scenario: visit the dashboard with the flag and capability in each combination. Table and Cards remain available, and Fleet appears only when both permit it.
  it.each([[false, false], [false, true], [true, false], [true, true]])("desktop/fleet-view/001: Fleet requires the flag (%s) and fleet-view capability (%s)", (flag, capability) => {
    draw(fleetRuntime(fleetViews(), flag, capability));
    const modes = within(screen.getByRole("radiogroup", { name: "Dashboard view" })).getAllByRole("radio").map((node) => node.getAttribute("aria-label"));
    expect(modes).toEqual(flag && capability ? ["Table", "Cards", "Fleet"] : ["Table", "Cards"]);
  });

  /// Scenario: stay in Table, then Cards, while the last view is listed. No compose request or control is sent without opening Fleet.
  it("desktop/fleet-view/002: listing and Table/Cards do not ask an agent for a view", async () => {
    const runtime = fleetRuntime();
    draw(runtime);
    await act(async () => { await runtime.listFleetViews(); });
    fireEvent.click(screen.getByRole("radio", { name: "Cards" }));
    fireEvent.click(screen.getByRole("radio", { name: "Table" }));
    expect(runtime.requestFleetView).not.toHaveBeenCalled();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
  });

  /// Scenario: open Fleet while its compose request is unresolved. The saved composition and its time draw immediately, one non-forced request goes to each dispatcher, and Refresh forces only its own dispatcher.
  it("desktop/fleet-view/003: opens the last view immediately and refreshes explicitly", async () => {
    const views = fleetViews();
    views.dispatchers.push({ ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "pane-second-dispatcher", agentId: "second", name: "Second dispatcher" });
    const runtime = fleetRuntime(views);
    runtime.requestFleetView.mockImplementation(() => new Promise(() => undefined));
    draw(runtime);
    openFleet();
    expect(within(dispatcher()).getByText("A decision only the dispatcher knows")).toBeTruthy();
    expect(within(dispatcher()).getByTestId("fleet-view-header").textContent).toContain("Fleet dispatcher");
    expect(within(dispatcher()).getByTestId("fleet-view-header").textContent).toMatch(new RegExp(`composed ${clockAt(COMPOSED_AT)}`, "i"));
    expect(screen.getAllByTestId(/^fleet-view-dispatcher-/).map((node) => node.dataset.testid)).toEqual([`fleet-view-dispatcher-${PANE}`, "fleet-view-dispatcher-pane-second-dispatcher"]);
    await waitFor(() => expect(runtime.requestFleetView.mock.calls).toEqual([[PANE, false], ["pane-second-dispatcher", false]]));
    fireEvent.click(within(dispatcher()).getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(runtime.requestFleetView.mock.calls).toEqual([[PANE, false], ["pane-second-dispatcher", false], [PANE, true]]));
  });

  /// Scenario: a dispatcher has been asked but has not answered. The deck line names both times and not answering, preserves the old view and leaves its controls usable.
  it("desktop/fleet-view/004: not answering preserves the composition and usable controls", () => {
    const views = fleetViews();
    views.dispatchers[0].notAnswering = true;
    draw(fleetRuntime(views));
    openFleet();
    const header = within(dispatcher()).getByTestId("fleet-view-header");
    expect(header.textContent).toMatch(/not answering/i);
    expect(header.textContent).toMatch(new RegExp(`update requested ${clockAt(ASKED_AT)}`, "i"));
    expect(header.textContent).toMatch(new RegExp(`composed ${clockAt(COMPOSED_AT)}`, "i"));
    /* Issue #2953 — the last version's age stays beside the request until the fresh one arrives. */
    expect(within(header).getByTestId("fleet-view-age").textContent).not.toBe("");
    expect(within(dispatcher()).getByRole<HTMLButtonElement>("button", { name: CONTROL_TEXT }).disabled).toBe(false);
  });

  /// Scenario: open a dispatcher without a composition, then a deck without dispatchers. Both preserve the unowned Table rows; the latter explains that nothing composes a view there and sends no requests.
  it.each(["no composition", "no dispatcher"] as const)("desktop/fleet-view/005: %s keeps only the deck's unowned rows below the views", async (state) => {
    const views = fleetViews();
    if (state === "no dispatcher") views.dispatchers = [];
    else views.dispatchers[0].view = null;
    const runtime = fleetRuntime(views);
    draw(runtime);
    openFleet();
    const rows = screen.getByTestId("fleet-view-unowned");
    expect(within(rows).getByText("Hand started agent")).toBeTruthy();
    expect(within(rows).queryByText("Owned unit must not be listed")).toBeNull();
    expect(within(rows).queryByText("Fleet dispatcher")).toBeNull();
    expect(rows.querySelector(".overview-row")).not.toBeNull();
    if (state === "no dispatcher") {
      expect(screen.getByText(/nothing composes a view/i)).toBeTruthy();
      expect(runtime.requestFleetView).not.toHaveBeenCalled();
    } else {
      expect(within(dispatcher()).getByTestId("fleet-view-header").textContent).not.toMatch(/composed \d\d:/i);
      /* Issue #2953 — with nothing to update yet, the line says a view was requested. */
      expect(within(dispatcher()).getByTestId("fleet-view-header").textContent).toMatch(new RegExp(`view requested ${clockAt(ASKED_AT)}`, "i"));
      await waitFor(() => expect(runtime.requestFleetView).toHaveBeenCalledWith(PANE, false));
    }
  });

  /// Scenario: read the Table view's column template, then open Fleet on a deck whose agent belongs to no dispatcher. That agent's rows under "Agents with no dispatcher" sit in the Table view's own scrolling track, with the same column template and the one column legend, so they line up as they do in Table (issue #2782).
  it("desktop/fleet-view/005: the unowned agents are drawn with the Table view's column template and legend", () => {
    draw();
    const table = screen.getByTestId("overview-table-region").querySelector<HTMLElement>(".overview-table-track")!;
    const template = table.style.getPropertyValue("--overview-grid");
    const legend = [...table.querySelectorAll(".overview-legend > span")].map((cell) => cell.textContent);
    expect(template).not.toBe("");
    openFleet();
    const rows = screen.getByTestId("fleet-view-unowned");
    const track = rows.querySelector<HTMLElement>(".overview-table-region > .overview-table-track");
    expect(track, "the unowned rows must sit in the Table view's track, which publishes the column template").not.toBeNull();
    expect(track!.style.getPropertyValue("--overview-grid")).toBe(template);
    expect([...track!.querySelectorAll(".overview-legend > span")].map((cell) => cell.textContent)).toEqual(legend);
    expect(within(track!).getByText("Hand started agent").closest(".overview-row")).not.toBeNull();
  });

  /// Scenario: open Fleet on a stale listing whose dispatchers are one still waiting for its first view, one the deck could not draw, and one with a view. "Agents with no dispatcher" comes after every one of those dispatchers' views, never above them (issue #2782).
  it("desktop/fleet-view/005: the unowned agents stay below every dispatcher's view, loading and stale ones included", () => {
    const views = fleetViews() as FleetViews & { stale?: string };
    views.stale = "the deck timed out";
    const loading = { ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "pane-loading-dispatcher", agentId: "loading", name: "Loading dispatcher", view: null };
    const refused = { ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "pane-refused-dispatcher", agentId: "refused", name: "Refused dispatcher", view: null, refused: "too deep" };
    views.dispatchers = [loading, refused, views.dispatchers[0]];
    draw(fleetRuntime(views));
    openFleet();
    expect(screen.getByTestId("fleet-view-stale")).toBeTruthy();
    const order = [...screen.getByTestId("fleet-view").querySelectorAll<HTMLElement>("[data-testid^='fleet-view-dispatcher-'], [data-testid='fleet-view-unowned']")].map((node) => node.dataset.testid);
    expect(order).toEqual(["fleet-view-dispatcher-pane-loading-dispatcher", "fleet-view-dispatcher-pane-refused-dispatcher", `fleet-view-dispatcher-${PANE}`, "fleet-view-unowned"]);
  });

  /// Scenario: the dispatcher supplied the round-three catalog composition. Its board, pictures, decisions and working section are drawn instead of predefined agent cards.
  it("desktop/fleet-view/006: renders the actual round-three composition", () => {
    draw(fleetRuntime(roundThreeViews()));
    openFleet();
    const surface = within(dispatcher());
    expect(surface.getByText("decisions wait on you")).toBeTruthy();
    expect(surface.getByRole("heading", { name: "Decisions" })).toBeTruthy();
    expect(surface.getByRole("heading", { name: "In progress (nothing for you yet)" })).toBeTruthy();
    expect(surface.getByRole("button", { name: "Hold #2523" })).toBeTruthy(); // theme-invariant: the round-three prompt's PR number is text, not a colour.
    expect(surface.getByRole("group", { name: "Where does Fleet go?" })).toBeTruthy();
  });

  /// Scenario: a stored surface contains an unknown component alongside plain catalog text containing HTML-looking characters. The unknown component is omitted, and the text is inert, not HTML.
  it("desktop/fleet-view/007: unknown components are not drawn and text cannot inject markup", () => {
    const text = '<img src=x onerror="window.fleetInjected=true">';
    draw(fleetRuntime(fleetViews(messagesWith([
      { id: "safe", component: "Text", text },
      { id: "evil", component: "Script", text: "FORBIDDEN-COMPONENT-2557", src: "javascript:alert(1)" },
    ]))));
    openFleet();
    expect(within(dispatcher()).getByText(text)).toBeTruthy();
    expect(screen.queryByText("FORBIDDEN-COMPONENT-2557")).toBeNull();
    expect(dispatcher().querySelector("img, script, iframe")).toBeNull();
  });

  /// Scenario: the dispatcher says a PR is ready while the deck's check says conflicts or needs a person. The dispatcher prose stays, but the DeckRef badge uses the checked verdict.
  it.each([["conflicts", "conflicts"], ["needs_person", "needs a person"]])("desktop/fleet-view/008: DeckRef uses the deck's %s verdict", (verdict, visible) => {
    const views = fleetViews(messagesWith([
      { id: "claim", component: "Text", text: "The dispatcher says ready to merge" },
      { id: "pr", component: "DeckRef", kind: "pull_request", repo: "o/r", number: 2557, detail: "status" },
    ]));
    views.dispatchers[0].checkedRefs = { pr: { kind: "pull_request", repo: "o/r", number: 2557, result: { status: "checked", state: "open", verdict, review: "approved", checkedAt: COMPOSED_AT, stale: false, labels: verdict === "needs_person" ? [{ name: "needs-human-eye", color: "d73a4a" }] : [] } } };
    draw(fleetRuntime(views));
    openFleet();
    expect(within(dispatcher()).getByText("The dispatcher says ready to merge")).toBeTruthy();
    expect(within(dispatcher()).getByTestId("fleet-view-ref-pr").textContent?.toLowerCase()).toContain(visible);
  });

  /// Scenario: edit a text field and several choices used in a button. The finished label changes before the press and exactly that text, revision and component id go to the composer; the next listing shows its queued and then delivered text and time.
  it("desktop/fleet-view/009: picks are visible in the prompt and exact text and delivery survive the press", async () => {
    const views = fleetViews(messagesWith([
      { id: "pick", component: "ChoicePicker", path: "/picks", label: "Choose changes", display: "checkboxes", multiple: true, options: ["alpha", "beta", "gamma"] },
      { id: "note", component: "TextField", path: "/note", label: "Your answer", multiline: true },
      { id: "send-control", component: "PromptButton", agent: "dispatcher", text: "Do {/picks}: {/note}" },
    ], { "/picks": [], "/note": "" }));
    const runtime = fleetRuntime(views);
    const view = draw(runtime);
    openFleet();
    expect(within(dispatcher()).getByRole<HTMLButtonElement>("button", { name: /^Do / }).disabled).toBe(true);
    for (const name of ["alpha", "beta", "gamma"]) fireEvent.click(within(dispatcher()).getByRole("checkbox", { name }));
    const answer = "Keep punctuation — and\nthis second line.";
    fireEvent.change(within(dispatcher()).getByLabelText("Your answer"), { target: { value: answer } });
    const text = `Do alpha, beta and gamma: ${answer}`;
    const button = within(dispatcher()).getByRole<HTMLButtonElement>("button", { name: text.replace(/\s+/g, " ") });
    expect(button.disabled).toBe(false);
    expect(button.textContent).toBe(text);
    await act(async () => { fireEvent.click(button); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl).toHaveBeenCalledWith({ dispatcherPaneId: PANE, revision: 7, viewId: VIEW_ID, sourceComponentId: "send-control", text, values: { "/picks": ["alpha", "beta", "gamma"], "/note": answer }, requestId: expect.any(String) });
    const request = runtime.sendFleetControl.mock.calls[0][0];
    expect(request.requestId.length).toBeGreaterThan(0);
    for (const state of ["queued", "delivered"] as const) {
      const next = structuredClone(views);
      next.dispatchers[0].deliveries = [{ requestId: request.requestId, sourceComponentId: "send-control", text, sentAt: SENT_AT, state }];
      const updatedRuntime = { ...runtime, fleetViews: { [DECK]: next } };
      view.rerender(<AgentOverview runtime={updatedRuntime} onNavigate={() => undefined} />);
      const delivery = within(dispatcher()).getByTestId("fleet-view-delivery-send-control");
      expect(delivery.textContent?.toLowerCase()).toContain(state);
      expect(delivery.textContent).toContain(text);
      expect(delivery.textContent).toContain(clockAt(SENT_AT));
    }
  });

  /// Scenario: a prior session remembered Fleet. The preference is read back, but when the flag is off the dashboard still offers only Table and Cards.
  it("desktop/fleet-view/010: Fleet is a remembered mode without bypassing the experimental gate", () => {
    window.localStorage.setItem(OVERVIEW_MODE_STORAGE_KEY, "fleet");
    expect(readOverviewMode()).toBe("fleet");
    draw(fleetRuntime(fleetViews(), false));
    expect(screen.queryByRole("radio", { name: "Fleet" })).toBeNull();
    expect(screen.queryByTestId(`fleet-view-dispatcher-${PANE}`)).toBeNull();
  });
});
