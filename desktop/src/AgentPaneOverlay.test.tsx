import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentTileProps } from "./components/AgentTile";
import { createFixtureFleet, createFixtureSnapshot, createFixtureStartedAgent, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, mapDesktopSnapshot, type DesktopAgentDto, type DesktopSettingsDto } from "./lib/bridge";
import type { DeckActionResult, DeckRuntimeState, GenerateConfigResult } from "./types";
import { agentDomKey } from "./components/AgentOverview";
import { clearDashboardFilter, setDashboardFilter } from "./lib/dashboardFilter";

/**
 * Two spies, because the property PRD #1105 M3 needs is about BUILDS and the
 * DOM can only speak about what is on screen now.
 *
 * `terminalBuilt` fires from a mount effect and `terminalDisposed` from its
 * cleanup, so a viewport that was unmounted and mounted afresh — which renders
 * an identical-looking element and reads identically to every DOM query — is a
 * build and a dispose here, and so is what the real `TerminalViewport` pays
 * for in a rebuilt xterm, a second WebGL context and a client-side transcript
 * re-write.
 */
const terminalBuilt = vi.fn();
const terminalDisposed = vi.fn();
const agentTileMounted = vi.fn();
const agentTileDisposed = vi.fn();
vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId, label }: { agentId: string; label: string }) => {
    useEffect(() => {
      terminalBuilt(agentId);
      return () => terminalDisposed(agentId);
    }, [agentId]);
    return <pre data-testid={`terminal-${agentId}`} aria-label={`${label} terminal`}>terminal</pre>;
  },
}));
vi.mock("./components/AgentTile", async () => {
  const actual = await vi.importActual<typeof import("./components/AgentTile")>("./components/AgentTile");
  const RealAgentTile = actual.AgentTile;
  return {
    ...actual,
    AgentTile: (props: AgentTileProps) => {
      useEffect(() => {
        agentTileMounted(props.agent.id);
        return () => agentTileDisposed(props.agent.id);
      }, [props.agent.id]);
      return <RealAgentTile {...props} />;
    },
  };
});

import { AGENT_OPENED_ATTEMPTS, AGENT_OPENED_RETRY_MS, DeckShell } from "./App";
import { AgentTile } from "./components/AgentTile";

function settingsStore() {
  let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS };
  return {
    getSettings: vi.fn(async () => ({ settings: structuredClone(document), path: undefined })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => {
      document = structuredClone(next);
      return structuredClone(document);
    }),
  };
}

function runtime(overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const snapshot = createFixtureSnapshot("connected");
  const settings = settingsStore();
  return {
    mode: "fixture",
    snapshot,
    fleet: [snapshot],
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true }) as DeckActionResult),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: settings.getSettings,
    saveSettings: settings.saveSettings,
    ...overrides,
  } as unknown as DeckRuntimeState;
}

/** How many times one agent's viewport has been built, and disposed. */
const buildsFor = (agentId: string) => terminalBuilt.mock.calls.filter(([id]) => id === agentId).length;
const disposesFor = (agentId: string) => terminalDisposed.mock.calls.filter(([id]) => id === agentId).length;

/**
 * PRD #1105 M3. The required property is exactly one live `TerminalViewport`
 * per agent at any moment, and it is a correctness requirement rather than a
 * preference: `terminalRegistry` is a module-level `Map` keyed by BARE agent
 * id, so a second viewport's `registerTerminal` overwrites the first's entry
 * and the first's unmount then cleans up nothing — a lookup would reach
 * whichever mounted last, and `registerRefit` has the same shape, so a zoom
 * would re-fit only one of the two. Two WebGL contexts and two
 * `ResizeObserver`s reporting different geometries into one per-agent coalesced
 * resize entry are the costs the PRD already names.
 */
