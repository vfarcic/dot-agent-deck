import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DeckShell } from "../App";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type VoiceResultDto, type VoiceStatusDto, type VoiceTranscriptionDto } from "../lib/bridge";
import { fixtureSubstrateApi, ONLY_IN_A_CLUSTER, type SubstrateApi } from "../lib/substrate";
import type { DeckRuntimeState, DeckSnapshot } from "../types";
import { VOICE_STATUS_POLL_MS } from "./VoiceControlPanel";

/*
 * PRD #2662 M4 — the `set_agent_sleep` row from the dashboard, with Settings
 * closed: the row opens Settings on the Substrate section and the save
 * happens there, with no second action from the user (Qodo finding 1).
 */

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <div data-testid={`terminal-${agentId}`} />,
}));

function microphone() {
  const queue: string[] = [];
  let recording = false;
  const status = (state: VoiceStatusDto["state"]): VoiceStatusDto => ({
    state, capturedMs: 900, maxMs: 30_000, capped: false, speech: queue.length > 0,
    available: true, backend: "remote",
  });
  return {
    deliver: (text: string) => queue.push(text),
    voiceStart: vi.fn(async () => { recording = true; return status("recording"); }),
    voiceStatus: vi.fn(async () => status(recording && queue.length ? "done" : "recording")),
    voiceStop: vi.fn(async (): Promise<VoiceTranscriptionDto> => {
      recording = false;
      const transcript = queue.shift() ?? "";
      return { outcome: { kind: "heard", transcript, sentence: `Heard: “${transcript}”.` }, transcribeMs: 11, backend: "stub", audioMs: 900 };
    }),
    voiceCancel: vi.fn(async () => { recording = false; return status("idle"); }),
  };
}

/** What the stub backend resolves each utterance to: the row with its `sleep_delay` param. */
const SAID: Record<string, string> = {
  "let agents sleep after ten minutes": "10m",
  "keep agents awake": "off",
};

function runtime(voice: ReturnType<typeof microphone>, fleet: DeckSnapshot[], substrate: SubstrateApi) {
  const resolveVoice = vi.fn(async (transcript: string): Promise<VoiceResultDto> => {
    const delay = SAID[transcript];
    if (delay) {
      return { backend: "stub", resolveMs: 21, outcome: {
        kind: "dispatch", transcript, action: "set_agent_sleep", invoke: "setAgentSleep",
        params: [{ name: "delay", kind: "sleep_delay", spoken: transcript, value: delay, label: delay }],
        sentence: "Saving when agents in Substrate sleep.",
      } };
    }
    return { backend: "stub", resolveMs: 21, outcome: { kind: "no_match", transcript, sentence: `Heard: “${transcript}” — no matching action.` } };
  });
  return {
    mode: "fixture", desktopFeatures: fixtureDesktopFeatures(), snapshot: fleet[0], fleet,
    terminalData: {}, clearError: vi.fn(), runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined), reconnect: vi.fn(async () => undefined),
    getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: undefined })),
    saveSettings: vi.fn(async () => structuredClone(DEFAULT_DESKTOP_SETTINGS)),
    setZoom: vi.fn(async (level: number) => level),
    voiceCommands: vi.fn(async () => []),
    listDirectories: vi.fn(async () => ({ kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false })),
    newAgentOptions: vi.fn(async () => ({ kind: "deck", agents: [], authoringKinds: [], lastCommand: "claude" })),
    substrate,
    resolveVoice, ...voice,
  } as unknown as DeckRuntimeState;
}

async function turnOnVoice() {
  await act(async () => { fireEvent.click(screen.getByTestId("voice-trigger")); });
  expect(screen.getByTestId("voice-trigger")).toHaveAttribute("aria-pressed", "true");
}

async function speak(voice: ReturnType<typeof microphone>, words: string) {
  voice.deliver(words);
  await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
  for (let settle = 0; settle < 5; settle += 1) {
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  }
}

function clusterDeck(): DeckSnapshot {
  const deck = createFixtureSnapshot("docs");
  return { ...deck, connection: { ...deck.connection, clusterDeck: true } };
}

describe("setting when agents sleep by voice from the dashboard (PRD #2662 M4)", () => {
  beforeEach(() => { window.localStorage.clear(); vi.useFakeTimers(); });
  afterEach(() => vi.useRealTimers());

  /** Scenario: with Settings closed on the dashboard, "let agents sleep after ten minutes" opens Settings on its Substrate section and saves sleep_after as 10m there, with no further action; "keep agents awake" then saves off. */
  it("opens Settings on Substrate and saves the delay with Settings closed", async () => {
    const voice = microphone();
    const substrate = fixtureSubstrateApi();
    const set = vi.spyOn(substrate, "set");
    const fleet = [clusterDeck()];
    render(<DeckShell runtime={runtime(voice, fleet, substrate)} initialView={{ kind: "overview" }} />);
    expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    await turnOnVoice();

    await speak(voice, "let agents sleep after ten minutes");

    const settings = screen.getByRole("dialog", { name: "Settings" });
    expect(within(settings).getByTestId("substrate-settings")).toBeVisible();
    expect(set).toHaveBeenCalledWith(fleet[0].connection.deckId, "sleep_after", "10m");
    expect(within(screen.getByTestId("substrate-row-sleep_after")).getByText("set", { exact: true })).toBeVisible();

    await speak(voice, "keep agents awake");
    expect(set).toHaveBeenLastCalledWith(fleet[0].connection.deckId, "sleep_after", "off");
  });

  /** Scenario: the app shows only a deck outside a cluster; "let agents sleep after ten minutes" says agents run in Substrate only on a deck in the cluster, opens no Settings and saves nothing, and Settings opened by hand has no Substrate section. */
  it("says why when no deck shown is in a cluster", async () => {
    const voice = microphone();
    const substrate = fixtureSubstrateApi();
    const set = vi.spyOn(substrate, "set");
    render(<DeckShell runtime={runtime(voice, [createFixtureSnapshot("docs")], substrate)} initialView={{ kind: "overview" }} />);
    await turnOnVoice();

    await speak(voice, "let agents sleep after ten minutes");

    expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    expect(screen.getAllByText(new RegExp(ONLY_IN_A_CLUSTER)).length).toBeGreaterThan(0);
    expect(set).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeVisible();
    expect(screen.queryByTestId("settings-section-substrate")).toBeNull();
  });
});
