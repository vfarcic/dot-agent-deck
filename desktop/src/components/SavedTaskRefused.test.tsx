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
 * PR #2646 review Q4 — what a refused Send saved task says: the row keeps the
 * refusal.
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

async function shown(answer: () => Promise<string | undefined>) {
  const sendSavedTask = vi.fn(answer);
  render(<Overview decks={[deckOf("deck-a", "process-a", "alpha-unit")]} bridge={bridgeOf({ "deck-a": heldBy("process-a") })} sendSavedTask={sendSavedTask} />);
  await waitFor(() => expect(screen.queryAllByRole("button", { name: "Send saved task" })).toHaveLength(1));
  return { sendSavedTask };
}

describe("a refused Send saved task", () => {

  /** Scenario: pressing the row's own button when the daemon refuses shows the refusal on that row, once. */
  it("says it once, on the row, for a press of its button", async () => {
    await shown(async () => SAVED_TASK_NONE);
    await act(async () => { fireEvent.click(screen.getByTestId("overview-send-saved-task")); });
    expect(screen.getAllByText(SAVED_TASK_NONE)).toHaveLength(1);
    expect(screen.getByTestId("overview-saved-task")).toHaveTextContent(SAVED_TASK_NONE);
  });
});
