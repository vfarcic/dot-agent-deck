import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
/*
  The shipped stylesheet, loaded so the assertions below can read COMPUTED
  declarations rather than only class names. Vitest's `css: true` hands it to
  JSDOM, which applies the cascade — so a cell's `white-space` here is the one
  `styles.css` really gives it, and deleting the rule fails the test. JSDOM
  still performs no LAYOUT: nothing in this file measures a height, and no
  assertion pretends to.
*/
import "../styles.css";
/*
  The same stylesheet as SOURCE, for the one assertion JSDOM cannot make: it
  does not evaluate media queries at all, so a `display: none` inside one is
  invisible to `getComputedStyle` and the only way to see it is to read the
  rules.
*/
import stylesheetSource from "../styles.css?raw";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureSnapshot, FIXTURE_DAEMON_ID, FIXTURE_PENDING_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID, FIXTURE_UNREACHABLE_DAEMON_ID } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, type DesktopSettingsDto, type DesktopSnapshotDto, mapDesktopSnapshot, PENDING_DECK_MESSAGE, fixtureDesktopFeatures, pendingDeckSnapshot, statusFromDaemon, unconfiguredDeckSnapshot } from "../lib/bridge";
import { tuiStatusWords } from "../test/tuiStatusWords";
import { DISPLAY_LIMITS } from "../lib/displayText";
import { ENDED_ROLE_WORDS } from "../lib/endedRoles";
import { UNREPORTED } from "../types";
import type { AgentSession, DeckRuntimeState, DeckSnapshot, DeckView } from "../types";

/**
 * The overview's central claim is that it mounts no terminal. Spying on the
 * mock rather than only querying the DOM makes that a POSITIVE assertion: a
 * `TerminalViewport` that mounted and immediately unmounted, or one rendered
 * off-screen, still trips this.
 */
const terminalMounted = vi.fn();
vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => {
    terminalMounted(agentId);
    return <pre data-testid={`terminal-${agentId}`}>terminal</pre>;
  },
}));

import { DeckShell } from "../App";
import { VoiceOn } from "../hooks/useVoiceOn";
import type { DesktopSettingsState } from "../hooks/useDesktopSettings";
import logoUrl from "../assets/logo.svg";
import { agentDomKey, agentKey, AgentOverview, ALL_OVERVIEW_COLUMNS, countByStatus, OVERVIEW_CLOCK_TICK_MS, anonymousOrchestrationKey, DEFAULT_OVERVIEW_COLUMNS, gridTemplateFor, groupAgents, groupKey, hoistedCwdOf, orderedColumns, OVERVIEW_COLUMNS_STORAGE_KEY, PERMANENT_COLUMN, readStoredColumns, type OverviewAgent, type OverviewGroupKind, overviewFilterFacts, toOverviewAgent } from "./AgentOverview";
import { filterDashboardAgents } from "../lib/dashboardFilter";
import { DeckSelector } from "./DeckSelector";
import { AgentTile } from "./AgentTile";
import { OpenPullRequest } from "../lib/prBrowser";

// Existing overview/deck navigation cases exercise the experimental surface.
// Each shipped-default case below removes this query parameter explicitly.
beforeEach(() => {
  window.history.replaceState({}, "", "/?fixture=1&experimental=1");
  window.sessionStorage.clear();
});

/**
 * Every codepoint the render seam must strip, enumerated rather than sampled —
 * the same fixture shape, and the same reason, as
 * `strip_control_and_bidi_covers_every_bidi_codepoint` in
 * `src/untrusted_text.rs`: a range typo leaves one override live, and one is
 * all a spoof needs. The ANSI escape, NUL, BEL, newline, carriage return, DEL
 * and two C1 controls first; then all twelve bidi formatting and override
 * codepoints, which no "is this a control character" test catches.
 */
const HOSTILE_CODEPOINTS = [
  "\u001b", "\u0000", "\u0007", "\n", "\r", "\u007f", "\u0085", "\u009b",
  "\u202a", "\u202b", "\u202c", "\u202d", "\u202e",
  "\u2066", "\u2067", "\u2068", "\u2069",
  "\u200e", "\u200f", "\u061c",
];

/** What a reader sees without opening any `<details>`: the element's text with every disclosure removed. */
function textOutsideDisclosures(element: HTMLElement): string {
  const copy = element.cloneNode(true) as HTMLElement;
  copy.querySelectorAll("details").forEach((disclosure) => disclosure.remove());
  return copy.textContent ?? "";
}

function runtime(overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const base = createFixtureSnapshot("crowded");
  return {
    mode: "fixture",
    snapshot: base,
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true }) as import("../types").DeckActionResult),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    // PRD #819 M6: the runtime's project surface. The overview does not use it,
    // but `DeckRuntimeState` is one shape and a fake that omits a member of it
    // stops type-checking — which is the point of it being on the interface.
    setZoom: vi.fn(async (level: number) => level),
    // PRD #741 M10: no deck is reachable from a test runtime, and the state that
    // says so is the same one the browser preview reports.
    testEndpoint: vi.fn(async (_settings, selection: string) => ({
      endpointId: selection,
      deck: selection,
      state: "ssh_unavailable" as const,
      ok: false,
      message: "No daemon is reachable from this test runtime.",
      disclosureKnown: false,
      forwards: [],
      knownHosts: [],
      clientProtocolVersion: 0,
      clientBuildVersion: "test",
    })),
    // PRD #802 M4: no OS keychain is reachable from a test runtime, and the
    // state that says so is the same one the browser preview reports.
    secretStatus: vi.fn(async () => ({ stored: false, problem: "No credential store is reachable from this test runtime." })),
    storeSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
    forgetSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
    // PRD #803 made the settings pair part of the runtime contract, and the
    // DeckShell cases below mount the whole app, so the hook calls these. The
    // overview itself reads no setting; these only have to resolve.
    getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS) })),
    saveSettings: vi.fn(async (settings: DesktopSettingsDto) => structuredClone(settings)),
    ...{ desktopFeatures: fixtureDesktopFeatures() },
    ...overrides,
    /*
      PRD #742 M4: the fleet, derived from whatever `snapshot` this test asked
      for unless the test states one of its own. Derived rather than required
      so a single-deck case stays one line — and derived from `overrides` so
      `fleet[0]` and `snapshot` cannot silently describe two different decks,
      which is the invariant `DeckRuntimeState` documents.
    */
    fleet: overrides.fleet ?? [overrides.snapshot ?? base],
  };
}

describe("disconnected daemon actions (issue #1490)", () => {
  const cases = (["local", "remote"] as const).flatMap((deckKind) =>
    (["not-running", "running-not-connected", "unknown"] as const).map((kind) => ({ deckKind, kind })));

  /// Scenario: With experimental features off, a local or remote deck offers one remedy selected by its disconnected reason.
  /// An unreachable host explains why retrying is the available action.
  it.each(cases)("offers one action for $deckKind / $kind with experimental off", ({ deckKind, kind }) => {
    window.history.replaceState({}, "", "/");
    const snapshot = createFixtureSnapshot("disconnected");
    const host = deckKind === "local" ? "this machine" : "deploy@build-box:2222";
    const message = kind === "unknown"
      ? `The app cannot reach ${host} over ssh. Check that the host is up and reachable from this machine.`
      : kind === "not-running" ? `No daemon is running on ${host}.` : `A daemon is running on ${host}, but the app is not connected to it. Reconnect to try again.`;
    snapshot.connection = {
      ...snapshot.connection, deckKind,
      disconnectedReason: { kind, action: kind === "not-running" ? "start-daemon" : "reconnect", message, host },
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot, desktopFeatures: fixtureDesktopFeatures("") })} onNavigate={vi.fn()} />);
    const note = screen.getByTestId("overview-disconnected");
    const buttons = within(note).getAllByRole("button");
    expect(buttons).toHaveLength(1);
    expect(buttons[0]).toHaveAccessibleName(kind === "not-running" ? "Start daemon" : "Reconnect");
    expect(note).toHaveTextContent(message);
    if (kind === "not-running") {
      expect(within(note).getByTestId("start-daemon")).toBeVisible();
      expect(within(note).queryByRole("button", { name: "Reconnect" })).not.toBeInTheDocument();
      expect(note).not.toHaveTextContent("Start one, then reconnect.");
    } else {
      expect(within(note).queryByRole("button", { name: "Start daemon" })).not.toBeInTheDocument();
    }
  });
});

describe("failed starts and connection errors per deck (PR #1623 review)", () => {
  /** A disconnected deck with no daemon, named by `deckId`. */
  function notRunningDeck(deckId: string, host: string): DeckSnapshot {
    const snapshot = createFixtureSnapshot("disconnected");
    snapshot.agents = [];
    snapshot.connection = {
      ...snapshot.connection, deckId, deckKind: "remote", socketPath: host,
      message: `ssh tunnel to ${host} failed: Connection refused`,
      disconnectedReason: { kind: "not-running", action: "start-daemon", message: `No daemon is running on ${host}.`, host },
    };
    return snapshot;
  }

  function card(deckId: string): HTMLElement {
    const group = screen.getAllByTestId("daemon-group").find((section) => section.getAttribute("data-daemon-id") === deckId);
    expect(group).toBeDefined();
    return group!;
  }

  async function startOn(deckId: string) {
    fireEvent.click(within(card(deckId)).getByTestId("start-daemon"));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Start daemon" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  }

  /// Scenario: Two decks with no daemon both fail to start. Each card keeps its own failure sentence and technical detail;
  /// Reconnect on one clears only that one, and the other deck connecting clears only its own.
  it("keeps each deck's start error on its own card", async () => {
    const { StartDaemonError } = await import("../lib/actionError");
    const first = notRunningDeck("deck-00000000000000a1", "deploy@alpha");
    const second = notRunningDeck("deck-00000000000000b2", "deploy@beta");
    const runAction = vi.fn(async (action: import("../types").DeckAction) => {
      const deckId = "deckId" in action ? action.deckId : undefined;
      throw new StartDaemonError(`Could not start the daemon on ${deckId}.`, "start-failed", `ssh said no to ${deckId}`);
    });
    const reconnect = vi.fn(async () => undefined);
    const live = (fleet: DeckSnapshot[]) => runtime({ mode: "live", snapshot: fleet[0], fleet, runAction, reconnect, desktopFeatures: fixtureDesktopFeatures("") });
    window.history.replaceState({}, "", "/");
    const { rerender } = render(<AgentOverview runtime={live([first, second])} onNavigate={vi.fn()} />);

    await startOn(first.connection.deckId!);
    await startOn(second.connection.deckId!);
    for (const deckId of [first.connection.deckId!, second.connection.deckId!]) {
      const error = within(card(deckId)).getByTestId("overview-start-error");
      expect(error).toHaveTextContent(`Could not start the daemon on ${deckId}.`);
      expect(within(error).getByTestId("connection-detail")).toHaveTextContent(`ssh said no to ${deckId}`);
    }

    // Reconnect on the second card clears the second card's error alone.
    const secondReason = { ...second, connection: { ...second.connection, disconnectedReason: { ...second.connection.disconnectedReason!, kind: "running-not-connected" as const, action: "reconnect" as const } } };
    rerender(<AgentOverview runtime={live([first, secondReason])} onNavigate={vi.fn()} />);
    expect(within(card(second.connection.deckId!)).getByTestId("overview-start-error")).toBeInTheDocument();
    fireEvent.click(within(card(second.connection.deckId!)).getByRole("button", { name: "Reconnect" }));
    // Issue #1994: and it reconnects the second deck alone, by name.
    expect(reconnect).toHaveBeenCalledExactlyOnceWith(second.connection.deckId);
    expect(within(card(second.connection.deckId!)).queryByTestId("overview-start-error")).not.toBeInTheDocument();
    expect(within(card(first.connection.deckId!)).getByTestId("overview-start-error")).toBeInTheDocument();

    // The second deck connecting leaves the first deck's error where it is.
    const connectedSecond = createFixtureSnapshot("connected");
    connectedSecond.connection = { ...connectedSecond.connection, deckId: second.connection.deckId };
    rerender(<AgentOverview runtime={live([first, connectedSecond])} onNavigate={vi.fn()} />);
    expect(within(card(first.connection.deckId!)).getByTestId("overview-start-error")).toBeInTheDocument();

    // The first deck connecting clears its own: disconnected again, it shows none.
    const connectedFirst = createFixtureSnapshot("connected");
    connectedFirst.connection = { ...connectedFirst.connection, deckId: first.connection.deckId };
    rerender(<AgentOverview runtime={live([connectedFirst, connectedSecond])} onNavigate={vi.fn()} />);
    rerender(<AgentOverview runtime={live([first, connectedSecond])} onNavigate={vi.fn()} />);
    expect(within(card(first.connection.deckId!)).queryByTestId("overview-start-error")).not.toBeInTheDocument();
  });

  /// Scenario: A disconnected deck whose reason replaces the headline still shows the real connection error on its card,
  /// and its technical details carry the connection's own detail beside the reason's.
  it("keeps the connection error visible beside the reason", () => {
    window.history.replaceState({}, "", "/");
    const deck = notRunningDeck("deck-00000000000000c3", "deploy@gamma");
    deck.connection = {
      ...deck.connection,
      detail: "handshake refused: untrusted socket owner",
      disconnectedReason: { ...deck.connection.disconnectedReason!, detail: "daemon probe: nothing at /run/deck.sock" },
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot: deck, desktopFeatures: fixtureDesktopFeatures("") })} onNavigate={vi.fn()} />);
    const group = card("deck-00000000000000c3");
    expect(within(group).getByTestId("overview-disconnected")).toHaveTextContent("No daemon is running on deploy@gamma.");
    expect(within(group).getByTestId("daemon-state")).toHaveTextContent("ssh tunnel to deploy@gamma failed: Connection refused");
    const detail = within(within(group).getByTestId("overview-disconnected")).getByTestId("connection-detail");
    expect(detail).toHaveTextContent("handshake refused: untrusted socket owner");
    expect(detail).toHaveTextContent("daemon probe: nothing at /run/deck.sock");
  });
});

describe.each(["selector", "overview"] as const)("%s voice toggle", (surface) => {
  /// Scenario: Turning voice on and off keeps this numbered desktop surface mounted without React reporting a changed hook order.
  /// The selector and the overview each have hooks after their voice-number visibility check.
  it("keeps the hook order stable off, on, and off", () => {
    const deck = runtime();
    const settings: DesktopSettingsState = {
      settings: structuredClone(DEFAULT_DESKTOP_SETTINGS),
      loaded: true,
      chosen: true,
      save: () => undefined,
    };
    const body = surface === "overview"
      ? <AgentOverview runtime={deck} settings={settings} onNavigate={vi.fn()} />
      : <DeckSelector settings={settings} connection={deck.snapshot.connection} />;
    const errors: string[] = [];
    const error = vi.spyOn(console, "error").mockImplementation((...args: unknown[]) => {
      errors.push(args.map(String).join(" "));
    });
    try {
      const { rerender } = render(<VoiceOn.Provider value={false}>{body}</VoiceOn.Provider>);
      rerender(<VoiceOn.Provider value={true}>{body}</VoiceOn.Provider>);
      rerender(<VoiceOn.Provider value={false}>{body}</VoiceOn.Provider>);
      expect(errors.filter((message) => /order of Hooks|Rendered (more|fewer) hooks/i.test(message))).toEqual([]);
    } finally {
      error.mockRestore();
    }
  });
});

/**
 * The overview with EVERY column on screen, which is what most of this file is
 * about: what a cell says, not which cells are chosen. The choice is seeded
 * through the same `localStorage` key a user's own click lands in, so this is a
 * real state of the screen rather than a test-only path — and it keeps these
 * tests honest about the one thing that changed under them in M12, which is the
 * DEFAULT set and not any cell's content.
 *
 * Tests about the defaults, the picker and persistence use
 * `renderOverviewWithStoredColumns` instead.
 */
function renderOverview(overrides: Partial<DeckRuntimeState> = {}) {
  window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
  return render(<AgentOverview runtime={runtime(overrides)} onNavigate={vi.fn()} />);
}

/**
 * The overview against a literal stored value — `undefined` for a first visit
 * with nothing stored at all, and otherwise exactly the bytes an older build,
 * or something else entirely, left in that key.
 */
function renderOverviewWithStoredColumns(stored: string | undefined, overrides: Partial<DeckRuntimeState> = {}) {
  if (stored === undefined) window.localStorage.removeItem(OVERVIEW_COLUMNS_STORAGE_KEY);
  else window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, stored);
  return render(<AgentOverview runtime={runtime(overrides)} onNavigate={vi.fn()} />);
}

describe("dashboard filter controls", () => {
  beforeEach(() => window.localStorage.clear());

  function filterFleet() {
    const snapshot = createFixtureSnapshot("connected");
    const seed = snapshot.agents[0];
    snapshot.connection.name = "local-box";
    snapshot.agents = [
      { ...seed, id: "keep", displayName: "Keep sentinel", tab: { kind: "dashboard" } },
      { ...seed, id: "hide", displayName: "Hide sentinel", tab: { kind: "dashboard" } },
      { ...seed, id: "role", displayName: "Review worker", tab: { kind: "orchestration", name: "Release review", orchestrationId: "review-run", roleName: "reviewer", roleIndex: 0, isStartRole: true } },
    ];
    const remote: DeckSnapshot = {
      ...snapshot,
      connection: { ...snapshot.connection, deckId: "filter-remote", name: "build-box", socketPath: "build@remote" },
      agents: [{ ...seed, id: "remote", daemonId: "filter-remote", displayName: "Remote sentinel", tab: { kind: "dashboard" } }],
    };
    return { snapshot, fleet: [snapshot, remote] };
  }

  /// Scenario: enter a name in the shipped dashboard header, without experimental features enabled. Show all stays visible even with no matches and restores every agent in one click; fleet instrument counts retain their unfiltered meaning.
  it("shows Show all for an active filter and restores the full fleet in one click", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    renderOverviewWithStoredColumns(undefined, filterFleet());
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(4);
    expect(screen.queryByRole("button", { name: "Show all" })).not.toBeInTheDocument();
    const counts = screen.getAllByTestId(/^overview-count-/).map((instrument) => instrument.textContent);
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Keep sentinel" } });
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
    expect(screen.getByText(/Showing 1 of 4 agents/)).toBeVisible();
    expect(screen.getAllByTestId(/^overview-count-/).map((instrument) => instrument.textContent)).toEqual(counts);
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "no-such-agent" } });
    expect(screen.queryAllByTestId(/^overview-agent-/)).toHaveLength(0);
    const showAll = screen.getByRole("button", { name: "Show all" });
    expect(showAll).toBeVisible();
    fireEvent.click(showAll);
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(4);
    expect(screen.getByRole("textbox", { name: "Filter agents" })).toHaveValue("");
    expect(screen.queryByRole("button", { name: "Show all" })).not.toBeInTheDocument();
  });

  /// Scenario: select a name that excludes a whole daemon and an orchestration card. Both empty groups collapse to a visible no-matching-agents line instead of disappearing without explanation.
  it("explains empty daemon and orchestration groups", () => {
    renderOverviewWithStoredColumns(undefined, filterFleet());
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Keep sentinel" } });
    expect(screen.getByText(/build-box: no matching agents/i)).toBeVisible();
    expect(screen.getByText(/Release review: no matching agents/i)).toBeVisible();
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
  });

  /// Scenario: type a space into the empty filter box, then a name after it. The box keeps the space as typed, every agent stays shown with no Show all until a name follows, and the name then matches with the space ignored.
  it("keeps a leading space typed into the empty filter box", () => {
    renderOverviewWithStoredColumns(undefined, filterFleet());
    const box = screen.getByRole("textbox", { name: "Filter agents" });
    fireEvent.change(box, { target: { value: " " } });
    expect(box).toHaveValue(" ");
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(4);
    expect(screen.queryByRole("button", { name: "Show all" })).not.toBeInTheDocument();
    fireEvent.change(box, { target: { value: " Keep sentinel" } });
    expect(box).toHaveValue(" Keep sentinel");
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
  });

  /// Scenario: filter a fleet in which one connected daemon has no agents at all. While the filter is active that daemon collapses to its "no matching agents" line like any other daemon the filter empties, instead of its first-run card; Show all brings the first-run card back.
  it("collapses a connected daemon with no agents while filtering", () => {
    const input = filterFleet();
    const empty: DeckSnapshot = {
      ...input.snapshot,
      connection: { ...input.snapshot.connection, deckId: "filter-empty", name: "empty-box", socketPath: "empty@remote" },
      agents: [],
    };
    renderOverviewWithStoredColumns(undefined, { ...input, fleet: [...input.fleet, empty] });
    expect(screen.getByTestId("overview-first-run")).toBeVisible();
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Keep sentinel" } });
    expect(screen.getByText(/empty-box: no matching agents/i)).toBeVisible();
    expect(screen.queryByTestId("overview-first-run")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(screen.getByTestId("overview-first-run")).toBeVisible();
  });

  /// Scenario: remove the active text facet with its own chip control. Its query empties and every previously hidden agent returns without using Show all.
  it("removes the text facet through its chip", () => {
    renderOverviewWithStoredColumns(undefined, filterFleet());
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Keep sentinel" } });
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Remove text filter" }));
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(4);
    expect(screen.getByRole("textbox", { name: "Filter agents" })).toHaveValue("");
  });

  /// Scenario: hide the first row while voice numbers are visible and press 1. The first remaining visible row opens, even though it was not number 1 in the unfiltered fleet.
  it("numbers and opens the filtered rows", () => {
    const input = filterFleet();
    const navigate = vi.fn();
    render(<VoiceOn.Provider value={true}><AgentOverview runtime={runtime(input)} onNavigate={navigate} /></VoiceOn.Provider>);
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Hide sentinel" } });
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
    const row = screen.getByTestId(`overview-agent-${agentDomKey(input.snapshot.agents[1])}`);
    expect(row).toHaveTextContent("1");
    fireEvent.keyDown(document.body, { key: "1" });
    expect(navigate).toHaveBeenCalledWith({ kind: "agent", deckId: input.snapshot.agents[1].daemonId, agentId: "hide", from: "overview" });
  });

  /// Scenario: filter a fleet whose agent's last prompt carries a sentinel, first by the agent's name and then by the sentinel itself. The window session's stored filter holds the sentinel only once the user typed it as the filter text — the fleet's prompts are never copied there.
  it("stores an agent's prompt only when the user typed it as the filter text", () => {
    const prompt = "PROMPT-SENTINEL-1496";
    const input = filterFleet();
    input.snapshot.agents[0] = { ...input.snapshot.agents[0], lastUserPrompt: `Fix ${prompt} now` };
    renderOverviewWithStoredColumns(undefined, input);
    const stored = () => Array.from({ length: window.sessionStorage.length }, (_, at) => window.sessionStorage.getItem(window.sessionStorage.key(at) ?? "") ?? "").join("\n");
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Keep sentinel" } });
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
    expect(stored()).toContain("Keep sentinel");
    expect(stored()).not.toContain(prompt);
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: prompt } });
    expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
    expect(stored()).toContain(prompt);
  });
});

