import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DeckBridge, type DesktopSettingsDto } from "../lib/bridge";
import { SAVED_TASK_NONE } from "../lib/agentIdentity";
import type { InterruptedList, InterruptedTarget } from "../lib/interruptedWork";
import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DeckRuntimeState, DeckSnapshot, SavedTaskTarget } from "../types";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview } from "./AgentOverview";

/**
 * PRD #1790 review N8 and CLAUDE.md rule 22 — Send saved task with no agent
 * named: the `T` key.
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

async function shown(decks: DeckSnapshot[], lists: Record<string, InterruptedList>, buttons: number) {
  const sendSavedTask = vi.fn(async (_target: SavedTaskTarget): Promise<string | undefined> => undefined);
  render(<Overview decks={decks} bridge={bridgeOf(lists)} sendSavedTask={sendSavedTask} />);
  await waitFor(() => expect(screen.queryAllByRole("button", { name: "Send saved task" })).toHaveLength(buttons));
  return { sendSavedTask };
}

describe("Send saved task with no agent named", () => {

  /** Scenario: one saved task is waiting. Pressing T sends it; a second T, the same key with Ctrl, and T with nothing waiting send nothing. */
  it("sends the one task that is waiting with T", async () => {
    const { sendSavedTask } = await shown([deckOf("deck-a", "process-a", "alpha-unit")], { "deck-a": heldBy("process-a") }, 1);
    await act(async () => { fireEvent.keyDown(document.body, { key: "T", ctrlKey: true }); });
    expect(sendSavedTask).not.toHaveBeenCalled();
    await act(async () => { fireEvent.keyDown(document.body, { key: "T" }); });
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
    expect(sendSavedTask).toHaveBeenCalledWith({ deckId: "deck-a", agentId: "1", incarnation: "process-a" });
    await act(async () => { fireEvent.keyDown(document.body, { key: "T" }); });
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
  });

  /** Scenario: no agent holds a saved task. Pressing T does nothing and says nothing. */
  it("does nothing with T when no task is waiting", async () => {
    const { sendSavedTask } = await shown([deckOf("deck-a", "process-a", "alpha-unit")], { "deck-a": { items: [] } }, 0);
    await act(async () => { fireEvent.keyDown(document.body, { key: "T" }); });
    expect(sendSavedTask).not.toHaveBeenCalled();
    expect(screen.queryByText(SAVED_TASK_NONE)).toBeNull();
  });
});
