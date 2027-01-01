import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pageHost, sendEvent, type AgentPageBounds, type AgentPageEndReason, type AgentPageEvent, type AgentPageHostProps, type AgentPageRequest, type AgentPageSendResult } from "../test/agentPage";

const PAGE = { key: "view-a:page:7", html: "<h1>Native page</h1><script>window.ready = true</script>" };
const FIRST: AgentPageBounds = { x: 30, y: 80, width: 640, height: 360 };
const OriginalResizeObserver = globalThis.ResizeObserver;
let rectangle = FIRST;
const resizes = new Set<ResizeObserverCallback>();

beforeEach(() => {
  rectangle = FIRST;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => DOMRect.fromRect(rectangle));
  class ResizeObserverForTest implements ResizeObserver {
    constructor(private callback: ResizeObserverCallback) {}
    observe() { resizes.add(this.callback); }
    unobserve() { resizes.delete(this.callback); }
    disconnect() { resizes.delete(this.callback); }
  }
  // setup.ts installs a writable, non-configurable property: assignment works
  // here whereas vi.stubGlobal tries to redefine it and fails before a test.
  globalThis.ResizeObserver = ResizeObserverForTest;
  window.ResizeObserver = ResizeObserverForTest;
});
afterEach(() => {
  cleanup(); resizes.clear(); vi.useRealTimers(); vi.restoreAllMocks();
  globalThis.ResizeObserver = OriginalResizeObserver;
  window.ResizeObserver = OriginalResizeObserver;
});

function nativeView() {
  const listeners = new Set<(event: AgentPageEvent) => void>();
  let serial = 0;
  return {
    open: vi.fn(async (_page: { html: string; bounds: AgentPageBounds }) => `native-${++serial}`),
    setBounds: vi.fn(async (_pageId: string, _bounds: AgentPageBounds) => undefined),
    setVisible: vi.fn(async (_pageId: string, _visible: boolean) => undefined),
    close: vi.fn(async (_pageId: string) => undefined),
    subscribe: vi.fn(async (listener: (event: AgentPageEvent) => void) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    }),
    async emit(event: AgentPageEvent) {
      await act(async () => { for (const listener of listeners) listener(event); });
    },
  };
}

async function draw(initial: Partial<Pick<AgentPageHostProps, "page" | "visible" | "obscured">> = {}, native = nativeView()) {
  const AgentPageHost = await pageHost();
  const onSend = vi.fn(async (_request: AgentPageRequest): Promise<AgentPageSendResult> => ({ ok: true }));
  let props: AgentPageHostProps = { page: PAGE, visible: true, obscured: false, native, onSend, ...initial };
  const result = render(<AgentPageHost {...props} />);
  await act(async () => undefined);
  return {
    ...result, native, onSend,
    async update(next: Partial<AgentPageHostProps>) {
      props = { ...props, ...next };
      await act(async () => { result.rerender(<AgentPageHost {...props} />); });
    },
  };
}

const send = () => within(screen.getByRole("dialog")).getByRole("button", { name: /^Send$/i });
const cancel = () => fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /^Cancel$/i }));
async function ready() { await act(async () => { vi.advanceTimersByTime(600); }); }