/** The legend's labels, which is the columns as a reader sees them named. */
function legendLabels(): (string | null)[] {
  return Array.from(document.querySelectorAll(".overview-legend > span")).map((span) => span.textContent);
}

/** The column headers of one group card, which is what a screen reader gets. */
function headerLabels(scope: HTMLElement): (string | null)[] {
  return within(scope).getAllByRole("columnheader").map((header) => header.textContent);
}

/**
 * The agent rows inside `scope`. Each group is a real table, so its `<thead>`
 * contributes a row too — present for a screen reader, and not one of these.
 */
function rows(scope: HTMLElement): HTMLElement[] {
  return within(scope).queryAllByRole("row").filter((row) => row.classList.contains("overview-row"));
}

/** The agent name each row renders, in the order the rows appear. */
function rowNames(scope: HTMLElement): (string | null | undefined)[] {
  return rows(scope).map((row) => row.querySelector(".overview-agent-name strong")?.textContent);
}

/** Every `title` a screen renders — the other half of what a reader sees. */
function titlesOf(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll("[title]")).map((node) => node.getAttribute("title") ?? "");
}

/**
 * The identity-bearing attributes a rendered screen carries. These are the half
 * of the render seam the text and `title` sweeps never reach, which is how raw,
 * unbounded daemon strings kept arriving here after both of those were closed.
 */
const IDENTITY_ATTRIBUTES = ["id", "data-testid", "data-group-id", "data-daemon-id", "aria-labelledby"];

function identityAttributes(container: HTMLElement): { name: string; value: string }[] {
  return Array.from(container.querySelectorAll("*")).flatMap((node) =>
    IDENTITY_ATTRIBUTES.flatMap((name) => {
      const value = node.getAttribute(name);
      return value === null ? [] : [{ name, value }];
    }),
  );
}

/** One group's card, addressed exactly the way the component keys it. */
function groupCard(kind: OverviewGroupKind, id: string): HTMLElement {
  return screen.getByTestId(`overview-group-${groupKey(kind, id)}`);
}

/** Every fleet instrument in the header, in the order the top bar shows them. */
const COUNTERS = ["agents", "working", "needs-input", "error", "idle", "groups"] as const;

function counterText(): string[] {
  return COUNTERS.map((name) => screen.getByTestId(`overview-count-${name}`).querySelector("strong")?.textContent ?? "");
}

/** The crowded snapshot with its whole fleet replaced by one hand-built agent. */
function snapshotWithAgent(overrides: Partial<AgentSession>): DeckSnapshot {
  const base = createFixtureSnapshot("crowded");
  const [first] = base.agents;
  return { ...base, agents: [{ ...(first as AgentSession), ...overrides }] };
}

