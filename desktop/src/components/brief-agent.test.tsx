import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DeckShell } from "../App";
import { boundAgentKey } from "../lib/agentKey";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { BriefShell, briefRuntime, DECK, PANE, visitBrief } from "../test/briefView";
import { CONTROL_TEXT, fleetViews } from "../test/fleetView";
import type { AgentStatus, FleetDispatcher } from "../types";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>Retained terminal contents</pre> }));

beforeEach(() => {
  window.localStorage.clear(); setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((media: string) => ({ matches: false, media, onchange: null, addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn() })));
});
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); window.localStorage.clear(); });
const brief = () => fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
const terminal = () => screen.getByRole("tab", { name: /^Terminal/ });
const draw = (runtime = briefRuntime()) => render(<BriefShell runtime={runtime} />);

/// Scenario: open an ordinary agent with experimental disabled. Terminal is selected, Brief is available without a mode switch, and nothing reads or requests a page until Brief is selected.
it.each([false, true])("desktop/fleet-view/001: every agent has Terminal and Brief independent of the retired flag (%s)", (oldFlag) => {
  const runtime = briefRuntime();
  Object.assign(runtime, { desktopFeatures: { showFleetView: oldFlag } });
  draw(runtime);
  expect(terminal()).toHaveAttribute("aria-selected", "true");
  expect(screen.getByRole("tab", { name: "Brief" })).toHaveAttribute("aria-selected", "false");
  expect(screen.queryByRole("radio", { name: "Fleet" })).toBeNull();
  expect(document.querySelector('[aria-label="Dashboard view"]')).toBeNull();
  expect(runtime.getBrief).not.toHaveBeenCalled();
  expect(runtime.requestBrief).not.toHaveBeenCalled();
});

/// Scenario: stay on Terminal, then open Brief while the backend request is pending. The held ordinary agent page appears immediately; opening reads and asks only this agent, selecting it again sends nothing, and Refresh forces a whole page for this same agent.
it("desktop/fleet-view/003: only opening Brief or Refresh asks its agent", async () => {
  const runtime = briefRuntime();
  runtime.requestBrief.mockImplementation(() => new Promise(() => undefined));
  draw(runtime);
  expect(runtime.requestBrief).not.toHaveBeenCalled();
  brief();
  expect(screen.getByText("A decision only the dispatcher knows")).toBeVisible();
  await waitFor(() => expect(runtime.getBrief.mock.calls).toEqual([[PANE, "fleet-dispatcher", DECK, runtime.snapshot.agents[0].incarnation]]));
  await waitFor(() => expect(runtime.requestBrief.mock.calls).toEqual([[PANE, "fleet-dispatcher", false, DECK, runtime.snapshot.agents[0].incarnation]]));
  brief();
  expect(runtime.requestBrief).toHaveBeenCalledTimes(1);
  fireEvent.click(within(screen.getByRole("tabpanel", { name: "Brief" })).getByRole("button", { name: "Refresh" }));
  await waitFor(() => expect(runtime.requestBrief.mock.calls).toEqual([[PANE, "fleet-dispatcher", false, DECK, runtime.snapshot.agents[0].incarnation], [PANE, "fleet-dispatcher", true, DECK, runtime.snapshot.agents[0].incarnation]]));
});

/// Scenario: open Brief, let a minute pass, then walk to another agent and back with Previous and Next. Time and navigation request nothing; each newly opened agent starts on Terminal until the user selects Brief for it.
it.each(["Next agent", "Next needing you"])("desktop/fleet-view/002: no timer or navigation composes another agent (%s)", async (next) => {
  const runtime = briefRuntime();
  for (const deck of runtime.fleet) deck.agents[1].status = "needs_input";
  draw(runtime);
  brief();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
  vi.useFakeTimers();
  await act(async () => { await vi.advanceTimersByTimeAsync(65_000); });
  vi.useRealTimers();
  expect(runtime.requestBrief).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: next }));
  expect(terminal()).toHaveAttribute("aria-selected", "true");
  expect(screen.queryByRole("tabpanel", { name: "Brief" })).toBeNull();
  expect(runtime.requestBrief).toHaveBeenCalledTimes(1);
  brief();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenLastCalledWith("pane-fleet-unowned", "fleet-unowned", false, DECK, runtime.snapshot.agents[1].incarnation));
  fireEvent.click(screen.getByRole("button", { name: "Previous agent" }));
  expect(terminal()).toHaveAttribute("aria-selected", "true");
  expect(runtime.requestBrief).toHaveBeenCalledTimes(2);
});

