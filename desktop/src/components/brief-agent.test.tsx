import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { pageRoom } from "../test/agentPage";
import { DeckShell } from "../App";
import { boundAgentKey } from "../lib/agentKey";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { BriefShell, briefRuntime, DECK, PANE, visitBrief } from "../test/briefView";
import { CONTROL_TEXT, fleetViews, HTML_PROMPT, htmlPageViews, livePage } from "../test/fleetView";
import type { AgentStatus, FleetDispatcher, FleetViewRequestAnswer } from "../types";
import { messagesWith } from "../test/fleetView";
import type { AgentPageEvent, AgentPageNative } from "../lib/agentPage";

const pages = vi.hoisted(() => {
  let serial = 0;
  const listeners = new Set<(event: AgentPageEvent) => void>();
  return {
    reset() { serial = 0; listeners.clear(); },
    listeners,
    native: {
      open: vi.fn(async () => `native-${++serial}`),
      setBounds: vi.fn(async () => undefined), setVisible: vi.fn(async () => undefined), close: vi.fn(async () => undefined),
      subscribe: vi.fn(async (listener: (event: AgentPageEvent) => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; }),
      tell: vi.fn(async () => undefined), update: vi.fn(async () => true), focus: vi.fn(async () => undefined),
    },
  };
});
vi.mock("../lib/agentPageNative", () => ({ createAgentPageNative: () => pages.native satisfies AgentPageNative }));

vi.mock("./TerminalViewport", () => ({ TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>Retained terminal contents</pre> }));

beforeEach(pageRoom);
beforeEach(() => {
  vi.clearAllMocks(); pages.reset();
  window.localStorage.clear(); setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((media: string) => ({ matches: false, media, onchange: null, addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn() })));
});
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); window.localStorage.clear(); });
const brief = () => fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
const terminal = () => screen.getByRole("tab", { name: /^Terminal/ });
const draw = (runtime = briefRuntime()) => render(<BriefShell runtime={runtime} />);

/** Use the shell's ordinary Brief response, replacing only the daemon's page payload. */
function pageBrief(component: "ScriptPage" | "HtmlPage", html: string, browser = false, root = false) {
  const messages = messagesWith([{ id: "page", component, html }]);
  if (root) (messages[1] as { updateComponents: { components: unknown[] } }).updateComponents.components = [{ id: "root", component, html }];
  const views = fleetViews(messages);
  Object.assign(views.dispatchers[0].view!, { catalogVersion: component === "ScriptPage" ? 4 : 3 });
  const runtime = briefRuntime(views);
  if (!browser) {
    Object.assign(runtime, { mode: "live" });
    // The real native boundary is replaced above, not the host or its controls.
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.stubGlobal("isTauri", true);
  }
  draw(runtime); brief();
  return runtime;
}

/// Scenario: open a catalog-four ScriptPage with its own scripts through an agent's real Brief tab, as a child of a layout or as root itself. The user gets the native page's keyboard entry control, with no static iframe in its place.
it.each([false, true])("desktop/agent-page/001: the Brief tab opens a scripted ScriptPage in the native host (root=%s)", async (root) => {
  pageBrief("ScriptPage", '<section id="answer"><input id="typed"></section><script>/* a form */</script>', false, root);
  await act(async () => undefined);
  expect(screen.queryByRole("button", { name: /Move the keyboard into the page/ }), `Brief must expose the native page's keyboard control; shown: ${screen.getByRole("tabpanel", { name: "Brief" }).textContent}`).not.toBeNull();
  expect(document.querySelector("iframe.fleet-page-frame")).toBeNull();
  expect(pages.native.open).toHaveBeenCalledTimes(1);
});

/// Scenario: open an HtmlPage with or without scripts, or a ScriptPage with static content. These pages keep the sandboxed iframe; the static page's declared button still sends its exact text on one click.
it.each([
  ["HtmlPage", '<button id="go" data-fleet-prompt="Static answer">Go</button>'],
  ["HtmlPage", '<button id="go" data-fleet-prompt="Static answer">Go</button><script>/* stays inert */</script>'],
  ["ScriptPage", '<button id="go" data-fleet-prompt="Static answer">Go</button>'],
] as const)("desktop/agent-page/001: Brief keeps %s with %s in the static frame", async (component, html) => {
  const runtime = pageBrief(component, html);
  await act(async () => undefined);
  const iframe = document.querySelector<HTMLIFrameElement>("iframe.fleet-page-frame");
  expect(iframe, "a page without executable content, and every HtmlPage, keeps its usable iframe").not.toBeNull();
  const page = livePage(iframe!);
  try {
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl.mock.calls[0][0].text).toBe("Static answer");
    expect(document.querySelector(".agent-page-send")).toBeNull();
    expect(pages.native.open).not.toHaveBeenCalled();
  } finally { page.stop(); }
});

