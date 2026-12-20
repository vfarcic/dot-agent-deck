import { vi } from "vitest";
import { createFixtureSnapshot, createFixtureStartedAgent, FIXTURE_DAEMON_ID } from "../data/fixture";
import dispatcherMessages from "../data/fleet-view.dispatcher.json";
import { createFleetPressStore } from "../lib/fleetPresses";
import { DEFAULT_DESKTOP_FEATURES, type DeckRuntimeState, type TypedPressStatus } from "../types";

/** Test-local contract until the desktop implements the fleet DTOs. No renderer/bridge behaviour lives here. */
export interface FleetControlRequest {
  dispatcherPaneId: string;
  revision: number;
  viewId: string;
  sourceComponentId: string;
  text: string;
  values: Record<string, string | string[]>;
  requestId: string;
}
export interface FleetViews {
  dispatchers: {
    dispatcherPaneId: string;
    agentId: string;
    name: string;
    status: string;
    view: { revision: number; viewId: string; composedAt: string; messages: unknown[] } | null;
    checkedRefs: Record<string, unknown>;
    askedAt: string | null;
    notAnswering: boolean;
    deliveries: { requestId: string; sourceComponentId: string; text: string; sentAt: string; state: "queued" | "delivered" | "uncertain" | "not_delivered" | "unknown" }[];
    refused?: string | null;
  }[];
  unownedAgents: string[];
}
export interface FleetViewBridge {
  listFleetViews(): Promise<FleetViews>;
  requestFleetView(dispatcherPaneId: string, force: boolean): Promise<{ asked: boolean; askedAt: string }>;
  sendFleetControl(request: FleetControlRequest): Promise<{ messageId: string }>;
}

export const COMPOSED_AT = "2026-11-28T13:17:00Z";
export const ASKED_AT = "2026-11-28T13:19:00Z";
export const SENT_AT = "2026-11-28T13:20:00Z";
export const CONTROL_TEXT = "Merge #2557 only after the checks pass — do not merge anything else."; // theme-invariant: the prompt's PR number is text, not a colour.
export const PANE = "pane-fleet-dispatcher";
export const UNOWNED = "pane-fleet-unowned";
export const DECK = FIXTURE_DAEMON_ID;
export const VIEW_ID = "fleet-dispatcher-7-0011223344556677";

export const HTML_PROMPT = "Hold the release — keep café, $HOME and `main`.\nAsk me before merging.";
export const HTML_OPEN_URL = "https://example.com/release-notes";
export const HTML_PAGE = `<!doctype html><html><head><style>h1 { color: rebeccapurple; }</style></head><body><h1>Release train</h1><button id="hold" data-fleet-prompt="Hold the release — keep café, $HOME and &#96;main&#96;.&#10;Ask me before merging.">Hold release</button><button id="notes" data-fleet-open="${HTML_OPEN_URL}">Read release notes</button></body></html>`;

/** An agent-designed page uses the existing A2UI envelope and catalog id. */
export function htmlPageViews(): FleetViews {
  const views = fleetViews(messagesWith([{ id: "page", component: "HtmlPage", html: HTML_PAGE }]));
  Object.assign(views.dispatchers[0].view!, { catalogVersion: 3 });
  Object.assign(views.dispatchers[0], { typedPresses: true });
  return views;
}

