import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ALL_ENDPOINT_SELECTION, DEFAULT_DESKTOP_SETTINGS, type DesktopSnapshotDto, type ObservedDeckDto } from "../lib/bridge";
import type { DesktopSettingsState } from "../hooks/useDesktopSettings";
import { DECK_ORDER_MAX } from "../lib/deckOrder";
import { DEFAULT_DESKTOP_FEATURES, type DeckFleet, type DeckRuntimeState } from "../types";

/*
 * Issue #2801 — the order of the decks on the dashboard.
 *
 * Driven through the REAL Tauri bridge, with the crate's events faked at the
 * `@tauri-apps/api` seam the way `bridge.test.ts` fakes them, because the
 * reshuffle the maintainer reported is made there: the bridge holds the decks
 * in the order their snapshots first ARRIVED, and a Refresh clears that and
 * lets them arrive again. The assertions read the dashboard's sections, which
 * is what a user sees move.
 */

const invoke = vi.fn();
const listeners = new Map<string, (event: { payload: unknown }) => void>();

class MockChannel<T> {
  onmessage?: (value: T) => void;
}

vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: MockChannel }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, callback: (event: { payload: unknown }) => void) => {
    listeners.set(name, callback);
    return () => listeners.delete(name);
  }),
}));

import { AgentOverview } from "./AgentOverview";

const LOCAL = "deck-00000000000010ca";
const ALPHA = "deck-00000000000a1fa0";
const BETA = "deck-00000000000be7a0";
const ALL = [LOCAL, ALPHA, BETA];

const OBSERVED: ObservedDeckDto[] = [
  { deckId: LOCAL, label: "/tmp/deck-local.sock", deckKind: "local" },
  { deckId: ALPHA, label: "dev@alpha", deckKind: "remote", name: "alpha" },
  { deckId: BETA, label: "dev@beta", deckKind: "remote", name: "beta" },
];

/** One deck's snapshot as its watcher emits it, under All Decks with all three observed. */
function deckSnapshot(deckId: string, fleet: string[] = ALL, observed: ObservedDeckDto[] = OBSERVED): DesktopSnapshotDto {
  const entry = observed.find((deck) => deck.deckId === deckId)!;
  return {
    connection: {
      status: "connected",
      deckId,
      socketPath: entry.label,
      deckKind: entry.deckKind ?? "remote",
      clientProtocolVersion: 9,
      serverProtocolVersion: 9,
      clientBuildVersion: "0.1.0",
      daemonBuildVersion: "0.1.0",
      runningAgentCount: 0,
    },
    agents: [],
    protocolVersion: 9,
    source: "daemon",
    allDecks: true,
    fleet,
    observed,
  };
}

function runtime(fleet: DeckFleet): DeckRuntimeState {
  return {
    mode: "live",
    snapshot: fleet[0],
    fleet,
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    getSettings: vi.fn(),
    saveSettings: vi.fn(),
    testEndpoint: vi.fn(),
    secretStatus: vi.fn(),
    storeSecret: vi.fn(),
    forgetSecret: vi.fn(),
    setZoom: vi.fn(async (level: number) => level),
    desktopFeatures: { ...DEFAULT_DESKTOP_FEATURES },
  } as DeckRuntimeState;
}

/** The decks' sections, top to bottom, as the dashboard draws them. */
const shownOrder = () => screen.getAllByTestId("daemon-group").map((section) => section.getAttribute("data-daemon-id"));

/**
 * The live bridge with the dashboard on top of it: every fleet the bridge
 * hands its listener is rendered, as `useDeckRuntime` does.
 */
async function liveDashboard() {
  const { TauriDeckBridge } = await import("../lib/bridge");
  const bridge = new TauriDeckBridge();
  let view: ReturnType<typeof render> | undefined;
  const show = (fleet: DeckFleet) => {
    const element = <AgentOverview runtime={runtime(fleet)} onNavigate={vi.fn()} />;
    if (view) view.rerender(element);
    else view = render(element);
  };
  await bridge.subscribe((fleet) => act(() => show(fleet)), vi.fn());
  const emit = (dto: DesktopSnapshotDto) => act(() => listeners.get("desktop://snapshot")?.({ payload: dto }));
  return {
    bridge,
    emit,
    /** The dashboard's Refresh: a fresh bootstrap of the whole fleet. */
    refresh: async () => {
      const fleet = await bridge.connect();
      act(() => show(fleet));
    },
  };
}