describe("agent pane overlay", () => {
  beforeEach(() => {
    terminalBuilt.mockClear();
    terminalDisposed.mockClear();
    agentTileMounted.mockClear();
    agentTileDisposed.mockClear();
    window.localStorage.clear();
  });

  /**
   * Scenario: start directly in Planner's pane over the dashboard. The real
   * AgentTile component mounts once, so a parallel large-pane component cannot
   * impersonate it with matching DOM.
   */
  it("renders the real AgentTile component in the pane", () => {
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" as const };
    render(<DeckShell runtime={runtime()} initialView={view} />);

    expect(screen.getByTestId("agent-tile-planner")).toHaveAttribute("data-presentation", "overlay");
    expect(agentTileMounted).toHaveBeenCalledTimes(1);
    expect(agentTileMounted).toHaveBeenCalledWith("planner");
    expect(agentTileDisposed).not.toHaveBeenCalled();
  });

  /**
   * Scenario: open Planner's pane from the dashboard, close it, and open it
   * again. Each open builds exactly one terminal for Planner and each close
   * disposes it, so the agent never has two live viewports at once.
   */
  it("keeps exactly one terminal for the agent across open, close and reopen", () => {
    render(<DeckShell runtime={runtime()} />);
    expect(buildsFor("planner")).toBe(0);

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(screen.getAllByTestId("terminal-planner")).toHaveLength(1);
    expect(buildsFor("planner")).toBe(1);
    expect(disposesFor("planner")).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-planner")).not.toBeInTheDocument();
    expect(disposesFor("planner")).toBe(1);

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getAllByTestId("terminal-planner")).toHaveLength(1);
    expect(buildsFor("planner")).toBe(2);
    // No other agent's terminal was built by the pane opening.
    expect(terminalBuilt).toHaveBeenCalledTimes(2);
  });

  /**
   * Scenario: open Planner's pane from the dashboard and read its tab strip
   * and header. The Terminal tab is there, and the header keeps the agent's
   * name and its status.
   */
  it("keeps the terminal tab and the whole header in the pane", () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    const overlay = screen.getByTestId("agent-pane-overlay");
    expect(within(overlay).getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual(["Terminal", "Brief"]);
    expect(within(overlay).getByRole("heading", { name: "Plan / architecture" })).toBeVisible();
  });

  /**
   * Scenario: open Planner from the dashboard and read back the pane's
   * presentation attribute. It is the seam every pane CSS rule keys off, so
   * a pane without it would be a full-window box still wearing the base
   * rules' fixed terminal band.
   */
  it("marks the pane with the overlay presentation", () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getByTestId("agent-tile-planner")).toHaveAttribute("data-presentation", "overlay");
  });

  /**
   * Scenario: start on the terminal-free overview, open Planner, then close it
   * again. Each changed render commit makes one whole-set declaration: empty,
   * Planner alone, then empty — never competing screen and pane declarations.
   */
  it("declares one whole shown set per overview pane transition", () => {
    const setShownTerminals = vi.fn(async () => undefined);
    render(<DeckShell runtime={runtime({ setShownTerminals })} initialView={{ kind: "overview" }} />);

    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenLastCalledWith([]);
    setShownTerminals.mockClear();

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenLastCalledWith([{ deckId: FIXTURE_DAEMON_ID, agentId: "planner" }]);
    setShownTerminals.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenLastCalledWith([]);
  });

  /**
   * Scenario: open Planner from the overview's row, re-render while it is
   * open, close it and open it again. Each open tells
   * Planner's daemon once that the user opened it (issue #2454: that clears
   * the "Needs you" its card report raised), with the agent's deck, id, pane
   * and the process that listed it; re-renders and closing tell it nothing.
   */
  it("tells the agent's daemon once per open that the user opened it", () => {
    const agentOpened = vi.fn(async () => undefined);
    const initial = runtime({ agentOpened });
    const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}` })) };
    const shown = { ...initial, snapshot, fleet: [snapshot] } as DeckRuntimeState;
    const { rerender } = render(<DeckShell runtime={shown} initialView={{ kind: "overview" }} />);
    expect(agentOpened).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(agentOpened).toHaveBeenCalledTimes(1);
    expect(agentOpened).toHaveBeenLastCalledWith(FIXTURE_DAEMON_ID, "planner", "pane-planner", "process-a");
    rerender(<DeckShell runtime={{ ...shown }} initialView={{ kind: "overview" }} />);
    expect(agentOpened).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
    expect(agentOpened).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(agentOpened).toHaveBeenCalledTimes(2);
  });

  /**
   * Scenario: open Planner while its daemon fails every report of the open.
   * The app sends it again after a pause, at most AGENT_OPENED_ATTEMPTS times
   * in all; and once the user goes back to the dashboard, a failure sends no
   * further attempt.
   */
  it("tries a failed report of an open again, a bounded number of times, while the agent stays open", async () => {
    vi.useFakeTimers();
    try {
      const agentOpened = vi.fn(async () => { throw new Error("the deck did not answer"); });
      const initial = runtime({ agentOpened });
      const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}` })) };
      render(<DeckShell runtime={{ ...initial, snapshot, fleet: [snapshot] } as DeckRuntimeState} initialView={{ kind: "overview" }} />);
      fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
      for (let n = 0; n < AGENT_OPENED_ATTEMPTS + 2; n += 1) {
        await act(async () => { await vi.advanceTimersByTimeAsync(AGENT_OPENED_RETRY_MS); });
      }
      expect(agentOpened).toHaveBeenCalledTimes(AGENT_OPENED_ATTEMPTS);

      agentOpened.mockClear();
      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
      expect(agentOpened).toHaveBeenCalledTimes(1);
      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      await act(async () => { await vi.advanceTimersByTimeAsync(AGENT_OPENED_RETRY_MS * 3); });
      expect(agentOpened).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: open Planner while its daemon fails that report, go back to the
   * dashboard and open Planner again before the retry is due, this time with
   * the daemon answering. The second open is reported once, and the first
   * open's pending retry sends nothing: two opens, two reports, so a stale
   * retry cannot clear a Needs you the agent raised after the second open
   * (PR #2430 review).
   */
  it("sends no retry for an open the user left, even after reopening the same agent", async () => {
    vi.useFakeTimers();
    try {
      let fail = true;
      const agentOpened = vi.fn(async () => { if (fail) throw new Error("the deck did not answer"); });
      const initial = runtime({ agentOpened });
      const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}` })) };
      render(<DeckShell runtime={{ ...initial, snapshot, fleet: [snapshot] } as DeckRuntimeState} initialView={{ kind: "overview" }} />);
      fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
      await act(async () => {});
      expect(agentOpened).toHaveBeenCalledTimes(1);

      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      fail = false;
      fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
      expect(agentOpened).toHaveBeenCalledTimes(2);
      await act(async () => { await vi.advanceTimersByTimeAsync(AGENT_OPENED_RETRY_MS * (AGENT_OPENED_ATTEMPTS + 1)); });
      expect(agentOpened).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  /// Scenario: type the first agent's name into the dashboard's filter, open that agent's pane from its row and go back to the dashboard. The filter still holds the name, the dashboard still shows only that row, and Show all is still offered.
  it("keeps the dashboard filter across a round trip through an agent's pane", () => {
    try {
      const rt = runtime();
      render(<DeckShell runtime={rt} initialView={{ kind: "overview" }} />);
      const agent = rt.snapshot.agents[0];
      fireEvent.change(screen.getByRole("textbox", { name: "Filter agents" }), { target: { value: agent.displayName } });
      expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
      fireEvent.click(screen.getByTestId(`overview-agent-${agentDomKey(agent)}`));
      const pane = screen.getByTestId("agent-pane-overlay");
      fireEvent.click(within(pane).getByRole("button", { name: "Back to dashboard" }));
      expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
      expect(screen.getByRole("textbox", { name: "Filter agents" })).toHaveValue(agent.displayName);
      expect(screen.getAllByTestId(/^overview-agent-/)).toHaveLength(1);
      expect(screen.getByRole("button", { name: "Show all" })).toBeVisible();
    } finally {
      act(() => setDashboardFilter(clearDashboardFilter()));
    }
  });

  /** Scenario: close the viewed agent from its pane over the dashboard, reading the kept-worktree warning and cancelling once first. The daemon receives the captured target only after confirmation; its refreshed listing removes the pane and returns to the dashboard, not an empty agent screen. */
  it("confirms closing the viewed agent and returns to the dashboard", async () => {
    const initial = runtime();
    const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}` })) };
    let settle!: (result: DeckActionResult) => void;
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve) => { settle = resolve; }));
    const previewWorktreeClose = vi.fn(async () => ({ kept: { path: "/remote/kept-dispatch", confirmed_dirty: true }, keepWorktree: null }));
    const rt = { ...initial, snapshot, fleet: [snapshot], runAction, previewWorktreeClose };
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    const pane = () => screen.getByTestId("agent-pane-overlay");
    const close = () => within(pane()).getByRole("button", { name: "Close agent" });

    expect(within(pane()).getByRole("button", { name: "Back to dashboard" })).toBeVisible();
    fireEvent.click(close());
    let dialog = screen.getByRole("alertdialog");
    await act(async () => {});
    expect(dialog).toHaveTextContent("/remote/kept-dispatch");
    expect(previewWorktreeClose).toHaveBeenCalledWith(FIXTURE_DAEMON_ID, ["pane-planner"], "process-a");
    expect(dialog).toHaveTextContent("Close Plan / architecture?");
    expect(dialog.closest("[inert]")).toBeNull();
    expect(pane().closest("[inert]")).not.toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(runAction).not.toHaveBeenCalled();
    expect(pane()).toBeVisible();

    fireEvent.click(close());
    dialog = screen.getByRole("alertdialog");
    await act(async () => {});
    fireEvent.click(within(dialog).getByRole("button", { name: "Close agent" }));
    expect(within(dialog).getByRole("button", { name: "Stopping…" })).toBeDisabled();
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a" });
    // The daemon's listing can arrive before the action's reply.
    const ended = { ...snapshot, agents: snapshot.agents.filter((agent) => agent.id !== "planner") };
    rerender(<DeckShell runtime={{ ...rt, snapshot: ended, fleet: [ended] }} initialView={view} />);
    await act(async () => settle({ ok: true }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
  });

  /** Scenario (issues #1958 and #2436): close the viewed dispatched agent with "Keep the worktree" ticked. The daemon receives the captured stop with the keep, and once it is confirmed the pane returns to the dashboard as an ordinary close does. */
  it("closes the viewed agent keeping its worktree and returns to the dashboard", async () => {
    const initial = runtime();
    const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}` })) };
    let settle!: (result: DeckActionResult) => void;
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve) => { settle = resolve; }));
    const previewWorktreeClose = vi.fn(async () => ({ kept: null, keepWorktree: "/remote/unit-1958" }));
    const rt = { ...initial, snapshot, fleet: [snapshot], runAction, previewWorktreeClose };
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    const dialog = screen.getByRole("alertdialog");
    fireEvent.click(await within(dialog).findByRole("checkbox", { name: "Keep the worktree" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Close agent" }));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a", keepWorktree: true });
    const ended = { ...snapshot, agents: snapshot.agents.filter((agent) => agent.id !== "planner") };
    rerender(<DeckShell runtime={{ ...rt, snapshot: ended, fleet: [ended] }} initialView={view} />);
    await act(async () => settle({ ok: true }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  /**
   * Scenario (issue #2436): open the orchestrator (planner) of a two-role
   * orchestration and press Close agent. The confirmation offers Close agent
   * and Close orchestration, leading with Close orchestration; pressing it
   * asks about both roles, and confirming that sends one `stop_orchestration` over both roles, and once it is confirmed
   * the pane returns to the dashboard.
   */
  it("closes the whole orchestration from the orchestrator's pane", async () => {
    const initial = runtime();
    const tab = (roleName: string, roleIndex: number, isStartRole: boolean) => ({ kind: "orchestration" as const, orchestrationId: "orc-2436", name: "review", roleName, roleIndex, isStartRole });
    const roles: Record<string, ReturnType<typeof tab>> = { planner: tab("planner", 0, true), builder: tab("builder", 1, false) };
    const snapshot = { ...initial.snapshot, agents: initial.snapshot.agents.flatMap((agent) => roles[agent.id] ? [{ ...agent, incarnation: "process-a", paneId: `pane-${agent.id}`, tab: roles[agent.id] }] : []) };
    let settle!: (result: DeckActionResult) => void;
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve) => { settle = resolve; }));
    const rt = { ...initial, snapshot, fleet: [snapshot], runAction };
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("Close orchestration stops every role of review");
    expect(dialog).toHaveTextContent("all 2 of its roles: planner, builder.");
    expect(within(dialog).getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close agent", "Close orchestration"]);
    const whole = within(dialog).getByRole("button", { name: "Close orchestration" });
    expect(whole).toHaveClass("leads");
    fireEvent.click(whole);
    expect(runAction).not.toHaveBeenCalled();
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close all 2 roles" }));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_orchestration", deckId: FIXTURE_DAEMON_ID, roles: [{ agentId: "planner", name: "planner", incarnation: "process-a" }, { agentId: "builder", name: "builder", incarnation: "process-a" }] });
    const ended = { ...snapshot, agents: [] };
    rerender(<DeckShell runtime={{ ...rt, snapshot: ended, fleet: [ended] }} initialView={view} />);
    await act(async () => settle({ ok: true }));
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
  });

  /** Scenario: an agent disappears while its close confirmation is awaiting a click. The pane and its confirmation close together, without sending the captured stop request. */
  it("dismisses an unconfirmed close when its agent retires", () => {
    const rt = runtime();
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    expect(screen.getByRole("alertdialog")).toBeVisible();

    const ended = { ...rt.snapshot, agents: rt.snapshot.agents.filter((agent) => agent.id !== "planner") };
    rerender(<DeckShell runtime={{ ...rt, snapshot: ended, fleet: [ended] }} initialView={view} />);
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(rt.runAction).not.toHaveBeenCalled();
  });

  /** Scenario: cancel a pending close, then ask to close the same pane again or a different agent's pane. Success of the first request dismisses the second dialog only when its owning pane closes. */
  it.each([false, true])("scopes a late successful stop to its owning pane (different pane: %s)", async (differentPane) => {
    let settle!: (result: DeckActionResult) => void;
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve) => { settle = resolve; }));
    render(<DeckShell runtime={runtime({ runAction })} initialView={{ kind: "agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" }} />);
    const ask = () => fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    ask();
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" }));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Cancel" }));
    if (differentPane) {
      fireEvent.keyDown(window, { key: "Escape" });
      fireEvent.click(screen.getByRole("row", { name: "Open Desktop implementation agent" }));
    }
    ask();
    expect(screen.getByRole("alertdialog")).toBeVisible();
    await act(async () => settle({ ok: true }));
    if (differentPane) {
      expect(screen.getByRole("alertdialog")).toHaveTextContent("Close Desktop implementation?");
      expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    } else {
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
      expect(screen.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
    }
    expect(runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: cancel a pending stop and confirm another for the same pane. If the first fails and the listing then retires the agent before the second reply, return to the dashboard and dismiss its confirmation. */
  it("keeps a newer stop's dashboard destination after an older stop fails", async () => {
    const pending: Array<(result: DeckActionResult) => void> = [];
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve) => { pending.push(resolve); }));
    const rt = runtime({ runAction });
    const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    const confirm = () => {
      fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
      fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" }));
    };
    confirm();
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Cancel" }));
    confirm();
    expect(runAction).toHaveBeenCalledTimes(2);
    await act(async () => pending[0]({ ok: false }));
    expect(screen.getByRole("alertdialog")).toBeVisible();
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();

    const ended = { ...rt.snapshot, agents: rt.snapshot.agents.filter((agent) => agent.id !== "planner") };
    rerender(<DeckShell runtime={{ ...rt, snapshot: ended, fleet: [ended] }} initialView={view} />);
    expect(screen.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    await act(async () => pending[1]({ ok: true }));
  });

  /** Scenario: a stop is refused while the agent is still present. The error does not dismiss its pane; backing out afterwards closes the view without another stop request. */
  it("keeps the pane when closing its agent is refused, and Back stops nothing", async () => {
    const runAction = vi.fn(async () => { throw new Error("daemon refused the stop"); });
    render(<DeckShell runtime={runtime({ runAction })} initialView={{ kind: "agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" }} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    await act(async () => fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" })));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
    expect(screen.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
    expect(runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Escape cancels the stop confirmation without also closing the agent pane behind it. */
  it("lets Escape dismiss only the stop confirmation", () => {
    const rt = runtime();
    render(<DeckShell runtime={rt} initialView={{ kind: "agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" }} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    fireEvent.keyDown(screen.getByRole("alertdialog"), { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(rt.runAction).not.toHaveBeenCalled();
  });

  /** Scenario: the agent pane belongs to a remote deck, not the selected local one which has the same agent id. Confirming sends the captured remote process, unless a refresh replaces it and closes the owning pane and its confirmation first. */
  it.each([false, true])("holds a pane's close to its own deck and captured process (replaced: %s)", async (replaced) => {
    const fleet = createFixtureFleet("fleet").map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: "process-a" })) }));
    const remote = fleet.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)!;
    const target = remote.agents[0];
    expect(fleet[0].agents.some((agent) => agent.id === target.id)).toBe(true);
    const runAction = vi.fn(async () => ({ ok: false }) as DeckActionResult);
    const rt = runtime({ snapshot: fleet[0], fleet, runAction });
    const view = { kind: "agent" as const, deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: target.id, incarnation: "process-a", from: "overview" as const };
    const { rerender } = render(<DeckShell runtime={rt} initialView={view} />);
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent" }));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("dev@build-box");
    if (replaced) {
      const successor = fleet.map((deck) => deck === remote ? { ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: "process-b" })) } : deck);
      rerender(<DeckShell runtime={{ ...rt, fleet: successor }} initialView={view} />);
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
      expect(runAction).not.toHaveBeenCalled();
    } else {
      await act(async () => fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" })));
      expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: target.id, incarnation: "process-a" });
    }
  });
});

/**
 * Issue #1399. The agent screen offers what a live daemon supplies: the
 * Terminal tab, and TIME and TOOLS among the readings. The Diff, Checks, Delegations and Artifacts tabs were removed.
 */
describe("the agent screen's tabs and readings", () => {
  beforeEach(() => {
    terminalBuilt.mockClear();
    window.localStorage.clear();
  });

  function liveRuntime(spawnedAtMs: number) {
    const snapshot = mapDesktopSnapshot({
      connection: { status: "connected", deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
      agents: [{ id: "7", displayName: "Coder", cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status: "working", toolCount: 3, spawnedAtMs, tab: { kind: "dashboard" } }],
      protocolVersion: 8,
      source: "daemon",
    });
    return runtime({ mode: "live", snapshot, fleet: [snapshot] });
  }

  /**
   * Scenario: open a live agent's pane from the dashboard. The tab strip holds
   * Terminal and Brief, the readings are TIME and TOOLS (no ATT), and TIME counts
   * the agent's uptime from the spawn instant the daemon reported.
   */
  it("shows Terminal and Brief and the readings the daemon supplies", () => {
    const view = { kind: "agent" as const, deckId: "deck-000000000000dec1", agentId: "7", from: "overview" as const };
    render(<DeckShell runtime={liveRuntime(Date.now() - 5 * 60_000 - 5_000)} initialView={view} />);
    const pane = screen.getByTestId("agent-pane-overlay");

    expect(within(pane).getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual(["Terminal", "Brief"]);
    expect(within(pane).queryByText("ATT")).not.toBeInTheDocument();
    const metrics = within(pane).getByLabelText(/run metrics$/);
    expect(Array.from(metrics.children, (cell) => cell.querySelector("span")?.textContent)).toEqual(["TIME", "TOOLS"]);
    const time = within(metrics).getByText("TIME").parentElement!;
    expect(time).toHaveTextContent("5m");
    expect(time.getAttribute("title")).toMatch(/^Spawned by the daemon at: \d{4}-/);
  });
});

/**
 * Issue #1676. The daemon tells an agent that finished its turn (`idle`) from
 * one that is waiting on the user (`waiting_for_input`), and the TUI shows them
 * as Idle and Needs Input. The desktop must too, on every screen that shows an
 * agent's status, or an idle agent reads as one that needs you.
 */
describe("idle and needs input are two states (issue #1676)", () => {
  beforeEach(() => {
    terminalBuilt.mockClear();
    window.localStorage.clear();
  });

  function liveRuntime() {
    const snapshot = mapDesktopSnapshot({
      connection: { status: "connected", deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
      agents: ([["1", "Resting", "idle"], ["2", "Asking", "waiting_for_input"], ["3", "Unheard", "unknown"]] as const).map(([id, displayName, status]) => ({ id, displayName, cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status, toolCount: 0, tab: { kind: "dashboard" as const } })),
      protocolVersion: 8,
      source: "daemon",
    });
    return runtime({ mode: "live", snapshot, fleet: [snapshot] });
  }

  /** The status word each agent's own status label reads, by agent name. */
  function labels(cards: HTMLElement[], nameOf: (card: HTMLElement) => string | null | undefined): Record<string, string> {
    return Object.fromEntries(cards.map((card) => [nameOf(card) ?? "", card.querySelector(".status-label")?.textContent ?? ""]));
  }

  /**
   * Scenario: open the agent dashboard on a daemon with an idle agent, an agent
   * waiting for the user and an agent in a status the daemon calls unknown. The
   * rows read idle, needs input and idle, as the TUI's cards read Idle, Needs
   * Input and Idle, and the header counts one needing input and two idle.
   */
  it("labels an idle agent and one that needs the user differently on the dashboard", () => {
    render(<DeckShell runtime={liveRuntime()} initialView={{ kind: "overview" }} />);
    const rows = screen.getAllByRole("row").filter((row) => row.classList.contains("overview-row"));

    expect(labels(rows, (row) => row.querySelector(".overview-agent-name strong")?.textContent)).toEqual({ Resting: "idle", Asking: "needs input", Unheard: "idle" });
    expect(screen.getByTestId("overview-count-needs-input")).toHaveTextContent("1");
    expect(screen.getByTestId("overview-count-idle")).toHaveTextContent("2");
  });

  /**
   * Scenario: with the same three agents, open the one that needs the user
   * and the one that is idle. The agent screen's header says needs input for
   * the first and idle for the second.
   */
  it("labels them differently on the agent screen", () => {
    const deck = liveRuntime();
    const { unmount } = render(<DeckShell runtime={deck} initialView={{ kind: "agent", deckId: "deck-000000000000dec1", agentId: "1", from: "overview" }} />);
    expect(within(screen.getByTestId("agent-pane-overlay")).getAllByText("idle")[0]).toHaveClass("status-label");
    unmount();

    render(<DeckShell runtime={deck} initialView={{ kind: "agent", deckId: "deck-000000000000dec1", agentId: "2", from: "overview" }} />);
    expect(within(screen.getByTestId("agent-pane-overlay")).getAllByText("needs input")[0]).toHaveClass("status-label");
  });
});

/**
 * Issue #1678. After an agent's turn ends with work it started still running,
 * the agent screen shows the TUI card's words under the status, the duration
 * keeps counting on the shared tile clock, and a held record claims none.
 */
describe("background work on the tile and the agent screen", () => {
  const DECK_ID = "deck-000000000000dec1";
  const PANE = { kind: "agent" as const, deckId: DECK_ID, agentId: "7", from: "overview" as const };

  function backgroundSnapshot(background: DesktopAgentDto["background"], spawnedAtMs?: number, status: DesktopAgentDto["status"] = "idle") {
    return mapDesktopSnapshot({
      connection: { status: "connected", deckId: DECK_ID, socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
      agents: [{ id: "7", displayName: "Coder", cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status, toolCount: 3, ...(spawnedAtMs === undefined ? {} : { spawnedAtMs }), ...(background ? { background } : {}), tab: { kind: "dashboard" } }],
      protocolVersion: 8,
      source: "daemon",
    });
  }

  function liveRuntime(background: DesktopAgentDto["background"], spawnedAtMs?: number) {
    const snapshot = backgroundSnapshot(background, spawnedAtMs);
    return runtime({ mode: "live", snapshot, fleet: [snapshot] });
  }

  beforeEach(() => {
    terminalBuilt.mockClear();
    window.localStorage.clear();
  });

  /**
   * Scenario: a live Idle agent left two commands and a subagent running,
   * the oldest started 3h 12m ago. Opening the agent screen shows
   * `Background: 2 commands, 1 subagent · 3h 12m` beside the Idle status.
   */
  it("shows the TUI card's words on the agent screen", () => {
    const sinceMs = Date.now() - (3 * 3_600_000 + 12 * 60_000 + 5_000);
    render(<DeckShell runtime={liveRuntime({ commands: 2, subagents: 1, sinceMs })} initialView={PANE} />);
    const pane = screen.getByTestId("agent-pane-overlay");
    expect(within(pane).getByText("idle")).toHaveClass("status-label");
    expect(within(pane).getByTestId("background-work-7")).toHaveTextContent("Background: 2 commands, 1 subagent · 3h 12m");
  });

  /**
   * Scenario (issue #1757): an agent whose turn ended while a command it
   * started in that turn still runs. Its agent screen reads `waiting` — not
   * `idle` — with `Background: 1 command · 5m` under it, the TUI card's
   * Waiting and background line in the same words.
   */
  it("shows a Waiting agent as waiting with its background line", () => {
    const sinceMs = Date.now() - (5 * 60_000 + 5_000);
    const snapshot = backgroundSnapshot({ commands: 1, subagents: 0, sinceMs }, undefined, "waiting" as DesktopAgentDto["status"]);
    render(<DeckShell runtime={runtime({ mode: "live", snapshot, fleet: [snapshot] })} initialView={PANE} />);
    const pane = screen.getByTestId("agent-pane-overlay");
    expect(within(pane).getAllByText("waiting")[0]).toHaveClass("status-label");
    expect(within(pane).queryByText("idle")).not.toBeInTheDocument();
    expect(within(pane).getByTestId("background-work-7")).toHaveTextContent("Background: 1 command · 5m");
  });

  /**
   * Scenario (issue #1757): open the agent dashboard on a daemon whose one
   * agent is Waiting. The header's WAITING counter reads 1 and IDLE reads 0,
   * as the TUI's stats bar reads `1 waiting` and no `idle` segment.
   */
  it("counts a Waiting agent under WAITING, not IDLE, in the dashboard header", () => {
    const snapshot = backgroundSnapshot({ commands: 1, subagents: 0, sinceMs: Date.now() - 60_000 }, undefined, "waiting" as DesktopAgentDto["status"]);
    render(<DeckShell runtime={runtime({ mode: "live", snapshot, fleet: [snapshot] })} initialView={{ kind: "overview" }} />);
    const waiting = screen.getByTestId("overview-count-waiting");
    expect(waiting).toHaveTextContent("WAITING");
    expect(waiting).toHaveTextContent("1");
    expect(waiting.querySelector("strong")).toHaveClass("count-waiting");
    expect(screen.getByTestId("overview-count-idle")).toHaveTextContent("0");
    expect(screen.getByTestId("overview-count-working")).toHaveTextContent("0");
  });

  /** Scenario: the same agent with nothing left running shows no background line at all. */
  it("shows nothing when the agent left nothing running", () => {
    render(<DeckShell runtime={liveRuntime(undefined)} initialView={PANE} />);
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(screen.queryByTestId("background-work-7")).not.toBeInTheDocument();
    expect(screen.queryByText(/^Background:/)).not.toBeInTheDocument();
  });

  /**
   * Scenario: an agent with no uptime to count left one command running a
   * minute ago. Four minutes later, with no new snapshot, its agent screen
   * reads `· 5m`: the background duration alone keeps the tile clock ticking.
   */
  it("keeps the duration counting on the tile clock with no uptime to count", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-09-29T09:00:00.000Z").getTime());
      render(<DeckShell runtime={liveRuntime({ commands: 1, subagents: 0, sinceMs: Date.now() - 60_000 })} initialView={PANE} />);
      const line = () => screen.getByTestId("background-work-7").textContent;
      expect(line()).toBe("Background: 1 command · 1m");
      act(() => { vi.advanceTimersByTime(4 * 60_000); });
      expect(line()).toBe("Background: 1 command · 5m");
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: the same agent rendered from a HELD record — the deck's last
   * answer rather than its current one. Its status reads as a past reading and
   * it claims no background work running now; the same agent live shows it.
   */
  it("claims no background work for a held record", () => {
    const agent = backgroundSnapshot({ commands: 1, subagents: 2, sinceMs: Date.now() - 60_000 }).agents[0]!;
    const props = {
      agent,
      mode: "live" as const,
      tab: "terminal" as const,
      onTabChange: vi.fn(),
      onTerminalInput: vi.fn(async () => undefined),
      onTerminalResize: vi.fn(async () => undefined),
    };
    const { rerender } = render(<AgentTile {...props} recordFreshness="held" />);
    expect(screen.getByText("last seen: idle")).toBeInTheDocument();
    expect(screen.queryByTestId("background-work-7")).not.toBeInTheDocument();

    rerender(<AgentTile {...props} recordFreshness="live" />);
    expect(screen.getByTestId("background-work-7")).toHaveTextContent("Background: 1 command, 2 subagents · 1m");
  });
});

describe("desktop/config-gen/002: Generate config from the agent's pane", () => {
  const sent = "Config request sent to the agent's inbox.";
  const upgrade = "This daemon is too old to generate a config. Upgrade the daemon to use Generate config.";
  const failed = "Failed to send config prompt: daemon refused the target";
  const view = { kind: "agent" as const, deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-a", from: "overview" as const };

  function shell(result: GenerateConfigResult = { outcome: "sent", message: sent, messageId: "m-config" }, exists?: boolean) {
    return shellWith(vi.fn(async (): Promise<GenerateConfigResult> => result), exists);
  }

  function shellWith(generateConfig: NonNullable<DeckRuntimeState["generateConfig"]>, exists?: boolean) {
    const initial = runtime();
    const withProcess = (incarnation: string) => {
      const snapshot = {
        ...initial.snapshot,
        agents: initial.snapshot.agents.map((agent) => ({ ...agent, incarnation, paneId: `pane-${agent.id}`, ...(exists !== undefined ? { projectConfigExists: exists } : {}) })),
      };
      return { ...initial, snapshot, fleet: [snapshot], generateConfig };
    };
    const rt = withProcess("process-a");
    const rendered = render(<DeckShell runtime={rt} initialView={view} />);
    const pane = () => screen.getByTestId("agent-pane-overlay");
    /** The daemon lists the same agent ids again, under a new daemon process. */
    const restart = () => rendered.rerender(<DeckShell runtime={withProcess("process-b")} initialView={view} />);
    return { rt, generateConfig, pane, restart };
  }

  /** Press the pane's Generate config and answer Yes; the request stays pending until the test settles it. */
  function pendingGenerations() {
    const pending: Array<(result: GenerateConfigResult) => void> = [];
    const generateConfig = vi.fn(() => new Promise<GenerateConfigResult>((resolve) => { pending.push(resolve); }));
    return { pending, generateConfig };
  }
  const question = () => screen.getByRole("alertdialog", { name: "Generate .dot-agent-deck.toml" });

  /// Scenario: open the planner's pane and press its Generate config button, for a project with no config, with one, and where the daemon did not say. The neutral Yes/No question says Update only for an existing config; No closes it and sends nothing.
  it.each([undefined, false, true])("offers a neutral Yes/No question from the pane's button, and No sends nothing (existing config: %s)", (exists) => {
    const { rt, generateConfig, pane } = shell(undefined, exists);
    const verb = exists ? "Update" : "Generate";
    fireEvent.click(within(pane()).getByRole("button", { name: `${verb} config` }));
    const dialog = screen.getByRole("alertdialog", { name: `${verb} .dot-agent-deck.toml` });
    if (exists) {
      expect(dialog).toHaveTextContent("This project already has an orchestration config. Want to instruct your agent to analyze the project and update the existing config?");
    } else if (exists === false) {
      expect(dialog).toHaveTextContent("No orchestration config found for this project. Want to instruct your agent to analyze the project and create one?");
    } else {
      expect(dialog).toHaveTextContent("Want to instruct your agent to check this project for .dot-agent-deck.toml and create it, or propose updates to it if it already exists?");
    }
    expect(within(dialog).getAllByRole("button").map((button) => button.textContent).sort()).toEqual(["No", "Yes"]);
    expect(dialog.querySelector(".danger, .danger-icon")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "No" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(generateConfig).not.toHaveBeenCalled();
    expect(rt.runAction).not.toHaveBeenCalled();
    expect(pane()).toBeVisible();
  });

  /// Scenario: press Generate config in the planner's pane and answer Yes. The request names the pane's daemon, agent, pane and process, and the daemon's success sentence shows in the pane.
  it("sends the pane's agent binding on Yes and shows the daemon's answer in the pane", async () => {
    const { generateConfig, pane } = shell();
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    await act(async () => fireEvent.click(within(screen.getByRole("alertdialog", { name: "Generate .dot-agent-deck.toml" })).getByRole("button", { name: "Yes" })));
    expect(generateConfig).toHaveBeenCalledExactlyOnceWith(FIXTURE_DAEMON_ID, "planner", "pane-planner", "process-a");
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(within(pane()).getByTestId("config-notice-planner")).toHaveTextContent(sent);
  });

  /// Scenario: the daemon answers that it is too old, or refuses the target, after Yes. The pane shows that sentence and nothing claims the request was sent.
  it.each([["unsupported", upgrade], ["failed", failed]] as const)("shows the daemon's %s answer in the pane", async (outcome, message) => {
    const { generateConfig, pane } = shell({ outcome, message });
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    await act(async () => fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Yes" })));
    expect(generateConfig).toHaveBeenCalledTimes(1);
    expect(within(pane()).getByTestId("config-notice-planner")).toHaveTextContent(message);
    expect(screen.queryByText(sent)).toBeNull();
  });

  /// Scenario: in the planner's pane press Generate config and Yes, dismiss the question with No while it is still sending, then press Generate config and Yes again. The second request succeeds before the first fails late, and the pane keeps the success sentence.
  it("keeps the latest result when an older request fails late", async () => {
    const { pending, generateConfig } = pendingGenerations();
    const { pane } = shellWith(generateConfig);
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    fireEvent.click(within(question()).getByRole("button", { name: "Yes" }));
    fireEvent.click(within(question()).getByRole("button", { name: "No" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    fireEvent.click(within(question()).getByRole("button", { name: "Yes" }));
    expect(generateConfig).toHaveBeenCalledTimes(2);

    await act(async () => pending[1]({ outcome: "sent", message: sent, messageId: "m-new" }));
    expect(within(pane()).getByTestId("config-notice-planner")).toHaveTextContent(sent);
    await act(async () => pending[0]({ outcome: "failed", message: failed }));

    expect(within(pane()).getByTestId("config-notice-planner")).toHaveTextContent(sent);
    expect(screen.queryByText(failed)).toBeNull();
  });

  /// Scenario: in the planner's pane press Generate config and Yes, dismiss the question with No while it is still sending, go back to the dashboard and open another agent's pane. The planner's request then succeeds: the user stays in the other agent's pane, which shows no config sentence.
  it("keeps the user's navigation after dismissing a pending generation with No", async () => {
    const { pending, generateConfig } = pendingGenerations();
    const { pane } = shellWith(generateConfig);
    const planner = pane().getAttribute("aria-label");
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    fireEvent.click(within(question()).getByRole("button", { name: "Yes" }));
    fireEvent.click(within(question()).getByRole("button", { name: "No" }));
    fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
    const other = screen.getAllByRole("row").find((row) => /^Open /.test(row.getAttribute("aria-label") ?? "") && !/Plan \/ architecture/.test(row.getAttribute("aria-label") ?? ""));
    expect(other, "another agent is listed").toBeDefined();
    fireEvent.click(other!);
    const opened = pane().getAttribute("aria-label");
    expect(opened, "another agent's pane is open").not.toBe(planner);

    await act(async () => pending[0]({ outcome: "sent", message: sent, messageId: "m-late" }));

    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(within(pane()).queryByTestId("config-notice-planner")).toBeNull();
    expect(screen.queryByText(sent)).toBeNull();
    expect(pane().getAttribute("aria-label"), "the user stays in the pane they opened").toBe(opened);
  });

  /// Scenario: in the planner's pane press Generate config and Yes, dismiss the question with No while it is still sending, and the daemon then lists the planner's id again under a new process, which closes the old pane. The user opens the planner again; the old request's late answer does not show in the new process's pane.
  it("does not show a late answer in the pane of a new process that reuses the agent id", async () => {
    const { pending, generateConfig } = pendingGenerations();
    const { pane, restart } = shellWith(generateConfig);
    fireEvent.click(within(pane()).getByRole("button", { name: "Generate config" }));
    fireEvent.click(within(question()).getByRole("button", { name: "Yes" }));
    expect(generateConfig).toHaveBeenCalledExactlyOnceWith(FIXTURE_DAEMON_ID, "planner", "pane-planner", "process-a");
    fireEvent.click(within(question()).getByRole("button", { name: "No" }));
    restart();
    // The old process's pane closes with it; the user opens the planner again, now the new process.
    expect(screen.queryByTestId("agent-pane-overlay")).toBeNull();
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    expect(pane()).toBeVisible();

    await act(async () => pending[0]({ outcome: "sent", message: sent, messageId: "m-late" }));

    expect(screen.queryByTestId("config-notice-planner")).toBeNull();
    expect(screen.queryByText(sent)).toBeNull();
  });
});

/**
 * PR #2491 decision 2026-11-25 — moving between agents from the open pane, in
 * the dashboard's order, by the header's buttons and by `[`, `]` and `n`.
 */
describe("moving between agents in the pane", () => {
  /**
   * Scenario: open the first of three agents and use the header: Next agent
   * opens the second, Previous agent the first, and Next needing you the third,
   * which needs input. With the keyboard outside the terminal the keys `[`, `]`
   * and `n` do the same. On the third agent, Next needing you says in the pane
   * that no other agent needs you. With the dashboard filtered, moves skip
   * the agent the table hides.
   */
  it("desktop/dashboard-view/005: steps through the dashboard's agents by button and by key", () => {
    const initial = runtime();
    const names = ["Alpha", "Bravo", "Charlie"];
    const agents = names.map((displayName, at) => ({ ...createFixtureStartedAgent({ id: `step-${at}`, daemonId: FIXTURE_DAEMON_ID, displayName, command: "claude", cwd: "/w" }), status: at === 2 ? "needs_input" as const : "running" as const }));
    const snapshot = { ...initial.snapshot, agents };
    render(<DeckShell runtime={{ ...initial, snapshot, fleet: [snapshot] } as DeckRuntimeState} initialView={{ kind: "overview" }} />);
    const rows = screen.getAllByRole("row", { name: /^Open .* agent$/ }).map((row) => row.getAttribute("aria-label")!.replace(/^Open (.*) agent$/, "$1"));
    expect([...rows].sort()).toEqual(names);
    fireEvent.click(screen.getByRole("row", { name: `Open ${rows[0]} agent` }));
    const pane = () => screen.getByTestId("agent-pane-overlay");
    const shows = (name: string) => expect(within(pane()).getByRole("tablist")).toHaveAccessibleName(`${name} details`);
    shows(rows[0]);
    fireEvent.click(screen.getByTestId("agent-pane-next"));
    shows(rows[1]);
    fireEvent.click(screen.getByTestId("agent-pane-previous"));
    shows(rows[0]);
    fireEvent.click(screen.getByTestId("agent-pane-previous"));
    shows(rows[2]);
    act(() => { pane().focus(); });
    fireEvent.keyDown(pane(), { key: "]" });
    shows(rows[0]);
    fireEvent.keyDown(pane(), { key: "[" });
    shows(rows[2]);
    fireEvent.keyDown(pane(), { key: "]" });
    fireEvent.keyDown(pane(), { key: "n" });
    shows("Charlie");
    expect(screen.queryByTestId("agent-pane-nav-notice")).toBeNull();
    fireEvent.click(screen.getByTestId("agent-pane-next-needs-you"));
    shows("Charlie");
    expect(screen.getByTestId("agent-pane-nav-notice")).toHaveTextContent("No other agent needs you.");
    /* The filter hides Bravo, so a full turn is two moves; then only Charlie is left to show. */
    const filterBy = (text: string) => fireEvent.change(screen.getByPlaceholderText("Filter agents"), { target: { value: text } });
    filterBy("ha");
    fireEvent.click(screen.getByTestId("agent-pane-next"));
    shows("Alpha");
    fireEvent.click(screen.getByTestId("agent-pane-next"));
    shows("Charlie");
    filterBy("charlie");
    fireEvent.click(screen.getByTestId("agent-pane-next"));
    shows("Charlie");
    filterBy("");
  });

  /**
   * Scenario: one agent runs and needs nothing, and a team's planner in the
   * cluster did not start. Next agent stays; Next needing you closes the
   * pane and puts the keyboard on the planner's row, which has no pane.
   */
  it("desktop/dashboard-view/008: Next needing you goes to a role that did not start", async () => {
    const initial = runtime();
    const alpha = { ...createFixtureStartedAgent({ id: "step-0", daemonId: FIXTURE_DAEMON_ID, displayName: "Alpha", command: "claude", cwd: "/w" }), status: "running" as const };
    const planner = { paneId: "lead", agentId: "7", roleIndex: 0, roleName: "planner", orchestrationId: "team-1", orchestrationName: "docs", reason: "Did not start", headline: "planner: Did not start", lastOutput: [], placement: "Substrate · start failed" };
    const snapshot = { ...initial.snapshot, agents: [alpha], endedRoles: [planner] };
    render(<DeckShell runtime={{ ...initial, snapshot, fleet: [snapshot] } as DeckRuntimeState} initialView={{ kind: "overview" }} />);
    fireEvent.click(screen.getByRole("row", { name: "Open Alpha agent" }));
    fireEvent.click(await screen.findByTestId("agent-pane-next"));
    expect(screen.getByTestId("agent-pane-nav-notice")).toHaveTextContent("There is no other agent to move to.");
    fireEvent.click(screen.getByTestId("agent-pane-next-needs-you"));
    await waitFor(() => expect(screen.queryByTestId("agent-pane-overlay")).toBeNull());
    await waitFor(() => expect(screen.getByTestId("overview-ended-role")).toHaveFocus());
  });
});