describe("AgentOverview", () => {
  beforeEach(() => {
    terminalMounted.mockClear();
    window.localStorage.clear();
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })));
  });

  afterEach(() => vi.unstubAllGlobals());

  /** Scenario: Renders an orchestration as one unit, in role order, with the orchestrator identifiable. */
  it("renders an orchestration as one unit, in role order, with the orchestrator identifiable", () => {
    renderOverview();

    const prd = groupCard("orchestration", "orc-745");
    expect(prd).toHaveAttribute("data-group-kind", "orchestration");
    expect(within(prd).getByRole("heading", { name: "PRD 745 · agent dashboard" })).toBeVisible();
    // The fixture declares these six out of role order on purpose.
    expect(rowNames(prd)).toEqual(["orchestrator", "coder", "tester", "reviewer", "docs", "release"]);
    const coordinator = within(prd).getByText("ORCHESTRATOR");
    expect(within(prd).getAllByText("ORCHESTRATOR")).toHaveLength(1);
    expect(rows(prd)[0]).toContainElement(coordinator);
  });

  /** Scenario: Marks the start role as coordinator even when it is not the first role. */
  it("marks the start role as coordinator even when it is not the first role", () => {
    renderOverview();

    const dotAi = groupCard("orchestration", "orc-dot-ai");
    expect(rowNames(dotAi)).toEqual(["writer", "reviewer", "orchestrator", "publisher"]);
    expect(rows(dotAi)[2]).toContainElement(within(dotAi).getByText("ORCHESTRATOR"));
  });

  /** Scenario: Buckets mode tabs and untabbed panes into their own groups. */
  it("buckets mode tabs and untabbed panes into their own groups", () => {
    renderOverview();

    const mode = groupCard("mode", "review");
    expect(mode).toHaveAttribute("data-group-kind", "mode");
    expect(rows(mode)).toHaveLength(2);

    const standalone = groupCard("standalone", "standalone");
    expect(standalone).toHaveAttribute("data-group-kind", "standalone");
    expect(rows(standalone)).toHaveLength(3);
    expect(within(standalone).queryByText("ORCHESTRATOR")).not.toBeInTheDocument();
  });

  /**
   * Scenario: render the crowded overview and read the group cards in document
   * order. The standalone card must lead, ahead of both orchestration cards and
   * the mode card — the pure-function order proves what `groupAgents` returns,
   * this proves the screen a user actually sees matches it.
   */
  it("presents the standalone card first on the screen, not only first in the grouping", () => {
    renderOverview();

    const cards = screen.getAllByRole("article");
    expect(cards.map((card) => [card.getAttribute("data-group-kind"), card.getAttribute("data-group-id")])).toEqual([
      ["standalone", "standalone"],
      ["orchestration", "orc-745"],
      ["orchestration", "orc-dot-ai"],
      ["mode", "review"],
    ]);

    // Document position, not query order: the leading card genuinely precedes
    // every other card in the rendered tree.
    const [leading, ...rest] = cards;
    for (const card of rest) {
      expect(leading.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeGreaterThan(0);
    }
  });

  it("renders every agent and every group of the crowded scenario", () => {
    const snapshot = createFixtureSnapshot("crowded");
    expect(snapshot.agents).toHaveLength(15);
    renderOverview({ snapshot });

    for (const agent of snapshot.agents) {
      expect(screen.getByTestId(`overview-agent-${agentKey(agent)}`)).toBeVisible();
    }
    expect(rows(document.body)).toHaveLength(15);
    expect(screen.getAllByRole("article")).toHaveLength(4);
    expect(counterText()).toEqual(["15", "6", "2", "1", "6", "4"]);
    expect(screen.getByTestId("daemon-group")).toHaveAttribute("data-daemon-id", FIXTURE_DAEMON_ID);
  });

  it("carries the honest columns the daemon actually reports", () => {
    renderOverview();

    const coder = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "2" })}`);
    expect(coder).toHaveTextContent("coder");
    // Issue #2411: the daemon's word for the fixture's working agent, not the merged "running".
    expect(coder).toHaveTextContent("working");
    expect(coder).toHaveTextContent("claude");
    expect(coder).toHaveTextContent("edit");
    expect(coder).toHaveTextContent("desktop/src/components/AgentOverview.tsx");
    expect(coder).toHaveTextContent("132");

    // An agent with no active tool says so rather than borrowing a placeholder.
    const docs = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "5" })}`);
    expect(docs).toHaveTextContent("no active tool");
  });

  /**
   * Scenario: an agent whose record carried no `cliName` — the daemon named no
   * binary for it — is rendered with the whole fleet. Its CLI cell is EMPTY,
   * with no hover text, rather than carrying a generic word or a name looked up
   * locally from its agent type (issue #856).
   *
   * The agent left in the snapshot is one the daemon knows perfectly well: the
   * fixture's first, whose type a local table has an answer for. So the empty
   * cell is a property of the absent field and not of an unrecognisable agent —
   * which is what makes this the regression guard for the fallback the issue
   * forbids. An empty cell says "the daemon did not say"; a word says something
   * about the agent that nothing reported.
   */
  it("leaves the CLI cell empty when the daemon named no binary", () => {
    const { container } = renderOverview({ snapshot: snapshotWithAgent({ cli: undefined }) });

    const cell = container.querySelector(".overview-cli");
    expect(cell).not.toBeNull();
    expect(cell?.textContent).toBe("");
    expect(cell).not.toHaveAttribute("title");
  });

  /**
   * Scenario: read the CLI column down the whole fleet. Every cell names a
   * BINARY somebody could type. It used to render the serialised agent-type
   * enum, so Claude Code read `claude_code` and OpenCode read `open_code`,
   * with `codex` right only by coincidence — PRD #745 took the name off the
   * agent registry, and issue #856 moved that resolution to the daemon, which
   * is the side that forked the process.
   */
  it("names the binary each agent runs, never the enum the wire keys it by", () => {
    const { container } = renderOverview();

    const cells = Array.from(container.querySelectorAll(".overview-cli")).map((cell) => cell.textContent);
    expect(new Set(cells)).toEqual(new Set(["claude", "opencode", "codex", "pi"]));
    for (const cell of cells) expect(cell).not.toContain("_");

    // The hover is the full value and nothing else: the column header already
    // says what it is, and a sentence restating that is the screen describing
    // itself.
    const coder = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "2" })}`);
    expect(coder.querySelector(".overview-cli")).toHaveAttribute("title", "claude");
  });

  it("states the working directory most of a group shares and prints only the rows that differ", () => {
    renderOverview();

    // Every role of this orchestration works in one directory, so the group
    // says it and all six rows stay quiet.
    const prd = groupCard("orchestration", "orc-745");
    expect(prd.querySelector(".overview-group-cwd")).toHaveTextContent("~/code/dot-agent-deck-dispatch-prd-745");
    expect(rows(prd).map((row) => row.querySelector(".overview-cwd")?.textContent)).toEqual(["", "", "", "", "", ""]);

    // The standalone bucket is the case that makes this a DIFFERENCES column
    // rather than a shared-value one: two of its three agents work in the daemon
    // checkout and one does not, so the common directory is hoisted and the one
    // row that differs is the only thing printed down the column.
    const standalone = groupCard("standalone", "standalone");
    expect(standalone.querySelector(".overview-group-cwd")).toHaveTextContent("~/code/dot-agent-deck");
    expect(rows(standalone).map((row) => row.querySelector(".overview-cwd")?.textContent))
      .toEqual(["", "", "~/code/dot-agent-deck/pi-extension"]);
  });

  it("renders working directories home-relative and keeps the full path on hover", () => {
    renderOverview();

    const spike = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "15" })}`);
    const cwd = spike.querySelector(".overview-cwd");
    expect(cwd).toHaveTextContent("~/code/dot-agent-deck/pi-extension");
    // Abbreviated, not hidden: hover still carries the path the daemon reported.
    expect(cwd).toHaveAttribute("title", "/home/dev/code/dot-agent-deck/pi-extension");
    // And no username reaches the screen itself, which is what a screenshot captures.
    expect(document.body.textContent ?? "").not.toContain("/home/dev");
  });

  /**
   * Scenario: look at the daemon card's header. It names the daemon and shows
   * no socket filename at all — the shortened label that used to sit there read
   * `dot-agent-deck-attach-501.sock` on a default socket, so it carried the very
   * uid it existed to keep out of a screenshot and told the reader nothing they
   * could act on. The full path is one hover away, and the raw path is still the
   * identity key (PRD #745).
   */
  it("shows no socket filename in the daemon header and keeps the full path on hover", () => {
    const { container } = renderOverview();

    const header = screen.getByTestId("daemon-group");
    expect(header).toHaveTextContent("Local daemon");
    // Not shortened, not abbreviated — absent. No segment of the socket path is
    // on screen, and neither is the uid the old label leaked.
    expect(container.textContent ?? "").not.toContain(".sock");
    expect(container.textContent ?? "").not.toContain("/tmp/");
    expect(header.querySelector(".daemon-identity code")).toBeNull();

    // Diagnostic rather than decorative, so hover keeps it in full.
    expect(screen.getByTestId("daemon-identity")).toHaveAttribute("title", FIXTURE_DAEMON_ID);
    // The identity key is still the raw socket path.
    expect(header).toHaveAttribute("data-daemon-id", FIXTURE_DAEMON_ID);
  });

  it("strips every control and bidi character out of what it renders and out of its titles", () => {
    const hostile = HOSTILE_CODEPOINTS.join("");
    const { container } = renderOverview({
      snapshot: snapshotWithAgent({
        displayName: `pwn${hostile}ed`,
        cli: `claude${hostile}_code`,
        cwd: `/home/dev/code${hostile}/deck`,
        activeTool: `ed${hostile}it`,
        activeToolDetail: `src/${hostile}main.rs`,
        tab: { kind: "orchestration", orchestrationId: "orc-x", name: `orc${hostile}`, displayTitle: `Orc${hostile}A`, roleName: `cod${hostile}er`, roleIndex: 0, isStartRole: true },
      }),
    });

    // Joined with a character that is not itself under test, so the assertion
    // cannot be satisfied or defeated by the separator.
    const rendered = [container.textContent ?? "", ...titlesOf(container)].join(" ~ ");
    for (const codepoint of HOSTILE_CODEPOINTS) {
      const name = `U+${codepoint.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`;
      expect(rendered.includes(codepoint), `${name} survived the render seam`).toBe(false);
    }
    // Stripped, not blanked: every legitimate character is still there.
    expect(container.querySelector(".overview-agent-name strong")).toHaveTextContent("pwned");
    expect(within(groupCard("orchestration", "orc-x")).getByRole("heading")).toHaveTextContent("OrcA");
  });

  it("keeps zero-width joiners, which cannot reorder anything", () => {
    // The recorded decision behind `lib/displayText`: the seam mirrors the Rust
    // policy exactly rather than widening it, because ZWJ and ZWNJ are
    // load-bearing in emoji sequences and in several scripts, and neither can
    // produce the bidi spoof the filter exists to stop.
    const joined = "team \u{1f468}\u200d\u{1f4bb}";
    const { container } = renderOverview({ snapshot: snapshotWithAgent({ displayName: joined }) });

    expect(container.querySelector(".overview-agent-name strong")?.textContent).toBe(joined);
  });

  it("bounds every string it renders, however long the daemon's is", () => {
    const long = "x".repeat(600);
    const { container } = renderOverview({
      snapshot: snapshotWithAgent({
        displayName: long,
        cli: long,
        cwd: `/home/dev/${long}`,
        activeTool: long,
        // For a shell tool this is the first command line the agent ran, so it
        // is the value most worth keeping short and out of a screenshot.
        activeToolDetail: `cargo run -- --token ${long}`,
        tab: { kind: "dashboard" },
      }),
    });

    // One over each budget: the clamp appends an elision marker, so a truncated
    // value never passes itself off as complete.
    const lengthOf = (selector: string) => Array.from(container.querySelector(selector)?.textContent ?? "").length;
    expect(lengthOf(".overview-agent-name strong")).toBe(DISPLAY_LIMITS.name + 1);
    expect(lengthOf(".overview-cli")).toBe(DISPLAY_LIMITS.name + 1);
    expect(lengthOf(".overview-cwd")).toBe(DISPLAY_LIMITS.path + 1);
    expect(lengthOf(".overview-tool strong")).toBe(DISPLAY_LIMITS.toolName + 1);
    expect(lengthOf(".overview-tool em")).toBe(DISPLAY_LIMITS.toolDetail + 1);
    for (const title of titlesOf(container)) {
      expect(Array.from(title).length).toBeLessThanOrEqual(DISPLAY_LIMITS.title + 1);
    }
  });

  /**
   * Scenario: render a fleet whose daemon reports a 50 000-character socket
   * path, agent ids and mode name, then read every identity attribute the
   * screen produced. Each must be bounded, and the two rows must stay two rows.
   */
  it("bounds every identity that reaches a DOM attribute, however long the daemon's is", () => {
    // `DesktopAgentDto.id` has no frontend validation and no clamp — it is
    // bounded only by the 16 MiB protocol frame, and `encodeURIComponent`
    // expands it by up to three — so an unbounded copy in a `data-*`, a DOM id
    // or a React key lets a malformed daemon freeze the webview on every
    // snapshot. The text and `title` sweeps do not reach any of these.
    const long = "y".repeat(50_000);
    const socketPath = `/tmp/${long}.sock`;
    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    const alpha: AgentSession = { ...(first as AgentSession), id: `${long}-1`, daemonId: socketPath, displayName: "alpha", tab: { kind: "mode", name: `mode-${long}` } };
    const beta: AgentSession = { ...alpha, id: `${long}-2`, displayName: "beta" };
    const { container } = renderOverview({ snapshot: { ...base, connection: { ...base.connection, socketPath }, agents: [alpha, beta] } });

    const attributes = identityAttributes(container);
    // The screen really did render these: an empty sweep would pass while
    // proving nothing.
    expect(attributes.length).toBeGreaterThan(5);
    // The budget, plus the longest fixed prefix the component prepends
    // (`overview-group-title-`) and the digest suffix an over-budget value
    // keeps. Against 50 000 the exact slack does not matter; being in the
    // hundreds rather than the tens of thousands is the whole assertion.
    const ceiling = DISPLAY_LIMITS.domIdentity + 64;
    for (const { name, value } of attributes) {
      expect(Array.from(value).length, `${name} reached the DOM unbounded`).toBeLessThanOrEqual(ceiling);
    }

    // Bounded, and still two agents: the clamp must not fold two rows whose ids
    // share a 50 000-character prefix into one.
    expect(agentDomKey(alpha)).not.toBe(agentDomKey(beta));
    expect(rows(container)).toHaveLength(2);
    expect(new Set(rows(container).map((row) => row.getAttribute("data-testid"))).size).toBe(2);
    expect(rowNames(container)).toEqual(["alpha", "beta"]);
  });

  it("keeps control and bidi characters out of the identity attributes too", () => {
    const hostile = HOSTILE_CODEPOINTS.join("");
    const socketPath = `/tmp/de${hostile}ck.sock`;
    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    /*
      `deckId` carries it as well as `socketPath` since PRD 742 M5, because the
      KEY is what reaches `data-daemon-id` now and the label is what reaches the
      rendered name and its hover. Live mode cannot actually produce a hostile
      `deckId` — it is a 21-byte ASCII token the crate mints from a hash — so
      this half is the seam holding rather than the only thing between a user
      and a reordered attribute, which is exactly why it is worth a test: the
      scrub must not be dropped on the grounds that today's producer is safe.
    */
    const { container } = renderOverview({
      snapshot: {
        ...base,
        connection: { ...base.connection, deckId: socketPath, socketPath },
        agents: [{ ...(first as AgentSession), daemonId: socketPath, tab: { kind: "mode", name: `re${hostile}view` } }],
      },
    });

    const values = identityAttributes(container).map((entry) => entry.value).join(" ~ ");
    for (const codepoint of HOSTILE_CODEPOINTS) {
      const name = `U+${codepoint.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`;
      expect(values.includes(codepoint), `${name} reached a DOM identity attribute`).toBe(false);
    }
    expect(screen.getByTestId("daemon-group")).toHaveAttribute("data-daemon-id", "/tmp/deck.sock");
    expect(groupCard("mode", `re${hostile}view`)).toHaveAttribute("data-group-id", "review");
  });

  /**
   * Scenario: render two standalone agents whose display names are made
   * entirely of retained zero-width characters and differ only by one of them.
   * Both rows must name themselves visibly, and differently.
   */
  it("names an agent whose display name renders as nothing at all", () => {
    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    renderOverview({
      snapshot: {
        ...base,
        agents: [
          { ...(first as AgentSession), id: "7", displayName: "\u200b\u200d", tab: { kind: "dashboard" } },
          { ...(first as AgentSession), id: "8", displayName: "\u200b", tab: { kind: "dashboard" } },
        ],
      },
    });

    // Two blank identity cells used to be indistinguishable here, and the other
    // columns do not rescue them: CSS hides CLI and working directory below
    // 1180px and the tool columns below 680px. The fallback is deliberately not
    // a wider strip list — ZWJ and ZWNJ are load-bearing in emoji sequences and
    // in Persian, Arabic and Indic orthography.
    expect(rowNames(groupCard("standalone", "standalone"))).toEqual(["unnamed agent 7", "unnamed agent 8"]);
  });

  it("names a group whose title renders as nothing at all", () => {
    renderOverview({ snapshot: snapshotWithAgent({ tab: { kind: "orchestration", orchestrationId: "orc-x", name: "\u200b\ufeff", roleName: "writer", roleIndex: 0, isStartRole: true } }) });

    const card = groupCard("orchestration", "orc-x");
    expect(within(card).getByRole("heading")).toHaveTextContent("unnamed orchestration orc-x");
  });

  /**
   * Scenario: render one orchestration agent that reports no `orchestrationId`
   * alongside another whose EXPLICIT id is the exact string the old code minted
   * for the first. Two cards, not one.
   */
  it("renders an id-less orchestration as its own card when another claims its synthetic key", () => {
    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    const anonymous: AgentSession = { ...(first as AgentSession), id: "1", displayName: "no-id", tab: { kind: "orchestration", name: "alpha", roleName: "writer", roleIndex: 0, isStartRole: true } };
    // Both halves of this are knowable — a socket path and a daemon-minted
    // agent id — so a hostile orchestration can report it as its own id.
    const forged = `agent:${agentKey(anonymous)}`;
    renderOverview({
      snapshot: {
        ...base,
        agents: [
          anonymous,
          { ...(first as AgentSession), id: "2", displayName: "impostor", tab: { kind: "orchestration", orchestrationId: forged, name: "beta", roleName: "writer", roleIndex: 0, isStartRole: true } },
        ],
      },
    });

    expect(screen.getAllByRole("article")).toHaveLength(2);
    expect(rowNames(groupCard("orchestration", forged))).toEqual(["impostor"]);
    const own = screen.getByTestId(`overview-group-${anonymousOrchestrationKey(anonymous)}`);
    expect(rowNames(own)).toEqual(["no-id"]);
    // And it claims no daemon-side identity, so nothing advertises a drill-in
    // target the daemon has never heard of.
    expect(own).not.toHaveAttribute("data-group-id");
  });

  /**
   * The group heading names its table through `aria-labelledby`, and an IDREF
   * containing a space matches nothing at all — the association just stops,
   * with no error and nothing visibly wrong. A daemon-supplied mode name is
   * exactly where a space arrives.
   */
  it("keeps the group heading associated with its table when the mode name contains spaces", () => {
    renderOverview({ snapshot: snapshotWithAgent({ tab: { kind: "mode", name: "code review" } }) });

    const card = groupCard("mode", "code review");
    const table = within(card).getByRole("table", { name: "code review" });
    const labelledBy = table.getAttribute("aria-labelledby") ?? "";
    expect(labelledBy).not.toMatch(/\s/);
    expect(document.getElementById(labelledBy)).toHaveTextContent("code review");
    expect(card).toHaveAttribute("data-group-id", "code review");
  });

  it("renders both groups when a mode name collides with an orchestration id", () => {
    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    renderOverview({
      snapshot: {
        ...base,
        agents: [
          { ...(first as AgentSession), id: "1", displayName: "in-orchestration", tab: { kind: "orchestration", orchestrationId: "review", name: "review", roleName: "writer", roleIndex: 0, isStartRole: true } },
          { ...(first as AgentSession), id: "2", displayName: "in-mode", tab: { kind: "mode", name: "review" } },
        ],
      },
    });

    expect(rowNames(groupCard("orchestration", "review"))).toEqual(["in-orchestration"]);
    expect(rowNames(groupCard("mode", "review"))).toEqual(["in-mode"]);
    expect(screen.getAllByRole("article")).toHaveLength(2);
  });

  it("exposes real column headers so a screen reader can name the column a cell is in", () => {
    renderOverview();

    const prd = groupCard("orchestration", "orc-745");
    expect(headerLabels(prd))
      .toEqual(["Status", "Agent", "Last activity", "Uptime", "CLI", "Active tool", "Tools", "Working directory", "Last prompt"]);
    /*
      One cell per chosen column, and the count is the point rather than a
      formality: the legend, the `<thead>` and every row are generated from ONE
      list, so a row out of step with it would put a header over the wrong cell
      on the screen whose whole job is being readable at a glance. The legend's
      own span count is checked with it, since it shares the grid template.
    */
    for (const row of rows(prd)) expect(within(row).getAllByRole("cell")).toHaveLength(ALL_OVERVIEW_COLUMNS.length);
    expect(document.querySelectorAll(".overview-legend > span")).toHaveLength(ALL_OVERVIEW_COLUMNS.length);
    // The visible legend is decoration for the shared grid and stays out of the
    // accessibility tree, so the columns are not announced twice.
    expect(document.querySelector(".overview-legend")).toHaveAttribute("aria-hidden", "true");
  });

  /**
   * Scenario: open the overview for the first time, with nothing stored. Four
   * columns are on screen — the agent's name, its status, where it is working
   * and how long it has been running — and the five the daemon can also fill
   * are absent until asked for (PRD #745 M12).
   */
  it("opens on the four default columns and nothing else", () => {
    renderOverviewWithStoredColumns(undefined);

    expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "WORKING DIRECTORY"]);
    const prd = groupCard("orchestration", "orc-745");
    expect(headerLabels(prd)).toEqual(["Status", "Agent", "Uptime", "Working directory"]);
    for (const row of rows(prd)) expect(within(row).getAllByRole("cell")).toHaveLength(4);
    // The five that exist and were not chosen render no cell at all — not an
    // empty one, which would still occupy a grid track.
    expect(document.querySelector(".overview-activity")).toBeNull();
    expect(document.querySelector(".overview-cli")).toBeNull();
    expect(document.querySelector(".overview-tool")).toBeNull();
    expect(document.querySelector(".overview-tool-count")).toBeNull();
    expect(document.querySelector(".overview-prompt")).toBeNull();
  });

  /**
   * Scenario: with the defaults on screen, open the Columns menu and tick
   * `Last prompt`, then untick `Working directory`. Each lands immediately, and
   * the column appears in the screen's own order rather than at the end of the
   * click sequence (PRD #745 M12).
   */
  it("adds and removes a column from the picker, without leaving the overview", () => {
    renderOverviewWithStoredColumns(undefined);

    expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.getByTestId("overview-columns-toggle")).toHaveAttribute("aria-expanded", "true");

    fireEvent.click(screen.getByTestId("overview-column-lastUserPrompt"));
    expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "WORKING DIRECTORY", "LAST PROMPT"]);

    fireEvent.click(screen.getByTestId("overview-column-cwd"));
    expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "LAST PROMPT"]);
    expect(document.querySelector(".overview-cwd")).toBeNull();

    // The picker never took over the screen: the agents are still listed.
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /**
   * Scenario: open the Columns menu, click a checkbox inside it (the menu
   * stays), then press the pointer down somewhere else on the screen — the menu
   * closes. `Escape` used to be the only way out, so a menu opened by accident
   * had to be dismissed by keyboard (PRD #745).
   */
  it("closes the column picker on an outside pointerdown and not on one inside it", () => {
    renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();

    // Inside the menu: choosing a column must not dismiss the menu you are
    // choosing from.
    fireEvent.pointerDown(screen.getByTestId("overview-column-cli"));
    fireEvent.click(screen.getByTestId("overview-column-cli"));
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();
    expect(legendLabels()).toContain("CLI");

    fireEvent.pointerDown(screen.getByTestId("overview-refresh"));
    expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-columns-toggle")).toHaveAttribute("aria-expanded", "false");
  });

  /**
   * Scenario: open the Columns menu, then press Escape with the key arriving at
   * the page body rather than anywhere inside the picker. The menu closes
   * anyway, because dismissal is bound to `document` and not to wherever the
   * click that opened it left focus (issue #957).
   */
  it("closes the column picker on Escape raised outside it", () => {
    renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();

    /*
      `document.body` is outside React's root container, so this key reaches
      NOTHING of the picker's own except the document listener — which is the
      state an engine that does not move focus to a `<button>` on click would
      leave the page in. Whether any engine the app ships on does that is not
      settled here or anywhere; the listener is what makes the answer not
      matter.
    */
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-columns-toggle")).toHaveAttribute("aria-expanded", "false");

    // And the listener went with the menu: a second Escape has nothing left to
    // act on, so the picker stays shut rather than toggling back open.
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
  });

  /**
   * Scenario: open the Columns menu, then press Escape somewhere that stops the
   * key at its own root — which is what every sibling control in this top bar
   * does, `DeckSelector` included, whether or not its own menu is open. The
   * picker closes anyway, because its listener captures at `document` and so
   * runs before anything on the page can swallow the press (found in review on
   * PR #1071).
   */
  it("closes the column picker on an Escape a sibling control would swallow", () => {
    renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();

    /*
      A stand-in for that sibling rather than the sibling itself: `DeckSelector`
      renders only when the overview is given `settings`, which this harness
      does not, and the property under test is about the PHASE the picker
      listens in — that nothing between the key and `document` can take the
      press first — not about which neighbour does the swallowing.
    */
    const swallower = document.createElement("button");
    swallower.addEventListener("keydown", (event) => event.stopPropagation());
    document.body.append(swallower);
    try {
      fireEvent.keyDown(swallower, { key: "Escape" });
      expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
      expect(screen.getByTestId("overview-columns-toggle")).toHaveAttribute("aria-expanded", "false");
    } finally {
      swallower.remove();
    }
  });

  /**
   * Scenario: with the menu open, click the Columns button again. It closes and
   * stays closed. The trigger sits INSIDE the dismissal boundary on purpose —
   * outside it, its own pointer-down would close the menu and its click would
   * toggle it straight back open, so the button would look broken (PRD #745).
   */
  it("closes the picker when its own trigger is clicked, without reopening it", () => {
    renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();

    fireEvent.pointerDown(screen.getByTestId("overview-columns-toggle"));
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    expect(screen.queryByTestId("overview-columns-menu")).not.toBeInTheDocument();
  });

  /**
   * Scenario: untick your way down to almost nothing, then click Restore
   * defaults. The four the screen opens on come back, and they are remembered
   * exactly as any other change is — without it, the only way back was
   * remembering which four they were (PRD #745).
   */
  it("restores the default columns from the picker and remembers them", () => {
    renderOverviewWithStoredColumns(JSON.stringify({ columns: ["displayName", "lastUserPrompt", "toolCount"] }));
    expect(legendLabels()).toEqual(["AGENT", "TOOLS", "LAST PROMPT"]);

    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    fireEvent.click(screen.getByTestId("overview-columns-reset"));

    expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "WORKING DIRECTORY"]);
    expect(JSON.parse(window.localStorage.getItem(OVERVIEW_COLUMNS_STORAGE_KEY) ?? "null"))
      .toEqual({ columns: [...DEFAULT_OVERVIEW_COLUMNS] });
    // The menu stays open, so the ticks a reader just changed are visible.
    expect(screen.getByTestId("overview-columns-menu")).toBeVisible();
  });

  /**
   * Scenario: open the picker and try to remove the agent's name. Its checkbox
   * is checked and disabled, so there is nothing to click — a row with no name
   * is not a shorter row, it is an anonymous one, on the screen whose whole job
   * is telling agents apart (PRD #745 M12).
   */
  it("will not let the name column be removed", () => {
    renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));

    const name = screen.getByTestId(`overview-column-${PERMANENT_COLUMN}`);
    expect(name).toBeChecked();
    expect(name).toBeDisabled();

    fireEvent.click(name);
    expect(legendLabels()).toContain("AGENT");
    // And it comes back whatever a stored value asks for, which is the half a
    // disabled checkbox cannot enforce.
    expect(orderedColumns([])).toEqual([PERMANENT_COLUMN]);
    expect(readStoredColumns(JSON.stringify({ columns: ["cli"] }))).toEqual(["displayName", "cli"]);
  });

  /**
   * Scenario: choose a column, leave the screen, and come back. The choice is
   * still there — it is written to a mode-scoped `localStorage` key, so a
   * fixture visit and a live session never share one (PRD #745 M12).
   */
  it("remembers the chosen columns across a remount, under a mode-scoped key", () => {
    const { unmount } = renderOverviewWithStoredColumns(undefined);
    fireEvent.click(screen.getByTestId("overview-columns-toggle"));
    fireEvent.click(screen.getByTestId("overview-column-cli"));
    expect(legendLabels()).toContain("CLI");
    unmount();

    expect(OVERVIEW_COLUMNS_STORAGE_KEY).toBe("dot-agent-deck.desktop.overview-columns.v1.fixture");
    expect(JSON.parse(window.localStorage.getItem(OVERVIEW_COLUMNS_STORAGE_KEY) ?? "null"))
      .toEqual({ columns: ["status", "displayName", "spawnedAtMs", "cli", "cwd"] });

    render(<AgentOverview runtime={runtime()} onNavigate={vi.fn()} />);
    expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "CLI", "WORKING DIRECTORY"]);
  });

  /**
   * Scenario: start with each of the ways a stored value can be unusable —
   * unparseable bytes, a value of the wrong shape, and one naming only columns
   * that no longer exist — and confirm the screen opens on the defaults every
   * time rather than throwing or rendering a dead track. This is the case that
   * breaks silently a release later, when an older build's value meets a newer
   * column set (PRD #745 M12).
   */
  it("falls back to the defaults for a stored value it cannot use", () => {
    for (const stored of ["{not json", "null", '"columns"', "42", "{}", '{"columns":"cli"}', '{"columns":[]}', '{"columns":["model","cost","tokens"]}']) {
      const { unmount } = renderOverviewWithStoredColumns(stored);
      expect(legendLabels()).toEqual(["STATUS", "AGENT", "UPTIME", "WORKING DIRECTORY"]);
      unmount();
    }
    // And the normalised value is written back, so the next visit reads a
    // stored value this build understands rather than the same rubbish again.
    renderOverviewWithStoredColumns("{not json");
    expect(JSON.parse(window.localStorage.getItem(OVERVIEW_COLUMNS_STORAGE_KEY) ?? "null"))
      .toEqual({ columns: [...DEFAULT_OVERVIEW_COLUMNS] });
  });

  /**
   * Scenario: a stored value naming one real column and one that no longer
   * exists. The real one survives and the stale one is DROPPED — carried
   * through it would be a `<th>` with no cell under it and one dead grid track
   * down every card, which reads as a layout bug and is really a migration one
   * (PRD #745 M12).
   */
  it("drops a stored column that no longer exists and keeps the rest", () => {
    renderOverviewWithStoredColumns(JSON.stringify({ columns: ["cli", "contextPercent", "lastUserPrompt"] }));

    expect(legendLabels()).toEqual(["AGENT", "CLI", "LAST PROMPT"]);
    const prd = groupCard("orchestration", "orc-745");
    expect(headerLabels(prd)).toEqual(["Agent", "CLI", "Last prompt"]);
    for (const row of rows(prd)) expect(within(row).getAllByRole("cell")).toHaveLength(3);
  });

  /**
   * Scenario: check the grid template the chosen columns produce. Every group
   * card shares ONE template, published as a custom property on the single
   * scroll region that holds the legend and all the cards — which is what keeps
   * rows lining up across card boundaries when the table is wider than the
   * window (PRD #745 M12).
   */
  it("generates one grid template from the selection and scrolls the whole table region", () => {
    renderOverviewWithStoredColumns(JSON.stringify({ columns: ["displayName", "cli", "toolCount"] }));

    const region = screen.getByTestId("overview-table-region");
    const track = region.querySelector(".overview-table-track") as HTMLElement;
    expect(track.style.getPropertyValue("--overview-grid")).toBe("minmax(150px, 1.3fr) 110px 56px");
    expect(gridTemplateFor(["displayName", "cli", "toolCount"])).toBe("minmax(150px, 1.3fr) 110px 56px");

    // The scroll is on the region, not on a card: per-card scrolling would let
    // two cards sit at different offsets and the columns would desynchronise.
    expect(getComputedStyle(region).overflowX).toBe("auto");
    expect(getComputedStyle(track).minWidth).toBe("min-content");
    for (const card of screen.getAllByRole("article")) {
      expect(track).toContainElement(card);
      expect(getComputedStyle(card).overflowX).not.toBe("auto");
    }
    // Every flexible track carries a fixed px minimum rather than `minmax(0,
    // …)`, which is what gives the grid a min-content width to scroll past.
    expect(gridTemplateFor([...ALL_OVERVIEW_COLUMNS])).not.toContain("minmax(0");
  });

  /**
   * Scenario: read the shipped stylesheet and confirm no rule hides an overview
   * column by viewport. Two media queries used to drop three columns below
   * 1180px and three more below 680px, by `nth-child` index. Once the operator
   * picks the columns, hiding one by window width fights them silently — and
   * the index-sensitivity made adding a column a five-rule renumbering
   * (PRD #745 M12).
   *
   * Read from the file rather than from JSDOM's cascade on purpose: JSDOM does
   * not evaluate media queries at all, so a `display: none` inside one is
   * invisible to `getComputedStyle` and this is the only place it can be seen.
   */
  it("hides no column by viewport any more", () => {
    const stylesheet = stylesheetSource;

    // No `nth-child` anywhere: the index-sensitivity is what made adding a
    // column a five-rule renumbering, and it is gone with the templates.
    expect(stylesheet).not.toMatch(/\.overview-\w+[^{]*:nth-child/);
    // And no media query mentions a column at all — not to hide one, not to
    // re-template the grid. What is left in one is padding and the decorative
    // status pips, neither of which is a column.
    for (const block of stylesheet.match(/@media[^{]*\{[\s\S]*?\n\}/g) ?? []) {
      for (const selector of [".overview-legend", ".overview-row", ".overview-state", ".overview-agent-name", ".overview-activity", ".overview-uptime", ".overview-cli", ".overview-tool", ".overview-tool-count", ".overview-cwd", ".overview-prompt"]) {
        expect(block).not.toContain(selector);
      }
    }
  });

  /**
   * Scenario: render one agent the daemon last saw working two hours ago, then
   * the same agent with no reported activity time at all. The cell prints one
   * relative unit with the exact UTC instant on hover; with nothing reported it
   * is empty and carries no hover text — not a dash, not a placeholder, the
   * same rule every other honest column follows (PRD #745 M9).
   */
  it("prints how long ago the daemon last saw the agent, and nothing at all when it reported no time", () => {
    const twoHours = Date.now() - 2 * 60 * 60_000;
    const { unmount } = renderOverview({
      snapshot: snapshotWithAgent({ lastActivityMs: twoHours, tab: { kind: "dashboard" } }),
    });

    const cell = document.querySelector(".overview-activity");
    expect(cell).toHaveTextContent("2h ago");
    expect(cell?.getAttribute("title")).toBe(`Last activity reported by the daemon: ${new Date(twoHours).toISOString()}`);
    unmount();

    // The RESTARTED-daemon case, and the one that made this field shippable
    // where session duration was not: the daemon persists no session state, so
    // it reports no activity time rather than resetting every agent to "just
    // now". Blank says "I do not know", which is what is true.
    renderOverview({ snapshot: snapshotWithAgent({ lastActivityMs: undefined, tab: { kind: "dashboard" } }) });
    const blank = document.querySelector(".overview-activity");
    expect(blank?.textContent).toBe("");
    expect(blank).not.toHaveAttribute("title");
  });

  /**
   * Scenario: render one agent whose reported instant is a second in the future
   * and one whose instant is an hour in the future. The first is ordinary clock
   * skew between the hook process that stamped the event and the webview, and
   * reads "just now"; the second is beyond anything skew explains, so the cell
   * renders NOTHING rather than a negative "ago" or a fabricated "just now"
   * (PRD #745 M9).
   */
  it("reads a slightly-future instant as just now and renders nothing for one the clock cannot explain", () => {
    const { unmount } = renderOverview({
      snapshot: snapshotWithAgent({ lastActivityMs: Date.now() + 1_000, tab: { kind: "dashboard" } }),
    });
    expect(document.querySelector(".overview-activity")).toHaveTextContent("just now");
    unmount();

    renderOverview({ snapshot: snapshotWithAgent({ lastActivityMs: Date.now() + 60 * 60_000, tab: { kind: "dashboard" } }) });
    const refused = document.querySelector(".overview-activity");
    // No "-60m ago", and no "just now" either: the daemon does not clamp this
    // value (it is the ordering evidence `supersedes_generation` weighs), so
    // the render seam declines to relativise it at all.
    expect(refused?.textContent).toBe("");
    expect(refused).not.toHaveAttribute("title");
  });

  /**
   * Scenario: render one agent the daemon spawned three hours ago, then the
   * same agent with no reported spawn time at all. The uptime cell prints one
   * relative unit with NO "ago" — it names a span still running, not a moment
   * past — and carries the exact UTC spawn instant on hover; with nothing
   * reported it is empty and carries no hover text (PRD #745 M11).
   */
  it("prints how long the daemon has had the agent running, and nothing at all when it reported no spawn time", () => {
    const threeHours = Date.now() - 3 * 60 * 60_000;
    const { unmount } = renderOverview({
      snapshot: snapshotWithAgent({ spawnedAtMs: threeHours, tab: { kind: "dashboard" } }),
    });

    const cell = document.querySelector(".overview-uptime");
    expect(cell).toHaveTextContent("3h");
    expect(cell?.textContent).not.toContain("ago");
    expect(cell?.getAttribute("title")).toBe(`Spawned by the daemon at: ${new Date(threeHours).toISOString()}`);
    unmount();

    // The case a daemon that did not spawn the agent produces — an id-only
    // `ListAgents` reply, or a peer predating the field. Blank says "I do not
    // know", which is what is true; there is no `Date.now()` fallback anywhere
    // on this path, which is the failure the PRD's original duration rejection
    // was about.
    renderOverview({ snapshot: snapshotWithAgent({ spawnedAtMs: undefined, tab: { kind: "dashboard" } }) });
    const blank = document.querySelector(".overview-uptime");
    expect(blank?.textContent).toBe("");
    expect(blank).not.toHaveAttribute("title");
  });

  /**
   * Scenario: render one agent whose spawn instant is a second in the future
   * and one whose spawn instant is an hour in the future. The uptime column
   * obeys the SAME clock-skew rule as Last activity beside it — ordinary skew
   * reads as the sub-minute bucket, and anything beyond it renders nothing
   * rather than a negative duration (PRD #745 M11).
   */
  it("applies the same clock-skew rule to uptime as to last activity", () => {
    const { unmount } = renderOverview({
      snapshot: snapshotWithAgent({ spawnedAtMs: Date.now() + 1_000, tab: { kind: "dashboard" } }),
    });
    expect(document.querySelector(".overview-uptime")).toHaveTextContent("<1m");
    unmount();

    renderOverview({ snapshot: snapshotWithAgent({ spawnedAtMs: Date.now() + 60 * 60_000, tab: { kind: "dashboard" } }) });
    const refused = document.querySelector(".overview-uptime");
    expect(refused?.textContent).toBe("");
    expect(refused).not.toHaveAttribute("title");
  });

  /**
   * Scenario: render one agent the daemon spawned two hours ago that has never
   * reported any activity. Uptime prints; Last activity stays blank. This is
   * the case that decided the field's SOURCE — a session exists only once a
   * hook event has arrived, so `SessionState.started_at` has nothing to say
   * about exactly the agent whose uptime a reader most wants, while the daemon
   * knows perfectly well when it forked the process (PRD #745 M11).
   */
  it("reports uptime for an agent that has never emitted an event", () => {
    renderOverview({
      snapshot: snapshotWithAgent({
        spawnedAtMs: Date.now() - 2 * 60 * 60_000,
        lastActivityMs: undefined,
        tab: { kind: "dashboard" },
      }),
    });

    expect(document.querySelector(".overview-uptime")).toHaveTextContent("2h");
    expect(document.querySelector(".overview-activity")?.textContent).toBe("");
  });

  /**
   * Scenario: mount the overview with one agent seen 30 seconds ago, then let
   * five minutes pass with NO new snapshot — no daemon event, no reconnect,
   * nothing. Both time cells must have moved on their own: `just now` becomes
   * `5m ago`, and `<1m` becomes `5m` (PRD #745 M12).
   *
   * This is the freeze bug. Snapshots are event-driven off the daemon watch
   * stream and nothing polls, so an agent emitting nothing produced no
   * re-render at all and both columns stopped. It failed exactly backwards —
   * any OTHER agent's event repaints everything, so a busy fleet masked it and
   * the idle case, which is when "quiet for two hours" is the most valuable
   * thing on screen, is precisely when it stopped updating.
   */
  it("keeps the relative times counting while no snapshot arrives", () => {
    vi.useFakeTimers();
    try {
      const start = new Date("2026-09-02T09:00:00.000Z").getTime();
      vi.setSystemTime(start);
      renderOverview({
        snapshot: snapshotWithAgent({ lastActivityMs: start - 30_000, spawnedAtMs: start - 30_000, tab: { kind: "dashboard" } }),
      });

      expect(document.querySelector(".overview-activity")).toHaveTextContent("just now");
      expect(document.querySelector(".overview-uptime")).toHaveTextContent("<1m");

      act(() => void vi.advanceTimersByTime(5 * 60_000));

      expect(document.querySelector(".overview-activity")).toHaveTextContent("5m ago");
      expect(document.querySelector(".overview-uptime")).toHaveTextContent("5m");
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: mount the overview, let it tick, then leave the screen. The
   * interval must be gone — a ticker that outlives its component keeps
   * repainting a tree nobody is looking at, for as long as the app runs.
   */
  it("ticks once every ten seconds and stops when the screen is left", () => {
    vi.useFakeTimers();
    const started = vi.spyOn(window, "setInterval");
    const stopped = vi.spyOn(window, "clearInterval");
    try {
      vi.setSystemTime(new Date("2026-09-02T09:00:00.000Z").getTime());
      const { unmount } = renderOverview({ snapshot: snapshotWithAgent({ tab: { kind: "dashboard" } }) });

      // One interval for the whole screen, at the cadence the columns need —
      // both round to the minute above their sub-minute bucket, so anything
      // faster is repaints that change no label.
      expect(started).toHaveBeenCalledTimes(1);
      expect(started).toHaveBeenCalledWith(expect.any(Function), OVERVIEW_CLOCK_TICK_MS);

      unmount();

      // A ticker that outlives its component keeps repainting a tree nobody is
      // looking at, for as long as the app runs.
      expect(stopped).toHaveBeenCalledWith(started.mock.results[0]?.value);
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: mount the overview, hide the document, let 45 minutes pass, then
   * bring it back. While hidden nothing ticks — a backgrounded window
   * repainting six times a minute forever is pure waste — so the cell is
   * knowably stale. Becoming visible re-reads the clock IMMEDIATELY rather than
   * waiting out an interval, so the first thing the user sees is the true time
   * rather than the one from before they looked away (PRD #745 M12).
   */
  it("pauses while the document is hidden and catches up the moment it comes back", () => {
    vi.useFakeTimers();
    const started = vi.spyOn(window, "setInterval");
    const stopped = vi.spyOn(window, "clearInterval");
    const visibility = (state: DocumentVisibilityState) => {
      Object.defineProperty(document, "visibilityState", { value: state, configurable: true });
      act(() => void document.dispatchEvent(new Event("visibilitychange")));
    };
    try {
      const start = new Date("2026-09-02T09:00:00.000Z").getTime();
      vi.setSystemTime(start);
      renderOverview({ snapshot: snapshotWithAgent({ lastActivityMs: start, tab: { kind: "dashboard" } }) });
      expect(started).toHaveBeenCalledTimes(1);

      visibility("hidden");
      expect(stopped).toHaveBeenCalledWith(started.mock.results[0]?.value);

      act(() => void vi.advanceTimersByTime(45 * 60_000));
      // Still the pre-hide reading: nothing ticked, which is the point.
      expect(document.querySelector(".overview-activity")).toHaveTextContent("just now");

      visibility("visible");
      expect(document.querySelector(".overview-activity")).toHaveTextContent("45m ago");
      expect(started).toHaveBeenCalledTimes(2);
    } finally {
      // @ts-expect-error — removing the own property restores the prototype getter.
      delete document.visibilityState;
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: render one agent whose daemon reported a last user prompt, then
   * the same agent with none. The prompt cell prints what the daemon said, with
   * the full value on hover; with no prompt the cell is empty and carries no
   * hover text at all (PRD #745 M8).
   */
  it("prints the daemon's last user prompt, and nothing at all when there is none", () => {
    const { unmount } = renderOverview({
      snapshot: snapshotWithAgent({ lastUserPrompt: "Fix the flaky attach test and report back.", tab: { kind: "dashboard" } }),
    });

    const cell = document.querySelector(".overview-prompt");
    expect(cell).toHaveTextContent("Fix the flaky attach test and report back.");
    expect(cell).toHaveAttribute("title", "Fix the flaky attach test and report back.");
    unmount();

    renderOverview({ snapshot: snapshotWithAgent({ lastUserPrompt: undefined, tab: { kind: "dashboard" } }) });
    const blank = document.querySelector(".overview-prompt");
    // Blank, and no hover either — not a placeholder, and not a dash.
    expect(blank?.textContent).toBe("");
    expect(blank).not.toHaveAttribute("title");
  });

  /**
   * Scenario (issue #2353): render an agent for each write lease the daemon can
   * report, then one whose lease is the daemon's `"unknown"` sentinel. `read`
   * and `none` — input typed here would not reach the agent — print with their
   * hover text; `write`, the ordinary case, prints nothing; the sentinel prints
   * nothing either, and in particular not the word "unknown" on a screen that
   * promises no placeholders.
   */
  it("prints a write lease only when input would not reach the agent", () => {
    const hover = {
      read: "History-only: the daemon can replay this session but cannot deliver input to it.",
      none: "View-only: the daemon has no handle it can write to or resume.",
    } as const;
    for (const lease of ["read", "none"] as const) {
      const { unmount } = renderOverview({ snapshot: snapshotWithAgent({ writeLease: lease, tab: { kind: "dashboard" } }) });
      const chip = document.querySelector(".overview-lease");
      expect(chip).toHaveTextContent(lease);
      expect(chip).toHaveAttribute("title", hover[lease]);
      unmount();
    }

    for (const lease of ["write", "unknown"] as const) {
      const { container, unmount } = renderOverview({ snapshot: snapshotWithAgent({ writeLease: lease, tab: { kind: "dashboard" } }) });
      expect(document.querySelector(".overview-lease")).toBeNull();
      expect([container.textContent ?? "", ...titlesOf(container)].join(" ~ ")).not.toMatch(lease === "write" ? /writable target/ : /unknown/);
      unmount();
    }
  });

  /**
   * Scenario (issue #1496): a dispatcher started by a current client arrives
   * as an ordinary dashboard pane carrying the authoring kind the daemon
   * recorded. The dashboard row keeps that kind, so the Dispatchers filter
   * shows it and Single agents does not.
   */
  it("keeps the daemon's authoring kind on the row the dashboard filter reads", () => {
    const [agent] = createFixtureSnapshot("crowded").agents;
    const dispatcher = toOverviewAgent({ ...(agent as AgentSession), tab: { kind: "dashboard" }, authoringKind: "dispatcher" });
    expect(dispatcher.authoringKind).toBe("dispatcher");
    const only = (kind: "dispatcher" | "single") =>
      filterDashboardAgents([dispatcher], { kinds: [kind], statuses: [], agentTypes: [], daemonIds: [], text: "" }, overviewFilterFacts);
    expect(only("dispatcher")).toEqual([dispatcher]);
    expect(only("single")).toEqual([]);
  });

  /**
   * Scenario: `toOverviewAgent` is the boundary that reverses the daemon's one
   * remaining sentinel. A `"unknown"` lease becomes absent — no daemon value
   * spells it, so the reversal can only ever remove a placeholder — while an
   * absent cwd arrives absent and needs no reversal at all.
   */
  it("reverses the write-lease sentinel, which is now the only one this boundary reverses", () => {
    const [agent] = createFixtureSnapshot("crowded").agents;
    expect(toOverviewAgent({ ...(agent as AgentSession), writeLease: "unknown", cwd: undefined }))
      .toMatchObject({ writeLease: undefined, cwd: undefined });
    expect(toOverviewAgent({ ...(agent as AgentSession), writeLease: "read", cwd: "/tmp/project" }))
      .toMatchObject({ writeLease: "read", cwd: "/tmp/project" });
  });

  /**
   * Scenario: the daemon reports a working directory whose name is the daemon's
   * own stand-in word. `src/agent_pty.rs` accepts any non-empty, bounded,
   * control-free cwd, so that is a real directory and not an absence — and this
   * boundary, which used to reverse the word into `undefined`, now carries it
   * through to a cell with the path in it and a hover to match.
   */
  it("keeps a reported working directory that happens to spell the daemon's stand-in word", () => {
    expect(toOverviewAgent({ ...(createFixtureSnapshot("crowded").agents[0] as AgentSession), cwd: UNREPORTED }))
      .toMatchObject({ cwd: UNREPORTED });

    renderOverview({ snapshot: snapshotWithAgent({ cwd: UNREPORTED, tab: { kind: "dashboard" } }) });

    const cell = document.querySelector(".overview-cwd");
    expect(cell).toHaveTextContent(UNREPORTED);
    expect(cell).toHaveAttribute("title", UNREPORTED);
  });

  /**
   * Scenario: an orchestration whose roles work in three different directories,
   * but whose tab cwd the daemon states. The header states the daemon's value
   * rather than falling back to "no two members agree, print every row", and
   * the row that happens to match it stays blank.
   */
  it("states the orchestration's own directory in the header, in preference to a derived one", () => {
    const base = createFixtureSnapshot("crowded");
    const [seed] = base.agents;
    const inOrchestration = (id: string, cwd: string, roleIndex: number): AgentSession => ({
      ...(seed as AgentSession),
      id,
      cwd,
      displayName: `role-${roleIndex}`,
      tab: { kind: "orchestration", orchestrationId: "orc-1", name: "deck", roleName: `role-${roleIndex}`, roleIndex, isStartRole: false, cwd: "/work/deck" },
    });
    const agents = [inOrchestration("1", "/work/deck", 0), inOrchestration("2", "/work/other", 1), inOrchestration("3", "/work/third", 2)];

    const [group] = groupAgents(agents.map(toOverviewAgent));
    // No two members share a directory, so the derived answer is nothing — and
    // the stated one is what the header uses.
    expect(group?.commonCwd).toBeUndefined();
    expect(group?.orchestrationCwd).toBe("/work/deck");
    expect(hoistedCwdOf(group as NonNullable<typeof group>)).toBe("/work/deck");

    renderOverview({ snapshot: { ...base, agents } });
    const card = groupCard("orchestration", "orc-1");
    expect(card.querySelector(".overview-group-cwd")).toHaveTextContent("/work/deck");
    expect(card.querySelector(".overview-group-cwd")).toHaveAttribute("data-cwd-source", "orchestration");
    expect(rows(card).map((row) => row.querySelector(".overview-cwd")?.textContent))
      .toEqual(["", "/work/other", "/work/third"]);
  });

  /**
   * Scenario: a group with no stated orchestration cwd keeps the derived
   * behaviour exactly — the majority directory is hoisted and marked as the
   * shared one, not as something the daemon stated.
   */
  it("falls back to the shared directory when the daemon stated no orchestration cwd", () => {
    renderOverview();

    const standalone = groupCard("standalone", "standalone");
    const cwd = standalone.querySelector(".overview-group-cwd");
    expect(cwd).toHaveTextContent("~/code/dot-agent-deck");
    expect(cwd).toHaveAttribute("data-cwd-source", "shared");
  });

  /**
   * Scenario: a hostile prompt — every stripped codepoint, then far more text
   * than the budget allows. The rendered copy carries no control or bidi
   * character, is clamped to `DISPLAY_LIMITS.prompt` plus the elision marker,
   * and the cell carries the class whose shipped rule pins it to one line.
   *
   * That last assertion is over the cell's COMPUTED DECLARATIONS, not over its
   * geometry, and the distinction is the point: JSDOM performs no layout, so
   * nothing here can measure a row's height. Asserting only that the cell
   * carries `overview-prompt` would have passed with the clipping rule deleted
   * — a test claiming to see something it cannot — so the rule that makes the
   * class mean anything is asserted too.
   */
  it("sanitises and bounds the last prompt, which is the most attacker-shaped string on the screen", () => {
    const hostile = `${HOSTILE_CODEPOINTS.join("")}${"p".repeat(DISPLAY_LIMITS.prompt * 4)}`;
    const { container } = renderOverview({ snapshot: snapshotWithAgent({ lastUserPrompt: hostile, tab: { kind: "dashboard" } }) });

    const cell = container.querySelector(".overview-prompt");
    const text = cell?.textContent ?? "";
    for (const codepoint of HOSTILE_CODEPOINTS) expect(text).not.toContain(codepoint);
    expect(Array.from(text).length).toBe(DISPLAY_LIMITS.prompt + 1);
    // And the budget is a bound in its own right, not merely "whatever the
    // constant happens to say": a prompt cell allowed to print several hundred
    // characters would dominate every row and every screenshot, while one much
    // shorter than the column can show would truncate a real first clause. The
    // exact number stays a design choice inside this range.
    expect(DISPLAY_LIMITS.prompt).toBeGreaterThanOrEqual(80);
    expect(DISPLAY_LIMITS.prompt).toBeLessThanOrEqual(DISPLAY_LIMITS.message);
    // The hover copy is bounded too, by the title budget rather than this one.
    expect(Array.from(cell?.getAttribute("title") ?? "").length).toBe(DISPLAY_LIMITS.title + 1);
    // One line, whatever the daemon sent: the cell never wraps, so no prompt
    // can push its row taller than its neighbours. Both halves are needed —
    // the class on the cell, AND the rule that makes the class mean anything.
    expect(cell).toHaveClass("overview-prompt");
    const computed = getComputedStyle(cell as HTMLElement);
    expect(computed.whiteSpace).toBe("nowrap");
    expect(computed.overflow).toBe("hidden");
    expect(computed.textOverflow).toBe("ellipsis");
  });

  it("leaves the working directory blank when the daemon reported none", () => {
    // What `agentFromDto` produces for an agent whose `cwd` the daemon omitted:
    // absence itself, which is the one thing a daemon string cannot imitate.
    renderOverview({ snapshot: snapshotWithAgent({ cwd: undefined, tab: { kind: "dashboard" } }) });

    const cell = document.querySelector(".overview-cwd");
    // Blank, and no hover text either — a `title` is the other half of what a
    // reader sees, and there is nothing honest to put in it.
    expect(cell).toHaveTextContent("");
    expect(cell).not.toHaveAttribute("title");
    // Not a placeholder, and not a dash standing in for one.
    expect(cell?.textContent).toBe("");
  });

  it("shows nothing the daemon cannot report", () => {
    const snapshot = createFixtureSnapshot("crowded");
    // Crowded agents carry live mode's own placeholders in every field the
    // daemon does not have, so a leak onto the screen shows up as this string.
    expect(snapshot.agents[0]?.model).toBe(UNREPORTED);
    expect(snapshot.agents[0]?.worktree).toBe(UNREPORTED);
    // And one agent whose cwd is absent too: the `Pick<>` closes dishonest
    // field names but cannot close a placeholder inside an allowed field, so
    // the path the honesty claim was actually violable through is in this
    // fleet.
    snapshot.agents = [...snapshot.agents, { ...(snapshot.agents[0] as AgentSession), id: "99", displayName: "no-cwd", cwd: undefined, tab: { kind: "dashboard" } }];

    const { container } = renderOverview({ snapshot });
    const text = [container.textContent ?? "", ...titlesOf(container)].join(" ~ ");
    expect(screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "99" })}`)).toBeVisible();
    expect(text).not.toContain("Unavailable");
    expect(text).not.toMatch(/\$\d/);
    expect(text).not.toContain("TOKENS");
    expect(text).not.toContain("CONTEXT");
    expect(text).not.toContain("ATT ");
  });

  it("keys agents by (daemonId, agentId) so two daemons minting id 1 do not collide", () => {
    expect(agentKey({ daemonId: "/tmp/a.sock", id: "1" })).not.toBe(agentKey({ daemonId: "/tmp/b.sock", id: "1" }));

    const base = createFixtureSnapshot("crowded");
    const [first] = base.agents;
    const twoDaemons: DeckSnapshot = {
      ...base,
      agents: [
        { ...(first as AgentSession), id: "1", daemonId: "/tmp/a.sock", displayName: "alpha", tab: { kind: "dashboard" } },
        { ...(first as AgentSession), id: "1", daemonId: "/tmp/b.sock", displayName: "beta", tab: { kind: "dashboard" } },
      ],
    };
    renderOverview({ snapshot: twoDaemons });

    expect(screen.getByTestId(`overview-agent-${agentKey({ daemonId: "/tmp/a.sock", id: "1" })}`)).toHaveTextContent("alpha");
    expect(screen.getByTestId(`overview-agent-${agentKey({ daemonId: "/tmp/b.sock", id: "1" })}`)).toHaveTextContent("beta");
  });

  it("mounts no terminal for any agent", () => {
    const { container } = renderOverview();

    expect(terminalMounted).not.toHaveBeenCalled();
    expect(screen.queryAllByTestId(/^terminal-/)).toHaveLength(0);
    expect(container.querySelectorAll(".terminal-viewport, .agent-panel, .agent-tile, canvas")).toHaveLength(0);
  });

  /**
   * Scenario: render the terminal-free overview, give the Planner row focus
   * and press Enter, then Space (issue #2454: the row itself is the keyboard
   * route, named "Open Plan / architecture agent"). Each key navigates once with
   * the row's composite identity and overview origin, without mounting a
   * terminal on the overview.
   */
  it("opens an overview row as an agent view from the keyboard without putting a terminal on the overview", () => {
    const onNavigate = vi.fn();
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    render(<AgentOverview runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} onNavigate={onNavigate} />);

    const row = screen.getByRole("row", { name: "Open Plan / architecture agent" });
    expect(row).toBe(screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "planner" })}`));
    expect(row.tagName).toBe("TR");
    expect(row).not.toHaveAttribute("role", "button");
    row.focus();
    expect(row).toHaveFocus();

    fireEvent.keyDown(row, { key: "Enter" });
    expect(onNavigate).toHaveBeenCalledOnce();
    onNavigate.mockClear();
    fireEvent.keyDown(row, { key: " " });
    expect(onNavigate).toHaveBeenCalledOnce();
    expect(onNavigate).toHaveBeenCalledWith({
      kind: "agent",
      deckId: FIXTURE_DAEMON_ID,
      agentId: "planner",
      from: "overview",
    });
    expect(terminalMounted).not.toHaveBeenCalled();
    expect(screen.queryAllByTestId(/^terminal-/)).toHaveLength(0);
  });

  /**
   * Scenario: render the whole fleet and click each agent's row away from its
   * open control — on the status, the name, the prompt, and the row's own
   * padding. Every click opens that agent's pane with its own deck, including
   * agents on a daemon that is not selected, and the row still is not a button.
   */
  it("opens the pane from a click anywhere on a row, on every deck", () => {
    const onNavigate = vi.fn();
    const fleet = createFixtureFleet("fleet");
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={onNavigate} />);

    const [local, remote] = fleet;
    // A non-selected deck's rows have to be in the loop, or "every deck" would
    // be covering one.
    expect(remote.agents.length).toBeGreaterThan(0);
    expect(remote.connection.deckId).not.toBe(local.connection.deckId);

    for (const agent of [...local.agents, ...remote.agents]) {
      const row = screen.getByTestId(`overview-agent-${agentDomKey(agent)}`);
      expect(row.tagName).toBe("TR");
      expect(row).not.toHaveAttribute("role", "button");
      expect(getComputedStyle(row).cursor).toBe("pointer");

      const expected = { kind: "agent", deckId: agent.daemonId, agentId: agent.id, from: "overview" };
      const targets = [
        row.querySelector(".overview-state .status-label"),
        row.querySelector(".overview-agent-name strong"),
        row.querySelector(".overview-prompt"),
        row,
      ];
      for (const target of targets) {
        expect(target).not.toBeNull();
        onNavigate.mockClear();
        fireEvent.click(target!);
        expect(onNavigate).toHaveBeenCalledOnce();
        expect(onNavigate).toHaveBeenCalledWith(expected);
      }
    }
    expect(terminalMounted).not.toHaveBeenCalled();
  });

  /**
   * Scenario (issue #2454): press Enter and Space on the Planner row's Close
   * button, other keys and modified Enter on the row itself, and Tab through the
   * rows. A key on the row's own control is that control's and opens nothing, the
   * row opens only for a plain Enter or Space, and each row is one Tab stop
   * followed by its Close, in row order — no Open or Generate config icon in
   * between.
   */
  it("opens a row only for a plain Enter or Space on the row itself, one Tab stop per agent", () => {
    const onNavigate = vi.fn();
    const { container } = render(<AgentOverview runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} onNavigate={onNavigate} />);

    const row = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "planner" })}`);
    const close = within(row).getByRole("button", { name: "Close Plan / architecture agent" });
    for (const key of ["Enter", " "]) fireEvent.keyDown(close, { key });
    for (const init of [{ key: "a" }, { key: "Escape" }, { key: "Enter", ctrlKey: true }, { key: "Enter", shiftKey: true }, { key: "Enter", altKey: true }, { key: "Enter", metaKey: true }, { key: "Enter", repeat: true }]) fireEvent.keyDown(row, init);
    expect(onNavigate).not.toHaveBeenCalled();

    expect(within(row).queryByRole("button", { name: /^Open /i })).toBeNull();
    expect(within(row).queryByRole("button", { name: /config with/i })).toBeNull();
    const stops = [...container.querySelectorAll<HTMLElement>(".overview-row, .overview-row button")].filter((element) => element.tabIndex >= 0);
    const rows = [...container.querySelectorAll(".overview-row")];
    expect(stops.map((element) => element.tagName === "TR" ? "row" : element.className)).toEqual(rows.flatMap(() => ["row", "overview-stop-agent"]));
  });

  /**
   * Scenario: an agent whose daemon reported a pull request shows the same
   * badge on its overview row as on its tile — the number, with the state and
   * review in its accessible name — and an agent without one shows nothing new.
   */
  it("shows an agent's pull request badge on its row, and nothing for an agent without one (PRD #1401)", () => {
    const snapshot = createFixtureSnapshot("connected");
    const [withPr, withoutPr] = snapshot.agents;
    expect(withoutPr).toBeDefined();
    const agents = [{ ...withPr, pullRequest: { number: 12345, url: "https://github.com/o/r/pull/12345", state: "open" as const, review: "review_required" as const } }, { ...withoutPr, pullRequest: undefined }];
    render(<AgentOverview runtime={runtime({ snapshot: { ...snapshot, agents } })} onNavigate={vi.fn()} />);

    const row = screen.getByTestId(`overview-agent-${agentDomKey(withPr)}`);
    const badge = within(row).getByTestId("overview-pr-badge");
    expect(badge).toHaveTextContent("#12345");
    expect(badge).toHaveAttribute("aria-label", "Pull request #12345: open, review required");
    expect(badge).toHaveAttribute("data-pr-state", "open");
    expect(badge).toHaveAttribute("data-pr-review", "review_required");
    expect(within(screen.getByTestId(`overview-agent-${agentDomKey(withoutPr)}`)).queryByTestId("overview-pr-badge")).toBeNull();
  });

  /**
   * Scenario: an agent whose daemon saw it start outside the deck's launcher
   * shows the TUI card's restore-warning sentence on its overview row, and an
   * agent without one shows nothing new (PRD #1790 PR C).
   */
  it("shows the restore warning on an agent's row in the TUI's words, and nothing without one (PRD #1790)", () => {
    const snapshot = createFixtureSnapshot("connected");
    const [warned, plain] = snapshot.agents;
    expect(plain).toBeDefined();
    const agents = [{ ...warned, restoreWarning: "it was started outside the deck's launcher." }, { ...plain, restoreWarning: undefined }];
    render(<AgentOverview runtime={runtime({ snapshot: { ...snapshot, agents } })} onNavigate={vi.fn()} />);

    const warning = within(screen.getByTestId(`overview-agent-${agentDomKey(warned)}`)).getByTestId("overview-restore-warning");
    expect(warning).toHaveTextContent("Won't come back after a restart: it was started outside the deck's launcher.");
    expect(within(screen.getByTestId(`overview-agent-${agentDomKey(plain)}`)).queryByTestId("overview-restore-warning")).toBeNull();
  });

  /**
   * Scenario: click the badge on an overview row. The pull request opens in
   * the in-app browser for that agent on its own deck, and the agent's pane
   * does not also open; without an in-app browser the badge is plain text.
   */
  it("opens the pull request in the app from the row's badge, without opening the pane (PRD #1401)", () => {
    const onNavigate = vi.fn();
    const openPullRequest = vi.fn();
    const snapshot = createFixtureSnapshot("connected");
    const [first] = snapshot.agents;
    const agent = { ...first, pullRequest: { number: 77, url: "https://github.com/o/r/pull/77", state: "merged" as const, review: "approved" as const } };
    const { unmount } = render(
      <OpenPullRequest.Provider value={openPullRequest}>
        <AgentOverview runtime={runtime({ snapshot: { ...snapshot, agents: [agent] } })} onNavigate={onNavigate} />
      </OpenPullRequest.Provider>,
    );
    const badge = within(screen.getByTestId(`overview-agent-${agentDomKey(agent)}`)).getByRole("button", { name: "Pull request #77: merged, approved" });
    fireEvent.click(badge);
    expect(openPullRequest).toHaveBeenCalledOnce();
    expect(openPullRequest).toHaveBeenCalledWith({ deckId: agent.daemonId, agentId: agent.id });
    expect(onNavigate).not.toHaveBeenCalled();
    unmount();

    // No shell to open it in: the badge still says what it is, and is no button.
    render(<AgentOverview runtime={runtime({ snapshot: { ...snapshot, agents: [agent] } })} onNavigate={onNavigate} />);
    const plain = within(screen.getByTestId(`overview-agent-${agentDomKey(agent)}`)).getByTestId("overview-pr-badge");
    expect(plain.tagName).toBe("SPAN");
    expect(plain).toHaveAttribute("role", "img");
  });

  /**
   * Scenario: select part of an agent's prompt, as a drag across it leaves the
   * document, and click the row the way that drag's mouse-up does. Nothing
   * opens. The same click on a plain caret opens the pane, and so does one
   * while the only selection on screen is in a different row.
   */
  it("does not open the pane for a click that finishes selecting text in the row", () => {
    const onNavigate = vi.fn();
    const snapshot = createFixtureSnapshot("crowded");
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    render(<AgentOverview runtime={runtime({ snapshot })} onNavigate={onNavigate} />);

    const [agent, other] = snapshot.agents.filter((candidate) => candidate.lastUserPrompt);
    expect(other).toBeDefined();
    const promptText = (target: AgentSession) => {
      const cell = screen.getByTestId(`overview-agent-${agentDomKey(target)}`).querySelector(".overview-prompt");
      expect(cell?.firstChild?.nodeType).toBe(Node.TEXT_NODE);
      return cell!.firstChild as Text;
    };
    const text = promptText(agent);
    const selection = window.getSelection()!;
    const selectIn = (node: Text) => {
      const range = document.createRange();
      range.setStart(node, 2);
      range.setEnd(node, 12);
      selection.removeAllRanges();
      selection.addRange(range);
      expect(selection.isCollapsed).toBe(false);
    };

    try {
      selectIn(text);
      expect(selection.toString()).toBe(text.data.slice(2, 12));
      fireEvent.click(text.parentElement!);
      expect(onNavigate).not.toHaveBeenCalled();

      // A plain click leaves a collapsed caret where it landed, and that is an
      // ordinary click.
      selection.collapse(text, 4);
      fireEvent.click(text.parentElement!);
      expect(onNavigate).toHaveBeenCalledOnce();
      expect(onNavigate).toHaveBeenLastCalledWith({ kind: "agent", deckId: agent.daemonId, agentId: agent.id, from: "overview" });

      // A selection that is not in this row says nothing about this click.
      selectIn(promptText(other));
      fireEvent.click(text.parentElement!);
      expect(onNavigate).toHaveBeenCalledTimes(2);
    } finally {
      selection.removeAllRanges();
    }
  });

  /**
   * Scenario: list every interactive element inside every row of three
   * fixtures, which is the stop control (PRD #1223 U4) and nothing else — the
   * row is its own open route (issue #2454); then put one of each kind of
   * control into a row and click it. Each control gets its own click and none
   * of them opens the pane.
   */
  it("leaves a click on any control inside a row to that control", () => {
    /*
      Deliberately wider than the selector the row uses, so a control the row's
      guard would miss still shows up here as an unexpected extra.
    */
    const INTERACTIVE = "a, area, button, input, select, textarea, label, summary, details, iframe, audio[controls], video[controls], [tabindex], [contenteditable], [draggable='true'], [role='button'], [role='link'], [role='checkbox'], [role='switch'], [role='menuitem'], [role='tab'], [role='option'], [role='textbox'], [role='combobox'], [role='slider']";
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    const fleet = createFixtureFleet("fleet");
    const cases: Partial<DeckRuntimeState>[] = [
      { snapshot: createFixtureSnapshot("crowded") },
      { snapshot: createFixtureSnapshot("connected") },
      { snapshot: fleet[0], fleet },
    ];
    let rowsSeen = 0;
    for (const overrides of cases) {
      const { container, unmount } = render(<AgentOverview runtime={runtime(overrides)} onNavigate={vi.fn()} />);
      for (const row of container.querySelectorAll(".overview-row")) {
        const controls = [...row.querySelectorAll(INTERACTIVE)];
        expect(controls.map((control) => control.className)).toEqual(["overview-stop-agent"]);
        rowsSeen += 1;
      }
      unmount();
    }
    expect(rowsSeen).toBeGreaterThan(15);

    const onNavigate = vi.fn();
    render(<AgentOverview runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} onNavigate={onNavigate} />);
    const cell = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "planner" })}`).querySelector(".overview-agent-name")!;
    const injected = [
      '<button type="button"><span data-hit>nested</span></button>',
      '<a href="#overview-row-control" data-hit>link</a>',
      '<label><input type="checkbox"><span data-hit>label</span></label>',
      '<input type="text" data-hit>',
      '<select data-hit><option>one</option></select>',
      '<textarea data-hit></textarea>',
      '<span tabindex="0" data-hit>focusable</span>',
      '<span role="button" data-hit>role</span>',
      '<span contenteditable="true" data-hit>editable</span>',
    ];
    for (const markup of injected) {
      const host = document.createElement("span");
      host.innerHTML = markup;
      cell.append(host);
      const control = host.firstElementChild!;
      const ownJob = vi.fn();
      control.addEventListener("click", ownJob);

      fireEvent.click(host.querySelector("[data-hit]")!);
      expect(ownJob, markup).toHaveBeenCalled();
      expect(onNavigate, markup).not.toHaveBeenCalled();
      host.remove();
    }
    window.history.replaceState(null, "", window.location.pathname);

    // The guard is scoped to the row: plain text in the same cell still opens.
    fireEvent.click(cell.querySelector("strong")!);
    expect(onNavigate).toHaveBeenCalledOnce();
  });

  it("says the control channel is still opening rather than listing a fleet it has not read", () => {
    const snapshot = createFixtureSnapshot("crowded");
    snapshot.connection = { status: "loading", socketPath: FIXTURE_DAEMON_ID, message: "Connecting to the daemon" };
    renderOverview({ snapshot });

    expect(screen.getByTestId("overview-loading")).toBeVisible();
    expect(screen.getByRole("heading", { name: "Establishing control channel" })).toBeVisible();
    expect(rows(document.body)).toHaveLength(0);
    expect(screen.queryByTestId("overview-first-run")).not.toBeInTheDocument();
  });

  it("treats a connected daemon with zero agents as the first run, not as a failure", () => {
    const snapshot = createFixtureSnapshot("empty");
    // The fixture used to send `empty` down the disconnected branch, which made
    // the genuine first-run screen impossible to look at (PRD #745 M2).
    expect(snapshot.connection.status).toBe("connected");
    expect(snapshot.agents).toHaveLength(0);

    renderOverview({ snapshot });

    expect(screen.getByTestId("overview-first-run")).toBeVisible();
    expect(screen.getByRole("heading", { name: "No agents are running yet" })).toBeVisible();
    // Issue #2312 follow-up: one row with one hint, and no Open daemons — it
    // opened the selected daemon's screen, not this group's.
    expect(screen.getByTestId("overview-first-run")).toHaveClass("overview-note-row");
    expect(within(screen.getByTestId("overview-first-run")).queryByRole("button", { name: /open daemons/i })).toBeNull();
    expect(screen.queryByTestId("overview-disconnected")).not.toBeInTheDocument();
    expect(screen.queryByTestId("overview-incompatible")).not.toBeInTheDocument();
  });

  /** Scenario: Says what happened when the daemon is unreachable. */
  it("says what happened when the daemon is unreachable", () => {
    renderOverview({ snapshot: createFixtureSnapshot("disconnected") });

    const note = screen.getByTestId("overview-disconnected");
    expect(note).toBeVisible();
    expect(within(note).getByRole("heading", { name: "Daemon disconnected" })).toBeVisible();
    expect(within(note).getByText(/No daemon is listening/)).toBeVisible();
    expect(screen.queryByTestId("overview-first-run")).not.toBeInTheDocument();
  });

  /**
   * The header must not out-assert the body. The `disconnected` fixture keeps
   * the default four agents, and live mode does the same on a failed reconnect
   * — it replaces the connection and keeps the previous snapshot's fleet — so
   * counters derived from `snapshot.agents` printed `AGENTS 4 · GROUPS 1` over
   * a body correctly saying the fleet cannot be read.
   */
  it("counts nothing while the daemon is unreachable, however many agents the last snapshot held", () => {
    const snapshot = createFixtureSnapshot("disconnected");
    expect(snapshot.agents.length).toBeGreaterThan(0);

    renderOverview({ snapshot });

    expect(counterText()).toEqual(["—", "—", "—", "—", "—", "—"]);
    expect(screen.getByTestId("overview-disconnected")).toBeVisible();
    // And the header's status pips, which say the same thing in words.
    expect(document.querySelector(".daemon-pips")).toBeNull();
  });

  it("counts nothing while the control channel is still opening", () => {
    const snapshot = createFixtureSnapshot("crowded");
    snapshot.connection = { status: "loading", socketPath: FIXTURE_DAEMON_ID, message: "Connecting to the daemon" };
    renderOverview({ snapshot });

    expect(counterText()).toEqual(["—", "—", "—", "—", "—", "—"]);
    expect(screen.getByTestId("overview-loading")).toBeVisible();
  });

  /** Scenario: the app's own connection fails before any daemon answers. The dashboard says so and offers Reconnect, without calling the daemon incompatible or advising a version update (Qodo on PR #1451). */
  it("does not give version advice for a bridge failure no daemon answered", () => {
    const snapshot = createFixtureSnapshot("error");
    snapshot.connection = { status: "error", socketPath: FIXTURE_DAEMON_ID, message: "The control channel could not be opened." };
    renderOverview({ snapshot });

    expect(screen.queryByTestId("overview-incompatible")).not.toBeInTheDocument();
    const note = screen.getByTestId("overview-bridge-error");
    expect(note).toBeVisible();
    expect(screen.getByRole("heading", { name: "Desktop bridge error" })).toBeVisible();
    expect(note).toHaveTextContent("The control channel could not be opened.");
    expect(note.textContent).not.toMatch(/version|older|incompatible|match/i);
    expect(screen.getByRole("button", { name: "Reconnect" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Connect anyway" })).not.toBeInTheDocument();
    expect(rows(document.body)).toHaveLength(0);
  });

  /** Scenario: Refuses to imply a fleet it cannot read from an incompatible daemon. */
  it("refuses to imply a fleet it cannot read from an incompatible daemon", () => {
    const snapshot = createFixtureSnapshot("error");
    snapshot.connection = { ...snapshot.connection, daemonDetected: true, runningAgentCount: 3 };
    renderOverview({ snapshot });

    expect(screen.getByTestId("overview-incompatible")).toBeVisible();
    expect(screen.getByRole("heading", { name: "Incompatible daemon" })).toBeVisible();
    expect(screen.getByText(/reports 3 running agents/)).toBeVisible();
    expect(rows(document.body)).toHaveLength(0);
    expect(screen.queryByTestId("overview-first-run")).not.toBeInTheDocument();
    // This snapshot carries the default fleet, so the counters are exactly
    // where "cannot read them" would be contradicted by a number.
    expect(snapshot.agents.length).toBeGreaterThan(0);
    expect(counterText()).toEqual(["—", "—", "—", "—", "—", "—"]);
  });

  /**
   * Issue #801. The overview is the screen a user lands on to see the fleet, so
   * a daemon it refuses for a stamp difference alone has to offer the same way
   * out the daemon does — not a pointer to another screen.
   */
  /**
   * Scenario: Opens the overview against a daemon one declared contract break
   * behind this app, and offers Connect anyway without claiming that only the
   * build stamps differ.
   *
   * The message is the sentence `contract_refusal` in `daemon_bridge.rs`
   * actually produces: since #801 that is the only thing that sets
   * `buildStampMismatchOnly`, so the hint beside the button must describe a
   * declared break, not a stamp difference. Reported against v0.43.0, whose
   * hint read "Only the build stamps differ" under a contract mismatch.
   */
  /*
   * Found by hand on 2026-10-01 (PR #1451): the overview showed `contract
   * mismatch: the daemon is behind this app across 505-…. Protocol 10 matched
   * on both sides, so the frames decode — …`, which no user can act on. The
   * message below is the plain sentence `daemon_bridge.rs` now produces, and
   * the slug and protocol number travel in `detail` instead. What is asserted
   * is what a reader sees OUTSIDE the disclosure: no developer vocabulary, and
   * every button the note offers named with what it does.
   */
  it("offers Connect anyway on the overview across a declared contract break", async () => {
    const snapshot = createFixtureSnapshot("error");
    snapshot.connection = {
      ...snapshot.connection,
      daemonDetected: true,
      runningAgentCount: 9,
      message: "This daemon is older than this app. The app has not connected, because it could misread some of what this daemon reports. Update the daemon to this app's version.",
      detail: "The daemon lacks these declared compatibility breaks: 708-worker-failure-reports-submitted. Both sides speak protocol 10. Builds: app 0.43.0, daemon 0.42.0.",
      buildStampMismatchOnly: true,
    };
    const runAction = vi.fn(async () => ({ ok: true }) as import("../types").DeckActionResult);
    const reconnect = vi.fn(async () => undefined);
    const deck = runtime({ mode: "live", snapshot, runAction, reconnect });
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} />);

    const note = screen.getByTestId("overview-incompatible");
    expect(note).toBeVisible();
    expect(note).toHaveTextContent("This daemon is older than this app");
    const visible = textOutsideDisclosures(note);
    expect(visible).not.toMatch(/contract|protocol|mismatch|handshake|declared|wire|build stamp/i);
    expect(visible).not.toContain("708-worker-failure-reports-submitted");
    for (const button of within(note).getAllByRole("button")) {
      const label = button.textContent?.trim() ?? "";
      expect(visible, `the note explains its "${label}" button`).toMatch(new RegExp(`${label} (uses|tries|goes|stops) `));
    }
    const detail = within(note).getByTestId("connection-detail");
    expect(detail.tagName).toBe("DETAILS");
    expect(within(detail).getByText("Technical details")).toBeInTheDocument();
    expect(detail).toHaveTextContent("708-worker-failure-reports-submitted");
    expect(detail).toHaveTextContent("Both sides speak protocol 10");

    fireEvent.click(screen.getByTestId("overview-connect-anyway"));
    expect(runAction).not.toHaveBeenCalled();
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("may show some of this daemon's information wrongly");
    expect(dialog.textContent).not.toMatch(/contract|protocol|mismatch|declared|wire|stamp/i);
    fireEvent.click(screen.getAllByRole("button", { name: "Connect anyway" }).at(-1)!);

    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "allow_build_mismatch", deckId: snapshot.connection.deckId }));
    // The crate connects and emits the deck's snapshot (issue #1472); a
    // reconnect would re-establish the whole fleet to show one deck.
    expect(reconnect).not.toHaveBeenCalled();
  });

  /** The same load-bearing negative as on the daemon: the wire check is not negotiable. */
  it("never offers Connect anyway on the overview for a protocol mismatch", () => {
    const snapshot = createFixtureSnapshot("error");
    snapshot.connection = {
      ...snapshot.connection,
      daemonDetected: true,
      runningAgentCount: 3,
      message: "protocol mismatch: desktop expects 8, deck reports 7",
      buildStampMismatchOnly: false,
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot })} onNavigate={vi.fn()} />);

    expect(screen.getByTestId("overview-incompatible")).toBeVisible();
    expect(screen.queryByTestId("overview-connect-anyway")).not.toBeInTheDocument();
  });

  /**
   * The caveat outlives the override here too. The overview has no banner of
   * its own — the daemon card's state line is where the connection message
   * lives, and it renders whatever the crate kept in it.
   */
  /** Scenario: Keeps the build-mismatch caveat on the daemon card after connecting anyway. */
  it("keeps the build-mismatch caveat on the daemon card after connecting anyway", () => {
    const snapshot = createFixtureSnapshot("crowded");
    snapshot.connection = {
      ...snapshot.connection,
      status: "connected",
      daemonDetected: true,
      runningAgentCount: 9,
      message: "build mismatch: desktop is v0.38.0-50-gf118e99, daemon is v0.39.0. Connected anyway for this session; protocol 8 matched on both sides.",
      buildStampMismatchOnly: true,
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot })} onNavigate={vi.fn()} />);

    // The regression guard for #801 against PRD #745's suppression rule: this
    // is the one case where the status IS `connected` and the message still
    // matters, so a naive "hide the message when connected" would silently
    // undo the session-long caveat.
    expect(screen.getByTestId("daemon-state")).toHaveTextContent("Connected anyway for this session");
    // Connected means the fleet is readable again, so it is listed.
    expect(rows(document.body).length).toBeGreaterThan(0);
    expect(screen.queryByTestId("overview-connect-anyway")).not.toBeInTheDocument();
  });

  /**
   * Scenario: a healthy connection. The lamp beside the daemon's name is green
   * and the line that read `Daemon responding` next to it is gone — two
   * renderings of one bit, and the screen narrating its own state (PRD #745).
   */
  it("says nothing beside the lamp when the daemon is simply responding", () => {
    renderOverview();

    expect(screen.queryByTestId("daemon-state")).not.toBeInTheDocument();
    expect(document.body.textContent ?? "").not.toContain("Daemon responding");
    // The lamp is what says it, and it still does.
    expect(screen.getByTestId("daemon-group").querySelector(".connection-lamp.connection-connected")).not.toBeNull();
  });

  /**
   * Scenario: the two states where the message is the only explanation there
   * is. It is suppressed for a healthy connection and for nothing else — the
   * element was never the problem, the restatement was (PRD #745).
   */
  it("keeps the connection message in every state that says something the lamp does not", () => {
    for (const state of ["disconnected", "error"] as const) {
      const { unmount } = render(<AgentOverview runtime={runtime({ snapshot: createFixtureSnapshot(state) })} onNavigate={vi.fn()} />);
      expect(screen.getByTestId("daemon-state")).toBeVisible();
      unmount();
    }
  });

  /**
   * Issue #801. Two builds from different commits that name the same release
   * are compatible by this project's own bump policy, so the overview shows the
   * fleet and says nothing: no incompatible note, no Connect anyway, no second
   * banner recreating the noise this removed. The stamps are still reachable —
   * on the state line's `title`, which is a hover and not an alert.
   */
  /** Scenario: Shows the fleet with no alert when the differing stamps name the same release. */
  it("shows the fleet with no alert when the differing stamps name the same release", () => {
    const snapshot = createFixtureSnapshot("crowded");
    snapshot.connection = {
      ...snapshot.connection,
      status: "connected",
      message: "Daemon responding",
      daemonDetected: true,
      runningAgentCount: 9,
      buildStampMismatchOnly: false,
      clientBuildVersion: "0.39.0-49-ga0165f8",
      daemonBuildVersion: "0.39.0-g1ea0fe7",
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot })} onNavigate={vi.fn()} />);

    expect(screen.queryByTestId("overview-incompatible")).not.toBeInTheDocument();
    expect(screen.queryByTestId("overview-connect-anyway")).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Incompatible daemon" })).not.toBeInTheDocument();
    expect(rows(document.body).length).toBeGreaterThan(0);

    // The connection is healthy, so its message says nothing the lamp does not
    // and no longer takes a line (PRD #745). The stamps are still reachable —
    // on the daemon's own name, which is a hover and not an alert, and which a
    // reader can actually find because it is a thing they can see.
    expect(screen.queryByTestId("daemon-state")).not.toBeInTheDocument();
    expect(screen.getByTestId("daemon-identity"))
      .toHaveAttribute("title", `${FIXTURE_DAEMON_ID} · Built from different commits — desktop 0.39.0-49-ga0165f8, daemon 0.39.0-g1ea0fe7.`);
  });

  /** Matching stamps have nothing to disclose, so only the socket path is on hover. */
  /** Scenario: Discloses nothing but the socket path when both builds report the same stamp. */
  it("discloses nothing but the socket path when both builds report the same stamp", () => {
    const snapshot = createFixtureSnapshot("crowded");
    snapshot.connection = {
      ...snapshot.connection,
      status: "connected",
      message: "Daemon responding",
      daemonDetected: true,
      clientBuildVersion: "0.39.0-g1ea0fe7",
      daemonBuildVersion: "0.39.0-g1ea0fe7",
    };
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot })} onNavigate={vi.fn()} />);

    expect(screen.getByTestId("daemon-identity")).toHaveAttribute("title", FIXTURE_DAEMON_ID);
  });

  it("reconnects on demand", () => {
    const deck = runtime();
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} />);

    fireEvent.click(screen.getByTestId("overview-refresh"));
    expect(deck.reconnect).toHaveBeenCalled();
  });

  /**
   * Scenario: land on the overview against the crowded fifteen-agent fleet and
   * watch what the app tells the bridge. Its header claims "no terminals
   * attached", and this is that claim as an instruction rather than as prose:
   * declaring the empty shown set is what detaches whatever the daemon left warm
   * on the way here (PRD #745 M7). Rendering no terminal is NOT the same as
   * attaching none — mounting nothing was already true before M7 and the
   * sockets stayed open.
   *
   * Driven through `DeckShell` rather than through `AgentOverview` alone
   * because PRD #1105 M4 moved the declaration up to the one component that can
   * see this screen and an agent pane over it together. What is asserted is
   * unchanged and is the point of the move: exactly ONE call, carrying the
   * empty set. The screen rendered standalone now declares nothing at all,
   * which is a fact about a harness with no owner above it.
   */
  it("declares an empty shown set so the screen holds no PTY", () => {
    const setShownTerminals = vi.fn(async () => undefined);
    render(<DeckShell runtime={runtime({ setShownTerminals })} initialView={{ kind: "overview" }} />);

    expect(terminalMounted).not.toHaveBeenCalled();
    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenCalledWith([]);
  });
});

