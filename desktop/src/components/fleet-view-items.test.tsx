import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BriefOverview as AgentOverview, visitBrief } from "../test/briefView";
import { DEFAULT_DESKTOP_SETTINGS, normalizeFleetViews } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_PAGE_BRIDGE } from "../lib/fleetPage";
import { COMPOSED_AT, DECK, HTML_PAGE, HTML_PROMPT, PANE, VIEW_ID, fleetRuntime, fleetViews, htmlPageViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { BriefShell as DeckShell } from "../test/briefView";

const REPO = "o/r";
const CHECKED_TITLE = "Deck-checked title for the next decision";
const UNTRUSTED_URL = "https://untrusted.example/open-me";
const MESSAGE_LABEL = "Message the dispatcher";
const ACTION = "Hold #7 — keep the wording exactly.";

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

function checkedReference(kind: "issue" | "pull_request", number = 7) {
  return {
    type: "reference", field: "reference", kind, claim: `${REPO}#${number}`, repo: REPO, number,
    url: `https://github.com/${REPO}/${kind === "issue" ? "issues" : "pull"}/${number}`,
    result: { status: "checked", title: CHECKED_TITLE, state: "open", verdict: "needs_review", checked_at: COMPOSED_AT, stale: false },
  };
}

function drawShell(views: FleetViews) {
  const openGithubPage = vi.fn(async (_url: string): Promise<string | undefined> => undefined);
  const runtime = { ...fleetRuntime(views), openGithubPage };
  runtime.getSettings = vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: undefined }));
  render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  return { runtime, openGithubPage };
}

function opener(reference: HTMLElement): HTMLElement {
  const target = reference.matches("a[href], button, [role=link], [role=button]")
    ? reference
    : within(reference).queryByRole("link") ?? within(reference).queryByRole("button");
  expect(target, "a deck-checked reference offers an accessible opener").not.toBeNull();
  return target!;
}

function itemViews() {
  const messages = messagesWith([
    { id: "item", component: "Item", reference: "reference", summary: "The fix is waiting for a decision.", recommendation: "Keep it on hold until review finishes.", actions: ["hold"], details: ["detail"] },
    { id: "reference", component: "DeckRef", kind: "issue", repo: REPO, number: 7 },
    { id: "hold", component: "PromptButton", agent: "dispatcher", text: ACTION },
    { id: "detail", component: "Text", text: "ITEM-DETAIL-SENTINEL: the reviewer asked for another pass." },
  ]);
  // Reference, actions and details belong to the Item, not root's children.
  (messages[1] as { updateComponents: { components: { children?: string[] }[] } }).updateComponents.components[0].children = ["item"];
  const views = fleetViews(messages);
  Object.assign(views.dispatchers[0].view!, { catalogVersion: 2 });
  views.dispatchers[0].checkedRefs = { reference: checkedReference("issue") };
  return views;
}

