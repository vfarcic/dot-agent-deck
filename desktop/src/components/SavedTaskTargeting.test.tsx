import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DeckBridge, type DesktopSettingsDto } from "../lib/bridge";
import { SAVED_TASK_SENT } from "../lib/agentIdentity";
import type { InterruptedList, InterruptedTarget } from "../lib/interruptedWork";
import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DeckRuntimeState, DeckSnapshot, SavedTaskTarget } from "../types";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview } from "./AgentOverview";

/**
 * PRD #1790 review R5/R6 (audit A2/A3) — Send saved task acts on the row the
 * person pressed: its own deck and daemon process. Agent ids are per daemon,
 * so two decks can each hold an agent `1` with a different saved task.
 */

/** A deck whose daemon process is `process`, holding one agent with id `1`. */
function deckOf(deckId: string, process: string, name: string): DeckSnapshot {
  const snapshot = createFixtureSnapshot("connected");
  const [first] = snapshot.agents;
  return {
    ...snapshot,
    connection: { ...snapshot.connection, deckId, incarnation: process },
    agents: [{ ...first, id: "1", daemonId: deckId, displayName: name, incarnation: process }],
  };
}

/** Each deck's list: its automatic restore started agent `1` over and holds its saved task. */
function heldBy(process: string): InterruptedList {
  return {
    items: [],
    auto_restore: {
      process,
      phase: "settled",
      claimed: ["old/1"],
      outcomes: [{ attempt: "old/1", name: "unit", outcome: "started_over", reason: "agent-cannot-resume", successor_agent: "1", saved_task_held: true }],
    },
  };
}

function runtimeOf(decks: DeckSnapshot[], sendSavedTask: (target: SavedTaskTarget) => Promise<string | undefined>): DeckRuntimeState {
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return {
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    listProjects: vi.fn(async () => ({ projects: [] })),
    resolveProject: vi.fn(async () => { throw new Error("unresolved"); }),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
    snapshot: decks[0],
    fleet: decks,
    sendSavedTask,
  } as unknown as DeckRuntimeState;
}

function bridgeOf(lists: Record<string, InterruptedList>): DeckBridge {
  return {
    interruptedWorkList: vi.fn(async (target: InterruptedTarget) => ({ outcome: "answered" as const, instance: target.instance, answer: structuredClone(lists[target.deckId]) })),
  } as unknown as DeckBridge;
}

function Overview({ decks, bridge, sendSavedTask }: { decks: DeckSnapshot[]; bridge: DeckBridge; sendSavedTask: (target: SavedTaskTarget) => Promise<string | undefined> }) {
  const interruptedWork = useInterruptedWork(bridge, decks);
  return <AgentOverview runtime={{ ...runtimeOf(decks, sendSavedTask), ...(interruptedWork ? { interruptedWork } : {}) }} onNavigate={vi.fn()} />;
}

/** The row of the agent named `name`. */
function rowOf(name: string): HTMLElement {
  const label = screen.getAllByText(name)[0];
  const row = label.closest("tr") ?? label.closest("[data-testid^='overview-row']") ?? label.parentElement;
  if (!row) throw new Error(`no row for ${name}`);
  return row as HTMLElement;
}

describe("Send saved task targets the row pressed", () => {
  /** Scenario: two decks each hold an agent `1` the deck started over, with different saved tasks. Pressing Send saved task on deck B's row sends to deck B's process, never deck A's, and marks only deck B's row sent. */
  it("sends to the pressed deck's agent when two decks hold the same agent id", async () => {
    const a = deckOf("deck-a", "process-a", "alpha-unit");
    const b = deckOf("deck-b", "process-b", "bravo-unit");
    const sendSavedTask = vi.fn(async (_target: SavedTaskTarget): Promise<string | undefined> => undefined);
    render(<Overview decks={[a, b]} bridge={bridgeOf({ "deck-a": heldBy("process-a"), "deck-b": heldBy("process-b") })} sendSavedTask={sendSavedTask} />);
    await waitFor(() => expect(screen.getAllByRole("button", { name: "Send saved task" })).toHaveLength(2));
    const bravo = within(rowOf("bravo-unit")).getByRole("button", { name: "Send saved task" });
    await act(async () => { fireEvent.click(bravo); });
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
    expect(sendSavedTask).toHaveBeenCalledWith({ deckId: "deck-b", agentId: "1", incarnation: "process-b" });
    await waitFor(() => expect(within(rowOf("bravo-unit")).getByRole("button", { name: "Send saved task" })).toBeDisabled());
    expect(within(rowOf("bravo-unit")).getByText(SAVED_TASK_SENT)).toBeInTheDocument();
    // Deck A's agent `1` still holds its task: its row is unchanged.
    const alpha = within(rowOf("alpha-unit")).getByRole("button", { name: "Send saved task" });
    expect(alpha).toBeEnabled();
    expect(within(rowOf("alpha-unit")).queryByText(SAVED_TASK_SENT)).toBeNull();
    await act(async () => { fireEvent.click(alpha); });
    expect(sendSavedTask).toHaveBeenLastCalledWith({ deckId: "deck-a", agentId: "1", incarnation: "process-a" });
  });

  /** Scenario: deck B's current process `process-c` lists a held saved task for its agent `1`, while the row on screen is still agent `1` of the process it replaced, `process-b`. That row offers no Send saved task, so nothing meant for the old agent reaches the new one. */
  it("offers nothing on a row of another daemon process than the one that listed the task", async () => {
    const listed = deckOf("deck-b", "process-c", "charlie-unit");
    const stale = { ...listed, agents: listed.agents.map((agent) => ({ ...agent, incarnation: "process-b" })) };
    const sendSavedTask = vi.fn(async (): Promise<string | undefined> => undefined);
    render(<Overview decks={[stale]} bridge={bridgeOf({ "deck-b": heldBy("process-c") })} sendSavedTask={sendSavedTask} />);
    await screen.findAllByText("charlie-unit");
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 50)); });
    expect(screen.queryByRole("button", { name: "Send saved task" })).toBeNull();
    expect(sendSavedTask).not.toHaveBeenCalled();
  });
});