describe("groupAgents", () => {
  const crowded = () => createFixtureSnapshot("crowded").agents.map(toOverviewAgent);

  /**
   * Scenario: group the crowded fleet fed in a deliberately reversed arrival
   * order and read the buckets back. The standalone bucket must come FIRST —
   * ahead of both orchestrations and the mode — mirroring the TUI, whose
   * dashboard tab is always the first tab; and it must land there whatever
   * order the agents arrived in.
   */
  it("puts the standalone bucket first however the agents arrive", () => {
    const groups = groupAgents([...crowded()].reverse());

    expect(groups.map((group) => group.kind)).toEqual(["standalone", "orchestration", "orchestration", "mode"]);
    expect(groups[0]?.id).toBe("standalone");
  });

  it("omits the standalone bucket when nothing is untabbed", () => {
    const agents = crowded().filter((agent) => agent.tab.kind !== "dashboard");

    expect(groupAgents(agents).some((group) => group.kind === "standalone")).toBe(false);
  });

  it("keeps two orchestrations apart when neither reports an id", () => {
    // `orchestrationId` is optional on the wire. Keying on the name instead
    // would fold two unrelated orchestrations into one card carrying two 01s.
    const [seed] = crowded();
    const nameless = (id: string): OverviewAgent => ({
      ...seed,
      id,
      tab: { kind: "orchestration", name: "dot-ai", displayTitle: "dot-ai", roleName: "writer", roleIndex: 0, isStartRole: true },
    });
    const groups = groupAgents([nameless("1"), nameless("2")]);

    expect(groups).toHaveLength(2);
    expect(groups.map((group) => group.agents.length)).toEqual([1, 1]);
  });

  /**
   * Scenario: group one id-less orchestration agent together with another whose
   * explicit `orchestrationId` is the synthetic key the old code minted for the
   * first. They must stay two groups.
   */
  it("keeps an id-less orchestration out of a group that names its synthetic key", () => {
    const [seed] = crowded();
    const anonymous: OverviewAgent = { ...seed, id: "1", displayName: "no-id", tab: { kind: "orchestration", name: "alpha", roleName: "writer", roleIndex: 0, isStartRole: true } };
    // The old fallback was `agent:${agentKey(agent)}`, with a comment claiming
    // it was "unique to itself". It was not: this string is a socket path and a
    // daemon-minted agent id, both knowable, and an orchestration reporting it
    // as its EXPLICIT id landed in the same map entry — one card, one title,
    // colliding role indexes and a misleading count.
    const groups = groupAgents([
      anonymous,
      { ...seed, id: "2", displayName: "impostor", tab: { kind: "orchestration", orchestrationId: `agent:${agentKey(anonymous)}`, name: "beta", roleName: "writer", roleIndex: 0, isStartRole: true } },
    ]);

    expect(groups).toHaveLength(2);
    expect(groups.map((group) => group.agents.map((agent) => agent.displayName))).toEqual([["no-id"], ["impostor"]]);
    expect(new Set(groups.map((group) => group.key)).size).toBe(2);
  });

  it("keys an id-less orchestration outside the space any explicit id can reach", () => {
    const [seed] = crowded();
    const anonymous: OverviewAgent = { ...seed, id: "1", tab: { kind: "orchestration", name: "alpha", roleName: "writer", roleIndex: 0, isStartRole: true } };
    const [group] = groupAgents([anonymous]);

    // The disjointness proof, rather than a sample of strings that happen not
    // to collide: an explicit key always begins `orchestration:` because
    // `encodeURIComponent` cannot produce that separator, and the anonymous key
    // never does.
    for (const id of ["orc-745", `agent:${agentKey(anonymous)}`, "orchestration-anonymous:x", ""]) {
      expect(groupKey("orchestration", id).startsWith("orchestration:")).toBe(true);
    }
    expect(group?.key).toBe(anonymousOrchestrationKey(anonymous));
    expect(group?.key.startsWith("orchestration:")).toBe(false);
    // And no daemon-side id is invented: there is none to carry.
    expect(group?.id).toBeUndefined();
  });

  /**
   * Orchestration ids, mode names and the standalone literal used to share one
   * key space, so a mode whose name equalled an orchestration id gave two
   * sibling cards the same React key and the same `data-testid`.
   */
  it("keeps a mode and an orchestration apart when their names collide", () => {
    const [seed] = crowded();
    const groups = groupAgents([
      { ...seed, id: "1", tab: { kind: "orchestration", orchestrationId: "review", name: "review", roleName: "writer", roleIndex: 0, isStartRole: true } },
      { ...seed, id: "2", tab: { kind: "mode", name: "review" } },
    ]);

    expect(groups.map((group) => group.id)).toEqual(["review", "review"]);
    expect(new Set(groups.map((group) => group.key)).size).toBe(2);
    expect(groups.map((group) => group.agents.length)).toEqual([1, 1]);
  });

  it("keeps a mode named `standalone` out of the standalone bucket", () => {
    const [seed] = crowded();
    const groups = groupAgents([
      { ...seed, id: "1", tab: { kind: "mode", name: "standalone" } },
      { ...seed, id: "2", tab: { kind: "dashboard" } },
    ]);

    expect(new Set(groups.map((group) => group.key)).size).toBe(2);
    expect(groups.map((group) => group.kind)).toEqual(["standalone", "mode"]);
  });

  it("produces a key that is legal as an HTML id whatever the daemon named the group", () => {
    // No whitespace: `aria-labelledby` is a space-separated token list, so a
    // single space in a raw name silently splits the reference in two.
    for (const name of ["code review", "a\tb", "50%", "why?", "#hash"]) {
      expect(groupKey("mode", name)).not.toMatch(/\s/);
    }
  });

  it("hoists a working directory only when at least two members share it", () => {
    const [seed] = crowded();
    const at = (id: string, cwd: string): OverviewAgent => ({ ...seed, id, cwd, tab: { kind: "dashboard" } });

    // All different: every row is a difference, so there is nothing to hoist.
    expect(groupAgents([at("1", "/a"), at("2", "/b"), at("3", "/c")])[0]?.commonCwd).toBeUndefined();
    // A group of one: its row already prints the value, and stating it in the
    // header as well would be the same path twice on one card.
    expect(groupAgents([at("1", "/a")])[0]?.commonCwd).toBeUndefined();
    // Two of three: the majority is hoisted and the odd one out stands proud.
    expect(groupAgents([at("1", "/a"), at("2", "/b"), at("3", "/a")])[0]?.commonCwd).toBe("/a");
  });
});