beforeEach(() => {
  window.localStorage.clear();
  invoke.mockReset();
  listeners.clear();
  invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? deckSnapshot(LOCAL) : { ok: true }));
});

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("the decks on the dashboard keep their order (issue #2801)", () => {
  /** Scenario: Three decks are configured; the dashboard first shows them in the configured order, the two remote ones still waiting. The second remote deck's daemon answers before the first one's; the decks stay where they were. */
  it("desktop/deck-order/001: a deck that answers before the one above it does not jump over it", async () => {
    const { bridge, emit, refresh } = await liveDashboard();
    await refresh();
    expect(shownOrder(), "the first frame lists every configured deck in the configured order").toEqual(ALL);

    emit(deckSnapshot(BETA));
    expect(shownOrder()).toEqual(ALL);
    emit(deckSnapshot(ALPHA));
    expect(shownOrder()).toEqual(ALL);
    await bridge.dispose();
  });

  /** Scenario: Three decks have all answered and show in the configured order. The user presses Refresh, and this time the last deck's daemon answers first; the decks stay where they were. */
  it("desktop/deck-order/002: a Refresh does not reorder the decks by which one answers first", async () => {
    const { bridge, emit, refresh } = await liveDashboard();
    await refresh();
    emit(deckSnapshot(ALPHA));
    emit(deckSnapshot(BETA));
    expect(shownOrder()).toEqual(ALL);

    await refresh();
    emit(deckSnapshot(BETA));
    emit(deckSnapshot(ALPHA));
    expect(shownOrder()).toEqual(ALL);
    await bridge.dispose();
  });
});

/*
 * The controls that move a deck, and the saved order, over a fleet the test
 * states directly: three connected decks, local first.
 */

import { createEvent, fireEvent, within } from "@testing-library/react";
import { createFixtureSnapshot } from "../data/fixture";
import { DECK_ORDER_STORAGE_KEY } from "../lib/deckOrder";
import type { DeckSnapshot } from "../types";

const NAMES: Record<string, string> = { [LOCAL]: "Local daemon", [ALPHA]: "alpha", [BETA]: "beta" };

function deck(deckId: string, status: "connected" | "disconnected" = "connected"): DeckSnapshot {
  const snapshot = createFixtureSnapshot(status === "connected" ? "connected" : "disconnected");
  snapshot.agents = [];
  const local = deckId === LOCAL;
  snapshot.connection = {
    ...snapshot.connection,
    status,
    deckId,
    deckKind: local ? "local" : "remote",
    socketPath: local ? "/tmp/deck-local.sock" : `dev@${NAMES[deckId]}`,
    ...(local ? {} : { name: NAMES[deckId] }),
  };
  return snapshot;
}

function section(deckId: string): HTMLElement {
  const found = screen.getAllByTestId("daemon-group").find((candidate) => candidate.getAttribute("data-daemon-id") === deckId);
  expect(found, `no section for ${deckId}`).toBeDefined();
  return found!;
}

function showFleet(fleet: DeckFleet) {
  return render(<AgentOverview runtime={runtime(fleet)} onNavigate={vi.fn()} />);
}

/** What a browser's drag hands each event, enough for the handle and the sections. */
function dragData() {
  const data = new Map<string, string>();
  return {
    effectAllowed: "", dropEffect: "",
    get types() { return [...data.keys()]; },
    setData: (type: string, value: string) => { data.set(type, value); },
    getData: (type: string) => data.get(type) ?? "",
    setDragImage: vi.fn(),
  };
}