/// Scenario: two decks list the same agent id and pane name with different pages. Open the second deck's agent while the first remains selected; only the second deck is read and requested and only its page appears.
it("desktop/fleet-view/003: a Brief belongs to its agent's deck rather than the selected deck", async () => {
  const runtime = briefRuntime();
  const otherDeck = "deck-brief-other";
  const first = runtime.fleet[0];
  const other = { ...first, connection: { ...first.connection, deckId: otherDeck }, agents: first.agents.map((agent) => ({ ...agent, daemonId: otherDeck })) };
  const own = fleetViews().dispatchers[0];
  const row = { ...own, view: { ...own.view!, messages: [{ version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } }, { version: "1.0", updateComponents: { surfaceId: "fleet", components: [{ id: "root", component: "Text", text: "SECOND-DECK-BRIEF-SENTINEL" }] } }] } } as unknown as FleetDispatcher;
  const key = boundAgentKey({ deckId: otherDeck, agentId: "fleet-dispatcher", incarnation: other.connection.incarnation });
  runtime.getBrief.mockResolvedValue(row);
  const updated = { ...runtime, fleet: [first, other], briefViews: { ...runtime.briefViews, [key]: row } };
  render(<BriefShell runtime={updated} initialView={{ kind: "agent", deckId: otherDeck, agentId: "fleet-dispatcher", from: "overview" }} />);
  brief();
  expect(screen.getByText("SECOND-DECK-BRIEF-SENTINEL")).toBeVisible();
  expect(screen.queryByText("A decision only the dispatcher knows")).toBeNull();
  await waitFor(() => expect(runtime.getBrief.mock.calls).toEqual([[PANE, "fleet-dispatcher", otherDeck, other.agents[0].incarnation]]));
  await waitFor(() => expect(runtime.requestBrief.mock.calls).toEqual([[PANE, "fleet-dispatcher", false, otherDeck, other.agents[0].incarnation]]));
});

/// Scenario: select Brief on an older deck, or lose Brief support after a page was held. The update sentence replaces the page, distinct from an unanswered agent, and nothing reads or composes while support is absent.
it.each(["at opening", "after a page was held"])("desktop/fleet-view/013: an older deck explains Brief needs an update and sends nothing (%s)", async (when) => {
  const runtime = briefRuntime(fleetViews(), when !== "at opening");
  const drawn = draw(runtime);
  brief();
  if (when === "after a page was held") {
    await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
    const snapshot = { ...runtime.snapshot, connection: { ...runtime.snapshot.connection, brief: false } };
    drawn.rerender(<BriefShell runtime={{ ...runtime, snapshot, fleet: [snapshot] }} />);
    runtime.getBrief.mockClear(); runtime.requestBrief.mockClear();
    expect(screen.queryByText("A decision only the dispatcher knows")).toBeNull();
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  }
  expect(screen.getByText(/(?:update.*deck|deck.*updat)/i)).toBeVisible();
  expect(screen.queryByText(/not answering/i)).toBeNull();
  expect(runtime.getBrief).not.toHaveBeenCalled();
  expect(runtime.requestBrief).not.toHaveBeenCalled();
});