describe("DeckShell", () => {
  beforeEach(() => {
    terminalMounted.mockClear();
    window.localStorage.clear();
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })));
  });

  afterEach(() => vi.unstubAllGlobals());

  const agentView = (): DeckView => ({
    kind: "agent",
    deckId: FIXTURE_DAEMON_ID,
    agentId: "planner",
    from: "overview",
  });

  const railEntries = () => Array.from(document.querySelectorAll('aside.rail[aria-label="Primary navigation"] nav button'))
    .map((button) => button.textContent?.trim());

  /**
   * Scenario: launch the shipped desktop with the experimental flag absent.
   * The dashboard is the landing screen and the only rail destinations are Dashboard and Settings.
   */
  it("hides every experimental destination from the shipped rail", async () => {
    window.history.replaceState({}, "", "/?fixture=1");
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} />);

    await waitFor(() => expect(railEntries()).toEqual(["Dashboard", "Settings"]));
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /**
   * Scenario: an older or incomplete desktop bridge returns no feature answer
   * at startup. The visible app uses the shipped two-destination rail.
   */
  it("keeps the shipped rail when the feature answer is missing", async () => {
    window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    const state = runtime({ snapshot: createFixtureSnapshot("connected"), ...{ desktopFeatures: undefined } });
    render(<DeckShell runtime={state} />);

    await waitFor(() => expect(railEntries()).toEqual(["Dashboard", "Settings"]));
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /**
   * Scenario: launch the same desktop with the experimental preview enabled.
   * The rail still offers Dashboard and Settings, the only two destinations.
   */
  it("keeps the same two-destination rail when experimental is enabled", async () => {
    window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} />);

    await waitFor(() => expect(railEntries()).toEqual(["Dashboard", "Settings"]));
  });

  /**
   * Scenario: open Planner from the shipped overview and close the pane with Escape.
   * The overview remains visible underneath and is back in front once the pane closes.
   */
  it("returns from an overview agent pane with Escape", async () => {
    window.history.replaceState({}, "", "/?fixture=1");
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} />);
    await waitFor(() => expect(screen.getByTestId("overview-table-region")).toBeVisible());

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /**
   * Scenario: start directly in an overview-origin agent view, without
   * history. The terminal-free overview stays mounted below the pane, whose
   * sole terminal disappears when Close returns to the recorded overview.
   */
  it("renders an overview-origin agent view over the mounted overview and closes back to it", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={agentView()} />);

    const overview = screen.getByTestId("overview-table-region");
    const overlay = screen.getByTestId("agent-pane-overlay");
    expect(overview).toBeInTheDocument();
    expect(within(overview).queryAllByTestId(/^terminal-/)).toHaveLength(0);
    expect(within(overlay).getByTestId("terminal-planner")).toBeVisible();
    expect(terminalMounted).toHaveBeenCalledTimes(1);
    expect(terminalMounted).toHaveBeenCalledWith("planner");

    fireEvent.click(within(overlay).getByRole("button", { name: "Back to dashboard" }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
    expect(screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "planner" })}`)).toBeVisible();
    expect(screen.queryAllByTestId(/^terminal-/)).toHaveLength(0);
  });

  /**
   * Scenario: open the overview in the whole app and click the Planner row's
   * status, away from its open control. The pane opens over the overview with
   * the one terminal in the pane, and the overview underneath still has none.
   */
  it("opens a pane from an overview row click with its terminal in the pane and none on the overview", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={{ kind: "overview" }} />);
    expect(terminalMounted).not.toHaveBeenCalled();

    const row = screen.getByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_DAEMON_ID, id: "planner" })}`);
    fireEvent.click(row.querySelector(".overview-state .status-label")!);

    const overview = screen.getByTestId("overview-table-region");
    const overlay = screen.getByTestId("agent-pane-overlay");
    expect(overlay).toHaveAccessibleName("Planner agent");
    expect(within(overlay).getByTestId("terminal-planner")).toBeVisible();
    expect(within(overview).queryAllByTestId(/^terminal-/)).toHaveLength(0);
    expect(overview.querySelectorAll(".terminal-viewport, .agent-panel, .agent-tile, canvas")).toHaveLength(0);
    expect(terminalMounted).toHaveBeenCalledTimes(1);
    expect(terminalMounted).toHaveBeenCalledWith("planner");
  });

  /**
   * Scenario: start directly in an overview-origin agent view and press Escape
   * at window. The pane closes to the origin carried by that view even though
   * no browser history entry or prior screen transition exists.
   */
  it("closes an agent view on Escape to the origin recorded in the view", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={agentView()} />);

    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /**
   * Scenario: launch the app without a saved view. It opens on the overview
   * without attaching a terminal, and the rail's Dashboard button keeps it
   * there, still without one.
   */
  it("opens on the overview without mounting a terminal", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} />);

    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(terminalMounted).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("open-overview"));
    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(terminalMounted).not.toHaveBeenCalled();
  });

  /**
   * Scenario: start on the overview, then open an agent from it. The same
   * single navigation rail remains mounted throughout.
   */
  it("keeps one rail with the same entries across the overview and agent view", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={{ kind: "overview" }} />);
    const rail = () => document.querySelectorAll("aside.rail");
    const entries = () => Array.from(rail()[0]?.querySelectorAll("nav button") ?? []).map((button) => button.textContent?.trim());

    expect(rail()).toHaveLength(1);
    const overviewEntries = entries();
    expect(overviewEntries[0]).toBe("Dashboard");
    expect(overviewEntries).toContain("Settings");

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(rail()).toHaveLength(1);
    expect(entries()).toEqual(overviewEntries);
  });

  /**
   * Scenario: start on the overview and open an agent there. The rail marks
   * the screen underneath the agent pane, the Dashboard, as current.
   */
  it("marks the overview as current, preserving it under an agent pane", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={{ kind: "overview" }} />);
    const current = () => document.querySelector("aside.rail nav [aria-current='page']")?.textContent?.trim();
    expect(current()).toBe("Dashboard");
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(current()).toBe("Dashboard");
  });

  /**
   * Scenario: arrive at the overview and use its Settings rail control. The
   * Settings sheet opens over it.
   */
  it("opens Settings from the overview rail", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} initialView={{ kind: "overview" }} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeVisible();
  });

  /**
   * Issue #746: the project mark sits at the top of the rail, replacing the
   * old `AD` text badge. At
   * this size Vite inlines it as a `data:` URI, which the CSP's `img-src data:`
   * allows, so the comparison is against the import rather than a filename. Asserted by accessible name, so a mark that lost its
   * alt text — and with it the only name the rail's top has — fails here too.
   */
  it("shows the project mark at the top of the rail", () => {
    render(<DeckShell runtime={runtime({ snapshot: createFixtureSnapshot("connected") })} />);
    const markIn = () => within(screen.getByRole("complementary", { name: "Primary navigation" })).getByRole("img", { name: "DOT Deck" });

    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(markIn()).toHaveAttribute("src", logoUrl);
    expect(screen.queryByText("AD")).not.toBeInTheDocument();
  });

  /**
   * The live-mode path through both seams, which is now the product (PRD #745
   * M7). These two tests are the inverted survivors of the fixture gate: they
   * asserted the screen was unreachable in live mode, because attach was
   * snapshot-driven and a live overview would have held one socket and one
   * scrollback replay per agent behind a screen claiming it held none. Attach
   * is demand-driven now, so the reason is gone and so is the gate — and the
   * same two seams still need covering, because either one left alone would
   * leave the screen half-reachable.
   */
  /** Scenario: Launch in live mode with no saved view: the overview opens, with the rail's Dashboard button, and no terminal is attached. */
  it("offers the overview in live mode", () => {
    render(<DeckShell runtime={runtime({ mode: "live", snapshot: createFixtureSnapshot("connected") })} />);

    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(screen.getByRole("button", { name: "Dashboard" })).toBeVisible();
    expect(terminalMounted).not.toHaveBeenCalled();
  });

  /**
   * The other seam: a live session that already holds an `overview` view state
   * — restored, or navigated to before a re-render — renders the overview
   * and attaches no terminal.
   */
  it("renders the overview when a live session is already holding an overview view state", () => {
    render(<DeckShell runtime={runtime({ mode: "live", snapshot: createFixtureSnapshot("connected") })} initialView={{ kind: "overview" }} />);

    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(terminalMounted).not.toHaveBeenCalled();
  });

  /**
   * Reported by the user against PR #880: the zoom keys do nothing on the
   * Overview screen.
   *
   * Asserted at the altitude the complaint is at — a zoom keystroke reaches
   * the webview — rather than at "the listener is registered", because the
   * second can be true while the first is not. Live mode, because that is
   * where zoom is bound at all.
   *
   * The control is the agent-pane case below it: the same keystroke, the same
   * runtime, with an agent's pane over the overview. Without that pair, a red
   * here cannot distinguish "the overview does not bind zoom" from "zoom is
   * broken".
   */
  it("zooms on the overview", () => {
    const state = runtime({ mode: "live", snapshot: createFixtureSnapshot("connected") });
    render(<DeckShell runtime={state} initialView={{ kind: "overview" }} />);
    expect(screen.getByTestId("daemon-group")).toBeVisible();

    fireEvent.keyDown(document.body, { key: "=", ctrlKey: true });
    expect(state.setZoom).toHaveBeenCalledWith(1.1);
  });

  it("zooms over an agent's pane (the control for the overview case above)", () => {
    const state = runtime({ mode: "live", snapshot: createFixtureSnapshot("connected") });
    render(<DeckShell runtime={state} initialView={agentView()} />);
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();

    fireEvent.keyDown(document.body, { key: "=", ctrlKey: true });
    expect(state.setZoom).toHaveBeenCalledWith(1.1);
  });

  it("still honours an overview view state in fixture mode", () => {
    render(<DeckShell runtime={runtime()} initialView={{ kind: "overview" }} />);

    expect(screen.getByTestId("daemon-group")).toBeVisible();
    expect(terminalMounted).not.toHaveBeenCalled();
  });
});