describe("desktop/fleet-view — checked references, Items and message (issue #2616)", () => {
  /// Scenario: click an ordinary page link with an unsupported scheme, a relative address or javascript. The real bridge prevents navigation and the deck visibly explains why nothing opened, while the removed message field is absent.
  it.each(["mailto:person@example.com", "/relative", "javascript:alert(1)"])("desktop/fleet-view/039: a refused page link explains why (%s)", async (url) => {
    const views = htmlPageViews();
    const openWebPage = vi.fn(async (_url: string) => undefined);
    render(<AgentOverview runtime={{ ...fleetRuntime(views), openWebPage }} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const frame = article.querySelector("iframe")!;
    // jsdom does not execute srcdoc: evaluate the exported bridge unchanged
    // in a separate page DOM and deliver its actual messages as this frame.
    const bridgeFrame = document.createElement("iframe");
    document.body.appendChild(bridgeFrame);
    const doc = bridgeFrame.contentDocument!;
    const win = bridgeFrame.contentWindow! as Window & typeof globalThis;
    doc.documentElement.setAttribute("data-fleet-component", "page");
    doc.body.innerHTML = '<a id="refused">Open this address</a>';
    const link = doc.querySelector("a")!;
    link.setAttribute("href", url);
    const parent = { postMessage: (data: unknown) => window.dispatchEvent(new MessageEvent("message", { source: frame.contentWindow, origin: "null", data })) };
    try {
      new Function("document", "window", "parent", "Element", "getComputedStyle", "ResizeObserver", FLEET_PAGE_BRIDGE)(doc, win, parent, win.Element, win.getComputedStyle.bind(win), undefined);
      const click = new win.MouseEvent("click", { bubbles: true, cancelable: true });
      await act(async () => { link.dispatchEvent(click); });
      expect(click.defaultPrevented).toBe(true);
      expect(openWebPage).not.toHaveBeenCalled();
      const refusal = within(article).queryByRole("alert");
      expect(refusal, "the frame must explain a refused ordinary link rather than silently swallow it").not.toBeNull();
      expect(refusal!).toBeVisible();
      expect(refusal!).toHaveTextContent(/Nothing was opened|Not opened/i);
      expect(refusal!).toHaveTextContent(/http|https|scheme|relative|address/i);
      expect(within(article).queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
    } finally { bridgeFrame.remove(); }
  });

  /// Scenario: reopen Brief in the agent pane with a stored version-three agent-designed page, or before its first page arrives. Publishing a new view id replaces the page while preserving the surrounding deck frame and focus on Refresh.
  it.each(["revision", "first page"])("desktop/fleet-view/036: the agent page is sandboxed inside the deck's frame (%s)", (kind) => {
    const views = htmlPageViews();
    const initial = structuredClone(views);
    if (kind === "first page") initial.dispatchers[0].view = null;
    const runtime = fleetRuntime(initial);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree(initial));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const iframe = article.querySelector("iframe");
    if (kind === "revision") {
      expect(iframe, "HtmlPage draws an iframe inside the deck frame").not.toBeNull();
      const sandbox = iframe!.getAttribute("sandbox")!.split(/\s+/);
      expect(sandbox).toContain("allow-scripts");
      expect(sandbox).not.toContain("allow-same-origin");
      expect(iframe!.getAttribute("srcdoc")).toContain("Release train");
      expect(iframe!.getAttribute("srcdoc")).toContain("rebeccapurple");
    }
    const header = within(article).getByTestId("fleet-view-header");
    const refresh = within(article).getByRole("button", { name: "Refresh" });
    expect(header).toBeVisible();
    expect(header.closest("iframe")).toBeNull();
    expect(iframe?.getAttribute("srcdoc") ?? "").not.toContain(MESSAGE_LABEL);
    refresh.focus();
    const surface = article.querySelector(".fleet-surface");
    const dock = article.querySelector(".fleet-dock");
    const newer = structuredClone(views);
    newer.dispatchers[0].view!.revision += 1;
    newer.dispatchers[0].view!.viewId = "fleet-dispatcher-8-new-publication";
    newer.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: HTML_PAGE.replace("Release train", "Release train updated") }]);
    drawn.rerender(tree(newer));
    const updated = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    expect(within(updated).getByRole("button", { name: "Refresh" })).toHaveFocus();
    expect(within(updated).queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
    expect(updated).toBe(article);
    expect(updated.querySelector(".fleet-dock")).toBe(dock);
    // PRD #2737: a later page is merged into the same frame by its bridge (desktop/fleet-view/048), not loaded, so the frame and its document stay.
    if (kind === "revision") {
      expect(updated.querySelector(".fleet-surface")).toBe(surface);
      expect(updated.querySelector("iframe")!.getAttribute("srcdoc")).not.toContain("Release train updated");
    } else {
      expect(updated.querySelector(".fleet-surface")).not.toBe(surface);
      expect(updated.querySelector("iframe")!.getAttribute("srcdoc")).toContain("Release train updated");
    }
    // The frame prepares exact hover text even though jsdom does not execute srcdoc scripts.
    const page = new DOMParser().parseFromString(updated.querySelector("iframe")!.getAttribute("srcdoc")!, "text/html");
    expect(page.querySelector("#hold")!.getAttribute("title")).toBe(HTML_PROMPT);
  });

  /// Scenario: a page posts the button under the pointer, then its surface is replaced or removed and later restored. The dock clears the old Sends to preview, including when a later page reuses the same component id.
  it.each(["replace", "remove"])("desktop/fleet-view/036: replacing a page clears its hover preview (%s)", (kind) => {
    const views = htmlPageViews();
    const runtime = fleetRuntime(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree(views));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const iframe = screen.getByTestId(`fleet-view-dispatcher-${PANE}`).querySelector("iframe")!;
    act(() => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-hover", componentId: "page", kind: "prompt", text: HTML_PROMPT } })); });
    expect(screen.getByTestId("fleet-view-page-hover-page")).toHaveTextContent("Sends to");
    const newer = structuredClone(views);
    newer.dispatchers[0].view!.revision++;
    newer.dispatchers[0].view!.messages = messagesWith(kind === "remove" ? [{ id: "notice", component: "Text", text: "No page for now" }] : [{ id: "page", component: "HtmlPage", html: HTML_PAGE.replace("Release train", "New page") }]);
    drawn.rerender(tree(newer));
    expect(screen.queryByTestId("fleet-view-page-hover-page"), "an old page's preview must disappear on replacement/removal").toBeNull();
    const restored = structuredClone(views);
    restored.dispatchers[0].view!.revision += 2;
    drawn.rerender(tree(restored));
    expect(screen.queryByTestId("fleet-view-page-hover-page"), "a restored page must not inherit the removed page's hover").toBeNull();
  });

  /// Scenario: an untrusted listing supplies an HtmlPage at or over the 128 KiB UTF-8 limit. An oversized page is explained by the frame before HTML parsing, while a page exactly at the byte cap still renders.
  it.each(["exact cap", "over cap"])("desktop/fleet-view/043: HTML byte bounds apply before parsing (%s)", (kind) => {
    const cap = 131072;
    const wrapper = "<p></p>";
    const html = `<p>${"é".repeat(Math.floor((cap - wrapper.length) / 2))}${kind === "exact cap" ? "x" : "é"}</p>`;
    expect(new TextEncoder().encode(html).length).toBe(kind === "exact cap" ? cap : cap + 1);
    const views = htmlPageViews();
    views.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html }]);
    const normalized = normalizeFleetViews(views);
    expect(normalized).not.toBeNull();
    const parse = vi.spyOn(DOMParser.prototype, "parseFromString");
    render(<AgentOverview runtime={fleetRuntime(normalized as unknown as FleetViews)} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    if (kind === "over cap") {
      expect(parse.mock.calls.length, "an oversized UTF-8 page must be refused before DOMParser").toBe(0);
      expect(article.querySelector("iframe")).toBeNull();
      expect(article).toHaveTextContent(/too large|too big|128\s*ki?b|131.?072|size limit/i);
      expect(within(article).queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
    } else {
      expect(parse).toHaveBeenCalledWith(html, "text/html");
      expect(article.querySelector("iframe")).not.toBeNull();
    }
  });

  /// Scenario: open Brief in the agent pane with an issue or PR whose composition supplies a fake title and URL. The deck's checked title appears, and clicking its reference opens that checked GitHub page in the user's browser.
  it.each(["issue", "pull_request"] as const)("desktop/fleet-view/017: %s shows the checked title and opens it in the user's browser", async (kind) => {
    const views = fleetViews(messagesWith([{ id: "reference", component: "DeckRef", kind, repo: REPO, number: 7, title: "DISPATCHER-FAKE-TITLE", url: UNTRUSTED_URL }]));
    const fact = checkedReference(kind);
    views.dispatchers[0].checkedRefs = { reference: fact };
    const { openGithubPage } = drawShell(views);
    const reference = screen.getByTestId("fleet-view-ref-reference");
    expect(reference).toHaveTextContent(CHECKED_TITLE);
    expect(reference).not.toHaveTextContent("DISPATCHER-FAKE-TITLE");
    await act(async () => { fireEvent.click(opener(reference)); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(fact.url));
  });

  /// Scenario: a reference has no check, a pending check, or a failed check, and the view contains URLs in its prose and optional fields. No reference becomes an opener and clicking the prose opens no page.
  it.each(["absent", "pending", "unavailable"])("desktop/fleet-view/018: %s checks and URLs in view text cannot open a page", (status) => {
    const views = fleetViews(messagesWith([
      { id: "reference", component: "DeckRef", kind: "issue", repo: REPO, number: 7, url: UNTRUSTED_URL },
      { id: "prose", component: "Text", text: UNTRUSTED_URL },
    ]));
    if (status !== "absent") views.dispatchers[0].checkedRefs = { reference: { ...checkedReference("issue"), result: { status, reason: "not_found" } } };
    const { openGithubPage } = drawShell(views);
    const external = vi.spyOn(window, "open").mockImplementation(() => null);
    const reference = screen.getByTestId("fleet-view-ref-reference");
    expect(reference.matches("a[href], button, [role=link], [role=button]")).toBe(false);
    expect(within(reference).queryByRole("link")).toBeNull();
    expect(within(reference).queryByRole("button")).toBeNull();
    fireEvent.click(screen.getByText(UNTRUSTED_URL));
    expect(openGithubPage).not.toHaveBeenCalled();
    expect(external).not.toHaveBeenCalled();
    expect(document.querySelector(`a[href="${UNTRUSTED_URL}"]`)).toBeNull();
  });

  /// Scenario: the deck reports main's checked commit while the composition supplies a different URL. Clicking main CI opens the deck-built commit checks page, never the composition's URL.
  it("desktop/fleet-view/019: main CI opens the deck-checked run", async () => {
    const commit = "a".repeat(40);
    const checkedUrl = `https://github.com/${REPO}/commit/${commit}`;
    const views = fleetViews(messagesWith([{ id: "main", component: "DeckRef", kind: "main-ci", repo: REPO, url: UNTRUSTED_URL }]));
    views.dispatchers[0].checkedRefs = { main: { type: "main_ci", repo: REPO, result: { status: "checked", branch: "main", commit, url: checkedUrl, state: "failing", checked_at: COMPOSED_AT, stale: false } } };
    const { openGithubPage } = drawShell(views);
    const reference = screen.getByTestId("fleet-view-ref-main");
    expect(reference).toHaveTextContent("main CI");
    expect(reference).toHaveTextContent("failing");
    await act(async () => { fireEvent.click(opener(reference)); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(checkedUrl));
    expect(openGithubPage).not.toHaveBeenCalledWith(UNTRUSTED_URL);
  });

  /// Scenario: the deck resolves an AgentRef to a live unit. Clicking that reference opens that unit's terminal pane over Fleet.
  it("desktop/fleet-view/020: an AgentRef opens the checked agent", async () => {
    const views = fleetViews(messagesWith([{ id: "unit", component: "AgentRef", agent: "Owned unit must not be listed" }]));
    views.dispatchers[0].checkedRefs = { unit: { type: "agent", agent: "Owned unit must not be listed", agent_id: "fleet-child", pane_id: "pane-fleet-child", status: "working" } };
    drawShell(views);
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-unit"))); });
    expect(screen.getByTestId("agent-pane-overlay")).toHaveTextContent("Owned unit must not be listed");
    expect(screen.getByTestId("terminal-fleet-child")).toBeVisible();
  });

  /// Scenario: Fleet draws an Item's checked reference, summary, recommendation and prompt action, with its details initially hidden. Expanding and collapsing changes the visible detail, and pressing its action sends exactly the text the button shows.
  it("desktop/fleet-view/021: an Item keeps its action beside the decision and details start collapsed", async () => {
    const runtime = fleetRuntime(itemViews());
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const dispatcher = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    expect(within(dispatcher).getByText(CHECKED_TITLE)).toBeVisible();
    expect(within(dispatcher).getByText("The fix is waiting for a decision.")).toBeVisible();
    expect(within(dispatcher).getByText("Keep it on hold until review finishes.")).toBeVisible();
    const detailText = "ITEM-DETAIL-SENTINEL: the reviewer asked for another pass.";
    const initiallyHidden = within(dispatcher).queryByText(detailText);
    if (initiallyHidden) expect(initiallyHidden).not.toBeVisible();
    const toggle = within(dispatcher).getByRole("button", { name: /details/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);
    expect(within(dispatcher).getByText(detailText)).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(toggle);
    const collapsed = within(dispatcher).queryByText(detailText);
    if (collapsed) expect(collapsed).not.toBeVisible();
    const button = within(dispatcher).getByRole("button", { name: ACTION });
    const shown = button.textContent;
    await act(async () => { fireEvent.click(button); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetControl).toHaveBeenCalledWith({ dispatcherPaneId: PANE, revision: 7, viewId: VIEW_ID, sourceComponentId: "hold", text: shown, values: {}, requestId: expect.any(String) });
  });

});

/** Gives `el` a scroll geometry jsdom has none of, and records every write to its `scrollTop`. */
function geometry(el: HTMLElement, { top, height, content = height, overflowY }: { top: number; height: number; content?: number; overflowY?: string }) {
  const writes: number[] = [];
  let at = 0;
  if (overflowY !== undefined) el.style.overflowY = overflowY;
  Object.defineProperties(el, {
    scrollTop: { configurable: true, get: () => at, set: (value: number) => { at = value; writes.push(value); } },
    scrollHeight: { configurable: true, get: () => content },
    clientHeight: { configurable: true, get: () => height },
    getBoundingClientRect: { configurable: true, value: () => ({ top, bottom: top + height, left: 0, right: 800, width: 800, height, x: 0, y: top, toJSON: () => ({}) }) },
  });
  return { writes, set: (value: number) => { at = value; } };
}

function postScroll(iframe: HTMLIFrameElement, top: number) {
  act(() => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-scroll", componentId: "page", top } })); });
}

describe("desktop/fleet-view — a page's section links scroll only the dashboard's region (PR #2759 review)", () => {
  function twoPages() {
    const views = htmlPageViews();
    views.dispatchers.push({ ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "second-page-pane", agentId: "second-page", name: "Second dispatcher" });
    render(<AgentOverview runtime={fleetRuntime(views)} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const region = document.querySelector<HTMLElement>(".agent-brief")!;
    const first = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const windowScrolls = [vi.spyOn(window, "scrollBy").mockImplementation(() => undefined), vi.spyOn(window, "scrollTo").mockImplementation(() => undefined)];
    return { region, first, frames: [first.querySelector("iframe")!] as const, windowScrolls };
  }

  /// Scenario: a page's link to one of its sections reports where the section is, while the dashboard's region has nothing to scroll and a nearer box around the frame could. Nothing scrolls: not that box, not the region, and never the window.
  it("desktop/fleet-view/044: a region with nothing to scroll is not scrolled, and neither is the window", () => {
    const { region, first, frames: [frame], windowScrolls } = twoPages();
    expect(region, "the Fleet view is drawn in the dashboard's scroll region").toContainElement(frame);
    const shared = geometry(region, { top: 100, height: 600 });
    const nearer = geometry(first, { top: 100, height: 400, content: 2000, overflowY: "auto" });
    geometry(frame, { top: 160, height: 1200 });
    postScroll(frame, 450);
    expect(shared.writes, "a region that does not overflow is not scrolled").toEqual([]);
    expect(nearer.writes, "only the dashboard's region may scroll, never another box around the frame").toEqual([]);
    for (const spy of windowScrolls) expect(spy, "a page's link never scrolls the window").not.toHaveBeenCalled();
  });

  /// Scenario: follow a section link in one agent's Brief, then visit another agent. Only the active Brief's scroll region moves, jumps stay capped at its frame height, and a late scroll from the previous agent changes neither Brief nor the window.
  it("desktop/fleet-view/044: section jumps stay inside their agent's Brief across navigation", () => {
    const { region, first, frames: [frame], windowScrolls } = twoPages();
    const shared = geometry(region, { top: 100, height: 600, content: 5000 });
    const nearer = geometry(first, { top: 400, height: 400, content: 2000, overflowY: "auto" });
    const oldWindow = frame.contentWindow!;
    const oldScrolls = [vi.spyOn(oldWindow, "scrollTo").mockImplementation(() => undefined), vi.spyOn(oldWindow, "scrollBy").mockImplementation(() => undefined)];
    geometry(frame, { top: 700, height: 1200 });
    shared.set(300);
    postScroll(frame, 450);
    expect(shared.writes, "the region scrolls by where the frame is plus the section's place in it").toEqual([300 + 700 + 450 - 100]);
    shared.set(300);
    postScroll(frame, 1e9);
    expect(shared.writes.at(-1), "a jump never goes past the frame's own height").toBe(300 + 700 + 1200 - 100);
    expect(nearer.writes, "a box nearer the frame is not the region").toEqual([]);
    const firstWrites = [...shared.writes];
    visitBrief("Second dispatcher");
    const second = screen.getByTestId("fleet-view-dispatcher-second-page-pane");
    const secondRegion = geometry(document.querySelector<HTMLElement>(".agent-brief")!, { top: 50, height: 600, content: 4000 });
    const secondArticle = geometry(second, { top: 100, height: 400, content: 3000, overflowY: "auto" });
    const other = second.querySelector("iframe")!;
    const secondFrame = geometry(other, { top: 250, height: 1200 });
    act(() => { window.dispatchEvent(new MessageEvent("message", { source: oldWindow, origin: "null", data: { type: "dot-agent-deck:fleet-scroll", componentId: "page", top: 450 } })); });
    expect(secondRegion.writes, "a late message from the first agent cannot scroll the second").toEqual([]);
    postScroll(other, 350);
    expect(secondRegion.writes).toEqual([250 + 350 - 50]);
    expect(shared.writes, "the first agent's region stays where it was").toEqual(firstWrites);
    expect(secondArticle.writes).toEqual([]);
    expect(secondFrame.writes).toEqual([]);
    for (const spy of [...oldScrolls, ...windowScrolls]) expect(spy).not.toHaveBeenCalled();
  });
});

describe("desktop/fleet-view — a long page prompt is read whole before a press (PR #2759 review)", () => {
  const LONG = Array.from({ length: 25 }, (_, line) => `Line ${line + 1} of a long instruction — keep café and \`main\`.`).join("\n");

  function pagePreview(views = htmlPageViews()) {
    const runtime = fleetRuntime(views);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const iframe = screen.getByTestId(`fleet-view-dispatcher-${PANE}`).querySelector("iframe")!;
    const post = (data: Record<string, unknown>) => act(() => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { componentId: "page", ...data } })); });
    return {
      runtime,
      iframe,
      press: async (text: string) => { await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: iframe.contentWindow, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", actionId: "long", kind: "prompt", text } })); }); },
      hover: (text = LONG) => post({ type: "dot-agent-deck:fleet-hover", kind: "prompt", text, top: 300, bottom: 330 }),
      leave: () => post({ type: "dot-agent-deck:fleet-hover", kind: "none" }),
      pageDown: (by: 1 | -1) => post({ type: "dot-agent-deck:fleet-preview-scroll", by }),
      preview: () => screen.queryByTestId("fleet-view-page-hover-page"),
    };
  }

  /// Scenario: a page button that sends a prompt of twenty-five lines is pointed at. Its Sends to preview holds the whole prompt, every line of it, exactly as the button sends it.
  it("desktop/fleet-view/047: a prompt of more than twenty lines is in the preview whole", () => {
    const page = pagePreview();
    page.hover();
    const text = page.preview()!.querySelector(".fleet-delivery-text")!;
    expect(text.textContent, "the preview holds the exact, whole prompt").toBe(LONG);
    expect(text.textContent!.split("\n")).toHaveLength(25);
  });

  /// Scenario: point at a page button with a long prompt, then move the pointer off the page and onto its preview. The preview stays through the grace period and for as long as the pointer is on it, so it can be scrolled, and goes once the pointer leaves it; a pointer that leaves the page for anywhere else lets it go after the grace period.
  it("desktop/fleet-view/047: the preview survives the pointer moving from the page into it", () => {
    const page = pagePreview();
    vi.useFakeTimers();
    try {
      page.hover();
      page.leave();
      expect(page.preview(), "leaving the page does not drop the preview at once").not.toBeNull();
      fireEvent.mouseEnter(page.preview()!);
      act(() => { vi.advanceTimersByTime(5000); });
      expect(page.preview(), "the preview stays while the pointer is on it").not.toBeNull();
      expect(page.preview()!.querySelector(".fleet-delivery-text")!.textContent).toBe(LONG);
      fireEvent.mouseLeave(page.preview()!);
      expect(page.preview(), "leaving the preview lets it go").toBeNull();
      page.hover();
      page.leave();
      act(() => { vi.advanceTimersByTime(1000); });
      expect(page.preview(), "a pointer that went elsewhere lets the preview go after the grace period").toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  /// Scenario: tab to a page button whose prompt is longer than its preview's room and press Page Down, then Page Up. The frame tells the page the preview has more than it shows, the preview says how to read the rest, and each key scrolls the preview by most of what it shows.
  it("desktop/fleet-view/047: Page Down on the focused button reaches the rest of the text", () => {
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) { return this.classList.contains("fleet-page-hover") ? 1000 : 0; });
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) { return this.classList.contains("fleet-page-hover") ? 200 : 0; });
    const page = pagePreview();
    const told = vi.spyOn(page.iframe.contentWindow!, "postMessage").mockImplementation(() => undefined);
    page.hover();
    const preview = page.preview()!;
    expect(told, "the page is told its focused button's preview has more than it shows").toHaveBeenLastCalledWith({ type: "dot-agent-deck:fleet-preview", scrollable: true }, "*");
    expect(within(preview).getByTestId("fleet-view-page-hover-more-page")).toHaveTextContent(/Page Down/);
    expect(preview.scrollTop).toBe(0);
    page.pageDown(1);
    expect(preview.scrollTop, "Page Down scrolls the preview by most of what it shows").toBe(180);
    page.pageDown(-1);
    expect(preview.scrollTop, "Page Up scrolls it back").toBe(0);
  });

  /// Scenario: tab to a page button whose prompt is longer than its preview's room, where the preview's sticky "Longer than this box" hint covers the foot of what it shows, and press Page Down. Each step moves the text by what shows above the hint less about a line, so every line is seen above the hint before it scrolls away.
  it("desktop/fleet-view/047: Page Down never moves a line past the hint unseen", () => {
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) { return this.classList.contains("fleet-page-hover") ? 1000 : 0; });
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) { return this.classList.contains("fleet-page-hover") ? 200 : 0; });
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) { return this.classList.contains("fleet-page-hover-more") ? 60 : 0; });
    const page = pagePreview();
    vi.spyOn(page.iframe.contentWindow!, "postMessage").mockImplementation(() => undefined);
    page.hover();
    const preview = page.preview()!;
    page.pageDown(1);
    expect(preview.scrollTop, "a step is what shows above the 60px hint, less a line read again").toBe(200 - 60 - 20);
    expect(preview.scrollTop, "no text passes behind the hint unseen").toBeLessThan(200 - 60);
    page.pageDown(1);
    expect(preview.scrollTop).toBe(2 * (200 - 60 - 20));
  });

  /// Scenario: point at a page button while its preview is open, then a receipt grows the dock, moving its top. The preview is placed again from the dock's new size, as it is on a scroll or a resize of the window, so it stays clear of the button it describes.
  it("desktop/fleet-view/047: the preview is placed again when the dock changes size", () => {
    const observers: { callback: ResizeObserverCallback; targets: Element[] }[] = [];
    class RecordingObserver {
      readonly targets: Element[] = [];
      constructor(readonly callback: ResizeObserverCallback) { observers.push(this); }
      observe(target: Element) { this.targets.push(target); }
      unobserve() {}
      disconnect() { this.targets.length = 0; }
      takeRecords() { return []; }
    }
    /* The setup's stand-in is writable but not configurable: replaced by assignment, and put back after. */
    const stand = globalThis.ResizeObserver;
    globalThis.ResizeObserver = window.ResizeObserver = RecordingObserver as unknown as typeof ResizeObserver;
    try {
      const page = pagePreview();
      vi.spyOn(page.iframe.contentWindow!, "postMessage").mockImplementation(() => undefined);
      page.hover();
      const preview = page.preview()!;
      const dock = preview.parentElement!;
      const watching = observers.filter((observer) => observer.targets.includes(dock));
      expect(watching, "the open preview watches the dock's size").toHaveLength(1);
      const before = preview.style.top;
      const real = Element.prototype.getBoundingClientRect;
      vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) { return this === dock ? new DOMRect(0, 500, 800, 200) : real.call(this); });
      act(() => { watching[0].callback([], watching[0] as unknown as ResizeObserver); });
      expect(preview.style.top, "a dock whose top moved places the preview again").not.toBe(before);
      expect(preview.style.top, "below its button, within the dock that moved").toBe("8px");
    } finally {
      globalThis.ResizeObserver = window.ResizeObserver = stand;
    }
  });

  /// Scenario: a page button's prompt is 4001 characters, one more than a press may send, and another's is exactly 4000 characters of emoji. The preview shows the longer prompt whole, with no ellipsis; pressing it sends nothing and the dock says why; the 4000-character prompt is sent.
  it("desktop/fleet-view/047: a prompt just over the press limit is shown whole and refused before it is sent", async () => {
    const over = `${"a".repeat(3999)}bc`;
    const exact = "😀".repeat(4000);
    const views = htmlPageViews();
    views.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: `<button id="long" data-fleet-prompt="${over}">Long</button><button data-fleet-prompt="${exact}">Emoji</button>` }]);
    const page = pagePreview(views);
    page.hover(over);
    expect(page.preview()!.querySelector(".fleet-delivery-text")!.textContent, "the preview holds the whole prompt, never an ellipsis").toBe(over);
    await page.press(over);
    expect(page.runtime.sendFleetControl, "the daemon refuses a press over the limit, so the frame sends nothing").not.toHaveBeenCalled();
    expect(screen.getByTestId("fleet-view-page-refused-page")).toHaveTextContent("longer than 4000 characters");
    await page.press(exact);
    expect(screen.queryByTestId("fleet-view-page-refused-page"), "a new press clears the refusal").toBeNull();
    expect(page.runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(page.runtime.sendFleetControl).toHaveBeenCalledWith(expect.objectContaining({ sourceComponentId: "page", text: exact }));
  });

  /// Scenario: a page has a button whose prompt is 9000 characters, more than the frame reads from a page, and a link button whose address is as long; both are clicked through the deck's real page bridge. Neither is sent nor opened, and the dock says why for each instead of doing nothing.
  it("desktop/fleet-view/047: a press longer than the frame reads from a page is refused with a reason", async () => {
    const views = htmlPageViews();
    const openWebPage = vi.fn(async (_url: string) => undefined);
    const runtime = { ...fleetRuntime(views), openWebPage };
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const frame = article.querySelector("iframe")!;
    /* jsdom does not run srcdoc: the exported bridge runs unchanged in a page DOM of its own, and its messages arrive as this frame's. */
    const bridgeFrame = document.createElement("iframe");
    document.body.appendChild(bridgeFrame);
    const doc = bridgeFrame.contentDocument!;
    const win = bridgeFrame.contentWindow! as Window & typeof globalThis;
    doc.documentElement.setAttribute("data-fleet-component", "page");
    doc.body.innerHTML = '<button id="huge">Huge</button><button id="far">Far</button>';
    const prompt = "a".repeat(9000);
    doc.getElementById("huge")!.setAttribute("data-fleet-prompt", prompt);
    doc.getElementById("far")!.setAttribute("data-fleet-open", `https://example.com/${"b".repeat(9000)}`);
    const parent = { postMessage: (data: unknown) => window.dispatchEvent(new MessageEvent("message", { source: frame.contentWindow, origin: "null", data })) };
    try {
      new Function("document", "window", "parent", "Element", "getComputedStyle", "ResizeObserver", FLEET_PAGE_BRIDGE)(doc, win, parent, win.Element, win.getComputedStyle.bind(win), undefined);
      await act(async () => { doc.getElementById("huge")!.dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true })); });
      expect(runtime.sendFleetControl, "nothing of an over-long prompt is sent").not.toHaveBeenCalled();
      expect(screen.getByTestId("fleet-view-page-refused-page"), "the press says why nothing was sent").toHaveTextContent("longer than 4000 characters");
      await act(async () => { doc.getElementById("far")!.dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true })); });
      expect(openWebPage, "nothing of an over-long address is opened").not.toHaveBeenCalled();
      expect(within(article).getByTestId("fleet-view-page-open-page"), "the press says why nothing was opened").toHaveTextContent(/Nothing was opened.*longer than 8192 characters/);
      expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    } finally { bridgeFrame.remove(); }
  });
});