/// Scenario: open a scripted ScriptPage in the browser fixture, where native views are unavailable. A readable notice explains that scripts need the desktop app instead of showing an inert page or a generic unknown-component message.
it("desktop/agent-page/001: a browser explains why the scripted Brief cannot run", async () => {
  pageBrief("ScriptPage", "<h1>A form</h1><script>/* form code */</script>", true);
  await act(async () => undefined);
  const panel = screen.getByRole("tabpanel", { name: "Brief" });
  expect(panel.textContent, "the browser needs a specific explanation for a scripted page").toMatch(/(?:script[\s\S]*desktop|desktop[\s\S]*script)/i);
  expect(document.querySelector("iframe.fleet-page-frame")).toBeNull();
  expect(pages.native.open).not.toHaveBeenCalled();
});

/// Scenario: a daemon supplies an oversized ScriptPage. Opening Brief refuses it with the page-size explanation before asking DOMParser to read the HTML or opening a native view.
it("desktop/agent-page/001: an oversized ScriptPage is explained before its HTML is parsed", async () => {
  const html = `<script>/* ${"x".repeat(128 * 1024)} */</script>`;
  const original = DOMParser.prototype.parseFromString;
  const parse = vi.spyOn(DOMParser.prototype, "parseFromString").mockImplementation(function (this: DOMParser, source, type) {
    expect(source, "oversized agent HTML must be refused before parsing").not.toBe(html);
    return original.call(this, source, type);
  });
  try {
    pageBrief("ScriptPage", html);
    await act(async () => undefined);
    expect(screen.queryByText(/This page is too large to draw/), `an oversized ScriptPage needs the page-size notice; shown: ${screen.getByRole("tabpanel", { name: "Brief" }).textContent}`).not.toBeNull();
    expect(pages.native.open).not.toHaveBeenCalled();
  } finally { parse.mockRestore(); }
});