/** A drag event at `clientY`: jsdom has no `DragEvent`, so the pointer's place is set on the event by hand. */
function dragAt(kind: "dragOver" | "drop", element: HTMLElement, dataTransfer: unknown, clientY: number) {
  const event = createEvent[kind](element, { dataTransfer });
  Object.defineProperty(event, "clientY", { value: clientY });
  fireEvent(element, event);
}

/** The pointer leaving `element` for `next`: jsdom's drag events carry no `relatedTarget`, so it is set by hand. */
function leaveFor(element: HTMLElement, next: Element | null) {
  const event = createEvent.dragLeave(element);
  Object.defineProperty(event, "relatedTarget", { value: next });
  fireEvent(element, event);
}

/** Pretend `element` is laid out 100px tall from y=100, so its halves are 100–150 and 150–200. */
function laidOut(element: HTMLElement) {
  vi.spyOn(element, "getBoundingClientRect").mockReturnValue({ top: 100, bottom: 200, height: 100, left: 0, right: 800, width: 800, x: 0, y: 100, toJSON: () => ({}) } as DOMRect);
}

describe("moving a deck on the dashboard (issue #2801)", () => {
  /** Scenario: Three decks are on the dashboard. The user drags the last deck's handle onto the top half of the middle deck's section and lets go; the last deck now sits above the middle one, and the section it is over shows where it would land while it is dragged. */
  it("desktop/deck-order/003: dragging a deck's handle onto another deck moves it there", () => {
    showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    expect(shownOrder()).toEqual(ALL);
    const handle = within(section(BETA)).getByTestId("daemon-drag-handle");
    expect(handle).toHaveAccessibleName("Move beta");
    const data = dragData();
    fireEvent.dragStart(handle, { dataTransfer: data });
    expect(section(BETA)).toHaveClass("is-dragged");
    const target = section(ALPHA);
    laidOut(target);
    dragAt("dragOver", target, data, 120);
    expect(target).toHaveAttribute("data-drop", "before");
    dragAt("drop", target, data, 120);
    fireEvent.dragEnd(handle, { dataTransfer: data });
    expect(shownOrder()).toEqual([LOCAL, BETA, ALPHA]);
    expect(screen.getAllByTestId("daemon-group").some((candidate) => candidate.hasAttribute("data-drop"))).toBe(false);

    // And down again, onto the lower half of the last section.
    const back = dragData();
    fireEvent.dragStart(within(section(BETA)).getByTestId("daemon-drag-handle"), { dataTransfer: back });
    laidOut(section(ALPHA));
    dragAt("dragOver", section(ALPHA), back, 180);
    expect(section(ALPHA)).toHaveAttribute("data-drop", "after");
    dragAt("drop", section(ALPHA), back, 180);
    expect(shownOrder()).toEqual(ALL);
  });

  /** Scenario: Three decks are on the dashboard. The user drags the last deck over the top of the middle one, so a line marks where it would land, then moves within that section and out of it again; the line stays while the pointer is inside the section and goes once it leaves, so no line is left where letting go would do nothing. */
  it("desktop/deck-order/003: the drop line goes when the pointer leaves the section", () => {
    showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    const data = dragData();
    fireEvent.dragStart(within(section(BETA)).getByTestId("daemon-drag-handle"), { dataTransfer: data });
    const target = section(ALPHA);
    laidOut(target);
    dragAt("dragOver", target, data, 120);
    expect(target).toHaveAttribute("data-drop", "before");
    leaveFor(target, within(target).getByTestId("daemon-drag-handle"));
    expect(target).toHaveAttribute("data-drop", "before");
    leaveFor(target, section(BETA));
    expect(target).not.toHaveAttribute("data-drop");
    dragAt("dragOver", target, data, 180);
    expect(target).toHaveAttribute("data-drop", "after");
    leaveFor(target, null);
    expect(target).not.toHaveAttribute("data-drop");
    expect(shownOrder()).toEqual(ALL);
  });

  /** Scenario: Three decks are on the dashboard. Something that is not a deck — a file from the desktop, say — is dragged over a deck's section and dropped there; the decks do not move. */
  it("desktop/deck-order/003: a drop that is not a deck moves nothing", () => {
    showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    fireEvent.dragStart(within(section(BETA)).getByTestId("daemon-drag-handle"), { dataTransfer: dragData() });
    const foreign = { types: ["Files"], dropEffect: "", getData: () => "" };
    laidOut(section(LOCAL));
    dragAt("dragOver", section(LOCAL), foreign, 120);
    dragAt("drop", section(LOCAL), foreign, 120);
    expect(shownOrder()).toEqual(ALL);
  });

  /** Scenario: Three decks are on the dashboard. The user tabs to the middle deck's drag handle and presses the down arrow, then the up arrow twice; the deck moves one place each time, and the handle keeps the keyboard focus. */
  it("desktop/deck-order/004: the arrow keys on a focused handle move its deck one place", async () => {
    showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    const handle = within(section(ALPHA)).getByTestId("daemon-drag-handle");
    expect(handle.tagName).toBe("BUTTON");
    expect(handle).toHaveAttribute("aria-keyshortcuts", "ArrowUp ArrowDown");
    handle.focus();
    fireEvent.keyDown(handle, { key: "ArrowDown" });
    expect(shownOrder()).toEqual([LOCAL, BETA, ALPHA]);
    await act(async () => { await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined))); });
    expect(within(section(ALPHA)).getByTestId("daemon-drag-handle")).toHaveFocus();
    fireEvent.keyDown(within(section(ALPHA)).getByTestId("daemon-drag-handle"), { key: "ArrowUp" });
    fireEvent.keyDown(within(section(ALPHA)).getByTestId("daemon-drag-handle"), { key: "ArrowUp" });
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);
    // A modified arrow is someone else's shortcut, and moves nothing.
    fireEvent.keyDown(within(section(ALPHA)).getByTestId("daemon-drag-handle"), { key: "ArrowDown", altKey: true });
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);
  });

  /** Scenario: Three decks are on the dashboard. The user opens the middle deck's ⋯ menu and chooses Move up, then opens the top deck's menu: Move up is disabled there and Move down moves it back. The bottom deck's Move down is disabled. */
  it("desktop/deck-order/005: a deck's ⋯ menu moves it up or down, and not past either end", () => {
    showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    const openMenu = (deckId: string) => {
      fireEvent.click(within(section(deckId)).getByTestId("daemon-more"));
      return within(section(deckId)).getByRole("menu");
    };
    fireEvent.click(within(openMenu(ALPHA)).getByRole("menuitem", { name: "Move up" }));
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);
    const top = openMenu(ALPHA);
    expect(within(top).getByRole("menuitem", { name: "Move up" })).toBeDisabled();
    fireEvent.click(within(top).getByRole("menuitem", { name: "Move down" }));
    expect(shownOrder()).toEqual(ALL);
    expect(within(openMenu(BETA)).getByRole("menuitem", { name: "Move down" })).toBeDisabled();
  });

  /** Scenario: With one deck on the dashboard there is nothing to move it past: its section has no drag handle, and its ⋯ menu offers no Move up or Move down. */
  it("desktop/deck-order/005: a lone deck offers no way to move it", () => {
    showFleet([deck(LOCAL)]);
    expect(within(section(LOCAL)).queryByTestId("daemon-drag-handle")).toBeNull();
    expect(within(section(LOCAL)).queryByTestId("daemon-more")).toBeNull();
  });

  /** Scenario: The user moves the last deck to the top, then closes and reopens the app; the decks come back in the order the user left them, whatever order the app lists them in. */
  it("desktop/deck-order/006: the order is saved and survives a restart of the app", () => {
    const view = showFleet([deck(LOCAL), deck(ALPHA), deck(BETA)]);
    const handle = within(section(BETA)).getByTestId("daemon-drag-handle");
    fireEvent.keyDown(handle, { key: "ArrowUp" });
    fireEvent.keyDown(within(section(BETA)).getByTestId("daemon-drag-handle"), { key: "ArrowUp" });
    expect(shownOrder()).toEqual([BETA, LOCAL, ALPHA]);
    expect(JSON.parse(window.localStorage.getItem(DECK_ORDER_STORAGE_KEY) ?? "{}")).toEqual({ decks: [BETA, LOCAL, ALPHA] });
    view.unmount();

    showFleet([deck(ALPHA), deck(LOCAL), deck(BETA)]);
    expect(shownOrder()).toEqual([BETA, LOCAL, ALPHA]);
  });

  /** Scenario: Two decks are arranged with the remote one on top. The user adds a third deck; it appears at the bottom. The middle deck's daemon then drops off and reconnects, and the top deck is removed in Settings: the other decks never move. */
  it("desktop/deck-order/007: a new deck goes last, and a reconnect or a removal moves no other deck", () => {
    const view = showFleet([deck(LOCAL), deck(ALPHA)]);
    fireEvent.keyDown(within(section(ALPHA)).getByTestId("daemon-drag-handle"), { key: "ArrowUp" });
    expect(shownOrder()).toEqual([ALPHA, LOCAL]);

    // Added: the app lists it first (it answered first), and it still goes last.
    view.rerender(<AgentOverview runtime={runtime([deck(BETA), deck(LOCAL), deck(ALPHA)])} onNavigate={vi.fn()} />);
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);

    // The local daemon drops off and comes back: nothing moves.
    view.rerender(<AgentOverview runtime={runtime([deck(BETA), deck(LOCAL, "disconnected"), deck(ALPHA)])} onNavigate={vi.fn()} />);
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);
    view.rerender(<AgentOverview runtime={runtime([deck(LOCAL), deck(ALPHA), deck(BETA)])} onNavigate={vi.fn()} />);
    expect(shownOrder()).toEqual([ALPHA, LOCAL, BETA]);

    // The top deck is removed: the rest keep their order.
    view.rerender(<AgentOverview runtime={runtime([deck(BETA), deck(LOCAL)])} onNavigate={vi.fn()} />);
    expect(shownOrder()).toEqual([LOCAL, BETA]);
  });

  /** Scenario: The saved order is full of daemons removed long ago, with the two configured remote daemons oldest in it. The user switches the Daemon selector to All daemons, and for a moment the Dashboard still shows the one daemon it showed before; then every daemon arrives. The two remote daemons keep their places at the top and this machine goes last, rather than a remote daemon being forgotten in that moment and sent to the bottom. */
  it("desktop/deck-order/007: switching to All daemons forgets no configured deck before the fleet arrives", () => {
    const removed = Array.from({ length: DECK_ORDER_MAX }, (_, at) => `deck-removed-${at}`);
    window.localStorage.setItem(DECK_ORDER_STORAGE_KEY, JSON.stringify({ decks: [BETA, ALPHA, ...removed] }));
    const settings: DesktopSettingsState = {
      settings: {
        ...structuredClone(DEFAULT_DESKTOP_SETTINGS),
        endpoints: {
          selection: ALL_ENDPOINT_SELECTION,
          remote: [{ id: "alpha", host: "alpha", port: 22 }, { id: "beta", host: "beta", port: 22 }],
        },
      },
      loaded: true,
      chosen: true,
      save: () => undefined,
    };
    const view = render(<AgentOverview runtime={runtime([deck(ALPHA)])} settings={settings} onNavigate={vi.fn()} />);
    expect(JSON.parse(window.localStorage.getItem(DECK_ORDER_STORAGE_KEY) ?? "{}").decks.slice(0, 2)).toEqual([BETA, ALPHA]);
    view.rerender(<AgentOverview runtime={runtime([deck(LOCAL), deck(ALPHA), deck(BETA)])} settings={settings} onNavigate={vi.fn()} />);
    expect(shownOrder()).toEqual([BETA, ALPHA, LOCAL]);
    const saved: string[] = JSON.parse(window.localStorage.getItem(DECK_ORDER_STORAGE_KEY) ?? "{}").decks;
    expect(saved).toHaveLength(DECK_ORDER_MAX);
    expect(saved.slice(0, 2)).toEqual([BETA, ALPHA]);
    expect(saved.at(-1)).toBe(LOCAL);
  });
});
