import type { ComponentProps } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DeckBridge, type DesktopSettingsDto } from "../lib/bridge";
import { dispatchVoiceAction, type VoiceDispatchContext, type VoiceDispatchTarget, type VoiceOverviewContext } from "../lib/voiceActions";
import type { InterruptedList, InterruptedTarget } from "../lib/interruptedWork";
import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DeckRuntimeState, DeckSnapshot, SavedTaskTarget } from "../types";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview } from "./AgentOverview";

/**
 * PR #2660 review (Qodo, "Voice can send a task behind a dialog") — Send saved
 * task by voice stands down while a dialog is open over the dashboard, as its
 * `T` key does: a stop confirmation, an upgrade dialog, any modal. An answer
 * worked out before the dialog opened is held to what is on screen when it is
 * dispatched, so it sends nothing either.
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

/** The deck's list: its automatic restore started agent `1` over and holds its saved task. */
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

function Overview({ decks, bridge, sendSavedTask, channel, shellModal }: { decks: DeckSnapshot[]; bridge: DeckBridge; sendSavedTask: (target: SavedTaskTarget) => Promise<string | undefined>; channel: { current: Partial<VoiceOverviewContext> | undefined }; shellModal?: string }) {
  const interruptedWork = useInterruptedWork(bridge, decks);
  return <>
    <AgentOverview runtime={{ ...runtimeOf(decks, sendSavedTask), ...(interruptedWork ? { interruptedWork } : {}) }} onNavigate={vi.fn()} voiceChannel={channel as ComponentProps<typeof AgentOverview>["voiceChannel"]} />
    {/* A dialog the shell draws over the dashboard, as App.tsx draws the daemon upgrade confirmation. */}
    {shellModal !== undefined && <section role="alertdialog" aria-modal="true" className={shellModal} data-testid="shell-modal" />}
  </>;
}

/** The target `App.tsx` builds for a row with no agent param said by voice, with no pane open. */
function unnamed(deckId: string): VoiceDispatchTarget {
  return { deckId, agentId: "", from: "overview" } as VoiceDispatchTarget;
}

async function shown(shellModal?: string) {
  const sendSavedTask = vi.fn(async (_target: SavedTaskTarget): Promise<string | undefined> => undefined);
  const channel: { current: Partial<VoiceOverviewContext> | undefined } = { current: undefined };
  const decks = [deckOf("deck-a", "process-a", "alpha-unit")];
  const view = render(<Overview decks={decks} bridge={bridgeOf({ "deck-a": heldBy("process-a") })} sendSavedTask={sendSavedTask} channel={channel} />);
  await waitFor(() => expect(screen.queryAllByRole("button", { name: "Send saved task" })).toHaveLength(1));
  // The voice members are published by a passive effect, after the commit that drew the buttons.
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  const rerender = (modal?: string) => view.rerender(<Overview decks={decks} bridge={bridgeOf({ "deck-a": heldBy("process-a") })} sendSavedTask={sendSavedTask} channel={channel} {...(modal !== undefined ? { shellModal: modal } : {})} />);
  if (shellModal !== undefined) rerender(shellModal);
  return { sendSavedTask, channel, rerender };
}

describe("Send saved task behind a dialog", () => {
  /** Scenario: one saved task is waiting. A voice answer is worked out on the dashboard, then the user opens the stop confirmation for that agent before the answer is dispatched. Dispatching it sends nothing and says something is open over the dashboard; once the confirmation is cancelled, the same command sends the task. */
  it("sends nothing while a stop confirmation is open, even for an answer worked out before it opened", async () => {
    const { sendSavedTask, channel } = await shown();
    /* The context as it was when the answer was resolved: before the dialog. */
    const resolved = { ...channel.current } as VoiceDispatchContext;
    await act(async () => { (channel.current as VoiceDispatchContext).confirmStopAgent?.({ deckId: "deck-a", agentId: "1", from: "overview" } as VoiceDispatchTarget); });
    expect(document.querySelector("[aria-modal='true']")).not.toBeNull();
    const reportRefused = vi.fn();
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...resolved, reportRefused }, unnamed("deck-a")); });
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...channel.current, reportRefused } as unknown as VoiceDispatchContext, unnamed("deck-a")); });
    expect(sendSavedTask).not.toHaveBeenCalled();
    expect(reportRefused).toHaveBeenCalledTimes(2);
    expect(reportRefused).toHaveBeenCalledWith(expect.stringContaining("open over the dashboard"));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.querySelector("[aria-modal='true']")).toBeNull());
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...channel.current, reportRefused } as unknown as VoiceDispatchContext, unnamed("deck-a")); });
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
  });

  /** Scenario: one saved task is waiting while the shell's daemon upgrade confirmation is open over the dashboard. Saying "send saved task" sends nothing and says why. */
  it("sends nothing while an upgrade confirmation is open over the dashboard", async () => {
    const { sendSavedTask, channel } = await shown("upgrade-dialog");
    const reportRefused = vi.fn();
    await act(async () => { dispatchVoiceAction("sendSavedTask", { ...channel.current, reportRefused } as unknown as VoiceDispatchContext, unnamed("deck-a")); });
    expect(sendSavedTask).not.toHaveBeenCalled();
    expect(reportRefused).toHaveBeenCalledWith(expect.stringContaining("open over the dashboard"));
  });

  /** Scenario: one saved task is waiting and the voice panel's own numbered choice is on screen, which is how a spoken command is picked. Choosing "send saved task" from it still sends the task. */
  it("still sends from the voice panel's own choice", async () => {
    const { sendSavedTask, channel } = await shown("confirm-dialog voice-choice");
    await act(async () => { dispatchVoiceAction("sendSavedTask", channel.current as VoiceDispatchContext, unnamed("deck-a")); });
    expect(sendSavedTask).toHaveBeenCalledTimes(1);
  });
});