/// Scenario: open an ordinary agent with experimental disabled. Terminal is selected, Brief is available without a mode switch, and nothing reads or requests a page until Brief is selected.
it.each([false, true])("desktop/fleet-view/062: every agent has Terminal and Brief independent of the retired flag (%s)", (oldFlag) => {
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
it.each(["at opening", "after a page was held"])("desktop/fleet-view/064: an older deck explains Brief needs an update and sends nothing (%s)", async (when) => {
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

/** An open Brief of an agent that has sent no page, as the deck then lists it. */
function emptyBrief(change: Partial<FleetDispatcher> = {}, status: AgentStatus = "running", answer?: FleetViewRequestAnswer | Error) {
  const views = fleetViews(); Object.assign(views.dispatchers[0], { view: null }, change);
  const runtime = briefRuntime(views);
  for (const deck of [runtime.snapshot, ...runtime.fleet]) deck.agents[0].status = status;
  if (answer instanceof Error) runtime.requestBrief.mockRejectedValue(answer);
  else if (answer !== undefined) runtime.requestBrief.mockResolvedValue(answer);
  const drawn = draw(runtime); brief();
  return { runtime, drawn, panel: screen.getByRole("tabpanel", { name: "Brief" }) };
}
const WAITING = "Waiting for the agent's page…";
const announced = (panel: HTMLElement) => within(panel).queryAllByRole("status").filter((status) => status.textContent === WAITING);
const NOT_ASKED: FleetViewRequestAnswer = { asked: false, askedAt: null };

/// Scenario: open an agent that has never composed a page and was asked for one. Brief shows the waiting picture with one short line, says it as one status that later listings do not repeat, and has no legacy conversation UI.
it("desktop/fleet-view/015: empty Brief waits for the page the agent was asked for", async () => {
  const { runtime, drawn, panel } = emptyBrief({ askedAt: "2026-12-26T10:00:00Z" });
  await waitFor(() => expect(within(panel).getByTestId("brief-waiting")).toBeVisible());
  expect(within(panel).getByTestId("brief-waiting")).toHaveTextContent(WAITING);
  expect(panel).not.toHaveTextContent(/has not sent a page/i);
  await waitFor(() => expect(announced(panel)).toHaveLength(1));
  const [status] = announced(panel);
  const key = Object.keys(runtime.briefViews)[0];
  drawn.rerender(<BriefShell runtime={{ ...runtime, briefViews: { ...runtime.briefViews, [key]: { ...runtime.briefViews[key] } } }} />);
  expect(announced(panel), "the same status element, unchanged, so it is read out once").toEqual([status]);
  expect(screen.queryByRole("textbox", { name: "Message the dispatcher" })).toBeNull();
  expect(screen.queryByTestId("fleet-view-unowned")).toBeNull();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
});

/// Scenario: open Brief on an agent whose earlier request is still outstanding, go to Terminal and come back, then visit another agent and return. Each opening shows the picture at once and finds the status empty, then fills that same element, so it is read out once per opening.
it("desktop/fleet-view/015: reopening Brief on an outstanding request reads the wait out again", async () => {
  const { panel } = emptyBrief({ askedAt: "2026-12-26T10:00:00Z" });
  const silent = (shown: HTMLElement) => {
    expect(within(shown).getByTestId("brief-waiting"), "the picture does not wait for the status").toBeVisible();
    const [region, ...others] = within(shown).getAllByRole("status");
    expect(others).toEqual([]);
    expect(region, "the status is there before its words").toBeEmptyDOMElement();
    return region;
  };
  const filled = async (shown: HTMLElement, region: HTMLElement) => {
    await waitFor(() => expect(region).toHaveTextContent(WAITING));
    expect(announced(shown), "the words arrive in the element that was mounted empty").toEqual([region]);
  };
  const first = silent(panel);
  await filled(panel, first);

  fireEvent.click(terminal());
  await waitFor(() => expect(first).toBeEmptyDOMElement());
  brief();
  expect(silent(panel)).toBe(first);
  await filled(panel, first);

  fireEvent.click(screen.getByRole("button", { name: "Next agent" }));
  fireEvent.click(screen.getByRole("button", { name: "Previous agent" }));
  brief();
  const again = screen.getByRole("tabpanel", { name: "Brief" });
  const region = silent(again);
  expect(region, "a new region, so its words must arrive after it").not.toBe(first);
  await filled(again, region);
});

/// Scenario: the deck says the agent was asked before its page record has arrived. The waiting status is already read out, and the record arriving keeps that same status rather than reading it out again.
it("desktop/fleet-view/015: a page record arriving while waiting is not read out again", async () => {
  const views = fleetViews(); views.dispatchers[0].view = null;
  const runtime = briefRuntime(views);
  const drawn = draw({ ...runtime, briefViews: {} }); brief();
  const panel = screen.getByRole("tabpanel", { name: "Brief" });
  await waitFor(() => expect(announced(panel)).toHaveLength(1));
  const [status] = announced(panel);
  drawn.rerender(<BriefShell runtime={runtime} />);
  expect(within(panel).getByTestId("fleet-view-header")).toBeVisible();
  expect(announced(panel)).toEqual([status]);
});

/// Scenario: open an empty Brief whose answer cannot come: the deck reports Not answering, nothing was asked, or the request failed. No waiting picture or status shows; a plain sentence says what is wrong and that Refresh asks again.
it.each([
  ["not answering", { askedAt: "2026-12-26T10:00:00Z", notAnswering: true }, undefined, /5 minutes.*terminal.*Refresh/],
  ["nothing asked", { askedAt: null }, NOT_ASKED, /has not sent a page yet\. Press Refresh/],
  ["request failed", { askedAt: null }, new Error("REQUEST-REFUSED"), /has not sent a page yet\. Press Refresh/],
  ["request failed with an earlier one listed", { askedAt: "2026-12-26T10:00:00Z" }, new Error("REQUEST-REFUSED"), /has not sent a page yet\. Press Refresh/],
] as const)("desktop/fleet-view/015: no waiting picture when no answer can come (%s)", async (_why, change, answer, words) => {
  const { panel } = emptyBrief(change, "running", answer);
  await waitFor(() => expect(within(panel).getByTestId("fleet-view-empty")).toHaveTextContent(words));
  expect(within(panel).queryByTestId("brief-waiting")).toBeNull();
  expect(announced(panel)).toHaveLength(0);
});

/// Scenario: while Brief waits for its first page, a Refresh is refused. The waiting picture goes and the refusal stays readable.
it("desktop/fleet-view/015: a refused Refresh ends the waiting picture", async () => {
  const { runtime, panel } = emptyBrief({ askedAt: "2026-12-26T10:00:00Z" });
  await waitFor(() => expect(within(panel).getByTestId("brief-waiting")).toBeVisible());
  runtime.requestBrief.mockRejectedValue(new Error("REFRESH-REFUSED"));
  fireEvent.click(within(panel).getByRole("button", { name: "Refresh" }));
  await waitFor(() => expect(panel).toHaveTextContent("REFRESH-REFUSED"));
  expect(within(panel).queryByTestId("brief-waiting")).toBeNull();
});

/// Scenario: an agent asked for its first page stops at a question or is blocked in its terminal. Brief says it needs the user there instead of showing the waiting picture, and Open Terminal goes to that agent's terminal.
it.each(["needs_input", "blocked"] as const)("desktop/fleet-view/015: an empty Brief sends the user to a waiting terminal (%s)", async (status) => {
  const { panel } = emptyBrief({ askedAt: "2026-12-26T10:00:00Z" }, status);
  await waitFor(() => expect(within(panel).getByTestId("brief-terminal-needs-you")).toHaveTextContent(/needs you in its terminal/));
  expect(within(panel).queryByTestId("brief-waiting")).toBeNull();
  expect(announced(panel)).toHaveLength(0);
  fireEvent.click(within(panel).getByRole("button", { name: "Open Terminal" }));
  expect(terminal()).toHaveAttribute("aria-selected", "true");
});

/// Scenario: Brief waits for its first page when the deck stops answering, or the agent ends. The waiting picture goes in both cases and the existing explanation takes its place.
it.each(["offline", "ended"] as const)("desktop/fleet-view/015: waiting stops with the deck or the agent (%s)", async (why) => {
  const { runtime, drawn, panel } = emptyBrief({ askedAt: "2026-12-26T10:00:00Z" });
  await waitFor(() => expect(within(panel).getByTestId("brief-waiting")).toBeVisible());
  const deck = runtime.fleet[0];
  const next = why === "offline"
    ? { ...deck, connection: { ...deck.connection, status: "error" as const } }
    : { ...deck, agents: deck.agents.map((agent) => (agent.id === "fleet-dispatcher" ? { ...agent, status: "stopped" as const } : agent)) };
  drawn.rerender(<BriefShell runtime={{ ...runtime, snapshot: next, fleet: [next] }} />);
  expect(screen.getByTestId(why === "offline" ? "brief-deck-silent" : "brief-agent-gone")).toBeVisible();
  expect(screen.queryByTestId("brief-waiting")).toBeNull();
});

/// Scenario: open Brief for an agent in Substrate that did not start, and for one that ended with its sandbox kept. Each says there is no agent to ask, nothing is read or requested, and no waiting picture shows.
it.each([
  ["did not start", { startFailedLine: "Did not start: no room", status: "failed" as const }],
  ["has ended", { keptLine: "Ended: the agent exited by itself. Its sandbox was kept." }],
])("desktop/fleet-view/015: an agent that %s is not asked for a page", (words, change) => {
  const runtime = briefRuntime();
  for (const deck of [runtime.snapshot, ...runtime.fleet]) Object.assign(deck.agents[0], change);
  draw(runtime); brief();
  expect(screen.getByTestId("brief-agent-gone")).toHaveTextContent(`This agent ${words}`);
  expect(screen.queryByTestId("brief-waiting")).toBeNull();
  expect(runtime.getBrief).not.toHaveBeenCalled();
  expect(runtime.requestBrief).not.toHaveBeenCalled();
});

/// Scenario: an update is asked for while a page is on the screen. The page stays and no waiting picture or status shows.
it("desktop/fleet-view/015: an update never replaces the page with the waiting picture", async () => {
  const views = fleetViews(); Object.assign(views.dispatchers[0], { askedAt: "2026-12-26T10:00:00Z" });
  const runtime = briefRuntime(views); draw(runtime); brief();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
  const panel = screen.getByRole("tabpanel", { name: "Brief" });
  expect(screen.getByText("A decision only the dispatcher knows")).toBeVisible();
  expect(within(panel).queryByTestId("brief-waiting")).toBeNull();
  expect(announced(panel)).toHaveLength(0);
});

/// Scenario: a saved window remembered the removed Fleet mode and the older Cards setting. The dashboard opens its ordinary table, removes both obsolete keys, and has no view switch or Fleet button.
it("desktop/fleet-view/063: a remembered Fleet window opens the table and drops obsolete settings", () => {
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
    await waitFor(() => expect(within(b).getByTestId("brief-waiting")).toBeVisible());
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

/// Scenario: A's unconfirmed press outlives A, and another agent then has A's pane where no page can be shown: its deck is too old for Brief, it has sent no page, or its Brief cannot be read. The Dashboard shows nothing, since the pane exists; that pane's Brief gives its reason and still shows the press for A with its exact text and Dismiss, but no Press again. Another pane's Brief shows none of it, and Dismiss removes it.
it.each(["older deck", "empty page", "unavailable page"] as const)("desktop/fleet-view/049: a lost press shows in its pane's Brief with no page to show (%s, R2-3)", async (why) => {
  const { views, runtime, drawn, ended, retired } = await lostPress();
  drawn.rerender(<BriefShell runtime={retired} />);
  const owner = { ...runtime.snapshot.agents[0], id: "pageless-owner", incarnation: "process-b", displayName: "Pageless owner B" };
  const others = ended.agents.map((agent) => ({ ...agent, incarnation: "process-b" }));
  const next = { ...ended, connection: { ...ended.connection, incarnation: "process-b", brief: why !== "older deck" }, agents: [...others, owner] };
  const row = { ...views.dispatchers[0], agentId: owner.id, incarnation: "process-b", name: "Pageless owner B", view: null, deliveries: [] } as unknown as FleetDispatcher;
  if (why === "unavailable page") runtime.getBrief.mockRejectedValue(new Error("BRIEF-UNREADABLE"));
  else runtime.getBrief.mockResolvedValue(row);
  const briefViews: Record<string, FleetDispatcher> = why === "empty page" ? { [boundAgentKey({ deckId: DECK, agentId: owner.id, incarnation: "process-b" })]: row } : {};
  drawn.rerender(<BriefShell runtime={{ ...retired, snapshot: next, fleet: [next], briefViews }} />);
  dashboard();
  expect(lostNotices(), "the pane exists, so the Dashboard says nothing").toHaveLength(0);
  visitBrief("Hand started agent");
  expect(lostNotices(), "another pane's Brief shows none of it").toHaveLength(0);
  visitBrief("Pageless owner B");
  const reason = { "older deck": "brief-needs-update", "empty page": "brief-waiting", "unavailable page": "brief-not-asked" }[why];
  await waitFor(() => expect(screen.getByTestId(reason)).toBeVisible());
  expect(lostNotices()).toHaveLength(1);
  const [notice] = lostNotices();
  expect(notice).toBeVisible(); expect(notice).toHaveTextContent(ORIGINAL_AGENT);
  expect(within(notice).queryByRole("button", { name: /^Press again/ })).toBeNull();
  fireEvent.click(within(notice).getByRole("button", { name: "Dismiss" }));
  expect(lostNotices()).toHaveLength(0);
  expect(screen.getByTestId(reason)).toBeVisible();
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/** Forced requests answered by the test, in the order the user pressed Refresh; an opening's own request is accepted at once. */
function heldRefreshes(runtime: ReturnType<typeof briefRuntime>) {
  const held: { asked: () => void; fail: (why: string) => void }[] = [];
  runtime.requestBrief.mockImplementation((_pane, _agent, force) => (force
    ? new Promise<FleetViewRequestAnswer>((resolve, reject) => { held.push({ asked: () => resolve({ asked: true, askedAt: "2026-12-01T10:00:00Z" }), fail: (why) => reject(new Error(why)) }); })
    : Promise.resolve({ asked: true, askedAt: "2026-12-01T10:00:00Z" })));
  return held;
}
const pressRefresh = () => fireEvent.click(within(screen.getByRole("tabpanel", { name: "Brief" })).getByRole("button", { name: "Refresh" }));

/// Scenario: press Refresh twice on a shown page. The second is accepted and the first then fails: no notice appears, because the agent was asked. A third Refresh that fails does say so, and an answer to none of the earlier ones takes that away.
it("desktop/fleet-view/015: an older Refresh that fails last says nothing (R2-2)", async () => {
  const runtime = briefRuntime();
  const held = heldRefreshes(runtime);
  draw(runtime); brief();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
  pressRefresh(); pressRefresh();
  expect(held).toHaveLength(2);
  await act(async () => { held[1].asked(); });
  await act(async () => { held[0].fail("OLDER-REFRESH-FAILURE"); });
  expect(screen.queryByText(/OLDER-REFRESH-FAILURE/)).toBeNull();
  expect(screen.queryByTestId("fleet-view-notice")).toBeNull();
  pressRefresh(); pressRefresh();
  expect(held).toHaveLength(4);
  await act(async () => { held[3].fail("LATEST-REFRESH-FAILURE"); });
  expect(screen.getByTestId("fleet-view-notice")).toHaveTextContent("LATEST-REFRESH-FAILURE");
  await act(async () => { held[2].asked(); });
  expect(screen.getByTestId("fleet-view-notice")).toHaveTextContent("LATEST-REFRESH-FAILURE");
});

/// Scenario: A's Refresh is still unanswered when its pane goes to another agent, or to a restarted daemon's agent with the same ids. A's request then fails, before or after the user opens the new agent's Brief. The new agent's Brief shows its own page and never A's failure.
it.each([
  ["new agent", "before"], ["new agent", "after"], ["same ids, new process", "before"], ["same ids, new process", "after"],
] as const)("desktop/fleet-view/061: a Refresh pending as its pane changes hands says nothing to the next agent (%s, fails %s its Brief opens, R2-2)", async (replacement, fails) => {
  const views = fleetViews();
  Object.assign(views.dispatchers[0], { incarnation: "process-a", name: ORIGINAL_AGENT });
  const runtime = briefRuntime(views);
  const held = heldRefreshes(runtime);
  const first = { ...runtime.snapshot, connection: { ...runtime.snapshot.connection, incarnation: "process-a" }, agents: runtime.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a" })) };
  const own = views.dispatchers[0] as unknown as FleetDispatcher;
  const shown = { ...runtime, snapshot: first, fleet: [first], briefViews: { [boundAgentKey({ deckId: DECK, agentId: own.agentId, incarnation: "process-a" })]: own } };
  const drawn = draw(shown); brief();
  await waitFor(() => expect(runtime.requestBrief).toHaveBeenCalledTimes(1));
  pressRefresh();
  expect(held).toHaveLength(1);
  const agentId = replacement === "new agent" ? "next-owner" : own.agentId;
  const incarnation = replacement === "new agent" ? "process-a" : "process-b";
  const agents = first.agents.map((agent) => (agent.id === own.agentId ? { ...agent, id: agentId, incarnation, displayName: "Next owner B" } : { ...agent, incarnation }));
  const next = { ...first, connection: { ...first.connection, incarnation }, agents };
  const row = { ...own, agentId, incarnation, name: "Next owner B", view: { ...own.view!, viewId: "next-owner-view" } } as FleetDispatcher;
  runtime.getBrief.mockResolvedValue(row);
  drawn.rerender(<BriefShell runtime={{ ...shown, snapshot: next, fleet: [next], briefViews: { [boundAgentKey({ deckId: DECK, agentId, incarnation })]: row } }} />);
  if (fails === "before") await act(async () => { held[0].fail("REFRESH-OF-A-FAILED"); });
  visitBrief("Next owner B");
  if (fails === "after") await act(async () => { held[0].fail("REFRESH-OF-A-FAILED"); });
  await act(async () => {});
  const panel = screen.getByRole("tabpanel", { name: "Brief" });
  expect(within(panel).getByText("A decision only the dispatcher knows")).toBeVisible();
  expect(panel).not.toHaveTextContent("REFRESH-OF-A-FAILED");
  expect(within(panel).queryByTestId("fleet-view-notice")).toBeNull();
});

/// Scenario: Cancel a waiting press, and before the deck answers it is delivered and a second press of the same button waits in its place. The first Cancel's refusal then arrives, and the second press's line shows no refusal and still offers its own Cancel.
it("desktop/fleet-view/016: a late Cancel refusal is never said of the next press", async () => {
  const runtime = briefRuntime();
  let refuse: (error: Error) => void = () => undefined;
  const cancelTypedPress = vi.fn(() => new Promise<void>((_resolve, reject) => { refuse = reject; }));
  const key = boundAgentKey({ deckId: DECK, agentId: "fleet-dispatcher", incarnation: runtime.snapshot.connection.incarnation });
  const press = (requestId: string, state: "delivered" | "waiting") => ({ requestId, sourceComponentId: "send-control", text: CONTROL_TEXT, sentAt: "2026-12-01T10:00:00Z", state: state === "waiting" ? "queued" : "delivered", route: "typed", typedState: state, ...(state === "waiting" ? { waitReason: "agent_busy" } : {}), messageId: `t-${requestId}` });
  const listing = (...deliveries: ReturnType<typeof press>[]) => ({ ...runtime, cancelTypedPress, briefViews: { [key]: { ...runtime.briefViews[key], deliveries } as unknown as FleetDispatcher } });
  const drawn = render(<BriefShell runtime={listing(press("first", "waiting"))} />); brief();
  const line = () => screen.getByTestId("fleet-view-delivery-send-control");
  fireEvent.click(within(line()).getByRole("button", { name: "Cancel" }));
  expect(cancelTypedPress).toHaveBeenCalledTimes(1);
  drawn.rerender(<BriefShell runtime={listing(press("first", "delivered"), press("second", "waiting"))} />);
  await act(async () => { refuse(new Error("FIRST-CANCEL-REFUSED")); });
  expect(line()).not.toHaveTextContent("FIRST-CANCEL-REFUSED");
  expect(within(line()).getByRole("button", { name: "Cancel" })).toBeVisible();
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

type PressKind = "designed page" | "built-in button";
/** A listing of the Brief of `runtime`, with the agent's status as the Dashboard and its Brief's row have it, `pages` pages after the first, and the presses the deck lists. */
function briefListing(runtime: ReturnType<typeof briefRuntime>, status: AgentStatus, listed: string, pages: number, deliveries: unknown[]) {
  const key = boundAgentKey({ deckId: DECK, agentId: "fleet-dispatcher", incarnation: runtime.snapshot.connection.incarnation });
  const row = runtime.briefViews[key] as unknown as FleetDispatcher;
  const snapshot = { ...runtime.snapshot, agents: runtime.snapshot.agents.map((agent) => (agent.id === "fleet-dispatcher" ? { ...agent, status } : agent)) };
  const view = { ...row.view!, revision: row.view!.revision + pages, viewId: pages === 0 ? row.view!.viewId : `${row.view!.viewId}-later-${pages}` };
  const briefViews = { ...runtime.briefViews, [key]: { ...row, status: listed, view, deliveries } } as unknown as typeof runtime.briefViews;
  return { ...runtime, snapshot, fleet: [snapshot], briefViews };
}
const deliveredPress = (requestId: string, sourceComponentId: string, text: string, revision: number) => ({ requestId, sourceComponentId, text, revision, sentAt: "2026-12-01T10:00:00Z", state: "delivered", route: "typed", typedState: "delivered", messageId: `t-${requestId}` });
const briefPage = () => livePage(screen.getByRole("tabpanel", { name: "Brief" }).querySelector<HTMLIFrameElement>("iframe.fleet-page-frame")!);

/** A Brief whose agent took the press just made in it. */
async function pressTaken(kind: PressKind) {
  const runtime = briefRuntime(kind === "designed page" ? htmlPageViews() : fleetViews());
  const drawn = draw(runtime); brief();
  await act(async () => {
    if (kind === "designed page") briefPage().click("#hold");
    else fireEvent.click(screen.getByRole("button", { name: CONTROL_TEXT }));
  });
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  const { requestId, sourceComponentId, text, revision } = runtime.sendFleetControl.mock.calls[0][0];
  const show = async (status: AgentStatus, listed: string, pages = 0) => {
    await act(async () => { drawn.rerender(<BriefShell runtime={briefListing(runtime, status, listed, pages, [deliveredPress(requestId, sourceComponentId, text, revision)])} />); });
  };
  return { show };
}

/** A Brief whose agent took a press this window never made: the deck's list has it from the first listing (before a restart), or from the next one (another window's). */
async function pressMadeElsewhere(kind: PressKind, where: "another window" | "before a restart", status: AgentStatus, listed: string) {
  const views = kind === "designed page" ? htmlPageViews() : fleetViews();
  const runtime = briefRuntime(views);
  const press = deliveredPress("not-this-window", kind === "designed page" ? "page" : "send-control", kind === "designed page" ? HTML_PROMPT : CONTROL_TEXT, views.dispatchers[0].view!.revision);
  const drawn = draw(where === "before a restart" ? briefListing(runtime, status, listed, 0, [press]) : runtime);
  brief();
  const show = async (now: AgentStatus, row: string, pages = 0, deliveries: unknown[] = [press]) => {
    await act(async () => { drawn.rerender(<BriefShell runtime={briefListing(runtime, now, row, pages, deliveries)} />); });
  };
  await show(status, listed);
  return { runtime, show };
}

/// Scenario: a button with no decision was pressed in another window, or before the app restarted, and the deck lists it as delivered while the agent works. The agent acknowledges it on a new page and then asks a question: the line with Open Terminal shows. The press marks no button, and pressing that button here sends.
it.each(["another window", "before a restart"] as const)("desktop/fleet-view/058: Open Terminal follows a delivered press made in %s across a new page", async (where) => {
  const { runtime, show } = await pressMadeElsewhere("designed page", where, "running", "working");
  const page = briefPage();
  await show("running", "working", 1);
  expect(screen.queryByTestId("brief-terminal-needs-you")).toBeNull();
  await show("needs_input", "waiting_for_input", 1);
  expect(screen.getByTestId("brief-terminal-needs-you")).toBeVisible();
  expect(page.doc.querySelectorAll("[data-fleet-stage]"), "no button is marked").toHaveLength(0);
  await act(async () => { page.click("#hold"); });
  expect(runtime.sendFleetControl, "nor held").toHaveBeenCalledTimes(1);
});

/// Scenario: a button was pressed in another window, or before the app restarted, and the deck lists it as delivered. The agent is seen to finish its work, or is already idle when this window first sees the press. Later it asks about something else on the same page: no line ties that question to the old press, and the Terminal tab reads Needs you.
it.each([
  ["another window", "running", "working"], ["before a restart", "running", "working"], ["before a restart", "idle", "idle"],
] as const)("desktop/fleet-view/058: a finished press made in %s (first seen %s) does not claim a later question", async (where, status, listed) => {
  const { show } = await pressMadeElsewhere("designed page", where, status, listed);
  await show("idle", "idle");
  await show("needs_input", "waiting_for_input");
  expect(screen.queryByTestId("brief-terminal-needs-you")).toBeNull();
  expect(terminal()).toHaveAccessibleName(/Needs you/i);
});

/// Scenario: a built-in button was pressed in another window and delivered, and the deck then drops the press from its list while the agent still works. The button here is free again, as before: following the press holds nothing.
it("desktop/fleet-view/058: a press followed from another window does not hold its button", async () => {
  const { runtime, show } = await pressMadeElsewhere("built-in button", "another window", "running", "working");
  await show("running", "working", 0, []);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: CONTROL_TEXT })); });
  expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
});

/// Scenario: press a button; the agent works on it, first publishes a page that acknowledges it, then stops at a question or is blocked. The line under the new page offers Open Terminal. It goes while the agent works again and returns at its next question about the same press. Once the agent has finished and later asks something else, only the Terminal tab says Needs you.
it.each([
  ["designed page", "needs_input", "waiting_for_input"], ["designed page", "blocked", "blocked"], ["built-in button", "needs_input", "waiting_for_input"],
] as const)("desktop/fleet-view/058: Open Terminal outlives the agent's acknowledgement page (%s, %s)", async (kind, status, listed) => {
  const { show } = await pressTaken(kind);
  const line = () => screen.queryByTestId("brief-terminal-needs-you");
  await show("running", "working");
  await show("running", "working", 1);
  expect(line(), "nothing to answer yet").toBeNull();
  await show(status, listed, 1);
  expect(line()).toBeVisible();
  fireEvent.click(within(line()!).getByRole("button", { name: "Open Terminal" }));
  expect(terminal()).toHaveAttribute("aria-selected", "true");
  brief();
  await show("running", "working", 1);
  expect(line(), "the agent no longer needs the user").toBeNull();
  await show(status, listed, 1);
  expect(line(), "a second question about the same press").toBeVisible();
  await show("idle", "idle", 1);
  expect(line()).toBeNull();
  await show(status, listed, 1);
  expect(line(), "the press is finished with, so this question is not about it").toBeNull();
  expect(terminal()).toHaveAccessibleName(/Needs you/i);
});

/// Scenario: press a button; the agent works on it and goes idle without a new page. Later it asks about something else while that same page is still shown. No line under the page ties the question to the old press, and the Terminal tab reads Needs you.
it("desktop/fleet-view/058: a press the agent finished with does not claim a later question", async () => {
  const { show } = await pressTaken("built-in button");
  await show("running", "working");
  await show("idle", "idle");
  await show("needs_input", "waiting_for_input");
  expect(screen.queryByTestId("brief-terminal-needs-you")).toBeNull();
  expect(terminal()).toHaveAccessibleName(/Needs you/i);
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