/**
 * PRD #742 M4 — the fleet appears.
 *
 * Two questions, and they are genuinely different. The first is STRUCTURE: does
 * one deck per observed deck reach the screen, with each deck's agents inside
 * its own section and `groupAgents` still bucketing WITHIN a daemon rather than
 * across the fleet. The second is HONESTY: what the header says when only some
 * of the fleet is answering, which is the state the whole PRD is about — a
 * disconnected deck's agent count is unknown, and the failure to avoid is
 * adding zero for it and printing a total that looks right.
 *
 * The fixture is deliberately the hard case rather than the flattering one:
 * three decks, two up and one down, and the two connected decks mint COLLIDING
 * agent ids — which is the ordinary case, ids being per-daemon monotonic
 * values, and the reason nothing here may key an agent by the bare id.
 */
describe("AgentOverview across a fleet (PRD #742 M4)", () => {
  beforeEach(() => {
    terminalMounted.mockClear();
    window.localStorage.clear();
  });

  /** Every deck section on screen, in document order. */
  function deckSections(): HTMLElement[] {
    return screen.getAllByTestId("daemon-group");
  }

  function renderFleet(overrides: Partial<DeckRuntimeState> = {}) {
    const fleet = createFixtureFleet("fleet");
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    return {
      fleet,
      ...render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet, ...overrides })} onNavigate={vi.fn()} />),
    };
  }

  /// Scenario: A named remote deck keeps its CLI name in the fleet header while the local deck keeps its familiar label.
  it("shows the remote deck name in the fleet", () => {
    const fleet = createFixtureFleet("fleet");
    fleet[1] = { ...fleet[1], connection: { ...fleet[1].connection, ...{ name: "production" } } };
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    const sections = deckSections();
    expect(within(sections[0]).getByTestId("daemon-identity")).toHaveTextContent("Local daemon");
    expect(within(sections[1]).getByTestId("daemon-identity")).toHaveTextContent("production");
  });

  // Test-plan item 13.
  it("renders one sibling section per observed deck, each holding only its own deck's agents", () => {
    const { fleet } = renderFleet();

    const sections = deckSections();
    expect(sections).toHaveLength(4);
    expect(sections.map((section) => section.getAttribute("data-daemon-id")))
      .toEqual([FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID, FIXTURE_UNREACHABLE_DAEMON_ID, FIXTURE_PENDING_DAEMON_ID]);

    // Siblings, not nested: a daemon inside another deck would still satisfy
    // every count above it.
    for (const section of sections) {
      expect(section.parentElement).toBe(sections[0].parentElement);
      expect(section.querySelector("[data-testid='daemon-group']")).toBeNull();
    }

    /*
      Each ANSWERING deck's rows are in that daemon's section and in no other,
      addressed by the composite key — which is the assertion the colliding ids
      make real. The deck that is down lists none of its last-known agents, and
      that is the pre-existing rule rather than a fleet one: nothing can be said
      about a fleet a daemon is no longer vouching for, so the list is blank
      rather than stale.
    */
    for (const [index, deck] of fleet.entries()) {
      const answering = deck.connection.status === "connected";
      for (const agent of deck.agents) {
        const matches = screen.queryAllByTestId(`overview-agent-${agentDomKey(agent)}`);
        expect(matches).toHaveLength(answering ? 1 : 0);
        if (answering) expect(within(sections[index]).getByTestId(`overview-agent-${agentDomKey(agent)}`)).toBeVisible();
      }
    }
    // The collision is the point: two decks minting the same agent id is the
    // ordinary case, and a fixture without one would let a bare-id key pass.
    const localIds = new Set(fleet[0].agents.map((agent) => agent.id));
    expect(fleet[1].agents.some((agent) => localIds.has(agent.id))).toBe(true);
  });

  // Test-plan item 13, second half: the grouping INSIDE a daemon is unchanged.
  it("groups within each deck by tab membership and never across decks", () => {
    const { fleet } = renderFleet();
    const sections = deckSections();

    for (const [index, deck] of fleet.entries()) {
      const expected = deck.connection.status === "connected" ? groupAgents(deck.agents.map(toOverviewAgent)) : [];
      const cards = Array.from(sections[index].querySelectorAll(".overview-group"));
      expect(cards).toHaveLength(expected.length);
      expect(cards.map((card) => card.getAttribute("data-group-kind"))).toEqual(expected.map((group) => group.kind));
    }

    // The remote deck's release-train orchestration is one card, and the local
    // deck's dashboard agents are NOT in it — a fleet-wide `groupAgents` would
    // have put both machines' roles in one orchestration.
    const release = screen.getByTestId(`overview-group-${groupKey("orchestration", "orc-release")}`);
    expect(rows(release).length).toBe(2);
    expect(sections[1].contains(release)).toBe(true);
  });

  // Test-plan item 14.
  it("counts over the daemons that answered, says how many did, and never counts a silent deck as zero", () => {
    const { fleet } = renderFleet();

    const up = fleet.filter((deck) => deck.connection.status === "connected");
    const answered = up.flatMap((deck) => deck.agents);
    expect(up).toHaveLength(2);
    expect(fleet).toHaveLength(4);

    expect(screen.getByTestId("overview-count-decks").querySelector("strong")).toHaveTextContent("2/4");
    expect(screen.getByTestId("overview-count-agents").querySelector("strong")).toHaveTextContent(String(answered.length));
    expect(screen.getByTestId("overview-count-groups").querySelector("strong"))
      .toHaveTextContent(String(up.reduce((total, deck) => total + groupAgents(deck.agents.map(toOverviewAgent)).length, 0)));

    /*
      The distinguishing assertion, and the reason the unreachable deck carries
      a STALE fleet: summing over every deck would print a strictly larger
      number, and it would look exactly as correct as this one. The header
      states `2/4` beside it so the reader knows the total is partial.
    */
    const everyDeck = fleet.flatMap((deck) => deck.agents);
    expect(everyDeck.length).toBeGreaterThan(answered.length);
    expect(screen.getByTestId("overview-count-agents").querySelector("strong")).not.toHaveTextContent(String(everyDeck.length));
  });

  // Test-plan item 14, the degraded half.
  /** Scenario: Renders a daemon that is down as a degraded group with an em dash, never as a group with zero agents. */
  it("renders a daemon that is down as a degraded group with an em dash, never as a group with zero agents", () => {
    renderFleet();
    const down = deckSections()[2];

    expect(down).toHaveAttribute("data-deck-connected", "no");
    expect(down.className).toContain("is-degraded");
    expect(within(down).getByTestId("daemon-unknown")).toHaveTextContent("—");
    expect(within(down).getByTestId("overview-disconnected")).toBeVisible();
    expect(within(down).getByTestId("daemon-state")).toHaveTextContent("No daemon is listening on the configured socket.");
    // Not a table with nothing in it, and not a pip saying "0".
    expect(down.querySelectorAll(".overview-row")).toHaveLength(0);
    expect(down.querySelector(".daemon-pips")).toBeNull();
    expect(down.textContent).not.toMatch(/\b0 (running|waiting|failed|queued|passed|stopped)\b/);
  });

  /** Scenario: Name a remote daemon by its address and the local one by its canonical label. The rendered screen uses daemon terminology. */
  it("names remote daemons by address and the local one as Local daemon", () => {
    renderFleet();
    const sections = deckSections();

    expect(within(sections[0]).getByTestId("daemon-identity")).toHaveTextContent("Local daemon");
    expect(within(sections[1]).getByTestId("daemon-identity")).toHaveTextContent(FIXTURE_REMOTE_DAEMON_ID);
    expect(within(sections[2]).getByTestId("daemon-identity")).toHaveTextContent(FIXTURE_UNREACHABLE_DAEMON_ID);
    expect(document.querySelector(".overview-screen")?.textContent ?? "").toMatch(/daemon/i);
  });

  /**
   * The single-deck screen is the control: every assertion above would also
   * hold for a component that simply rendered N of everything, so the thing
   * worth pinning is that a fleet of one still reads exactly as it did before
   * the fleet existed.
   */
  /** Scenario: Still renders one section and a 1/1 deck count for a single-deck fleet. */
  it("still renders one section and a 1/1 deck count for a single-deck fleet", () => {
    renderOverview();

    expect(screen.getAllByTestId("daemon-group")).toHaveLength(1);
    expect(screen.getByTestId("overview-count-decks").querySelector("strong")).toHaveTextContent("1/1");
    expect(screen.getByTestId("daemon-identity")).toHaveTextContent("Local daemon");
  });

  /*
    -------------------------------------------------------------------------
    PRD #742 M12 — a configured deck with no socket path is VISIBLE and
    COUNTED, and the PRD's Success Criterion 4 is what it answers: "a
    disconnected daemon is visible as a degraded group rather than as zero
    agents, and the number of decks up out of the total is stated."

    Open Question 3 recorded the gap at M1 and M4 did not close it. The
    denominator is the observed fleet, and the observed set dropped every row
    with no socket — so three configured decks read as `2/2` with the third
    nowhere on screen.
    -------------------------------------------------------------------------
  */

  /**
   * Two answering decks and one configured row that has no address yet.
   *
   * The third entry is built by `unconfiguredDeckSnapshot` — the production
   * function the bridge uses — from exactly the three fields the crate puts on
   * `DesktopSnapshotDto.unconfigured`. A hand-written snapshot here would let
   * this file pass against a builder that produced the wrong status or forgot
   * the marker, which is half of what these two tests are for.
   */
  function fleetWithUnconfigured(): DeckSnapshot[] {
    const answering = createFixtureFleet("fleet").filter((deck) => deck.connection.status === "connected");
    expect(answering).toHaveLength(2);
    const unconfigured = { deckId: "unconfigured-halfway", label: "relay.example.com", name: "relay", reason: "Not configured yet — press Test connection in Settings." };
    const halfway = unconfiguredDeckSnapshot(
      unconfigured,
      9,
      "0.1.0",
    );
    return [...answering, halfway];
  }

  /**
   * Scenario: three configured decks, one of which has no socket path yet. The
   * header states `2/3` — the unconfigured deck is in the denominator and never
   * in the numerator, because nothing was asked of it and nothing answered.
   */
  it("counts a configured deck with no socket path in the total and never among those that answered", () => {
    const fleet = fleetWithUnconfigured();
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    expect(screen.getByTestId("overview-count-decks").querySelector("strong")).toHaveTextContent("2/3");
    expect(screen.getByTestId("overview-count-decks").querySelector("strong"))
      .toHaveAttribute("title", expect.stringContaining("2 of 3 daemons are answering") as unknown as string);
  });

  /**
   * Scenario: the same fleet, looking at the third deck's section. It is a
   * group of its own, named by its CLI name, saying it is not configured — not
   * absent, and not a daemon reporting zero agents.
   *
   * The words are the settings panel's rather than the disconnected note's:
   * nothing stopped answering and Reconnect cannot help, so "no deck is
   * listening on the configured socket" and "start one from the daemon screen"
   * would both be false.
   */
  /// Scenario: A named but unconfigured remote deck uses its name in the fleet group.
  it("renders the unconfigured deck as its own group saying what is missing", () => {
    const fleet = fleetWithUnconfigured();
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    const sections = screen.getAllByTestId("daemon-group");
    expect(sections).toHaveLength(3);
    const halfway = sections[2];
    expect(halfway).toHaveAttribute("data-daemon-id", "unconfigured-halfway");
    expect(within(halfway).getByTestId("daemon-identity")).toHaveTextContent(/^relay$/);

    const note = within(halfway).getByTestId("overview-unconfigured");
    expect(note).toHaveTextContent("Daemon not configured");
    expect(note).toHaveTextContent("press Test connection");
    // Not the disconnected note, whose remedy is Reconnect — a button that
    // cannot help a daemon with no address.
    expect(within(halfway).queryByTestId("overview-disconnected")).toBeNull();
    expect(within(halfway).queryByRole("button", { name: /Reconnect/ })).toBeNull();

    // And never a daemon running nothing: the pips read as UNKNOWN.
    expect(within(halfway).getByTestId("daemon-unknown")).toBeInTheDocument();
    expect(within(halfway).queryByTestId(/^overview-agent-/)).toBeNull();
  });

  it("reads every count as unknown when no deck in the fleet is answering", () => {
    const fleet = [createFixtureSnapshot("disconnected"), createFixtureSnapshot("error")];
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    expect(counterText()).toEqual(["—", "—", "—", "—", "—", "—"]);
    expect(screen.getByTestId("overview-count-decks").querySelector("strong")).toHaveTextContent("0/2");
  });

  /*
    -------------------------------------------------------------------------
    PRD #742 M14 — a daemon that HAS NOT REPORTED YET is visible, and the total
    is right from the first frame.

    The same Success Criterion 4 M12 answers, reached by the other route: a
    configured deck absent from the fleet because nothing has answered for it,
    rather than because it has no address. `desktop_bootstrap` answers the
    resolved deck alone and every other deck appears when its own watcher
    emits, so with two decks configured the header read `1/1` and then `2/2` a
    few seconds later — two readings of "everything is fine" with a TOTAL that
    moved under the reader.
    -------------------------------------------------------------------------
  */

  /**
   * One answering deck and one the app has heard nothing from.
   *
   * The second is built by `pendingDeckSnapshot` — the production function the
   * bridge derives its pending groups with — from exactly the three fields the
   * crate puts on `DesktopSnapshotDto.observed`. A hand-written snapshot here
   * would pass against a builder that produced the wrong status or forgot the
   * marker, which is half of what these tests are for.
   */
  function fleetWithPending(): DeckSnapshot[] {
    const [answering] = createFixtureFleet("fleet");
    expect(answering.connection.status).toBe("connected");
    const observed = { deckId: "deck-00000000000e0d03", label: "ops@edge-3", name: "edge", deckKind: "remote" as const };
    const waiting = pendingDeckSnapshot(observed, 9, "0.1.0");
    return [answering, waiting];
  }

  /**
   * Scenario: two decks configured, one of which has not answered yet. The
   * header reads `1/2` — the total is the fleet and the numerator is what
   * answered — and it never reads `1/1`, which is the bug: the denominator
   * used to climb to 2 only once the second deck arrived.
   */
  it("counts a daemon that has not reported yet in the total and never among those that answered", () => {
    const fleet = fleetWithPending();
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    const decks = screen.getByTestId("overview-count-decks").querySelector("strong");
    expect(decks).toHaveTextContent("1/2");
    expect(decks).not.toHaveTextContent("1/1");
    expect(decks).toHaveAttribute("title", expect.stringContaining("1 of 2 daemons are answering") as unknown as string);
  });

  /**
   * Scenario: the same two decks, looking at the agent instruments. They are
   * computed over the daemons that ANSWERED, so a daemon nothing has been heard
   * from contributes nothing — exactly as a disconnected deck does not, and for
   * the same reason: what it is running is unknown, and adding zero for it
   * would be a wrong number that looks like a right one.
   */
  it("leaves a daemon that has not reported out of every agent count beside the daemon count", () => {
    const fleet = fleetWithPending();
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    const answered = fleet[0].agents;
    expect(answered.length).toBeGreaterThan(0);
    expect(screen.getByTestId("overview-count-agents").querySelector("strong")).toHaveTextContent(String(answered.length));
    expect(fleet[1].agents).toHaveLength(0);
    /*
      And the substantive half, which the totals above cannot show: a daemon with
      no agent list adds ZERO to every instrument whether it is counted or not,
      so the assertion that has teeth is what the daemon's own row says. It reads
      as UNKNOWN — an em dash where its neighbours print pips — and never as a
      deck running nothing.
    */
    const sections = screen.getAllByTestId("daemon-group");
    expect(sections[1].querySelectorAll(".overview-row")).toHaveLength(0);
    expect(sections[1].querySelector(".daemon-pips")).toBeNull();
    expect(within(sections[1]).getByTestId("daemon-unknown")).toHaveTextContent("—");
    expect(sections[1].textContent).not.toMatch(/\b0 (running|waiting|failed|queued|passed|stopped)\b/);
  });

  /**
   * Scenario: the same fleet, looking at the second deck's section. It is a
   * group of its own, named by its CLI name, saying it is being waited for —
   * not absent, not an error, and not a daemon reporting zero agents.
   *
   * The words are the empty state's register rather than the disconnected
   * note's: nothing stopped answering, so "no deck is listening on the
   * configured socket" is false, and there is no action for the reader to take,
   * so the note offers no button at all.
   */
  /// Scenario: A named remote deck pending its first report uses its name in the fleet group.
  it("renders the daemon that has not reported as its own group saying it is being waited for", () => {
    const fleet = fleetWithPending();
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={vi.fn()} />);

    const sections = screen.getAllByTestId("daemon-group");
    expect(sections).toHaveLength(2);
    const waiting = sections[1];
    expect(waiting).toHaveAttribute("data-daemon-id", "deck-00000000000e0d03");
    expect(waiting).toHaveAttribute("data-deck-connected", "no");
    // Named by its CLI name. Without the crate's `observed` list this would read
    // "Local daemon" — `deckName` has only `deckKind` to go on.
    expect(within(waiting).getByTestId("daemon-identity")).toHaveTextContent(/^edge$/);

    const note = within(waiting).getByTestId("overview-pending");
    expect(note).toHaveTextContent("Waiting for this daemon");
    expect(note).toHaveTextContent(PENDING_DECK_MESSAGE);
    // Not the disconnected note, and not the app's own pre-connect one.
    expect(within(waiting).queryByTestId("overview-disconnected")).toBeNull();
    expect(within(waiting).queryByTestId("overview-loading")).toBeNull();
    expect(within(waiting).queryByTestId("overview-unconfigured")).toBeNull();
    // Nothing to press: Reconnect would re-establish the whole fleet to hurry
    // one deck that is already on its way. What it does have is a place on the
    // dashboard, so its drag handle and the ⋯ menu that moves it (issue #2801).
    const buttons = within(waiting).queryAllByRole("button").map((button) => button.getAttribute("data-testid"));
    expect(buttons).toEqual(["daemon-drag-handle", "daemon-more"]);

    // Unknown rather than none, and the sentence says which kind of unknown.
    const unknown = within(waiting).getByTestId("daemon-unknown");
    expect(unknown).toHaveTextContent("—");
    expect(unknown).toHaveAttribute("title", expect.stringContaining("has not reported") as unknown as string);
  });

  /**
   * Scenario: the fleet fixture, which carries all four states at once — a
   * local deck answering, a remote deck answering, a remote deck that stopped
   * answering, and a remote deck nothing has been heard from.
   *
   * The pair worth pinning is the last two: both render a degraded group with
   * an em dash, and they must not render the same NOTE. Reusing `disconnected`
   * for a daemon nothing was asked of is the shortcut this milestone exists to
   * refuse, and it would leave every count assertion above green.
   */
  it("keeps a daemon that has not reported distinct from one that stopped answering", () => {
    renderFleet();
    const sections = deckSections();
    expect(sections).toHaveLength(4);

    const down = sections[2];
    const waiting = sections[3];
    expect(down).toHaveAttribute("data-daemon-id", FIXTURE_UNREACHABLE_DAEMON_ID);
    expect(waiting).toHaveAttribute("data-daemon-id", FIXTURE_PENDING_DAEMON_ID);

    // Both degraded, and each with its own note and its own lamp.
    for (const section of [down, waiting]) {
      expect(section.className).toContain("is-degraded");
      expect(within(section).getByTestId("daemon-unknown")).toHaveTextContent("—");
    }
    expect(within(down).getByTestId("overview-disconnected")).toBeVisible();
    expect(within(down).queryByTestId("overview-pending")).toBeNull();
    expect(within(waiting).getByTestId("overview-pending")).toBeVisible();
    expect(within(waiting).queryByTestId("overview-disconnected")).toBeNull();
    expect(down.querySelector(".connection-lamp.connection-disconnected")).not.toBeNull();
    expect(waiting.querySelector(".connection-lamp.connection-loading")).not.toBeNull();

    // And the fixture's own wording is `PENDING_DECK_MESSAGE`, which it spells
    // out rather than imports — `bridge.ts` imports the fixture module, so this
    // assertion is what stands in for the import that would close a cycle.
    expect(within(waiting).getByTestId("daemon-state")).toHaveTextContent(PENDING_DECK_MESSAGE);
  });

  /**
   * Scenario: the four-deck fleet is on screen with the local deck selected.
   * Every row on every deck carries a real open control, and pressing the one
   * on a NON-selected deck's row navigates to that agent's pane with that
   * agent's own deck in the view.
   *
   * # Why every row, including the ones this app cannot attach
   *
   * The overview merges every observed deck (#742) while a tile's terminal is
   * always the *selected* deck's, so it lists agents no attach can reach. An
   * earlier build of this milestone gated the control on that and rendered a
   * two-word marker instead; that was reverted. If an agent is on the screen
   * there has to be a way into its pane — a listed row with no way to open it
   * is a dead row, and nothing on the row tells the reader which deck they are
   * pointing at in the first place.
   *
   * The deck decides what the PANE can do, not whether it opens: it comes up
   * with an explicit no-terminal state naming the daemon
   * (`desktop/src/AgentPaneDeckIdentity.test.tsx` has that half). What stays
   * withdrawn is the daemon SWITCH — this screen moves no selection, and
   * `writes no settings document when a pane opens or closes` is its guard.
   */
  it("makes every row an open route, whichever deck the agent is on", () => {
    const onNavigate = vi.fn();
    const fleet = createFixtureFleet("fleet");
    window.localStorage.setItem(OVERVIEW_COLUMNS_STORAGE_KEY, JSON.stringify({ columns: ALL_OVERVIEW_COLUMNS }));
    render(<AgentOverview runtime={runtime({ snapshot: fleet[0], fleet })} onNavigate={onNavigate} />);

    const [local, remote] = fleet;
    expect(local.connection.deckId).toBe(FIXTURE_DAEMON_ID);
    expect(remote.connection.deckId).toBe(FIXTURE_REMOTE_DAEMON_ID);
    // The fleet has to contain a non-selected deck with agents on it, or the
    // loop below would pass by covering nothing.
    expect(remote.agents.length).toBeGreaterThan(0);

    for (const agent of [...local.agents, ...remote.agents]) {
      const row = screen.getByTestId(`overview-agent-${agentDomKey(agent)}`);
      expect(row).toHaveAccessibleName(`Open ${agent.displayName} agent`);
      expect(row).toBeVisible();
      expect(row).toHaveAttribute("tabindex", "0");
    }

    /*
      And the control on a non-selected deck's row is live rather than
      decorative, carrying that agent's OWN deck into the view — which is what
      the pane resolves through, and what keeps it off the selected deck's
      same-id namesake.
    */
    const stranger = remote.agents[0];
    fireEvent.keyDown(screen.getByRole("row", { name: `Open ${stranger.displayName} agent` }), { key: "Enter" });
    expect(onNavigate).toHaveBeenCalledOnce();
    expect(onNavigate).toHaveBeenCalledWith({
      kind: "agent",
      deckId: FIXTURE_REMOTE_DAEMON_ID,
      agentId: stranger.id,
      from: "overview",
    });
    expect(terminalMounted).not.toHaveBeenCalled();
  });

  /**
   * Issue #1472. The fleet a maintainer actually runs: the local deck is the
   * selected one and connects, while a production deck on an older release is
   * refused over a declared compatibility break. Its group offers Connect
   * anyway, and before the fix the click did nothing at all — the handler
   * re-checked the SELECTED deck's connection, which was healthy.
   */
  function fleetWithARefusedDeck(): DeckSnapshot[] {
    const fleet = createFixtureFleet("fleet");
    fleet[1] = {
      ...fleet[1],
      agents: [],
      connection: {
        ...fleet[1].connection,
        status: "error",
        daemonDetected: true,
        runningAgentCount: 0,
        message: "contract mismatch: the daemon is behind this app across 505-unsolicited-work-done-label-reworded. Protocol 10 matched on both sides, so the frames decode — but a declared compatibility break sits between these two builds, so a field can be read with the wrong meaning rather than failing outright. Builds: desktop is 0.44.0-12-gabc1234, daemon is 0.44.0. No live agents are reported; use Replace daemon to start the matching bundled build, or Connect anyway to keep this one.",
        buildStampMismatchOnly: true,
      },
    };
    return fleet;
  }

  function refusedGroup(): HTMLElement {
    const group = deckSections().find((section) => section.getAttribute("data-daemon-id") === FIXTURE_REMOTE_DAEMON_ID);
    expect(group).toBeDefined();
    return group!;
  }

  /**
   * Scenario: The local deck is selected and connected while a second deck is
   * refused over a declared compatibility break. Clicking that deck's Connect
   * anyway opens the confirmation, and confirming asks the app to connect THAT
   * deck anyway rather than the selected one.
   */
  it("connects anyway to a refused deck that is not the selected one", async () => {
    const fleet = fleetWithARefusedDeck();
    const runAction = vi.fn(async () => ({ ok: true }) as import("../types").DeckActionResult);
    const reconnect = vi.fn(async () => undefined);
    const { rerender } = render(<AgentOverview runtime={runtime({ mode: "live", snapshot: fleet[0], fleet, runAction, reconnect })} onNavigate={vi.fn()} />);

    fireEvent.click(within(refusedGroup()).getByTestId("overview-connect-anyway"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("may show some of this daemon's information wrongly");
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Connect anyway" }));

    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "allow_build_mismatch", deckId: FIXTURE_REMOTE_DAEMON_ID }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(reconnect).not.toHaveBeenCalled();

    // The crate then emits that deck's snapshot, connected with the caveat
    // kept, and the group becomes the daemon's dashboard.
    const connected = createFixtureFleet("fleet");
    connected[1] = {
      ...connected[1],
      connection: {
        ...connected[1].connection,
        message: "contract mismatch: the daemon is behind this app across 505-unsolicited-work-done-label-reworded. Builds: desktop is 0.44.0-12-gabc1234, daemon is 0.44.0. Connected anyway for this session.",
        buildStampMismatchOnly: true,
      },
    };
    rerender(<AgentOverview runtime={runtime({ mode: "live", snapshot: connected[0], fleet: connected, runAction, reconnect })} onNavigate={vi.fn()} />);
    expect(within(refusedGroup()).queryByTestId("overview-incompatible")).not.toBeInTheDocument();
    expect(within(refusedGroup()).getByTestId("daemon-state")).toHaveTextContent("Connected anyway for this session");
    expect(rows(refusedGroup()).length).toBe(connected[1].agents.length);
    expect(rows(refusedGroup()).length).toBeGreaterThan(0);
  });

  /**
   * Scenario: The same refused, non-selected deck, but the app cannot connect
   * to it when the user confirms Connect anyway. The reason is shown inside
   * that deck's group, where the button was pressed.
   */
  it("says why on the refused deck's own group when connecting anyway fails", async () => {
    const fleet = fleetWithARefusedDeck();
    const runAction = vi.fn(async () => {
      throw new Error("Could not connect to this daemon: it did not respond as expected, and its card shows what went wrong. The app keeps trying and connects to it as soon as it responds.");
    });
    render(<AgentOverview runtime={runtime({ mode: "live", snapshot: fleet[0], fleet, runAction })} onNavigate={vi.fn()} />);

    fireEvent.click(within(refusedGroup()).getByTestId("overview-connect-anyway"));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Connect anyway" }));

    expect(await within(refusedGroup()).findByTestId("overview-connect-anyway-error")).toHaveTextContent("it did not respond as expected");
  });

  /**
   * Scenario: Connect anyway fails on a refused, non-selected deck and its
   * reason is shown; the deck later connects, then stops answering. The old
   * reason is gone rather than reappearing on the disconnected note, and
   * pressing Reconnect clears a reason the same way.
   */
  it("drops a Connect anyway failure once that deck has moved on", async () => {
    const fleet = fleetWithARefusedDeck();
    const runAction = vi.fn(async () => {
      throw new Error("Could not connect to this daemon: it did not respond as expected.");
    });
    const reconnect = vi.fn(async () => undefined);
    const view = (decks: DeckSnapshot[]) => <AgentOverview runtime={runtime({ mode: "live", snapshot: decks[0], fleet: decks, runAction, reconnect })} onNavigate={vi.fn()} />;
    const { rerender } = render(view(fleet));

    const fail = async () => {
      fireEvent.click(within(refusedGroup()).getByTestId("overview-connect-anyway"));
      fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Connect anyway" }));
      expect(await within(refusedGroup()).findByTestId("overview-connect-anyway-error")).toBeVisible();
    };
    await fail();

    const connected = createFixtureFleet("fleet");
    rerender(view(connected));
    await waitFor(() => expect(screen.queryByTestId("overview-connect-anyway-error")).not.toBeInTheDocument());

    const down = createFixtureFleet("fleet");
    down[1] = { ...down[1], connection: { ...down[1].connection, status: "disconnected", message: "No daemon is listening on the configured socket." } };
    rerender(view(down));
    expect(within(refusedGroup()).getByTestId("overview-disconnected")).toBeVisible();
    expect(screen.queryByTestId("overview-connect-anyway-error")).not.toBeInTheDocument();

    rerender(view(fleet));
    await fail();
    fireEvent.click(within(refusedGroup()).getByRole("button", { name: /Reconnect/ }));
    expect(reconnect).toHaveBeenCalled();
    expect(screen.queryByTestId("overview-connect-anyway-error")).not.toBeInTheDocument();
  });
});

