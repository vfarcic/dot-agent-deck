import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { DEFAULT_DESKTOP_SETTINGS, FleetControlUnanswered, normalizeFleetViews } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { PrBrowserHostContext, type PrBrowserHost } from "../lib/prBrowser";
import { FLEET_PAGE_BRIDGE } from "../lib/fleetPage";
import { COMPOSED_AT, DECK, HTML_PAGE, HTML_PROMPT, PANE, SENT_AT, VIEW_ID, clockAt, fleetRuntime, fleetViews, htmlPageViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "../App";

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

function browserHost() {
  return {
    available: true, open: vi.fn(async () => undefined), setBounds: vi.fn(async () => undefined),
    setVisible: vi.fn(async () => undefined), back: vi.fn(async () => undefined),
    openExternal: vi.fn(async () => undefined), close: vi.fn(async () => undefined), signOut: vi.fn(async () => undefined),
    onClosed: vi.fn(() => () => undefined),
  } satisfies PrBrowserHost;
}

function drawShell(views: FleetViews) {
  const runtime = fleetRuntime(views);
  runtime.getSettings = vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: undefined }));
  const host = browserHost();
  render(<PrBrowserHostContext.Provider value={host}><DeckShell runtime={runtime} initialView={{ kind: "overview" }} /></PrBrowserHostContext.Provider>);
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return { runtime, host };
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
  /// Scenario: click an ordinary page link with an unsupported scheme, a relative address or javascript. The real bridge prevents navigation and the deck visibly explains why nothing opened, while the message field remains usable.
  it.each(["mailto:person@example.com", "/relative", "javascript:alert(1)"])("desktop/fleet-view/039: a refused page link explains why (%s)", async (url) => {
    const views = htmlPageViews();
    const openWebPage = vi.fn(async (_url: string) => undefined);
    render(<AgentOverview runtime={{ ...fleetRuntime(views), openWebPage }} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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
      expect(within(article).getByRole("textbox", { name: MESSAGE_LABEL })).toBeEnabled();
    } finally { bridgeFrame.remove(); }
  });

  /// Scenario: reopen Fleet with a stored version-three agent-designed page, or before its first page arrives. Publishing a new view id replaces the page while preserving the message field's DOM node, focus, selection and half-written draft.
  it.each(["revision", "first page"])("desktop/fleet-view/036: the agent page is sandboxed inside the deck's frame (%s)", (kind) => {
    const views = htmlPageViews();
    const initial = structuredClone(views);
    if (kind === "first page") initial.dispatchers[0].view = null;
    const runtime = fleetRuntime(initial);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree(initial));
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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
    const message = within(article).getByRole("textbox", { name: MESSAGE_LABEL });
    expect(header).toBeVisible();
    expect(message).toBeEnabled();
    expect(header.closest("iframe")).toBeNull();
    expect(message.closest(".fleet-surface")).toBeNull();
    expect(iframe?.getAttribute("srcdoc") ?? "").not.toContain(MESSAGE_LABEL);
    fireEvent.change(message, { target: { value: "A half-written instruction" } });
    const textarea = message as HTMLTextAreaElement;
    textarea.focus();
    textarea.setSelectionRange(2, 12, "backward");
    const surface = article.querySelector(".fleet-surface");
    const dock = article.querySelector(".fleet-dock");
    const newer = structuredClone(views);
    newer.dispatchers[0].view!.revision += 1;
    newer.dispatchers[0].view!.viewId = "fleet-dispatcher-8-new-publication";
    newer.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: HTML_PAGE.replace("Release train", "Release train updated") }]);
    drawn.rerender(tree(newer));
    const updated = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = within(updated).getByRole("textbox", { name: MESSAGE_LABEL });
    expect(field, "publishing a view must keep the same textarea DOM node").toBe(message);
    expect(field).toHaveFocus();
    expect([textarea.selectionStart, textarea.selectionEnd, textarea.selectionDirection]).toEqual([2, 12, "backward"]);
    expect(field).toHaveValue("A half-written instruction");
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
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    if (kind === "over cap") {
      expect(parse.mock.calls.length, "an oversized UTF-8 page must be refused before DOMParser").toBe(0);
      expect(article.querySelector("iframe")).toBeNull();
      expect(article).toHaveTextContent(/too large|too big|128\s*ki?b|131.?072|size limit/i);
      expect(within(article).getByRole("textbox", { name: MESSAGE_LABEL })).toBeEnabled();
    } else {
      expect(parse).toHaveBeenCalledWith(html, "text/html");
      expect(article.querySelector("iframe")).not.toBeNull();
    }
  });

  /// Scenario: type a Fleet message and press Enter, Shift+Enter, an IME confirmation Enter (including WebKit's keyCode 229 and compositionend-before-keydown order), or Enter with a blank draft. IME confirmations preserve the draft; a subsequent ordinary Enter sends once, and Shift+Enter allows a newline.
  it.each(["send", "newline", "composing", "keyCode 229", "compositionend", "blank"] as const)("desktop/fleet-view/037: message keyboard case %s", async (kind) => {
    const views = htmlPageViews();
    const runtime = Object.assign(fleetRuntime(views), {
      sendFleetViewMessage: vi.fn(async (_request: { text: string }) => ({ messageId: "t-keyboard" })),
    });
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = within(article).getByRole("textbox", { name: MESSAGE_LABEL });
    const text = kind === "blank" ? " \n\t " : "Tell the dispatcher exactly this — café";
    fireEvent.change(field, { target: { value: text } });
    if (kind === "compositionend") {
      fireEvent.compositionStart(field);
      fireEvent.compositionEnd(field, { data: "café" });
    }
    const key = new KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true, shiftKey: kind === "newline", isComposing: kind === "composing", keyCode: kind === "keyCode 229" ? 229 : 13 });
    await act(async () => { field.dispatchEvent(key); });
    if (kind === "send") {
      expect(key.defaultPrevented, "Enter must suppress the textarea's default newline").toBe(true);
      expect(runtime.sendFleetViewMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ dispatcherPaneId: PANE, text }));
      expect(field).toHaveValue("");
    } else {
      expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
      if (kind === "newline") {
        // jsdom dispatches keys but does not insert native textarea text.
        expect(key.defaultPrevented).toBe(false);
        fireEvent.change(field, { target: { value: `${text}\n` } });
        expect(field).toHaveValue(`${text}\n`);
      } else expect(field).toHaveValue(text);
      if (kind === "keyCode 229" || kind === "compositionend") {
        // A later physical Enter must remain available after IME confirmation.
        fireEvent.keyUp(field, { key: "Enter", code: "Enter", keyCode: 13 });
        await act(async () => { fireEvent.keyDown(field, { key: "Enter", code: "Enter", keyCode: 13, isComposing: false }); });
        expect(runtime.sendFleetViewMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text }));
        expect(field).toHaveValue("");
      }
    }
    const hint = `${field.getAttribute("placeholder") ?? ""} ${article.textContent}`;
    expect(hint).toMatch(/Enter[^.]*send/i);
    expect(hint).toMatch(/Shift\s*\+\s*Enter[^.]*line/i);
  });

  /// Scenario: an input method's composition ends, and the user types another key, or leaves the field and comes back, before pressing Enter. That Enter is the user's own, not the composition's confirmation, so it sends the message once.
  it.each(["another key", "blur"] as const)("desktop/fleet-view/037: Enter after a composition ended and %s sends", async (between) => {
    const runtime = Object.assign(fleetRuntime(htmlPageViews()), {
      sendFleetViewMessage: vi.fn(async (_request: { text: string }) => ({ messageId: "t-keyboard" })),
    });
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const field = within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByRole("textbox", { name: MESSAGE_LABEL });
    const text = "Composed café, then a full stop.";
    fireEvent.change(field, { target: { value: text } });
    fireEvent.compositionStart(field);
    fireEvent.compositionEnd(field, { data: "café" });
    if (between === "another key") fireEvent.keyDown(field, { key: ".", code: "Period", keyCode: 190 });
    else { fireEvent.blur(field); fireEvent.focus(field); }
    const key = new KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true, keyCode: 13 });
    await act(async () => { field.dispatchEvent(key); });
    expect(key.defaultPrevented).toBe(true);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ dispatcherPaneId: PANE, text }));
    expect(field).toHaveValue("");
  });

  /// Scenario: open Fleet with an issue or PR whose composition supplies a fake title and URL. The deck's checked title appears, and clicking its reference opens that checked GitHub page in the app's browser.
  it.each(["issue", "pull_request"] as const)("desktop/fleet-view/017: %s shows the checked title and opens the in-app browser", async (kind) => {
    const views = fleetViews(messagesWith([{ id: "reference", component: "DeckRef", kind, repo: REPO, number: 7, title: "DISPATCHER-FAKE-TITLE", url: UNTRUSTED_URL }]));
    const fact = checkedReference(kind);
    views.dispatchers[0].checkedRefs = { reference: fact };
    const { host } = drawShell(views);
    const reference = screen.getByTestId("fleet-view-ref-reference");
    expect(reference).toHaveTextContent(CHECKED_TITLE);
    expect(reference).not.toHaveTextContent("DISPATCHER-FAKE-TITLE");
    await act(async () => { fireEvent.click(opener(reference)); });
    expect(screen.getByTestId("pr-browser")).toHaveAccessibleName(new RegExp(`${kind === "issue" ? "Issue" : "Pull request"} #7`));
    await waitFor(() => expect(host.open).toHaveBeenCalledWith(fact.url, expect.any(Object)));
    expect(host.openExternal).not.toHaveBeenCalled();
  });

  /// Scenario: a reference has no check, a pending check, or a failed check, and the view contains URLs in its prose and optional fields. No reference becomes an opener and clicking the prose opens no page.
  it.each(["absent", "pending", "unavailable"])("desktop/fleet-view/018: %s checks and URLs in view text cannot open a page", (status) => {
    const views = fleetViews(messagesWith([
      { id: "reference", component: "DeckRef", kind: "issue", repo: REPO, number: 7, url: UNTRUSTED_URL },
      { id: "prose", component: "Text", text: UNTRUSTED_URL },
    ]));
    if (status !== "absent") views.dispatchers[0].checkedRefs = { reference: { ...checkedReference("issue"), result: { status, reason: "not_found" } } };
    const { host } = drawShell(views);
    const external = vi.spyOn(window, "open").mockImplementation(() => null);
    const reference = screen.getByTestId("fleet-view-ref-reference");
    expect(reference.matches("a[href], button, [role=link], [role=button]")).toBe(false);
    expect(within(reference).queryByRole("link")).toBeNull();
    expect(within(reference).queryByRole("button")).toBeNull();
    fireEvent.click(screen.getByText(UNTRUSTED_URL));
    expect(screen.queryByTestId("pr-browser")).toBeNull();
    expect(host.open).not.toHaveBeenCalled();
    expect(external).not.toHaveBeenCalled();
    expect(document.querySelector(`a[href="${UNTRUSTED_URL}"]`)).toBeNull();
  });

  /// Scenario: the deck reports main's checked commit while the composition supplies a different URL. Clicking main CI opens the deck-built commit checks page, never the composition's URL.
  it("desktop/fleet-view/019: main CI opens the deck-checked run", async () => {
    const commit = "a".repeat(40);
    const checkedUrl = `https://github.com/${REPO}/commit/${commit}`;
    const views = fleetViews(messagesWith([{ id: "main", component: "DeckRef", kind: "main-ci", repo: REPO, url: UNTRUSTED_URL }]));
    views.dispatchers[0].checkedRefs = { main: { type: "main_ci", repo: REPO, result: { status: "checked", branch: "main", commit, url: checkedUrl, state: "failing", checked_at: COMPOSED_AT, stale: false } } };
    const { host } = drawShell(views);
    const reference = screen.getByTestId("fleet-view-ref-main");
    expect(reference).toHaveTextContent("main CI");
    expect(reference).toHaveTextContent("failing");
    await act(async () => { fireEvent.click(opener(reference)); });
    await waitFor(() => expect(host.open).toHaveBeenCalledWith(checkedUrl, expect.any(Object)));
    expect(host.open).not.toHaveBeenCalledWith(UNTRUSTED_URL, expect.anything());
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
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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

  /// Scenario: two dispatchers have an empty composition or no composition. Each still has the deck's message field outside the composed surface, and whitespace leaves its Send button disabled.
  it("desktop/fleet-view/022: message exists outside every composition and refuses empty text", () => {
    const views = fleetViews(messagesWith([]));
    views.dispatchers.push({ ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "second-dispatcher", agentId: "second", name: "Second dispatcher", view: null });
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async () => ({ messageId: "m-message" })) };
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    for (const article of screen.getAllByTestId(/^fleet-view-dispatcher-/)) {
      const field = within(article).getByRole("textbox", { name: MESSAGE_LABEL });
      expect(field.closest(".fleet-surface")).toBeNull();
      const send = within(article).getByRole("button", { name: "Send" });
      expect(send).toBeDisabled();
      fireEvent.change(field, { target: { value: " \n\t " } });
      expect(send).toBeDisabled();
      fireEvent.click(send);
    }
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
  });

  /// Scenario: send exact text from each of two dispatchers' fields and observe queued then delivered receipts. Each send clears its field without locking it; the receipt survives same-revision listings and disappears only when that dispatcher's revision advances.
  it("desktop/fleet-view/023: messages target each dispatcher, keep fields usable and retain receipts until a new revision", async () => {
    const views = fleetViews(messagesWith([]));
    const second = { ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "second-dispatcher", agentId: "second", name: "Second dispatcher" };
    views.dispatchers.push(second);
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { dispatcherPaneId: string; text: string; requestId: string }) => ({ messageId: "m-message" })) };
    const draw = (current = runtime) => <AgentOverview runtime={current} onNavigate={() => undefined} />;
    const view = render(draw());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    expect(screen.getAllByRole("textbox", { name: MESSAGE_LABEL })).toHaveLength(2);
    const article = screen.getByTestId("fleet-view-dispatcher-second-dispatcher");
    const field = () => within(screen.getByTestId("fleet-view-dispatcher-second-dispatcher")).getByRole("textbox", { name: MESSAGE_LABEL });
    const text = "  Show the checked title — keep\nmy punctuation.  ";
    fireEvent.change(within(article).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: text } });
    await act(async () => { fireEvent.click(within(article).getByRole("button", { name: "Send" })); });
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledWith({ dispatcherPaneId: "second-dispatcher", expectedAgentId: "second", text, requestId: expect.any(String) });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(field()).toHaveValue("");
    expect(field()).toBeEnabled();
    fireEvent.change(field(), { target: { value: "Another instruction immediately." } });
    expect(within(article).getByRole("button", { name: "Send" })).toBeEnabled();
    await act(async () => { fireEvent.click(within(article).getByRole("button", { name: "Send" })); });
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
    expect(runtime.sendFleetViewMessage.mock.calls[1][0]).toEqual({ dispatcherPaneId: "second-dispatcher", expectedAgentId: "second", text: "Another instruction immediately.", requestId: expect.any(String) });
    expect(runtime.sendFleetViewMessage.mock.calls[1][0].requestId).not.toBe(runtime.sendFleetViewMessage.mock.calls[0][0].requestId);
    expect(field()).toHaveValue("");

    const firstArticle = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    fireEvent.change(within(firstArticle).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: "Tell the first dispatcher." } });
    await act(async () => { fireEvent.click(within(firstArticle).getByRole("button", { name: "Send" })); });
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(3);
    expect(runtime.sendFleetViewMessage.mock.calls[2][0]).toEqual({ dispatcherPaneId: PANE, expectedAgentId: "fleet-dispatcher", text: "Tell the first dispatcher.", requestId: expect.any(String) });
    const request = runtime.sendFleetViewMessage.mock.calls[1][0];
    expect(request.requestId.length).toBeGreaterThan(0);
    const next = structuredClone(views);
    next.dispatchers[1].deliveries = [{ requestId: request.requestId, sourceComponentId: "fleet-view-message", text: request.text, sentAt: SENT_AT, state: "queued" }];
    view.rerender(draw({ ...runtime, fleetViews: { [DECK]: structuredClone(next) } }));
    const receipt = within(screen.getByTestId("fleet-view-dispatcher-second-dispatcher")).getByRole("status");
    expect(receipt).toHaveTextContent(/queued/i);
    expect(receipt).toHaveTextContent(`Sent ${clockAt(SENT_AT)}`);
    next.dispatchers[1].deliveries[0].state = "delivered";
    view.rerender(draw({ ...runtime, fleetViews: { [DECK]: structuredClone(next) } }));
    const deliveredReceipt = () => within(screen.getByTestId("fleet-view-dispatcher-second-dispatcher")).getByRole("status");
    expect(deliveredReceipt()).toHaveTextContent(`Sent ${clockAt(SENT_AT)} · delivered`);
    // An unrelated dispatcher's revision cannot clear this receipt.
    next.dispatchers[0].view!.revision += 1;
    view.rerender(draw({ ...runtime, fleetViews: { [DECK]: structuredClone(next) } }));
    expect(deliveredReceipt()).toHaveTextContent(`Sent ${clockAt(SENT_AT)} · delivered`);
    next.dispatchers[1].view!.revision += 1;
    view.rerender(draw({ ...runtime, fleetViews: { [DECK]: structuredClone(next) } }));
    expect(within(screen.getByTestId("fleet-view-dispatcher-second-dispatcher")).queryByRole("status")).toBeNull();
    expect(field()).toBeEnabled();

  });

  /// Scenario: send a message from the field listed by one daemon process. The request carries that held incarnation even if the current connection has already moved to a successor process.
  it("desktop/fleet-view/023: sending retains the incarnation that listed the dispatcher", async () => {
    const views = fleetViews(messagesWith([]));
    Object.assign(views, { incarnation: "listed-process" });
    Object.assign(views.dispatchers[0], { incarnation: "listed-process" });
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string }) => ({ messageId: "m-bound" })) };
    runtime.snapshot.connection.incarnation = "replacement-process";
    runtime.snapshot.agents.forEach((agent) => { agent.incarnation = "replacement-process"; });
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    fireEvent.change(within(article).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: "Only for the listed dispatcher." } });
    await act(async () => { fireEvent.click(within(article).getByRole("button", { name: "Send" })); });
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledWith(expect.objectContaining({ incarnation: "listed-process", expectedAgentId: "fleet-dispatcher" }));
  });

  /// Scenario: leave a draft, or a failed message awaiting Restore message, then drop and re-add the listing, optionally leaving and returning to the Dashboard. The same daemon keeps its message state across a real overview unmount, while a successor reusing the same deck, pane and agent id starts with an empty field and no old Restore message.
  it.each((["draft", "recovery"] as const).flatMap((state) => [false, true].map((navigate) => ({ state, navigate }))))("desktop/fleet-view/023: a replacement daemon cannot inherit the old dispatcher's $state (Dashboard navigation: $navigate)", async ({ state, navigate }) => {
    const views = fleetViews(messagesWith([]));
    views.dispatchers[0].agentId = "1";
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-old-process" })) };
    const tree = (current: FleetViews, incarnation: string) => {
      const listed = structuredClone(current);
      Object.assign(listed, { incarnation });
      listed.dispatchers.forEach((row) => Object.assign(row, { incarnation }));
      const snapshot = { ...runtime.snapshot, connection: { ...runtime.snapshot.connection, incarnation }, agents: runtime.snapshot.agents.map((agent, at) => ({ ...agent, id: at === 0 ? "1" : agent.id, incarnation })) };
      return <AgentOverview runtime={{ ...runtime, snapshot, fleet: [snapshot], fleetViews: { [DECK]: listed } }} onNavigate={() => undefined} />;
    };
    const drawn = render(tree(views, "process-a"));
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const draft = "Private draft for the original dispatcher.";
    if (state === "recovery") {
      fireEvent.change(field(), { target: { value: "Original dispatcher's failed message." } });
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    }
    fireEvent.change(field(), { target: { value: draft } });
    if (state === "recovery") {
      const request = runtime.sendFleetViewMessage.mock.calls[0][0];
      views.dispatchers[0].deliveries = [{ ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, state: "not_delivered" }];
      drawn.rerender(tree(views, "process-a"));
      expect(within(article()).getByRole("button", { name: "Restore message" })).toBeEnabled();
    }
    const absent = { ...views, dispatchers: [] };
    drawn.rerender(tree(absent, "process-a"));
    expect(screen.queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
    if (navigate) drawn.rerender(<div>Deck surface while the Dashboard is unmounted</div>);
    drawn.rerender(tree(views, "process-a"));
    expect(field(), "a transient gap in the same process keeps the draft").toHaveValue(draft);
    if (state === "recovery") expect(within(article()).getByRole("button", { name: "Restore message" })).toBeEnabled();
    drawn.rerender(tree(absent, "process-b"));
    const replacement = structuredClone(views);
    replacement.dispatchers[0].deliveries = [];
    drawn.rerender(tree(replacement, "process-b"));
    if (state === "recovery") expect(within(article()).queryByRole("button", { name: "Restore message" }), "the successor cannot restore its predecessor's text").toBeNull();
    expect(field(), "the successor must not inherit the old draft").toHaveValue("");
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(state === "recovery" ? 1 : 0);
  });

  /// Scenario: type a message and have its send refused because the dispatcher closed. The draft stays editable, Not sent shows the reason, and Send remains usable for another attempt.
  it("desktop/fleet-view/023: a failed message keeps the typed text and shows Not sent with its reason", async () => {
    const runtime = { ...fleetRuntime(), sendFleetViewMessage: vi.fn(async (_request: { dispatcherPaneId: string; text: string; requestId: string }) => ({ messageId: "m-message" })) };
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new Error("dispatcher closed before delivery"));
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = within(article).getByRole("textbox", { name: MESSAGE_LABEL });
    const draft = "Keep this draft — do not discard it.";
    fireEvent.change(field, { target: { value: draft } });
    await act(async () => { fireEvent.click(within(article).getByRole("button", { name: "Send" })); });
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledWith({ dispatcherPaneId: PANE, expectedAgentId: "fleet-dispatcher", text: draft, requestId: expect.any(String) });
    expect(field).toHaveValue(draft);
    expect(field).toBeEnabled();
    expect(within(article).getByRole("alert")).toHaveTextContent(/Not sent.*dispatcher closed before delivery/);
    expect(within(article).getByRole("button", { name: "Send" })).toBeEnabled();
  });

  /// Scenario: a message queues and then fails, optionally while the user is away from the Dashboard and its overview is unmounted. Returning restores the exact failed text into an empty field or preserves a newer draft with Restore message, including beside a newer message's receipt.
  it.each([false, true].flatMap((navigate) => [[false, false], [true, false], [false, true], [true, true]].map(([newerDraft, anotherSend]) => ({ navigate, newerDraft, anotherSend }))))("desktop/fleet-view/023: queued non-delivery restores exact text (newer draft: $newerDraft, another send: $anotherSend, Dashboard navigation: $navigate)", async ({ newerDraft, anotherSend, navigate }) => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-queued-message" })) };
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const text = "  Keep the exact failed instruction — café.\nTry it again.  ";
    fireEvent.change(field(), { target: { value: text } });
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    expect(field()).toHaveValue("");
    const queued = structuredClone(views);
    const delivery = { requestId: runtime.sendFleetViewMessage.mock.calls[0][0].requestId, sourceComponentId: "fleet-view-message", text, sentAt: SENT_AT, state: "queued" as const, revision: 7 };
    queued.dispatchers[0].deliveries = [delivery];
    drawn.rerender(tree(queued));
    expect(within(article()).getByRole("status")).toHaveTextContent(/queued/);
    if (anotherSend) {
      const secondText = "A second accepted instruction.";
      fireEvent.change(field(), { target: { value: secondText } });
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
      const secondRequest = runtime.sendFleetViewMessage.mock.calls[1][0];
      expect(secondRequest.requestId).not.toBe(delivery.requestId);
      queued.dispatchers[0].deliveries.push({ ...delivery, requestId: secondRequest.requestId, text: secondText, sentAt: "2026-11-28T13:21:00Z", state: "delivered" });
    }
    const draft = "A newer instruction I am still writing.";
    if (newerDraft) fireEvent.change(field(), { target: { value: draft } });
    if (navigate) {
      drawn.rerender(<div>Deck surface while the Dashboard is unmounted</div>);
      expect(screen.queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
    }
    const failed = structuredClone(queued);
    failed.dispatchers[0].deliveries[0] = { ...delivery, state: "not_delivered", ...{ detail: "dispatcher closed before delivery" } };
    drawn.rerender(tree(failed));
    expect(article()).toHaveTextContent(/Not sent.*dispatcher closed before delivery/);
    await waitFor(() => expect(field()).toHaveValue(newerDraft ? draft : text));
    if (newerDraft) {
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Restore message" })); });
      expect(field()).toHaveValue(text);
    }
    expect(within(article()).getByRole("button", { name: "Send" })).toBeEnabled();
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(anotherSend ? 2 : 1);
  });

  /// Scenario: send A and leave it queued, then send B while its reply is pending and receive A's definitive failure. A remains visibly Not sent without overwriting B's pending text, and B's eventual acceptance restores A into the empty field without resending either message.
  it("desktop/fleet-view/023: an earlier failure survives a newer in-flight send", async () => {
    const views = fleetViews(messagesWith([]));
    let acceptSecond!: (reply: { messageId: string }) => void;
    const secondReply = new Promise<{ messageId: string }>((resolve) => { acceptSecond = resolve; });
    const sendFleetViewMessage = vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-first-message" }));
    sendFleetViewMessage.mockImplementationOnce(async () => ({ messageId: "m-first-message" })).mockImplementationOnce(() => secondReply);
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage };
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const send = () => within(article()).getByRole("button", { name: "Send" });
    const firstText = "  Earlier message — preserve café and\nthese spaces.  ";
    const secondText = "A newer message still being accepted.";
    fireEvent.change(field(), { target: { value: firstText } });
    await act(async () => { fireEvent.click(send()); });
    const queued = structuredClone(views);
    const firstDelivery = { requestId: sendFleetViewMessage.mock.calls[0][0].requestId, sourceComponentId: "fleet-view-message", text: firstText, sentAt: SENT_AT, state: "queued" as const, revision: 7 };
    queued.dispatchers[0].deliveries = [firstDelivery];
    drawn.rerender(tree(queued));
    expect(within(article()).getByRole("status")).toHaveTextContent(/queued/);
    fireEvent.change(field(), { target: { value: secondText } });
    await act(async () => { fireEvent.click(send()); });
    expect(sendFleetViewMessage).toHaveBeenCalledTimes(2);
    expect(send()).toBeDisabled();
    const failed = structuredClone(queued);
    failed.dispatchers[0].deliveries = [{ ...firstDelivery, state: "not_delivered", ...{ detail: "earlier message was not delivered" } }];
    drawn.rerender(tree(failed));
    // B's pending text cannot be replaced by A's recovery.
    expect(field()).toHaveValue(secondText);
    await act(async () => { acceptSecond({ messageId: "m-second-message" }); });
    const settled = structuredClone(failed);
    settled.dispatchers[0].deliveries.push({ ...firstDelivery, requestId: sendFleetViewMessage.mock.calls[1][0].requestId, text: secondText, sentAt: "2026-11-28T13:21:00Z", state: "queued" });
    drawn.rerender(tree(settled));
    await waitFor(() => expect(article()).toHaveTextContent(/Not sent.*earlier message was not delivered/));
    await waitFor(() => expect(field()).toHaveValue(firstText));
    expect(send()).toBeEnabled();
    expect(sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: A and B both fail while a newer draft occupies the field, then B rolls out of the delivery listing before A is restored. B's Not sent notice stays visible and, after restoring A, Restore message still offers B's exact text without sending either message again.
  it.each(["notice", "restore"] as const)("desktop/fleet-view/023: deferred failure survives ledger eviction (%s)", async (check) => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-accepted" })) };
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const firstText = "  Failed A — café.\nKeep A's spaces.  ";
    const secondText = "  Failed B — résumé.\nKeep B's spaces too.  ";
    for (const text of [firstText, secondText]) {
      fireEvent.change(field(), { target: { value: text } });
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    }
    const draft = "Newer draft C must stay until I choose Restore.";
    fireEvent.change(field(), { target: { value: draft } });
    const failed = structuredClone(views);
    failed.dispatchers[0].deliveries = runtime.sendFleetViewMessage.mock.calls.map(([request], index) => ({
      ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, revision: 7, state: "not_delivered" as const,
      detail: index === 0 ? "A failed before delivery" : "B failed before delivery",
    }));
    drawn.rerender(tree(failed));
    expect(field()).toHaveValue(draft);
    expect(article()).toHaveTextContent(/Not sent.*B failed before delivery/);
    expect(within(article()).getByRole("button", { name: "Restore message" })).toBeEnabled();

    // Sixteen later control deliveries roll both messages out of the ledger.
    const evicted = structuredClone(failed);
    evicted.dispatchers[0].deliveries = Array.from({ length: 16 }, (_, index) => ({
      requestId: `later-control-${index}`, sourceComponentId: "unrelated-control", text: `Later control ${index}`,
      sentAt: SENT_AT, revision: 7, state: "delivered" as const,
    }));
    drawn.rerender(tree(evicted));
    expect(field()).toHaveValue(draft);
    if (check === "notice") expect(article(), "ledger eviction must not erase B's observed Not sent notice").toHaveTextContent(/Not sent.*B failed before delivery/);
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Restore message" })); });
    expect(field()).toHaveValue(firstText);
    expect(within(article()).queryByRole("button", { name: "Restore message" }), "B must still have a Restore message action after A is restored").not.toBeNull();
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Restore message" })); });
    expect(field()).toHaveValue(secondText);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: send 33 messages without receiving a delivery outcome, then list each as not delivered, starting with the newest and then the oldest. Each accepted message restores its own exact text into the empty field, including those older than the follow limit, without another send.
  it("desktop/fleet-view/023: 33 unresolved messages each remain recoverable", async () => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-accepted" })) };
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const field = () => within(article()).getByRole("textbox", { name: MESSAGE_LABEL });
    const texts = Array.from({ length: 33 }, (_, index) => `  Unresolved message ${index + 1} — café.\nKeep these spaces.  `);
    for (const text of texts) {
      fireEvent.change(field(), { target: { value: text } });
      expect(within(article()).getByRole("button", { name: "Send" })).toBeEnabled();
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
      expect(field()).toHaveValue("");
    }
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(33);
    // The newest is a control: the same listing must also recover the oldest.
    const recoveryOrder = [32, ...Array.from({ length: 32 }, (_, index) => index)];
    for (const index of recoveryOrder) {
      const failed = structuredClone(views);
      const request = runtime.sendFleetViewMessage.mock.calls[index][0];
      failed.dispatchers[0].deliveries = [{ ...request, sourceComponentId: "fleet-view-message", sentAt: SENT_AT, state: "not_delivered", ...{ revision: 7, detail: `Message ${index + 1} was not delivered` } }];
      drawn.rerender(tree(failed));
      expect(field(), `accepted message ${index + 1} must remain recoverable after 33 unresolved sends`).toHaveValue(texts[index]);
      expect(article()).toHaveTextContent(`Not sent: Message ${index + 1} was not delivered`);
      fireEvent.change(field(), { target: { value: "" } });
    }
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(33);
  });

  /// Scenario: one or two sends lose their answers, and a later listing confirms only the first request arrived. A newer unanswered message keeps its may-have-been-sent warning and exact text until its own confirmation; once confirmed the warning clears and the receipt survives reopening Fleet at the same revision.
  it.each([false, true])("desktop/fleet-view/023: a late delivered listing clears only its own uncertainty and survives remount (newer unanswered send: %s)", async (newerUnanswered) => {
    const views = fleetViews(messagesWith([]));
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "m-late-message" })) };
    runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("the deck's answer was lost"));
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const text = "Show what needs my decision.";
    fireEvent.change(within(article()).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: text } });
    await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
    expect(within(article()).getByRole("alert")).toHaveTextContent(/not confirmed/i);
    const newerText = "  B may already have been sent — do not silently retry.\nKeep this text.  ";
    if (newerUnanswered) {
      runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("B's answer was lost too"));
      fireEvent.change(within(article()).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: newerText } });
      await act(async () => { fireEvent.click(within(article()).getByRole("button", { name: "Send" })); });
      expect(within(article()).getByRole("alert")).toHaveTextContent(/not confirmed.*may have been sent/i);
    }
    const delivered = structuredClone(views);
    delivered.dispatchers[0].deliveries = [{ requestId: runtime.sendFleetViewMessage.mock.calls[0][0].requestId, sourceComponentId: "fleet-view-message", text, sentAt: SENT_AT, state: "delivered", ...{ revision: 7 } }];
    drawn.rerender(tree(delivered));
    expect(within(article()).getByRole("status")).toHaveTextContent(`Sent ${clockAt(SENT_AT)} · delivered`);
    if (newerUnanswered) {
      expect(within(article()).getByRole("textbox", { name: MESSAGE_LABEL })).toHaveValue(newerText);
      const warning = within(article()).queryByRole("alert");
      expect(warning, "confirming A must leave B's may-have-been-sent warning visible").not.toBeNull();
      expect(warning).toHaveTextContent(/not confirmed.*may have been sent/i);
      const bothDelivered = structuredClone(delivered);
      bothDelivered.dispatchers[0].deliveries.push({ requestId: runtime.sendFleetViewMessage.mock.calls[1][0].requestId, sourceComponentId: "fleet-view-message", text: newerText, sentAt: SENT_AT, state: "delivered", ...{ revision: 7 } });
      drawn.rerender(tree(bothDelivered));
    }
    await waitFor(() => expect(within(article()).queryByRole("alert")).toBeNull());
    drawn.unmount();
    render(tree(delivered));
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    expect(within(article()).getByRole("status")).toHaveTextContent(`Sent ${clockAt(SENT_AT)} · delivered`);
    expect(within(article()).queryByRole("alert")).toBeNull();
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(newerUnanswered ? 2 : 1);
  });

  /// Scenario: two unanswered messages leave warnings on each of two dispatcher fields, optionally followed by leaving and returning to the Dashboard. Both warnings and drafts survive the overview unmount; I checked, clear this clears only its field without sending, and a later unanswered send warns again.
  it.each([false, true])("desktop/fleet-view/023: checking a message warning clears only that field without sending (Dashboard navigation: %s)", async (navigate) => {
    const views = fleetViews(messagesWith([]));
    views.dispatchers.push({ ...structuredClone(views.dispatchers[0]), dispatcherPaneId: "second-message-pane", agentId: "second-dispatcher", name: "Second dispatcher" });
    const runtime = { ...fleetRuntime(views), sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => { throw new FleetControlUnanswered("answer lost"); }) };
    const tree = () => <AgentOverview runtime={runtime} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    let articles = screen.getAllByTestId(/^fleet-view-dispatcher-/);
    for (const article of articles) {
      for (const text of ["First uncertain message", "Second uncertain message"]) {
        fireEvent.change(within(article).getByRole("textbox", { name: MESSAGE_LABEL }), { target: { value: text } });
        await act(async () => { fireEvent.click(within(article).getByRole("button", { name: "Send" })); });
      }
      expect(within(article).getByRole("alert")).toHaveTextContent(/not confirmed/i);
    }
    if (navigate) {
      drawn.rerender(<div>Deck surface while the Dashboard is unmounted</div>);
      expect(screen.queryByRole("textbox", { name: MESSAGE_LABEL })).toBeNull();
      drawn.rerender(tree());
      articles = screen.getAllByTestId(/^fleet-view-dispatcher-/);
      for (const article of articles) {
        expect(within(article).queryByRole("alert"), "an unanswered message must still warn after returning to the Dashboard").not.toBeNull();
        expect(within(article).getByRole("textbox", { name: MESSAGE_LABEL })).toHaveValue("Second uncertain message");
      }
    }
    runtime.sendFleetViewMessage.mockClear();
    fireEvent.click(within(articles[0]).getByRole("button", { name: "I checked, clear this" }));
    await waitFor(() => expect(within(articles[0]).queryByRole("alert")).toBeNull());
    expect(within(articles[1]).getByRole("alert")).toHaveTextContent(/not confirmed/i);
    articles.forEach((article) => expect(within(article).getByRole("textbox", { name: MESSAGE_LABEL })).toHaveValue("Second uncertain message"));
    expect(runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(within(articles[0]).getByRole("button", { name: "Send" })); });
    expect(within(articles[0]).getByRole("alert")).toHaveTextContent(/not confirmed/i);
    expect(runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
  });

  /// Scenario: reopen Fleet with a delivered message already in the current revision's ledger and no local send state. Its delivered receipt appears immediately, then disappears when the dispatcher's next revision arrives even though the historical delivery remains listed.
  it("desktop/fleet-view/023: reopening Fleet reconstructs only the current revision's message receipt", () => {
    const views = fleetViews(messagesWith([]));
    views.dispatchers[0].deliveries = [{ requestId: "restored-message", sourceComponentId: "fleet-view-message", text: "Keep this receipt", sentAt: SENT_AT, state: "delivered", ...{ revision: 7 } }];
    const runtime = fleetRuntime(views);
    const tree = (current = views) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
    const drawn = render(tree());
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const article = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    expect(within(article()).getByRole("status")).toHaveTextContent(`Sent ${clockAt(SENT_AT)} · delivered`);
    const newer = structuredClone(views);
    newer.dispatchers[0].view!.revision += 1;
    drawn.rerender(tree(newer));
    expect(within(article()).queryByRole("status")).toBeNull();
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
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
    const region = document.querySelector<HTMLElement>(".overview-body")!;
    const first = screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
    const second = screen.getByTestId("fleet-view-dispatcher-second-page-pane");
    const windowScrolls = [vi.spyOn(window, "scrollBy").mockImplementation(() => undefined), vi.spyOn(window, "scrollTo").mockImplementation(() => undefined)];
    return { region, first, second, frames: [first.querySelector("iframe")!, second.querySelector("iframe")!] as const, windowScrolls };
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

  /// Scenario: two dispatchers each show a page, and a section link is followed in the first. The dashboard's shared region alone scrolls, to put that section of the first frame at its top, with the jump capped at the frame's height; the second frame and the window are never touched.
  it("desktop/fleet-view/044: a jump in one frame moves only the shared region to that frame's target", () => {
    const { region, first, second, frames: [frame, other], windowScrolls } = twoPages();
    const shared = geometry(region, { top: 100, height: 600, content: 5000 });
    const nearer = geometry(first, { top: 400, height: 400, content: 2000, overflowY: "auto" });
    const otherArticle = geometry(second, { top: 2000, height: 1300, content: 3000, overflowY: "auto" });
    const otherFrame = geometry(other, { top: 2100, height: 1200 });
    const otherWindow = [vi.spyOn(other.contentWindow!, "scrollTo").mockImplementation(() => undefined), vi.spyOn(other.contentWindow!, "scrollBy").mockImplementation(() => undefined)];
    geometry(frame, { top: 700, height: 1200 });
    shared.set(300);
    postScroll(frame, 450);
    expect(shared.writes, "the region scrolls by where the frame is plus the section's place in it").toEqual([300 + 700 + 450 - 100]);
    shared.set(300);
    postScroll(frame, 1e9);
    expect(shared.writes.at(-1), "a jump never goes past the frame's own height").toBe(300 + 700 + 1200 - 100);
    expect(nearer.writes, "a box nearer the frame is not the region").toEqual([]);
    expect(otherArticle.writes, "the other dispatcher's frame is never touched").toEqual([]);
    expect(otherFrame.writes).toEqual([]);
    for (const spy of [...otherWindow, ...windowScrolls]) expect(spy).not.toHaveBeenCalled();
  });
});

describe("desktop/fleet-view — a long page prompt is read whole before a press (PR #2759 review)", () => {
  const LONG = Array.from({ length: 25 }, (_, line) => `Line ${line + 1} of a long instruction — keep café and \`main\`.`).join("\n");

  function pagePreview(views = htmlPageViews()) {
    const runtime = fleetRuntime(views);
    render(<AgentOverview runtime={runtime} onNavigate={() => undefined} />);
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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
    fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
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
