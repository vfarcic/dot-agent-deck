import type { ComponentProps } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DeckBridge, type DesktopSettingsDto } from "../lib/bridge";
import { SAVED_TASK_FAILED, SAVED_TASK_NONE } from "../lib/agentIdentity";
import { dispatchVoiceAction, type VoiceDispatchContext, type VoiceOverviewContext } from "../lib/voiceActions";
import type { InterruptedList, InterruptedTarget } from "../lib/interruptedWork";
import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DeckRuntimeState, DeckSnapshot, SavedTaskTarget } from "../types";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview } from "./AgentOverview";

/**
 * PR #2646 review Q4 — what a refused Send saved task says: the spoken command
 * answers with the refusal, as its other refusals do, and the row keeps it.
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

function Overview({ decks, bridge, sendSavedTask, channel }: { decks: DeckSnapshot[]; bridge: DeckBridge; sendSavedTask: (target: SavedTaskTarget) => Promise<string | undefined>; channel?: { current: Partial<VoiceOverviewContext> | undefined } }) {
  const interruptedWork = useInterruptedWork(bridge, decks);
  return <AgentOverview runtime={{ ...runtimeOf(decks, sendSavedTask), ...(interruptedWork ? { interruptedWork } : {}) }} onNavigate={vi.fn()} {...(channel ? { voiceChannel: channel as ComponentProps<typeof AgentOverview>["voiceChannel"] } : {})} />;
}

async function shown(answer: () => Promise<string | undefined>) {
  const sendSavedTask = vi.fn(answer);
  const channel: { current: Partial<VoiceOverviewContext> | undefined } = { current: undefined };
  render(<Overview decks={[deckOf("deck-a", "process-a", "alpha-unit")]} bridge={bridgeOf({ "deck-a": heldBy("process-a") })} sendSavedTask={sendSavedTask} channel={channel} />);
  await waitFor(() => expect(screen.queryAllByRole("button", { name: "Send saved task" })).toHaveLength(1));
  // The voice members are published by a passive effect, after the commit that drew the buttons.
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { sendSavedTask, channel };
}

const target = { deckId: "deck-a", agentId: "1", incarnation: "process-a" };

describe("a refused Send saved task", () => {
  /** Scenario: saying "send saved task" for an agent whose daemon refuses, or cannot be reached, reports why, and the agent's row says the same and can be pressed again; a task that was sent reports nothing. */
  it.each([
    ["the daemon refuses", async (): Promise<string | undefined> => SAVED_TASK_NONE, SAVED_TASK_NONE],
    ["the send fails", async (): Promise<string | undefined> => { throw new Error("gone"); }, SAVED_TASK_FAILED],
    ["the task is sent", async (): Promise<string | undefined> => undefined, undefined],
  ] as const)("answers by voice when %s", async (_, answer, sentence) => {
    const { channel } = await shown(answer);
    const reportRefused = vi.fn();
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...channel.current, reportRefused } as unknown as VoiceDispatchContext, target as Parameters<typeof dispatchVoiceAction>[2]); });
    expect(reportRefused.mock.calls).toEqual(sentence === undefined ? [] : [[sentence]]);
    const row = screen.getByTestId("overview-saved-task");
    if (sentence !== undefined) expect(row).toHaveTextContent(sentence);
    const button = screen.getByTestId("overview-send-saved-task");
    if (sentence === undefined) expect(button).toBeDisabled();
    else expect(button).toBeEnabled();
  });

  /** Scenario: pressing the row's own button when the daemon refuses shows the refusal on that row, once. */
  it("says it once, on the row, for a press of its button", async () => {
    await shown(async () => SAVED_TASK_NONE);
    await act(async () => { fireEvent.click(screen.getByTestId("overview-send-saved-task")); });
    expect(screen.getAllByText(SAVED_TASK_NONE)).toHaveLength(1);
    expect(screen.getByTestId("overview-saved-task")).toHaveTextContent(SAVED_TASK_NONE);
  });
});