/// Scenario: open an agent that has never composed a page. Its empty Brief explains that nothing has arrived and that an update was requested, with no legacy conversation UI.
it("desktop/fleet-view/015: empty Brief says the agent has sent nothing and was asked", async () => {
  const views = fleetViews(); views.dispatchers[0].view = null;
  const runtime = briefRuntime(views);
  draw(runtime); brief();
  const panel = screen.getByRole("tabpanel", { name: "Brief" });
  expect(panel).toHaveTextContent(/(?:no (?:brief|page)|has(?:n't| not) sent|nothing.*(?:sent|yet))/i);
  expect(panel).toHaveTextContent(/asked|requested/i);
  expect(screen.queryByRole("textbox", { name: "Message the dispatcher" })).toBeNull();
  expect(screen.queryByTestId("fleet-view-unowned")).toBeNull();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
});

/// Scenario: a saved window remembered the removed Fleet mode and the older Cards setting. The dashboard opens its ordinary table, removes both obsolete keys, and has no view switch or Fleet button.
it("desktop/fleet-view/010: a remembered Fleet window opens the table and drops obsolete settings", () => {
  window.localStorage.setItem("dot-agent-deck.overview.mode", "fleet");
  window.localStorage.setItem("dot-agent-deck.cards.open", "true");
  const runtime = briefRuntime();
  render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
  expect(screen.getByTestId("overview-table-region")).toBeVisible();
  expect(screen.queryByRole("radiogroup", { name: "Dashboard view" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Fleet" })).toBeNull();
  expect(window.localStorage.getItem("dot-agent-deck.overview.mode")).toBeNull();
  expect(window.localStorage.getItem("dot-agent-deck.cards.open")).toBeNull();
  expect(runtime.requestBrief).not.toHaveBeenCalled();
});

/// Scenario: a page press is accepted and waits, then the user leaves Brief for Terminal, visits the next agent and returns. Its same progress and exact text remain without another send.
it("desktop/fleet-view/016: press progress survives tabs and agent navigation", async () => {
  const runtime = briefRuntime(); const drawn = draw(runtime); brief();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: CONTROL_TEXT })); });
  const [[request]] = runtime.sendFleetControl.mock.calls;
  expect(request.text).toBe(CONTROL_TEXT);
  const key = boundAgentKey({ deckId: DECK, agentId: "fleet-dispatcher", incarnation: runtime.snapshot.connection.incarnation });
  const row = { ...runtime.briefViews[key], deliveries: [{ requestId: request.requestId, sourceComponentId: "send-control", text: CONTROL_TEXT, sentAt: "2026-12-01T10:00:00Z", state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy", messageId: "t-held" }] } as FleetDispatcher;
  const updated = { ...runtime, briefViews: { [key]: row } };
  drawn.rerender(<BriefShell runtime={updated} />);
  fireEvent.click(terminal());
  fireEvent.click(screen.getByRole("button", { name: "Next agent" }));
  fireEvent.click(screen.getByRole("button", { name: "Previous agent" }));
  brief();
  expect(screen.getByTestId("fleet-view-delivery-send-control")).toHaveTextContent(CONTROL_TEXT);
  expect(screen.getByTestId("fleet-view-delivery-send-control")).toHaveTextContent(/waiting/i);
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: the agent ends or is replaced while Brief is open. The user sees the stale-agent sentence, and Refresh cannot send a page request to a successor in its pane.
it.each(["ended", "replaced"])("desktop/fleet-view/061: a stale agent is explained (%s)", (why) => {
  const runtime = briefRuntime(); const drawn = draw(runtime); brief();
  runtime.requestBrief.mockClear();
  const agents = runtime.fleet[0].agents.map((agent) => agent.id !== "fleet-dispatcher" ? agent : why === "ended" ? { ...agent, status: "stopped" as const } : { ...agent, id: "successor" });
  const snapshot = { ...runtime.fleet[0], agents };
  drawn.rerender(<BriefShell runtime={{ ...runtime, snapshot, fleet: [snapshot] }} />);
  expect(screen.getByTestId("agent-pane-overlay")).toHaveTextContent(/(?:ended|stopped|replaced|no longer)/i);
  const refresh = screen.queryByRole("button", { name: "Refresh" });
  if (refresh) fireEvent.click(refresh);
  expect(runtime.requestBrief).not.toHaveBeenCalled();
});

const ORIGINAL_AGENT = "Original release agent A";

/** An actual page press whose answer was lost, with a known composing agent and daemon process. */
async function lostPress() {
  const views = fleetViews();
  Object.assign(views.dispatchers[0], { incarnation: "process-a", name: ORIGINAL_AGENT });
  const runtime = briefRuntime(views);
  runtime.snapshot.connection.incarnation = "process-a";
  for (const agent of runtime.snapshot.agents) agent.incarnation = "process-a";
  runtime.snapshot.agents[0].displayName = ORIGINAL_AGENT;
  runtime.fleet = [runtime.snapshot];
  runtime.briefViews = { [boundAgentKey({ deckId: DECK, agentId: "fleet-dispatcher", incarnation: "process-a" })]: views.dispatchers[0] as unknown as FleetDispatcher };
  runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the answer to A's press was lost", true));
  const drawn = draw(runtime); brief();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: CONTROL_TEXT })); });
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  const ended = { ...runtime.snapshot, agents: runtime.snapshot.agents.filter((agent) => agent.id !== "fleet-dispatcher") };
  const retired = { ...runtime, snapshot: ended, fleet: [ended], briefViews: {} };
  return { views, runtime, drawn, ended, retired };
}

/** Notices read by the user, independent of which component draws the deck's notice. */
const lostNotices = (text = CONTROL_TEXT) => screen.queryAllByRole("status").filter((notice) => notice.textContent?.includes(text));
const dashboard = () => fireEvent.click(screen.getByRole("button", { name: "Dashboard" }));

/// Scenario: A's press is unconfirmed when A ends, and the user opens another agent's Brief. A different pane shows nothing of A's press; the same pane keeps the warning and Press again across a new agent or process, naming A when its current owner differs.
it.each(["another pane", "same pane, new agent", "same ids, new process"] as const)("desktop/fleet-view/049: a lost press follows its deck and pane (%s, F5)", async (replacement) => {
  const { views, runtime, drawn, ended, retired } = await lostPress();
  drawn.rerender(<BriefShell runtime={retired} />);
  expect(screen.getByTestId("brief-agent-gone")).toBeVisible();
  await waitFor(() => expect(screen.getByTestId("fleet-view-restart-lost")).toHaveTextContent(CONTROL_TEXT));
  const template = ended.agents[0];
  const incarnation = replacement === "same ids, new process" ? "process-b" : "process-a";
  const agentId = replacement === "same ids, new process" ? "fleet-dispatcher" : template.id;
  const paneId = replacement === "another pane" ? template.paneId! : PANE;
  const other = { ...template, id: agentId, paneId, incarnation, displayName: "Current agent B" };
  const next = { ...ended, connection: { ...ended.connection, incarnation }, agents: [other] };
  const row = { ...views.dispatchers[0], dispatcherPaneId: paneId, agentId, incarnation, name: "Current agent B", view: replacement === "another pane" ? null : { ...views.dispatchers[0].view!, viewId: "replacement-view" }, deliveries: [] } as FleetDispatcher;
  runtime.getBrief.mockResolvedValue(row);
  const key = boundAgentKey({ deckId: DECK, agentId, incarnation });
  drawn.rerender(<BriefShell runtime={{ ...retired, snapshot: next, fleet: [next], briefViews: { [key]: row } }} />);
  visitBrief("Current agent B");
  const b = screen.getByRole("tabpanel", { name: "Brief" });
  if (replacement === "another pane") {
    await waitFor(() => expect(within(b).getByTestId("fleet-view-empty")).toBeVisible());
    expect(b).not.toHaveTextContent(CONTROL_TEXT);
    expect(lostNotices()).toHaveLength(0);
    expect(within(b).queryByRole("button", { name: /^Press again/ })).toBeNull();
  } else {
    const notices = () => within(b).queryAllByRole("status").filter((notice) => notice.textContent?.includes(CONTROL_TEXT));
    await waitFor(() => expect(notices(), "the same pane keeps one warning").toHaveLength(1));
    expect(notices()[0]).toHaveTextContent(ORIGINAL_AGENT);
    expect(within(notices()[0]).getByRole("button", { name: /^Press again/ })).toBeVisible();
  }
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: A's unconfirmed press loses its pane, and the user returns to the Dashboard. One notice names A and its exact text, offers dismissal but no resend, survives another listing without duplicating, and stays dismissed after navigation.
it("desktop/fleet-view/049: Dashboard keeps a missing pane's lost press once and dismisses it (F5)", async () => {
  const { runtime, drawn, retired } = await lostPress();
  drawn.rerender(<BriefShell runtime={retired} />); dashboard();
  expect(screen.getByRole("table")).toBeVisible();
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  const [notice] = lostNotices();
  expect(notice).toBeVisible(); expect(notice).toHaveTextContent(ORIGINAL_AGENT);
  expect(within(notice).queryByRole("button", { name: /^Press again/ })).toBeNull();
  drawn.rerender(<BriefShell runtime={{ ...retired }} />);
  expect(lostNotices()).toHaveLength(1);
  fireEvent.click(within(lostNotices()[0]).getByRole("button", { name: /Dismiss/i }));
  expect(lostNotices()).toHaveLength(0);
  drawn.rerender(<BriefShell runtime={{ ...retired }} />);
  visitBrief("Hand started agent");
  expect(screen.getByRole("tabpanel", { name: "Brief" })).not.toHaveTextContent(CONTROL_TEXT);
  dashboard(); expect(lostNotices()).toHaveLength(0);
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: A's pane is absent and its lost press is on the Dashboard, then another agent returns in that same pane. The Dashboard notice disappears without dismissal, the pane's Brief shows that press for A with Press again, and removing the pane again restores just one Dashboard notice.
it("desktop/fleet-view/049: a lost press moves between Dashboard and its returning pane (F5)", async () => {
  const { views, runtime, drawn, ended, retired } = await lostPress();
  drawn.rerender(<BriefShell runtime={retired} />); dashboard();
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  const replacement = { ...runtime.snapshot.agents[0], id: "returned-owner", incarnation: "process-b", displayName: "Returning owner B" };
  const others = ended.agents.map((agent) => ({ ...agent, incarnation: "process-b" }));
  const next = { ...ended, connection: { ...ended.connection, incarnation: "process-b" }, agents: [...others, replacement] };
  const row = { ...views.dispatchers[0], agentId: replacement.id, incarnation: "process-b", name: "Returning owner B", view: { ...views.dispatchers[0].view!, viewId: "returned-page" }, deliveries: [] } as FleetDispatcher;
  runtime.getBrief.mockResolvedValue(row);
  const back = { ...retired, snapshot: next, fleet: [next], briefViews: { [boundAgentKey({ deckId: DECK, agentId: replacement.id, incarnation: "process-b" })]: row } };
  drawn.rerender(<BriefShell runtime={back} />);
  expect(lostNotices()).toHaveLength(0);
  visitBrief("Returning owner B");
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  expect(lostNotices()[0]).toHaveTextContent(ORIGINAL_AGENT);
  expect(within(lostNotices()[0]).getByRole("button", { name: /^Press again/ })).toBeVisible();
  dashboard(); expect(lostNotices()).toHaveLength(0);
  const goneAgain = { ...next, agents: others };
  drawn.rerender(<BriefShell runtime={{ ...back, snapshot: goneAgain, fleet: [goneAgain], briefViews: {} }} />);
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  expect(within(lostNotices()[0]).queryByRole("button", { name: /^Press again/ })).toBeNull();
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: A's missing pane creates a lost-press warning, then that same agent and pane return without confirmation. The Dashboard shows no missing-pane notice while the pane exists, but its Brief still keeps the known warning and exact text with Press again.
it("desktop/fleet-view/049: Dashboard shows no lost-press notice while its pane exists (F5)", async () => {
  const { runtime, drawn, retired } = await lostPress();
  drawn.rerender(<BriefShell runtime={retired} />);
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  drawn.rerender(<BriefShell runtime={runtime} />);
  dashboard();
  expect(lostNotices()).toHaveLength(0);
  visitBrief(ORIGINAL_AGENT);
  await waitFor(() => expect(lostNotices()).toHaveLength(1));
  expect(within(lostNotices()[0]).getByRole("button", { name: /^Press again/ })).toBeVisible();
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: daemon status changes to needs-input or blocked after a page press, without a new page. Terminal announces Needs you in its accessible name, progress offers Open Terminal, and clearing that status clears the marker without requesting a new page.
it.each(["needs_input", "blocked"] as AgentStatus[])("desktop/fleet-view/058: daemon status marks Terminal and press progress (%s)", async (status) => {
  const runtime = briefRuntime(); const drawn = draw(runtime); brief();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: CONTROL_TEXT })); });
  const update = (next: AgentStatus) => {
    const snapshot = { ...runtime.snapshot, agents: runtime.snapshot.agents.map((agent) => agent.id === "fleet-dispatcher" ? { ...agent, status: next } : agent) };
    drawn.rerender(<BriefShell runtime={{ ...runtime, snapshot, fleet: [snapshot] }} />);
  };
  update(status);
  expect(screen.getByRole("tab", { name: /Terminal.*Needs you/i })).toBeVisible();
  const requests = runtime.requestBrief.mock.calls.length;
  fireEvent.click(screen.getByRole("button", { name: "Open Terminal" }));
  expect(terminal()).toHaveAttribute("aria-selected", "true");
  brief(); update("running");
  expect(terminal()).not.toHaveAccessibleName(/Needs you/i);
  expect(runtime.requestBrief.mock.calls.length).toBe(requests + 1);
});

/// Scenario: use ArrowRight and ArrowLeft on the tab strip and activate each focused tab. The selected panel and keyboard focus follow normal tabs and Brief's first activation requests only one page.
it("desktop/fleet-view/059: arrow keys focus tabs and Enter activates the selected panel", async () => {
  const runtime = briefRuntime(); draw(runtime);
  terminal().focus(); fireEvent.keyDown(terminal(), { key: "ArrowRight" });
  const tab = screen.getByRole("tab", { name: "Brief" });
  expect(tab).toHaveFocus(); fireEvent.keyDown(tab, { key: "Enter" });
  expect(tab).toHaveAttribute("aria-selected", "true");
  expect(screen.getByRole("tabpanel", { name: "Brief" })).toBeVisible();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
  fireEvent.keyDown(tab, { key: "ArrowLeft" });
  if (terminal().getAttribute("aria-selected") !== "true") {
    expect(terminal()).toHaveFocus(); fireEvent.keyDown(terminal(), { key: "Enter" });
  }
  expect(terminal()).toHaveAttribute("aria-selected", "true");
});