describe("desktop/agent-page — the native page host", () => {
  /// Scenario: the browser engine draws no frames for a while, and a notice of the app comes over the lower part of a shown page. The native view still gives that part up.
  it("desktop/agent-page/010: makes way for a notice while no frame is drawn", async () => {
    vi.spyOn(window, "requestAnimationFrame").mockReturnValue(0);
    const host = await draw();
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true));
    const stack = document.createElement("div");
    stack.className = "toast-stack";
    stack.getBoundingClientRect = () => new DOMRect(FIRST.x, 340, FIRST.width, 100);
    document.body.append(stack);
    try {
      await waitFor(() => expect(host.native.setBounds).toHaveBeenLastCalledWith("native-1", { ...FIRST, height: 340 - FIRST.y }));
    } finally {
      stack.remove();
    }
  });
  /// Scenario: a shown page mounts in a measured rectangle and the host renders again with the same page. One native view opens with the exact HTML and rectangle, and unmount closes that view.
  it("desktop/agent-page/009: opens one native view and closes it on unmount", async () => {
    const host = await draw();
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(1));
    expect(host.native.open).toHaveBeenCalledWith({ html: PAGE.html, bounds: FIRST });
    expect(host.container.querySelector("iframe")).toBeNull();
    expect(screen.queryByText("Native page")).not.toBeInTheDocument();
    await host.update({ page: { ...PAGE } });
    expect(host.native.open).toHaveBeenCalledTimes(1);
    host.unmount();
    await waitFor(() => expect(host.native.close).toHaveBeenCalledExactlyOnceWith("native-1"));
  });

  /// Scenario: a different publication replaces an open page. The deck closes the old view and opens the new HTML once; the new page can ask for a message in its own right.
  it("desktop/agent-page/009: replacing the page closes the old view and opens the new one", async () => {
    const host = await draw();
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(1));
    const next = { key: "view-a:page:8", html: "<h1>Replacement</h1><script>run()</script>" };
    await host.update({ page: next });
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(2));
    expect(host.native.close).toHaveBeenCalledExactlyOnceWith("native-1");
    expect(host.native.open).toHaveBeenLastCalledWith({ html: next.html, bounds: FIRST });
    await host.native.emit(sendEvent("native-2", { text: "A fresh request" }));
    expect(screen.getByRole("dialog").textContent).toContain("A fresh request");
  });

  /// Scenario: the app resizes the page's slot, scrolling moves it, and then another layout change moves it without a resize or scroll notification. The native view receives each new rectangle without being opened again.
  it("desktop/agent-page/009: resize and movement update the rectangle", async () => {
    const host = await draw();
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(1));
    rectangle = { ...FIRST, width: 480, height: 250 };
    await act(async () => {
      for (const callback of resizes) callback([], {} as ResizeObserver);
      fireEvent.resize(window);
    });
    await waitFor(() => expect(host.native.setBounds).toHaveBeenCalledWith("native-1", rectangle));
    rectangle = { ...rectangle, x: 10, y: 20 };
    fireEvent.scroll(host.container, { bubbles: true });
    fireEvent.scroll(window);
    await waitFor(() => expect(host.native.setBounds).toHaveBeenCalledWith("native-1", rectangle));
    rectangle = { ...rectangle, y: 120 };
    await waitFor(() => expect(host.native.setBounds).toHaveBeenCalledWith("native-1", rectangle));
    expect(host.native.open).toHaveBeenCalledTimes(1);
  });

  /// Scenario: the user opens a dialog or menu over the page, or changes tabs, then returns. The native view is hidden for each obstruction and returns only once both the tab and the page are unobscured.
  it("desktop/agent-page/010: dialogs, menus and inactive tabs hide the native view", async () => {
    const host = await draw();
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(1));
    await host.update({ obscured: true });
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false));
    await host.update({ visible: false });
    await host.update({ obscured: false });
    expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false);
    await host.update({ visible: true });
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true));
    expect(host.native.open).toHaveBeenCalledTimes(1);
  });

  /// Scenario: the page's place reaches past the pane that clips it, at the bottom and on the right, and past the window. The native view, which nothing clips, is given only what is to be seen; with too little left it is hidden and the app says why, and it comes back with the room.
  it("desktop/agent-page/010: the native view stays inside what is to be seen of its place", async () => {
    const pane = { x: 10, y: 10, width: 500, height: 400 };
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return DOMRect.fromRect(this === document.querySelector(".clipping-pane") ? pane : { x: 40, y: 200, width: 600, height: 700 });
    });
    const host = await draw();
    host.container.className = "clipping-pane";
    host.container.style.overflow = "hidden";
    await waitFor(() => expect(host.native.setBounds).toHaveBeenLastCalledWith("native-1", { x: 40, y: 200, width: 470, height: 210 }));
    expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true);
    pane.height = 240;
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false));
    expect(host.container.textContent).toMatch(/too little room/i);
    pane.height = 2000;
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true));
    expect(host.native.setBounds).toHaveBeenLastCalledWith("native-1", { x: 40, y: 200, width: 470, height: window.innerHeight - 200 });
    pane.width = 60;
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false));
  });

  /// Scenario: the page's place is all to be seen, but the layout makes it too narrow, and then too low. The native view is hidden and the app says why; it comes back when the place grows, also when another page has taken the place meanwhile.
  it.each([["width", 80], ["height", 95]] as const)("desktop/agent-page/010: a place of too little %s holds no native view until it grows", async (side, size) => {
    const host = await draw();
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true));
    rectangle = { ...FIRST, [side]: size };
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false));
    expect(host.container.textContent).toMatch(/too little room/i);
    rectangle = { ...FIRST, [side]: 96 };
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true));
    expect(host.native.setBounds).toHaveBeenLastCalledWith("native-1", rectangle);
    expect(host.container.textContent).not.toMatch(/too little room/i);
    rectangle = { ...FIRST, [side]: size };
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false));
    await host.update({ page: { ...PAGE, key: "view-a:page:8" } });
    rectangle = FIRST;
    await waitFor(() => expect(host.native.setVisible).toHaveBeenLastCalledWith("native-2", true));
  });

  /// Scenario: an inactive tab initially contains a page. No native view is shown until that tab becomes visible.
  it("desktop/agent-page/010: an initially hidden page does not flash into view", async () => {
    const host = await draw({ visible: false });
    // Not opening yet, or opening and immediately hiding, are both supported.
    if (host.native.open.mock.calls.length) expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false);
    expect(host.native.setVisible).not.toHaveBeenCalledWith("native-1", true);
    await host.update({ visible: true });
    await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(1));
  });

  /// Scenario: another native page sends a request or ends, and then the current page sends a request while hidden by a tab or an app overlay. No Send panel appears; when the current page is visible again its own fresh request can be reviewed.
  it("desktop/agent-page/011: foreign and hidden-page events raise no panel", async () => {
    const host = await draw();
    await host.native.emit(sendEvent("another-page", { text: "Not this page's request" }));
    await host.native.emit({ pageId: "another-page", kind: "ended", reason: "crashed" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByText(/crash/i)).not.toBeInTheDocument();
    for (const hidden of [{ visible: false }, { visible: true, obscured: true }]) {
      await host.update(hidden);
      await host.native.emit(sendEvent("native-1", { text: "While hidden" }));
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
    await host.update({ visible: true, obscured: false });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await host.native.emit(sendEvent("native-1", { text: "While visible" }));
    expect(screen.getByRole("dialog").textContent).toContain("While visible");
    expect(host.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: the current page emits malformed bridge messages and then a valid send request. Malformed messages produce no panel or send, and the valid one shows the page's text without sending it.
  it("desktop/agent-page/011: malformed messages are not send requests", async () => {
    const host = await draw();
    for (const message of ["plain text", "{", "null", "[]", '{"type":"send","text":4}', '{"type":"other","text":"Do it"}']) {
      await host.native.emit({ pageId: "native-1", kind: "message", message });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
    await host.native.emit(sendEvent("native-1", { text: "A valid proposal" }));
    expect(screen.getByRole("dialog").textContent).toContain("A valid proposal");
    expect(host.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: while the user reads one request the page sends another. The first request remains unchanged, the native view cannot cover the deck's panel, and canceling does not bring up a queued second request.
  it("desktop/agent-page/006: a second request neither replaces the first nor waits in a queue", async () => {
    const host = await draw();
    await host.native.emit(sendEvent("native-1", { text: "Keep the release", decision: "first" }));
    expect(screen.getByRole("dialog").textContent).toContain("Keep the release");
    await host.native.emit(sendEvent("native-1", { text: "Delete the release", decision: "second" }));
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(screen.getByRole("dialog").textContent).toContain("Keep the release");
    expect(screen.getByRole("dialog").textContent).not.toContain("Delete the release");
    expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", false);
    cancel();
    await act(async () => undefined);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(host.native.setVisible).toHaveBeenLastCalledWith("native-1", true);
    expect(host.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: the page proposes two different decisions while the user reads the first, then the user presses Send. Only the first text and decision reach the callback, and no queued request appears after it.
  it("desktop/agent-page/006: Send still sends the first proposal's exact text and decision", async () => {
    const host = await draw();
    vi.useFakeTimers();
    const first = { text: "  Keep\tmain\nwith notes  ", decision: "first" };
    await host.native.emit(sendEvent("native-1", first));
    await host.native.emit(sendEvent("native-1", { text: "Delete main", decision: "second" }));
    expect(host.onSend).not.toHaveBeenCalled();
    await ready();
    await act(async () => { fireEvent.click(send()); });
    expect(host.onSend).toHaveBeenCalledExactlyOnceWith(first);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  /// Scenario: a request is waiting when its page ends, is replaced, is unmounted or becomes hidden. The deck removes the panel, and a click on the detached Send button cannot send the stale proposal.
  it.each(["ended", "not-ended", "replaced", "unmounted", "hidden"])("desktop/agent-page/012: %s invalidates the pending proposal", async (change) => {
    const host = await draw();
    vi.useFakeTimers();
    await host.native.emit(sendEvent("native-1", { text: "An obsolete request" }));
    await ready();
    const oldSend = send();
    if (change === "ended" || change === "not-ended") await host.native.emit({ pageId: "native-1", kind: change, reason: "unresponsive" });
    else if (change === "replaced") await host.update({ page: { key: "next", html: "<script>run()</script>" } });
    else if (change === "hidden") await host.update({ visible: false });
    else { host.unmount(); await act(async () => undefined); }
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(oldSend);
    await host.native.emit(sendEvent("native-1", { text: "Late old request" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(host.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: the native view ends because its script stalls, takes too much memory, floods messages, sends an oversized message, crashes or loses protection. The deck explains the outcome in plain words and offers Reload for recoverable failures; a reloaded view accepts new requests and ignores the old view.
  it.each<[AgentPageEndReason, RegExp, boolean]>([
    ["unresponsive", /stopped responding|not responding/i, true],
    ["too-much-memory", /too much memory/i, true],
    ["flooded", /too many messages/i, true],
    ["message-too-long", /message (?:was |is )?too (?:long|large)/i, true],
    ["crashed", /crashed|closed unexpectedly/i, true],
    ["unprotected", /could not be protected|cannot be protected/i, false],
  ])("desktop/agent-page/013: %s has a readable outcome", async (reason, words, reloadable) => {
    const host = await draw();
    const detail = reason === "unprotected" ? "The process could not be measured." : undefined;
    await host.native.emit({ pageId: "native-1", kind: "ended", reason, detail });
    expect(host.container.textContent).toMatch(words);
    if (detail) expect(host.container.textContent).toContain(detail);
    const reload = screen.queryByRole("button", { name: /^Reload$/i });
    if (reloadable) {
      expect(reload).toBeEnabled();
      fireEvent.click(reload!);
      await waitFor(() => expect(host.native.open).toHaveBeenCalledTimes(2));
      expect(host.native.open).toHaveBeenLastCalledWith({ html: PAGE.html, bounds: FIRST });
      expect(host.container.textContent).not.toMatch(words);
      await host.native.emit(sendEvent("native-1", { text: "Old view" }));
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      await host.native.emit(sendEvent("native-2", { text: "Reloaded view" }));
      expect(screen.getByRole("dialog").textContent).toContain("Reloaded view");
    }
  });

  /// Scenario: the native system cannot end the page's process. The deck says that it may still be running, rather than claiming that it has stopped, and removes its outstanding send request.
  it("desktop/agent-page/013: a process that could not be ended is described honestly", async () => {
    const host = await draw();
    await host.native.emit(sendEvent("native-1", { text: "Do not send this" }));
    await host.native.emit({ pageId: "native-1", kind: "not-ended", reason: "unresponsive" });
    expect(host.container.textContent).toMatch(/could not (?:be )?(?:stop|end)|couldn't (?:stop|end)|may still be running/i);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(host.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: opening a page fails because protection is unavailable on an older Mac, too many pages are open, or the native view cannot be created. The user sees the cause and a Reload action where retrying can help.
  it.each([
    ["unprotected", "Pages with scripts require macOS 14 or newer.", /could not be protected|cannot be protected/i, false],
    ["too-many", "Close one of the four open pages first.", /close.*page/i, true],
    ["failed", "The native webview could not be created.", /could not be opened|cannot be opened/i, true],
  ])("desktop/agent-page/014: open failure %s is explained", async (kind, detail, words, reloadable) => {
    const native = nativeView();
    native.open.mockRejectedValueOnce({ kind, detail });
    const host = await draw({}, native);
    await waitFor(() => expect(host.container.textContent).toMatch(words as RegExp));
    expect(host.container.textContent).toContain(detail);
    const reload = screen.queryByRole("button", { name: /^Reload$/i });
    if (reloadable) {
      expect(reload).toBeEnabled();
      fireEvent.click(reload!);
      await waitFor(() => expect(native.open).toHaveBeenCalledTimes(2));
    }
  });

  /// Scenario: opening a native view is still waiting when the page is replaced or unmounted. A late successful open is closed, cannot cover the replacement, and cannot raise a stale Send panel.
  it.each(["replaced", "unmounted"])("desktop/agent-page/015: a late open after %s is discarded", async (change) => {
    const native = nativeView();
    let opened!: (pageId: string) => void;
    native.open.mockImplementationOnce(() => new Promise((resolve) => { opened = resolve; }));
    const host = await draw({}, native);
    expect(native.open).toHaveBeenCalledTimes(1);
    if (change === "replaced") await host.update({ page: { key: "next", html: "<script>next()</script>" } });
    else host.unmount();
    await act(async () => { opened("obsolete-native"); });
    await waitFor(() => expect(native.close).toHaveBeenCalledWith("obsolete-native"));
    await native.emit(sendEvent("obsolete-native", { text: "Old request" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(host.onSend).not.toHaveBeenCalled();
  });
});