describe("Waiting in the status counts (issue #1757)", () => {
  /**
   * Scenario: count a group holding one agent of each of Idle, Waiting,
   * Blocked and Working. Waiting is counted as its own status, after the
   * states a person has to act on and the working one, and before Idle: its
   * work is not done, but nothing needs the user.
   */
  it("counts Waiting on its own, between the states that need attention and Idle", () => {
    const of = (status: string) => ({ status }) as unknown as OverviewAgent;
    const counts = countByStatus([of("idle"), of("waiting"), of("blocked"), of("running"), of("waiting")]);
    expect(counts).toEqual([
      { status: "working", count: 1 },
      { status: "blocked", count: 1 },
      { status: "waiting", count: 2 },
      { status: "idle", count: 1 },
    ]);
  });
});

describe("The daemon's status words (issue #2411)", () => {
  beforeEach(() => window.localStorage.clear());

  /**
   * Scenario: open the overview with one agent in each status the daemon
   * reports. Every row's status cell, and every count beside its group, reads
   * the word the TUI's card shows for that status: Thinking, Working and
   * Compacting each by name, and Error rather than Failed.
   */
  it("shows each agent's status in the word the daemon and the TUI use", () => {
    const words = tuiStatusWords();
    const base = createFixtureSnapshot("crowded");
    const template = base.agents[0] as AgentSession;
    const agents: AgentSession[] = Object.keys(words).map((wire) => ({
      ...template,
      id: `status-${wire}`,
      displayName: `agent ${wire}`,
      status: statusFromDaemon(wire),
      daemonStatus: wire as AgentSession["daemonStatus"],
    }));
    renderOverview({ snapshot: { ...base, agents } });

    const shown = Object.fromEntries(agents.map((agent) => {
      const label = screen.getByTestId(`overview-agent-${agentDomKey(agent)}`).querySelector(".overview-state .status-label");
      return [agent.daemonStatus!, label?.textContent?.toLowerCase()];
    }));
    expect(shown).toEqual(words);

    // Each count says how many agents show that word, so Thinking, Working
    // and Compacting are counted apart, as the TUI's stats bar counts them.
    const expected = new Map<string, number>();
    for (const word of Object.values(words)) expected.set(word, (expected.get(word) ?? 0) + 1);
    const want = [...expected].map(([word, count]) => `${count} ${word}`).sort();
    for (const selector of [".daemon-pips", ".overview-group-pips"]) {
      const pips = [...document.querySelectorAll(`${selector} .status-label`)].map((pip) => pip.textContent!.toLowerCase());
      expect(pips.sort(), selector).toEqual(want);
    }

    // The counters above the table use the same words, and none of the
    // desktop's merged ones.
    const counter = (name: string) => screen.getByTestId(`overview-count-${name}`).querySelector("strong")?.textContent;
    for (const name of ["working", "thinking", "compacting", "needs-input", "error", "waiting"]) expect(counter(name), name).toBe("1");
    expect(counter("idle")).toBe(String(expected.get("idle")));
    expect(screen.queryByTestId("overview-count-running")).toBeNull();
    expect(screen.queryByTestId("overview-count-failed")).toBeNull();
    expect(screen.getByTestId("dashboard-counters-popover").textContent).not.toMatch(/RUNNING|FAILED/);
  });
});

