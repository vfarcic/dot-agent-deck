import type { ComponentProps } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DeckBridge, type DesktopSettingsDto } from "../lib/bridge";
import { SAVED_TASK_NONE, SAVED_TASK_SEVERAL } from "../lib/agentIdentity";
import { dispatchVoiceAction, type VoiceDispatchContext, type VoiceDispatchTarget, type VoiceOverviewContext } from "../lib/voiceActions";
import type { InterruptedList, InterruptedTarget } from "../lib/interruptedWork";
import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DeckRuntimeState, DeckSnapshot, SavedTaskTarget } from "../types";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview } from "./AgentOverview";

/**
 * PRD #1790 review N8 and CLAUDE.md rule 22 — Send saved task with no agent
 * named: the spoken command as `App.tsx` dispatches it, and the `T` key.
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

/** The target `App.tsx` builds for a row with no agent param said by voice, with no pane open: the selected deck, and an empty agent id. */
function unnamed(deckId: string): VoiceDispatchTarget {
  return { deckId, agentId: "", from: "overview" } as VoiceDispatchTarget;
}

async function shown(decks: DeckSnapshot[], lists: Record<string, InterruptedList>, buttons: number) {
  const sendSavedTask = vi.fn(async (_target: SavedTaskTarget): Promise<string | undefined> => undefined);
  const channel: { current: Partial<VoiceOverviewContext> | undefined } = { current: undefined };
  render(<Overview decks={decks} bridge={bridgeOf(lists)} sendSavedTask={sendSavedTask} channel={channel} />);
  await waitFor(() => expect(screen.queryAllByRole("button", { name: "Send saved task" })).toHaveLength(buttons));
  // The voice members are published by a passive effect, after the commit that drew the buttons.
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { sendSavedTask, channel };
}

describe("Send saved task with no agent named", () => {
  /** Scenario: the one waiting saved task is on deck B while deck A is selected. Saying "send saved task" without a name, dispatched with App's own target (the selected deck and an empty agent id), sends deck B's agent its task. */
  it("sends the one task that is waiting, by voice", async () => {
    const decks = [deckOf("deck-a", "process-a", "alpha-unit"), deckOf("deck-b", "process-b", "bravo-unit")];
    const { sendSavedTask, channel } = await shown(decks, { "deck-a": { items: [] }, "deck-b": heldBy("process-b") }, 1);
    let dispatched = false;
    await act(async () => { dispatched = dispatchVoiceAction("sendSavedTask", channel.current as VoiceDispatchContext, unnamed("deck-a")); });
    expect(dispatched).toBe(true);
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
    expect(sendSavedTask).toHaveBeenCalledWith({ deckId: "deck-b", agentId: "1", incarnation: "process-b" });
  });

  /** Scenario: two decks each hold a saved task. Saying "send saved task" without a name, or pressing T, sends neither and says several are waiting. */
  it("sends none of several, and says so", async () => {
    const decks = [deckOf("deck-a", "process-a", "alpha-unit"), deckOf("deck-b", "process-b", "bravo-unit")];
    const { sendSavedTask, channel } = await shown(decks, { "deck-a": heldBy("process-a"), "deck-b": heldBy("process-b") }, 2);
    const reportRefused = vi.fn();
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...channel.current, reportRefused } as unknown as VoiceDispatchContext, unnamed("deck-a")); });
    expect(reportRefused).toHaveBeenCalledWith(SAVED_TASK_SEVERAL);
    await act(async () => { fireEvent.keyDown(document.body, { key: "T" }); });
    expect(screen.getByText(SAVED_TASK_SEVERAL)).toBeInTheDocument();
    expect(sendSavedTask).not.toHaveBeenCalled();
  });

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