export function messagesWith(components: Record<string, unknown>[], data: Record<string, unknown> = {}): unknown[] {
  return [
    { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
    { version: "1.0", updateComponents: { surfaceId: "fleet", components: [{ id: "root", component: "Column", children: components.map((node) => node.id) }, ...components] } },
    ...Object.entries(data).map(([path, value]) => ({ version: "1.0", updateDataModel: { surfaceId: "fleet", path, value } })),
  ];
}

export function fleetViews(messages: unknown[] = messagesWith([
  { id: "heading", component: "Text", variant: "h2", text: "A decision only the dispatcher knows" },
  { id: "send-control", component: "PromptButton", agent: "dispatcher", text: CONTROL_TEXT },
])): FleetViews {
  return {
    dispatchers: [{ dispatcherPaneId: PANE, agentId: "fleet-dispatcher", name: "Fleet dispatcher", status: "working", view: { revision: 7, viewId: VIEW_ID, composedAt: COMPOSED_AT, messages }, checkedRefs: {}, askedAt: ASKED_AT, notAnswering: false, deliveries: [] }],
    unownedAgents: [UNOWNED],
  };
}

/** Exact round-three publication copied from tests/fixtures/fleet_view/dispatcher_view.json. */
export function roundThreeViews(): FleetViews {
  return fleetViews(structuredClone(dispatcherMessages));
}

/** A render-only runtime. The implementation chooses how the real hook supplies this state. */
export function fleetRuntime(views = fleetViews(), enabled = true, capable = true) {
  const base = createFixtureSnapshot("connected");
  const agents = [
    createFixtureStartedAgent({ id: "fleet-dispatcher", daemonId: DECK, displayName: "Fleet dispatcher", command: "claude", cwd: "/fleet" }),
    createFixtureStartedAgent({ id: "fleet-unowned", daemonId: DECK, displayName: "Hand started agent", command: "claude", cwd: "/fleet" }),
    createFixtureStartedAgent({ id: "fleet-child", daemonId: DECK, displayName: "Owned unit must not be listed", command: "claude", cwd: "/fleet" }),
  ].map((agent, at) => ({ ...agent, paneId: [PANE, UNOWNED, "pane-fleet-child"][at] }));
  const snapshot = { ...base, agents, connection: { ...base.connection, fleetView: capable } };
  const fleet = [snapshot];
  const methods = {
    listFleetViews: vi.fn(async () => views),
    requestFleetView: vi.fn(async (_pane: string, _force: boolean) => ({ asked: true, askedAt: ASKED_AT })),
    sendFleetControl: vi.fn(async (_request: FleetControlRequest) => ({ messageId: "m-fleet-control" })),
    /* Issue #2620 (review D1) — Check again's lookup, which sends nothing: the deck took the press unless a test says otherwise. */
    typedPressStatus: vi.fn(async (_requestId: string, _deckId: string, _incarnation?: string): Promise<TypedPressStatus> => ({ outcome: "accepted" })),
  };
  const runtime = {
    mode: "fixture", snapshot, fleet, terminalData: {},
    desktopFeatures: { ...DEFAULT_DESKTOP_FEATURES, showFleetView: enabled },
    clearError: vi.fn(), runAction: vi.fn(), sendTerminalInput: vi.fn(), resizeTerminal: vi.fn(), setShownTerminals: vi.fn(), reconnect: vi.fn(),
    getSettings: vi.fn(), saveSettings: vi.fn(), testEndpoint: vi.fn(), setZoom: vi.fn(),
    agentCards: {},
    fleetViews: { [DECK]: views },
    /* The deck runtime's store of unconfirmed presses, which outlives the overview (round 15). */
    fleetPresses: createFleetPressStore(),
    ...methods,
  } as unknown as DeckRuntimeState & { fleetViews: Record<string, FleetViews> } & typeof methods;
  return runtime;
}

/** The listeners the bridge run last in a frame added, taken away when its document is replaced, as a browser does. */
const PAGE_LISTENERS = new WeakMap<Window, (() => void)[]>();

/**
 * PRD #2737 follow-up — a drawn page frame, run the way a browser runs it:
 * jsdom never loads a `srcdoc`, so this puts the frame's `srcdoc` document
 * into the iframe's own document and runs the bridge script it carries in the
 * iframe's own realm. The page's posts reach the app as its own frame's
 * (`source` the iframe's window, `origin` `"null"`), and the app's posts reach
 * the page as its parent's, each delivered at once. A `load` event follows, as
 * a browser's does. No behaviour of the app lives here: the bridge is the one
 * the frame put in its `srcdoc`.
 *
 * A changed `srcdoc` is a reload in a browser: the document's content is
 * replaced by the new one (an open `<details>`, focus and anything the test set
 * inside it are lost), and `reloads()` counts it. Calling this again for the
 * same frame runs the new document's bridge, and the old one's hears nothing
 * any more.
 *
 * The page's clock: the user of these tests reads each page before they press
 * one of its buttons, so the time that takes passes by itself after each
 * message to the page. With `clock: "held"` it stands still instead, and
 * nothing of the page is on the screen until `paint()`; `wait()` lets time
 * pass and runs the page's timers, `stall()` lets it pass on a frame too busy
 * to run them, and `press()` is a click made at a time of the page's clock.
 */
export function livePage(iframe: HTMLIFrameElement, { clock = "reads" }: { clock?: "reads" | "held" } = {}) {
  const win = iframe.contentWindow as (Window & typeof globalThis & { eval(code: string): unknown }) | null;
  const doc = iframe.contentDocument;
  if (!win || !doc) throw new Error("the page frame has no window in jsdom");
  let reloads = 0;
  const fill = (): string => {
    const page = new win.DOMParser().parseFromString(iframe.getAttribute("srcdoc") ?? "", "text/html");
    const bridges = Array.from(page.querySelectorAll("script[data-deck=bridge]"));
    const code = bridges.map((script) => script.textContent ?? "").join("\n");
    for (const script of bridges) script.remove();
    const root = doc.documentElement;
    for (const attribute of Array.from(root.attributes)) root.removeAttribute(attribute.name);
    for (const attribute of Array.from(page.documentElement.attributes)) root.setAttribute(attribute.name, attribute.value);
    root.innerHTML = page.documentElement.innerHTML;
    return code;
  };
  const toPage: unknown[] = [];
  const fromPage: unknown[] = [];
  vi.spyOn(window, "postMessage").mockImplementation(((data: unknown) => {
    fromPage.push(data);
    window.dispatchEvent(new MessageEvent("message", { data, source: win, origin: "null" }));
  }) as typeof window.postMessage);
  vi.spyOn(win, "postMessage").mockImplementation(((data: unknown) => {
    toPage.push(data);
    win.dispatchEvent(new win.MessageEvent("message", { data, source: window }));
    readIt();
  }) as typeof window.postMessage);
  /* The page's clock, its animation frames and its timers (above). */
  const held = clock === "held";
  let now = held ? 1000 : win.performance.now();
  const readIt = () => { if (!held) now += 10_000; };
  let frames: FrameRequestCallback[] = [];
  let timers: { at: number; run: () => void }[] = [];
  Object.defineProperty(win.performance, "now", { configurable: true, value: () => now });
  win.requestAnimationFrame = (run) => { if (held) frames.push(run); else run(now); return 0; };
  if (held) win.setTimeout = ((run: () => void, ms = 0) => { timers.push({ at: now + ms, run }); return timers.length; }) as unknown as typeof win.setTimeout;
  const wait = (ms: number) => {
    now += ms;
    const due = timers.filter(({ at }) => at <= now);
    timers = timers.filter(({ at }) => at > now);
    for (const { run } of due) run();
  };
  /* A frame's animation callbacks run before it is drawn: what it drew is on the screen by the second one. */
  const paint = () => { for (let at = 0; at < 2; at += 1) { const due = frames; frames = []; for (const run of due) run(now); } };
  for (const stop of PAGE_LISTENERS.get(win) ?? []) stop();
  const listeners: (() => void)[] = [];
  PAGE_LISTENERS.set(win, listeners);
  const spies = [win, doc].map((target) => {
    const add = target.addEventListener.bind(target) as (...args: unknown[]) => void;
    return vi.spyOn(target as EventTarget, "addEventListener").mockImplementation(((...args: Parameters<EventTarget["addEventListener"]>) => {
      listeners.push(() => target.removeEventListener(...(args as [string, EventListener, boolean?])));
      add(...args);
    }) as EventTarget["addEventListener"]);
  });
  const code = fill();
  const watcher = new MutationObserver(() => { reloads++; fill(); });
  watcher.observe(iframe, { attributes: true, attributeFilter: ["srcdoc"] });
  win.eval(code);
  for (const spy of spies) spy.mockRestore();
  readIt();
  iframe.dispatchEvent(new Event("load"));
  const element = <T extends Element = HTMLElement>(selector: string): T => {
    const found = doc.querySelector<T>(selector);
    if (!found) throw new Error(`the page has no ${selector}: ${doc.body?.innerHTML ?? ""}`);
    return found;
  };
  return {
    doc, win, toPage, fromPage, element,
    reloads: () => reloads,
    /** A pointer click on the page's element, as the user makes it. */
    click: (selector: string) => element(selector).dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true })),
    paint, wait, now: () => now,
    stall: (ms: number) => { now += ms; },
    /** A click by pointer or key on the page's element, made `ago` before it is handled, with the press that begins it, if any (an assistive tool's click has none). */
    press: (selector: string, { ago = 0, by = "pointerdown", before = 0 }: { ago?: number; by?: "pointerdown" | "keydown" | "Space" | "none"; before?: number } = {}) => {
      const target = element(selector);
      const at = (event: Event, time: number) => { Object.defineProperty(event, "timeStamp", { value: time }); return event; };
      if (by !== "none") target.dispatchEvent(at(by !== "pointerdown" ? new win.KeyboardEvent("keydown", { key: by === "Space" ? " " : "Enter", bubbles: true }) : new win.MouseEvent("pointerdown", { bubbles: true }), now - ago - before));
      /* A browser counts a pointer's clicks in `detail`; a key's click, and an assistive tool's, has none. */
      target.dispatchEvent(at(new win.MouseEvent("click", { bubbles: true, cancelable: true, detail: by === "pointerdown" ? 1 : 0 }), now - ago));
    },
    stop: () => watcher.disconnect(),
  };
}

export function clockAt(iso: string): string {
  return new Date(iso).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
}