describe("an agent whose start failed for good (PRD #2662 M9a)", () => {
  beforeEach(() => window.localStorage.clear());

  const DID_NOT_START = "Did not start: the cluster has no room for the agent: no worker has room for the actor";
  /** The words of an agent at work, which an agent that never started must not read as. */
  const WORKING_WORDS = ["running", "working", "thinking", "compacting"];

  /**
   * The failed start as a connected cluster deck lists it, through the
   * projection a live deck renders. A failed start never ran its agent, so it
   * sent no hook; the desktop crate sends it the status `error`
   * (`map_agent`, pinned by `start_009_a_failed_start_maps_to_error_not_running`).
   */
  function startFailedAgent(template: AgentSession): AgentSession {
    type DtoAgent = DesktopSnapshotDto["agents"][number];
    const mapped = mapDesktopSnapshot({
      connection: { status: "connected", deckId: template.daemonId ?? FIXTURE_DAEMON_ID, socketPath: "/tmp/test.sock",
        deckKind: "remote", clientProtocolVersion: 11, clientBuildVersion: "test" },
      agents: [{
        id: "26", paneId: "pane-26", displayName: "In the cluster", agentType: "pi", cliName: "pi",
        incarnation: "start-failed-a", rows: 24, cols: 80, status: "error", toolCount: 0, cwd: "/work",
        tab: { kind: "dashboard" }, placement: "Substrate · start failed", startFailedLine: DID_NOT_START,
      } as DtoAgent],
      protocolVersion: 11, source: "daemon",
    }).agents[0];
    // The precondition: the deck reads it as the failed start the tile shows.
    expect(mapped.startFailedLine).toBe(DID_NOT_START);
    expect(mapped.placement).toBe("Substrate · start failed");
    return { ...template, ...mapped, daemonId: template.daemonId };
  }

  /// Scenario: A connected cluster deck lists an agent whose start failed for good, which never sent a hook. The Dashboard's row for it reads Error with the error mark, as the TUI's card does, and not Running or Working (nor Thinking or Compacting); the agent's projected status is failed, not running.
  it("substrate/start/009: the Dashboard row of a failed start reads error, not working", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    const base = createFixtureSnapshot("crowded");
    const agent = startFailedAgent(base.agents[0] as AgentSession);
    renderOverview({ snapshot: { ...base, agents: [agent] } });
    const row = screen.getByTestId(`overview-agent-${agentDomKey(agent)}`);
    const label = row.querySelector(".overview-state .status-label")?.textContent?.toLowerCase() ?? "";
    for (const word of WORKING_WORDS) {
      expect(label, `the row's status reads ${JSON.stringify(label)}`).not.toContain(word);
      expect(row.querySelector(`.overview-state .agent-state-mark.status-${word}`), `the row's mark is ${word}`).toBeNull();
    }
    expect(label).toBe("error");
    expect(row.querySelector(".overview-state .agent-state-mark.status-error"), "the row's error mark").not.toBeNull();
    expect(agent.status, "the deck's status column for it").not.toBe("running");
    expect(agent.status).toBe("failed");
  });

  /// Scenario: The same failed start's pane is open. Its header shows the `Did not start:` line and its status reads Error with the error mark, as the TUI's card does, and not Running or Working (nor Thinking or Compacting).
  it("substrate/start/009: the pane header of a failed start reads error, not working", () => {
    const base = createFixtureSnapshot("crowded");
    const agent = startFailedAgent(base.agents[0] as AgentSession);
    render(<AgentTile agent={agent} mode="live" tab="terminal" onTabChange={vi.fn()}
      onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
    const card = screen.getByRole("article");
    expect(within(card).getByTestId(`start-failed-line-${agent.id}`)).toHaveTextContent(DID_NOT_START);
    const header = card.querySelector("header");
    const label = header?.querySelector(".status-label")?.textContent?.toLowerCase() ?? "";
    for (const word of WORKING_WORDS) {
      expect(label, `the header's status reads ${JSON.stringify(label)}`).not.toContain(word);
      expect(header?.querySelector(`.agent-state-mark.status-${word}`), `the header's mark is ${word}`).toBeNull();
    }
    expect(label).toBe("error");
    expect(header?.querySelector(".agent-state-mark.status-error"), "the header's error mark").not.toBeNull();
  });
});

describe("an orchestration role whose agent exited (issue #1965)", () => {
  beforeEach(() => window.localStorage.clear());

  function deckWithEndedRole(): DeckSnapshot {
    const snapshot = createFixtureSnapshot("connected");
    const seed = snapshot.agents[0] as AgentSession;
    snapshot.agents = [
      { ...seed, id: "coder", displayName: "Coder", tab: { kind: "orchestration", name: "mixed", orchestrationId: "mixed-run", roleName: "coder", roleIndex: 0, isStartRole: true } },
    ];
    snapshot.endedRoles = [
      // Another orchestration's exited role, which this group must not show.
      { paneId: "9", agentId: "9", roleIndex: 1, roleName: "elsewhere", orchestrationId: "other-run", orchestrationName: "other", reason: "its pane ended", headline: "elsewhere exited: its pane ended", lastOutput: [] },
      { paneId: "4", agentId: "4", roleIndex: 1, roleName: "reviewer", orchestrationId: "mixed-run", orchestrationName: "mixed", reason: "its command exited (code 1)", headline: "reviewer exited: its command exited (code 1)", lastOutput: ["Error: Failed to load extension", "Cannot find module './usage-file.ts'"] },
    ];
    return snapshot;
  }

  /// Scenario: A connected deck runs an orchestration whose reviewer role's command exited at spawn. The orchestration's group
  /// shows a row for the reviewer saying Exited, why (its exit code) and the last lines its pane printed, beside the live coder,
  /// and not another orchestration's exited role.
  it("shows the exited role, why it ended and its last output in its orchestration's group", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    renderOverview({ snapshot: deckWithEndedRole() });
    const mixed = screen.getAllByTestId(/^overview-group-orchestration/).find((group) => group.textContent?.includes("Coder")) as HTMLElement;
    const ended = within(mixed).getAllByTestId("overview-ended-role");
    expect(ended).toHaveLength(1);
    const row = ended[0] as HTMLElement;
    expect(row).toHaveTextContent("reviewer");
    expect(row).toHaveTextContent(ENDED_ROLE_WORDS.status);
    expect(row).toHaveTextContent("its command exited (code 1)");
    expect(row).toHaveTextContent(`${ENDED_ROLE_WORDS.lastOutput}:`);
    expect(row).toHaveTextContent("Cannot find module './usage-file.ts'");
    expect(row).toHaveAttribute("title", "reviewer exited: its command exited (code 1)");
    expect(within(row).queryByRole("button")).not.toBeInTheDocument();
    // Another orchestration's exited role is not drawn in this group.
    expect(within(mixed).queryByText("elsewhere")).not.toBeInTheDocument();
  });

  /// Scenario: A connected deck runs an orchestration whose coder ran in Substrate and ended when the deck lost its link for
  /// good, and whose reviewer, also in Substrate, ended otherwise. The coder's Exited row carries the Substrate · link lost
  /// badge, the reviewer's plain Substrate, in the words the TUI's ended card uses, and a local role's row none (PRD #2662 M3).
  it("keeps an ended Substrate role's badge on its row, link lost when the deck lost its link", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    const snapshot = deckWithEndedRole();
    const local = snapshot.endedRoles![1]!;
    snapshot.endedRoles = [
      local,
      { ...local, paneId: "5", agentId: "5", roleIndex: 2, roleName: "lost-coder", reason: "its Substrate link was lost", headline: "lost-coder ended: its Substrate link was lost", placement: "Substrate · link lost" },
      { ...local, paneId: "6", agentId: "6", roleIndex: 3, roleName: "done-reviewer", headline: "done-reviewer exited: its command exited (code 1)", placement: "Substrate" },
    ];
    renderOverview({ snapshot });
    const rows = screen.getAllByTestId("overview-ended-role");
    const row = (name: string) => rows.find((candidate) => candidate.querySelector(".overview-ended-name")?.textContent === name) as HTMLElement;
    const badge = within(row("lost-coder")).getByTestId("overview-ended-placement");
    expect(badge).toHaveClass("placement-badge");
    expect(badge).toHaveTextContent("Substrate · link lost");
    expect(badge).toHaveAttribute("title", "Ran in Substrate · link lost");
    expect(within(row("done-reviewer")).getByTestId("overview-ended-placement")).toHaveTextContent(/^Substrate$/);
    expect(within(row("reviewer")).queryByTestId("overview-ended-placement")).toBeNull();
  });

  /// Scenario: Every role of an orchestration has exited, so no live agent is left to group them by. The dashboard still shows
  /// the orchestration, headed by its title, with each role's Exited row in role order.
  it("gives an orchestration whose roles have all exited a group of its own", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    const snapshot = deckWithEndedRole();
    snapshot.agents = [];
    snapshot.endedRoles = [
      { paneId: "5", agentId: "5", roleIndex: 1, roleName: "reviewer", orchestrationId: "solo-run", orchestrationName: "solo", displayTitle: "Release review", reason: "its command exited (code 1)", headline: "reviewer exited: its command exited (code 1)", lastOutput: [] },
      { paneId: "4", agentId: "4", roleIndex: 0, roleName: "coder", orchestrationId: "solo-run", orchestrationName: "solo", displayTitle: "Release review", reason: "its command exited (code 2)", headline: "coder exited: its command exited (code 2)", lastOutput: [] },
    ];
    renderOverview({ snapshot });
    const group = screen.getByTestId(/^overview-group-orchestration/);
    expect(within(group).getByRole("heading", { level: 3 })).toHaveTextContent("Release review");
    expect(within(group).getAllByTestId("overview-ended-role").map((row) => row.querySelector(".overview-ended-name")?.textContent)).toEqual(["coder", "reviewer"]);
    expect(within(group).queryByTestId("overview-close-orchestration")).not.toBeInTheDocument();
  });

  /// Scenario: With a dashboard filter active, the exited rows have no agent for the filter to match, so they are left out,
  /// including a group made only of exited roles; clearing the filter brings them back.
  it("leaves exited rows out of a filtered dashboard", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    renderOverviewWithStoredColumns(undefined, { snapshot: deckWithEndedRole() });
    expect(screen.getAllByTestId("overview-ended-role").length).toBeGreaterThan(0);
    fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: "Coder" } });
    expect(screen.queryByTestId("overview-ended-role")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(screen.getAllByTestId("overview-ended-role").length).toBeGreaterThan(0);
  });

  /// Scenario: The exited role's index is now held by a live agent (the role was restarted). The group shows the live agent only.
  it("shows no exited row for a role a live agent holds again", () => {
    window.history.replaceState({}, "", "/?fixture=1");
    const snapshot = deckWithEndedRole();
    const seed = snapshot.agents[0] as AgentSession;
    snapshot.agents.push({ ...seed, id: "reviewer-2", displayName: "Reviewer", tab: { kind: "orchestration", name: "mixed", orchestrationId: "mixed-run", roleName: "reviewer", roleIndex: 1, isStartRole: false } });
    renderOverview({ snapshot });
    const mixed = screen.getAllByTestId(/^overview-group-orchestration/).find((group) => group.textContent?.includes("Coder")) as HTMLElement;
    expect(within(mixed).queryByTestId("overview-ended-role")).not.toBeInTheDocument();
  });
});
