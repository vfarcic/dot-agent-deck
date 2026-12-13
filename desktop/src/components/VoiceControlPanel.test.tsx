import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot, FIXTURE_DAEMON_ID, FIXTURE_PROMPT_KEYS } from "../data/fixture";
import {
  DEFAULT_DESKTOP_SETTINGS,
  DEFAULT_VOICE_SETTINGS,
  fixtureDesktopFeatures,
  type DeckBridge,
  type DesktopSettingsDto,
  type VoiceResultDto,
  type VoiceStatusDto,
  type VoiceTranscriptionDto,
  type VoiceTranscriptionOutcomeDto,
} from "../lib/bridge";
import type { AgentSession, AgentTypeId, DeckActionResult, DeckRuntimeState, DeckSnapshot } from "../types";
import { agentTurn } from "../lib/promptKeys";
import { READING_ALREADY_OFF, READING_ALREADY_ON } from "../lib/reading";
import type { AnswerOutcomeDto, PendingQuestionDto, QuestionResultDto, VoiceQuestionTarget } from "../lib/voiceQuestion";
import { questionOptionsToSay } from "../lib/voiceQuestion";

const { terminalInvoke } = vi.hoisted(() => ({ terminalInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: terminalInvoke,
  Channel: class { onmessage?: (value: unknown) => void; },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => undefined) }));

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId, label, onInput }: { agentId: string; label: string; onInput: (data: string) => void }) => (
    <div data-testid={`terminal-${agentId}`} role="group" aria-label={`${label} terminal`}>
      <textarea
        aria-label={`${label} terminal input`}
        onInput={(event) => onInput(event.currentTarget.value)}
        onKeyDown={(event) => { if (event.key === "Enter") onInput("\r"); }}
      />
    </div>
  ),
}));

import { DeckShell } from "../App";
import { ProjectTrustDialog } from "./ProjectTrustDialog";
import { useProjectTrustReview, type ProjectTrust, type ProjectTrustTarget } from "../lib/projectTrust";
import { AGENT_PERMISSION_CHANGED, AGENT_PERMISSION_KEYS_ARM_MS } from "../lib/agentPermissions";

import { useInterruptedWork } from "../hooks/useInterruptedWork";
import type { DismissOutcome, InterruptedItem, InterruptedList, InterruptedTarget, ReclaimOutcome } from "../lib/interruptedWork";
import {
  INTERRUPTED_MOVED_ON,
  NOTHING_DISPATCHED,
  REVIEW_MOVED_ON,
  SCREEN_MOVED_ON,
  VOICE_CAP_DISCARDED,
  VOICE_DICTATION_SEND_MS,
  VOICE_DICTATION_SUBMIT,
  VOICE_INTERRUPT_REPEAT_MS,
  VOICE_CHAIN_SETTLE_MS,
  VOICE_JOIN_WINDOW_MS,
  VOICE_OWN_DIALOG_CHANGE_MS,
  VOICE_STATUS_POLL_MS,
  VOICE_SUBMIT_SETTLE_MS,
  VOICE_UNAVAILABLE,
  VOICE_UNDO_WINDOW_MS,
  questionReach,
  voiceQuestionNextStep,
  voiceQuestionWaitingNoEnter,
  voiceQuestionWaitingNoTyping,
} from "./VoiceControlPanel";

type ResolveVoice = ReturnType<typeof vi.fn<(utterance: string) => Promise<VoiceResultDto>>>;
type VoiceStatusCall = ReturnType<typeof vi.fn<() => Promise<VoiceStatusDto>>>;
type VoiceStart = ReturnType<typeof vi.fn<() => Promise<VoiceStatusDto>>>;
type VoiceStop = ReturnType<typeof vi.fn<(onSplit?: () => void) => Promise<VoiceTranscriptionDto>>>;
type VoiceCancel = ReturnType<typeof vi.fn<() => Promise<VoiceStatusDto>>>;

interface VoiceControls {
  voiceStatus: VoiceStatusCall;
  voiceStart: VoiceStart;
  voiceStop: VoiceStop;
  voiceCancel: VoiceCancel;
}

type VoiceRuntime = DeckRuntimeState & VoiceControls & { resolveVoice: ResolveVoice };

function voiceStatus(overrides: Partial<VoiceStatusDto> = {}): VoiceStatusDto {
  return {
    state: "idle",
    capturedMs: 0,
    maxMs: 30_000,
    capped: false,
    available: false,
    backend: "local",
    ...overrides,
  };
}

function transcription(outcome: VoiceTranscriptionOutcomeDto): VoiceTranscriptionDto {
  // `null` on the two kinds where no backend was called, which is what
  // `voice::handle_audio` sends: a number there would claim a measurement
  // nobody took. `silent` still names the backend that WOULD have answered,
  // because the microphone and the settings are both fine.
  const called = outcome.kind !== "not_configured" && outcome.kind !== "silent";
  return {
    outcome,
    transcribeMs: called ? 183 : null,
    backend: outcome.kind === "not_configured" ? "off" : "remote",
    audioMs: 1_240,
  };
}

function voiceControls(overrides: Partial<VoiceControls> = {}): VoiceControls {
  return {
    voiceStatus: vi.fn(async () => voiceStatus()),
    voiceStart: vi.fn(async () => voiceStatus({ state: "recording", available: true, backend: "remote" })),
    voiceStop: vi.fn(async () => transcription({
      kind: "failed",
      detail: "the microphone returned no test transcription",
      sentence: "Could not turn that recording into text.",
    })),
    voiceCancel: vi.fn(async () => voiceStatus()),
    ...overrides,
  };
}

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

function runtime(resolveVoice: ResolveVoice, voice: VoiceControls = voiceControls()): VoiceRuntime {
  const snapshot = createFixtureSnapshot("connected");
  const settings = settingsStore();
  return {
    mode: "fixture",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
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
    secretStatus: vi.fn(async () => ({ stored: false })),
    storeSecret: vi.fn(async () => ({ stored: true })),
    forgetSecret: vi.fn(async () => ({ stored: false })),
    getSettings: settings.getSettings,
    saveSettings: settings.saveSettings,
    resolveVoice,
    ...voice,
  } as VoiceRuntime;
}

function result(
  outcome: VoiceResultDto["outcome"],
  resolveMs: number | null = 37,
  backend: VoiceResultDto["backend"] = "stub",
): VoiceResultDto {
  return { outcome, resolveMs, backend };
}

function resolver(answer: VoiceResultDto): ResolveVoice {
  return vi.fn(async () => answer);
}

function heard(transcript: string): VoiceTranscriptionOutcomeDto {
  return { kind: "heard", transcript, sentence: `Heard: “${transcript}”.` };
}

function voiceButton(): HTMLButtonElement {
  return screen.getByTestId("voice-trigger");
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function turnVoiceOn(voice: VoiceControls) {
  await flush();
  await act(async () => {
    fireEvent.click(voiceButton());
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(voice.voiceStart).toHaveBeenCalledTimes(1);
  expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
  expect(voiceButton()).toHaveTextContent(/voice\s+on/i);
}

async function completeAutomaticUtterance(voice: VoiceControls) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS);
  });
  expect(voice.voiceStop).toHaveBeenCalledTimes(1);
}

/** Let a held answer — one that ran nothing — be reported: it waits for the rest of its sentence first (PR #1451). */
async function settleHeldAnswer() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(VOICE_JOIN_WINDOW_MS);
  });
}

function automaticVoice(outcome: VoiceTranscriptionOutcomeDto, capped = false): VoiceControls {
  const voiceStart = vi.fn(async () => voiceStatus({ state: "recording", available: true, backend: "remote" }));
  let delivered = false;
  return voiceControls({
    voiceStart,
    voiceStatus: vi.fn(async () => {
      if (voiceStart.mock.calls.length === 0) return voiceStatus({ available: true, backend: "remote" });
      if (!delivered) {
        delivered = true;
        return voiceStatus({
          state: "done",
          capturedMs: capped ? 30_000 : 1_240,
          capped,
          available: true,
          backend: "remote",
        });
      }
      return voiceStatus({ state: "recording", available: true, backend: "remote" });
    }),
    voiceStop: vi.fn(async () => transcription(outcome)),
  });
}

/**
 * Several recordings in a row: each `voiceStart` opens one, the next poll
 * reports it done (with `status` merged in), and `voiceStop` answers with that
 * step's outcome. A step with `capped` set is never stopped, only cancelled.
 */
function sequencedVoice(steps: Array<{ outcome: VoiceTranscriptionOutcomeDto; status?: Partial<VoiceStatusDto> }>): VoiceControls {
  const voiceStart = vi.fn(async () => voiceStatus({ state: "recording", available: true, backend: "remote" }));
  let delivered = 0;
  let stopped = 0;
  return voiceControls({
    voiceStart,
    voiceStatus: vi.fn(async () => {
      const opened = voiceStart.mock.calls.length;
      if (opened === 0) return voiceStatus({ available: true, backend: "remote" });
      if (delivered < opened && opened <= steps.length) {
        delivered = opened;
        return voiceStatus({ state: "done", capturedMs: 1_240, available: true, backend: "remote", ...steps[opened - 1].status });
      }
      return voiceStatus({ state: "recording", available: true, backend: "remote" });
    }),
    voiceStop: vi.fn(async () => transcription(steps[Math.min(stopped++, steps.length - 1)].outcome)),
  });
}

/**
 * Issue #2740 — a microphone that reports speech as the real capture session
 * does: every status read says nobody has spoken (`speech: false`) unless the
 * test queued another answer, and every stop is silent unless the test queued
 * words. `say` queues one utterance (a status that ends it, then its words);
 * `speaking` queues a read that hears speech without ending the segment.
 * `voiceBoundary` starts the next segment afresh unless `onset` said the first
 * sound of a word is already in this one (`desktop_voice_boundary`).
 */
function scriptedVoice() {
  const statuses: Partial<VoiceStatusDto>[] = [];
  const stops: VoiceTranscriptionOutcomeDto[] = [];
  const voiceStart = vi.fn(async () => voiceStatus({ state: "recording", available: true, backend: "remote", speech: false }));
  const voice = voiceControls({
    voiceStart,
    voiceStatus: vi.fn(async () => voiceStart.mock.calls.length === 0
      ? voiceStatus({ available: true, backend: "remote" })
      : voiceStatus({ state: "recording", available: true, backend: "remote", speech: false, ...statuses.shift() })),
    voiceStop: vi.fn(async () => transcription(stops.shift() ?? SILENT)),
  });
  let heardSince = false;
  const voiceBoundary = vi.fn(async () => {
    const kept = heardSince;
    heardSince = false;
    return !kept;
  });
  return {
    voice: { ...voice, voiceBoundary } as VoiceControls,
    onset() {
      heardSince = true;
    },
    say(said: string) {
      statuses.push({ state: "done", speech: true });
      stops.push(heard(said));
    },
    speaking() {
      statuses.push({ speech: true });
    },
  };
}

/** Let the poll run, and whatever it starts settle. */
async function poll() {
  await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
  await flush();
}

/** What `voice::transcribe::NOTHING_HEARD` says, as the crate sends it. */
const SILENT: VoiceTranscriptionOutcomeDto = {
  kind: "silent",
  detail: "only 60 ms of speech inside the loudest 200 ms, where 120 ms is needed — the loudest moment reached 858 against a room at 64, where speech has to reach 192",
  sentence: "I could not make out any words. Say that again; still listening.",
};

const DISPATCH = {
  kind: "dispatch" as const,
  transcript: "show me every agent",
  action: "open_overview",
  invoke: "openOverview",
  params: [],
  sentence: "Opening the agent dashboard.",
};

/** The Planner's pane, open over the dashboard: the view a navigation command leaves. */
const PLANNER_PANE = { kind: "agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", from: "overview" } as const;

const OPEN_SETTINGS_DISPATCH = {
  kind: "dispatch" as const,
  transcript: "open settings",
  action: "open_settings",
  invoke: "openSettings",
  params: [],
  sentence: "Opening settings.",
};

const OUTCOMES: Array<{ name: string; utterance: string; outcome: VoiceResultDto["outcome"] }> = [
  { name: "dispatch", utterance: "show me every agent", outcome: DISPATCH },
  {
    name: "unavailable",
    utterance: "show me every agent",
    outcome: {
      kind: "unavailable",
      transcript: "show me every agent",
      action: "open_overview",
      hint: "the agent overview opens from the daemon",
      sentence: "Not here — the agent overview opens from the daemon.",
    },
  },
  {
    name: "no-match",
    utterance: "what time is it?",
    outcome: { kind: "no_match", transcript: "what time is it?", sentence: "Heard: “what time is it?” — no matching action." },
  },
  {
    name: "unknown-action",
    utterance: "launch the missiles",
    outcome: { kind: "unknown_action", transcript: "launch the missiles", action: "launch_missiles", sentence: "Heard: “launch the missiles” — no matching action." },
  },
  {
    name: "missing-param",
    utterance: "open it",
    outcome: { kind: "param_missing", transcript: "open it", action: "open_agent", param: "agent", sentence: "Heard: “open it” — I could not tell which agent you meant." },
  },
  {
    name: "unresolvable-param",
    utterance: "open the deployer",
    outcome: { kind: "param_unresolved", transcript: "open the deployer", action: "open_agent", param: "agent", spoken: "deployer", sentence: "Heard: “open the deployer” — no agent here matches “deployer”." },
  },
  {
    name: "ambiguous-param",
    utterance: "open the tester",
    outcome: { kind: "param_ambiguous", transcript: "open the tester", action: "open_agent", param: "agent", spoken: "tester", matches: ["tester one", "tester two"], sentence: "Heard: “open the tester” — “tester” matches more than one agent: tester one, tester two." },
  },
  {
    name: "backend-failure",
    utterance: "open the tester",
    outcome: { kind: "resolution_failed", transcript: "open the tester", detail: "no intent backend is configured", sentence: "Heard: “open the tester” — could not work out what to do (no intent backend is configured)." },
  },
  {
    name: "transcription-failure",
    utterance: "use the microphone",
    outcome: { kind: "transcription_failed", detail: "no transcription backend is configured", sentence: "Could not turn that into text (no transcription backend is configured)." },
  },
];

const TRANSCRIPTION_OUTCOMES: Array<{ name: string; outcome: VoiceTranscriptionOutcomeDto }> = [
  { name: "heard", outcome: heard("show me every agent") },
  {
    name: "not-configured",
    outcome: { kind: "not_configured", detail: "voice transcription is off", sentence: "Choose a transcription backend in Settings → Voice to use the microphone." },
  },
  {
    name: "capture-failure",
    outcome: { kind: "failed", detail: "the microphone did not produce audio", sentence: "Could not turn that recording into text (the microphone did not produce audio)." },
  },
  // `silent` is deliberately not here: it renders NOTHING — see "says nothing
  // about a segment with no speech in it".
];

describe("voice control panel", () => {
  beforeEach(() => {
    window.localStorage.clear();
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })));
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  describe("voice prompt controls", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    });

    const commands = [
      { said: "interrupt", action: "interrupt_agent", invoke: "interruptAgent", missing: "interrupt its turn" },
      { said: "clear the prompt", action: "clear_prompt", invoke: "clearAgentPrompt", missing: "clear its prompt" },
      { said: "scratch that", action: "scratch_that", invoke: "scratchLastDictation", missing: "remove dictated words" },
    ] as const;

    function dispatchPrompt(said: string): VoiceResultDto {
      const command = commands.find((entry) => entry.said === said);
      const [action, invoke] = command ? [command.action, command.invoke]
        : said === "typing on" ? ["dictation_on", "startDictation"]
        : said === "typing off" ? ["dictation_off", "stopDictation"]
        : said === "send it" ? ["submit_prompt", "submitAgentPrompt"]
        : ["dictate_to_agent", "dictateToAgent"];
      return result({
        kind: "dispatch", transcript: said, action, invoke,
        params: invoke === "dictateToAgent"
          ? [{ name: "prefix", kind: "spoken_prefix", spoken: "", value: said, label: said }]
          : [],
        // A neutral resolver sentence leaves the panel responsible for reporting
        // whether its terminal operation actually ran, including refusals.
        sentence: "Prompt command pending.",
      }, null, "local");
    }

    async function startPrompt(agentType: AgentTypeId = "codex", overrides: Partial<AgentSession> = {}) {
      const steps: Parameters<typeof sequencedVoice>[0] = [{ outcome: heard("typing on") }];
      const voice = sequencedVoice(steps);
      const resolveVoice = vi.fn(async (said: string) => dispatchPrompt(said));
      const deck = runtime(resolveVoice, voice);
      const snapshot = {
        ...deck.snapshot,
        agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? {
          ...agent, displayName: "Planner", status: "running" as const,
          writeLease: "write" as const, agentType, turn: "working" as const,
          promptKeys: FIXTURE_PROMPT_KEYS[agentType], spawnedAtMs: 100,
          ...overrides,
        } : agent),
      };
      deck.snapshot = snapshot;
      deck.fleet = [snapshot];
      const view = render(<DeckShell runtime={deck} />);
      fireEvent.click(screen.getByRole("row", { name: /Open Planner agent$/ }));
      await turnVoiceOn(voice);
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
      await flush();
      expect(screen.getByRole("button", { name: /stop typing/i })).toBeVisible();
      const write = vi.mocked(deck.sendTerminalInput);
      const target = { deckId: snapshot.connection.deckId!, agentId: "planner", incarnation: undefined };
      const say = async (said: string) => {
        const before = voice.voiceStop.mock.calls.length;
        steps.push({ outcome: heard(said) });
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
        await flush();
        expect(voice.voiceStop).toHaveBeenCalledTimes(before + 1);
      };
      const keyboard = async (data: string) => {
        const input = within(screen.getByTestId("agent-pane-overlay")).getByRole("textbox", { name: "Planner terminal input" });
        if (data === "\r") fireEvent.keyDown(input, { key: "Enter" });
        else fireEvent.input(input, { target: { value: data } });
        await flush();
        expect(write).toHaveBeenLastCalledWith(target, data);
      };
      const updatePlanner = (change: Partial<AgentSession>) => {
        const next = { ...deck.snapshot, agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? { ...agent, ...change } : agent) };
        deck.snapshot = next;
        deck.fleet = [next];
        view.rerender(<DeckShell runtime={{ ...deck }} />);
      };
      const changeDeck = () => {
        const next = {
          ...deck.snapshot,
          connection: { ...deck.snapshot.connection, deckId: "deck-second" },
          agents: deck.snapshot.agents.map((agent) => ({ ...agent, daemonId: "deck-second" })),
        };
        view.rerender(<DeckShell runtime={{ ...deck, snapshot: next, fleet: [next] }} />);
      };
      const setAgents = (agents: AgentSession[]) => {
        const next = { ...deck.snapshot, agents };
        deck.snapshot = next;
        deck.fleet = [next];
        view.rerender(<DeckShell runtime={{ ...deck }} />);
      };
      return { ...view, voice, resolveVoice, write, target, say, keyboard, updatePlanner, changeDeck, setAgents, agents: snapshot.agents };
    }

    function report() { return screen.getByTestId("voice-report"); }
    /** Control writes, including Undo restoration, must carry a send-time guard. */
    function guardedWrite(target: Parameters<DeckRuntimeState["sendTerminalInput"]>[0], data: string) {
      return [target, data, expect.any(Function)];
    }
    /** Wrap the real bridge FIFO and hold only the selected keyboard acknowledgement. */
    async function realInputQueue(target: Parameters<DeckRuntimeState["sendTerminalInput"]>[0], write: ReturnType<typeof vi.mocked<DeckRuntimeState["sendTerminalInput"]>>, heldInput = "k") {
      let release!: () => void;
      terminalInvoke.mockReset();
      terminalInvoke.mockImplementation((command: string, args?: { data?: number[] }) => {
        if (command === "desktop_bootstrap") return Promise.resolve({
          connection: { status: "connected", deckId: target.deckId, deckKind: "local", socketPath: "/tmp/deck.sock", clientProtocolVersion: 6, serverProtocolVersion: 6, clientBuildVersion: "test", daemonBuildVersion: "test", runningAgentCount: 1 },
          agents: [{ id: "planner", paneId: "pane-planner", displayName: "Planner", rows: 32, cols: 120, agentType: "codex", status: "working", toolCount: 0, tab: { kind: "orchestration", name: "test", roleIndex: 0, roleName: "planner", isStartRole: false, displayTitle: "test" } }],
          protocolVersion: 6, source: "daemon",
        });
        if (command === "desktop_terminal_attach") return Promise.resolve({ sessionId: "voice-session", agentId: "planner", generation: 1, reused: false });
        if (command === "desktop_terminal_write" && args?.data?.join(",") === Array.from(heldInput, (char) => char.charCodeAt(0)).join(",")) {
          return new Promise<void>((resolve) => { release = resolve; });
        }
        return Promise.resolve({ ok: true });
      });
      const { TauriDeckBridge } = await import("../lib/bridge");
      const bridge = new TauriDeckBridge();
      await bridge.subscribe(vi.fn(), vi.fn());
      await bridge.connect();
      await bridge.setShownTerminals([target]);
      write.mockImplementation(bridge.sendTerminalInput.bind(bridge));
      return {
        bridge,
        release: async () => {
          expect(release, "keyboard input must hold the real bridge queue").toBeTypeOf("function");
          await act(async () => { release(); });
          await flush();
          await Promise.all(write.mock.results.map((entry) => Promise.resolve(entry.value).catch(() => undefined)));
          await flush();
        },
        delivered: () => terminalInvoke.mock.calls.filter(([command]) => command === "desktop_terminal_write").map(([, args]) => args.data as number[]),
        dispose: async () => { release?.(); await bridge.dispose(); },
      };
    }
    /** Hold one transport acknowledgement so later prompt commands genuinely wait. */
    function holdNextWrite(write: ReturnType<typeof vi.mocked<DeckRuntimeState["sendTerminalInput"]>>) {
      let release!: () => void;
      write.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
      return async () => {
        await act(async () => { release(); });
        await flush();
      };
    }
    function expectNoInterruptByte(write: ReturnType<typeof vi.mocked<DeckRuntimeState["sendTerminalInput"]>>) {
      expect(write.mock.calls.some(([, bytes]) => bytes.includes("\x03")), "Ctrl+C must never be sent").toBe(false);
    }

    /** Scenario: issue each prompt command on an unsupported agent or an old deck. The row names the agent and no terminal write occurs. */
    it.each(commands)("refuses $invoke without promptKeys and names Devin", async (command) => {
      const { say, write } = await startPrompt("devin");
      await say(command.said);
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(`Devin has no voice key to ${command.missing}.`);
    });

    /** Scenario: the daemon reports an unknown agent type without keys. Each refusal uses the pane label to identify the unsupported target. */
    it.each(commands)("refuses $invoke without an agent label using the pane label", async (command) => {
      const { say, write } = await startPrompt("none");
      await say(command.said);
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(`Planner has no voice key to ${command.missing}.`);
    });

    /** Scenario: a prompt command resolves after the user closes its pane. It writes nothing and reports that the context moved on. */
    it.each(commands)("refuses $invoke when its pane closes during resolution", async (command) => {
      const { say, write, resolveVoice } = await startPrompt();
      let release!: (answer: VoiceResultDto) => void;
      resolveVoice.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
      await say(command.said);
      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      await act(async () => { release(dispatchPrompt(command.said)); });
      await flush();
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/nothing (ran|was sent)|say it again/i);
      expect(report()).not.toHaveTextContent("Prompt command pending.");
    });

    /** Scenario: a stop confirmation opens while a prompt command is resolving. The confirmation prevents terminal writes and the row explains the refusal. */
    it.each(commands)("refuses $invoke when a confirmation opens during resolution", async (command) => {
      const { say, write, resolveVoice } = await startPrompt();
      let release!: (answer: VoiceResultDto) => void;
      resolveVoice.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
      await say(command.said);
      fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Close agent", hidden: true }));
      expect(screen.getByRole("alertdialog")).toBeVisible();
      await act(async () => { release(dispatchPrompt(command.said)); });
      await flush();
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/confirmation|typing mode.*changed/i);
      expect(report()).toHaveTextContent(/nothing (ran|was sent)|say it again/i);
    });

    /** Scenario: issue a prompt command after its agent is replaced while resolving. The replacement receives no bytes and the row explains the stale context. */
    it.each(commands)("refuses $invoke when the agent is replaced during resolution", async (command) => {
      const { say, write, resolveVoice, updatePlanner } = await startPrompt();
      let release!: (answer: VoiceResultDto) => void;
      resolveVoice.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
      await say(command.said);
      updatePlanner({ spawnedAtMs: 200 });
      await act(async () => { release(dispatchPrompt(command.said)); });
      await flush();
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/replaced|typing mode.*changed/i);
      expect(report()).toHaveTextContent(/nothing (ran|was sent)|say it again/i);
    });

    /** Scenario: the pane becomes unwritable, changes deck, or leaves typing mode while resolving a prompt command. The stale command writes nothing and reports why it was dropped. */
    it.each(commands.flatMap((command) => ["input blocked", "deck changed", "typing stopped"].map((change) => ({ ...command, change }))))(
      "refuses $invoke after $change during resolution",
      async ({ said, change }) => {
        const { say, write, resolveVoice, updatePlanner, changeDeck } = await startPrompt();
        let release!: (answer: VoiceResultDto) => void;
        resolveVoice.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
        await say(said);
        if (change === "input blocked") updatePlanner({ writeLease: "read" });
        if (change === "deck changed") changeDeck();
        if (change === "typing stopped") fireEvent.click(screen.getByRole("button", { name: /stop typing/i }));
        await act(async () => { release(dispatchPrompt(said)); });
        await flush();
        expect(write).not.toHaveBeenCalled();
        expect(report()).toHaveTextContent(/nothing (ran|was sent)|say it again/i);
        expect(report()).not.toHaveTextContent("Prompt command pending.");
      },
    );

    /** Scenario: interrupt an agent whose turn is idle or unreported. No key is sent and the row says the agent is not working. */
    it.each(["idle", undefined] as const)("refuses interrupt when turn is %s", async (turn) => {
      const { say, write } = await startPrompt("codex", { turn });
      await say("interrupt");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent("Planner is not working on anything.");
    });

    /** Scenario: interrupt each agent with a single verified interrupt step. Exactly that key is written to the visible pane and the row reports success. */
    it.each(["claude_code", "codex", "pi"] as const)("interrupts %s with its verified key", async (agentType) => {
      const { say, write, target } = await startPrompt(agentType);
      await say("interrupt");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS[agentType]!.interrupt[0].bytes)]);
      expectNoInterruptByte(write);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /** Scenario: interrupt OpenCode with its two-step key. The second write waits for the configured pause before the success row appears. */
    it("honours OpenCode's pause between interrupt writes", async () => {
      const { say, write, target } = await startPrompt("open_code");
      const [first, second] = FIXTURE_PROMPT_KEYS.open_code!.interrupt;
      await say("interrupt");
      expect(write.mock.calls).toEqual([guardedWrite(target, first.bytes)]);
      await act(async () => { await vi.advanceTimersByTimeAsync(first.pauseAfterMs - 1); });
      expect(write).toHaveBeenCalledTimes(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      await flush();
      expect(write.mock.calls).toEqual([guardedWrite(target, first.bytes), guardedWrite(target, second.bytes)]);
      expectNoInterruptByte(write);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /** Scenario: repeat interrupt while the same working status persists, both before and after the three-second floor. Neither repeat sends Escape without evidence of a new turn. */
    it("refuses a repeated interrupt until a new turn is evidenced even after three seconds", async () => {
      const { say, write } = await startPrompt();
      await say("interrupt");
      expect(write).toHaveBeenCalledTimes(1);
      write.mockClear();
      await say("interrupt");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/already interrupted|just interrupted|wait|recent|too soon/i);
      await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
      await say("interrupt");
      expect(write, "stale working status must not unlock another Escape").not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/already interrupted|just interrupted|new turn|wait|recent/i);
    });

    /// Scenario: queue interrupt behind a dictated write, then observe the turn finish before that write settles. Releasing the write sends no Escape to the idle editor and reports the stopped interrupt.
    it("refuses queued interrupt when the turn ends before delivery", async () => {
      const { say, write, target, updatePlanner } = await startPrompt();
      const release = holdNextWrite(write);
      await say("draft");
      await say("interrupt");
      expect(write.mock.calls).toEqual([[target, "draft "]]);
      updatePlanner({ turn: "idle" });
      await release();
      expect(write.mock.calls, "idle editor must receive no queued Escape").toEqual([[target, "draft "]]);
      expect(report()).toHaveTextContent(/not working|stopped interrupting|turn.*ended/i);
    });

    /// Scenario: cancel an interrupt or clear while it waits in the real bridge queue, then dictate new words and say send it. The cancelled control delivers no bytes and the later dictation still receives exactly one Enter after settling.
    it.each(["interrupt", "clear the prompt"] as const)("sends later dictation after cancelled real bridge queued %s", async (command) => {
      const { say, write, target, keyboard, updatePlanner } = await startPrompt();
      const queue = await realInputQueue(target, write);
      try {
        await keyboard("k");
        await say(command);
        expect(write.mock.calls).toEqual([[target, "k"], guardedWrite(target, command === "interrupt" ? "\x1b" : "\x15".repeat(32))]);
        if (command === "interrupt") updatePlanner({ turn: "idle" });
        else fireEvent.click(screen.getByRole("button", { name: /stop typing/i }));
        await flush();
        await queue.release();
        expect(queue.delivered(), "cancelled prompt command must deliver no control bytes").toEqual([[107]]);
        if (command === "interrupt") updatePlanner({ turn: "working" });
        else await say("typing on");
        await say("fresh words");
        expect(write).toHaveBeenLastCalledWith(target, "fresh words ");
        await say("send it");
        expect(queue.delivered().filter((bytes) => bytes.length === 1 && bytes[0] === 13), "send must wait for dictation to settle").toHaveLength(0);
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
        await flush();
        expect(queue.delivered(), "cancelled command must not poison the next voice Enter").toEqual([[107], Array.from(new TextEncoder().encode("fresh words ")), [13]]);
      } finally {
        await queue.dispose();
      }
    });

    /// Scenario: dictate words and request send, then type or press keyboard Enter during the settle delay. Voice cancels its Enter with an edited-prompt explanation; without keyboard input it still submits once after the full settle.
    it.each(["keyboard text", "keyboard Enter", "unchanged prompt"] as const)("guards voice send during the settle against %s", async (change) => {
      const { say, write, target, keyboard } = await startPrompt();
      await say("dictated words");
      await say("send it");
      expect(write.mock.calls).toEqual([[target, "dictated words "]]);
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      if (change !== "unchanged prompt") await keyboard(change === "keyboard Enter" ? "\r" : "private later words");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      await flush();
      const enters = write.mock.calls.filter(([, data]) => data === "\r");
      if (change === "unchanged prompt") {
        expect(enters, "unchanged prompt still receives one voice Enter").toEqual([[target, "\r"]]);
      } else {
        expect.soft(enters, "keyboard Enter is the only Enter; keyboard text receives no voice Enter").toEqual(change === "keyboard Enter" ? [[target, "\r"]] : []);
        expect.soft(report()).toHaveTextContent(/(?:cancelled|canceled|stopped|not sent).*prompt.*(?:edited|changed)|prompt.*(?:edited|changed).*(?:cancelled|canceled|not sent)/i);
      }
    });

    /// Scenario: establish a known-empty prompt, dictate two parts and queue clear or interrupt behind the second part's held acknowledgement, then stop typing before any control byte is sent. Re-entering typing mode must allow scratch of the last part and a later clear's Undo must restore the first part, just as without a queued command.
    it.each(["cancelled clear", "cancelled interrupt", "no command"] as const)("preserves scratch history and clear Undo after %s before delivery", async (change) => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("earlier dictated words");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      write.mockClear();
      const release = holdNextWrite(write);
      await say("kept dictated words");
      if (change === "cancelled clear") await say("clear the prompt");
      if (change === "cancelled interrupt") await say("interrupt");
      expect(write.mock.calls).toEqual([[target, "kept dictated words "]]);
      fireEvent.click(screen.getByRole("button", { name: /stop typing/i }));
      await flush();
      await release();
      expect(write.mock.calls, "a command cancelled before delivery sends no control keys").toEqual([[target, "kept dictated words "]]);
      await say("typing on");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      write.mockClear();
      await say("scratch that");
      expect.soft(write.mock.calls, "undelivered command must preserve the last dictated write for scratch").toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("kept dictated words ".length))]);
      expect.soft(report()).toHaveTextContent(/Removed .*kept dictated words.*from Planner's prompt\./);
      write.mockClear();
      await say("clear the prompt");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.clear.bytes.repeat(32))]);
      const undo = screen.queryByRole("button", { name: "Undo" });
      expect.soft(undo, "undelivered command must preserve ownership so a later clear offers Undo").toBeInTheDocument();
      if (undo) {
        write.mockClear();
        fireEvent.click(undo);
        await flush();
        expect(write.mock.calls, "Undo must restore exactly the earlier part left after scratch").toEqual([guardedWrite(target, "earlier dictated words ")]);
        expect(report()).toHaveTextContent("Restored Planner's prompt.");
      }
    });

    /// Scenario: a keyboard write holds the real Tauri bridge queue while the panel requests interrupt or clear. Idle or Stop typing before the keyboard write settles cancels the control at transport dispatch, so no stale Escape or clear bytes reach invoke.
    it.each([
      { said: "interrupt", change: "idle", bytes: "\x1b" },
      { said: "interrupt", change: "Stop typing", bytes: "\x1b" },
      { said: "clear the prompt", change: "Stop typing", bytes: "\x15".repeat(32) },
    ])("cancels real bridge queued $said after $change", async ({ said, change, bytes }) => {
      const { say, write, target, keyboard, updatePlanner } = await startPrompt();
      let release!: () => void;
      terminalInvoke.mockReset();
      terminalInvoke.mockImplementation((command: string, args?: { data?: number[] }) => {
        if (command === "desktop_bootstrap") return Promise.resolve({
          connection: { status: "connected", deckId: target.deckId, deckKind: "local", socketPath: "/tmp/deck.sock", clientProtocolVersion: 6, serverProtocolVersion: 6, clientBuildVersion: "test", daemonBuildVersion: "test", runningAgentCount: 1 },
          agents: [{ id: "planner", paneId: "pane-planner", displayName: "Planner", rows: 32, cols: 120, agentType: "codex", status: "working", toolCount: 0, tab: { kind: "orchestration", name: "test", roleIndex: 0, roleName: "planner", isStartRole: false, displayTitle: "test" } }],
          protocolVersion: 6, source: "daemon",
        });
        if (command === "desktop_terminal_attach") return Promise.resolve({ sessionId: "voice-session", agentId: "planner", generation: 1, reused: false });
        if (command === "desktop_terminal_write" && args?.data?.[0] === 107) return new Promise<void>((resolve) => { release = resolve; });
        return Promise.resolve({ ok: true });
      });
      const { TauriDeckBridge } = await import("../lib/bridge");
      const bridge = new TauriDeckBridge();
      await bridge.subscribe(vi.fn(), vi.fn());
      await bridge.connect();
      await bridge.setShownTerminals([target]);
      // A spy wraps the REAL input queue; it never substitutes a fake writer.
      write.mockImplementation(bridge.sendTerminalInput.bind(bridge));
      try {
        await keyboard("k");
        expect(release, "keyboard input must hold the real bridge queue").toBeTypeOf("function");
        await say(said);
        expect(write.mock.calls.some(([, data]) => data === bytes), "control must enter the bridge queue before cancellation").toBe(true);
        expect(terminalInvoke.mock.calls.filter(([command]) => command === "desktop_terminal_write")).toHaveLength(1);
        if (change === "idle") updatePlanner({ turn: "idle" });
        else fireEvent.click(screen.getByRole("button", { name: /stop typing/i }));
        await flush();
        await act(async () => { release(); });
        await flush();
        await Promise.all(write.mock.results.map((entry) => Promise.resolve(entry.value).catch(() => undefined)));
        await flush();
        const delivered = terminalInvoke.mock.calls.filter(([command]) => command === "desktop_terminal_write").map(([, args]) => args.data);
        expect(delivered, "stale control must never reach Tauri invoke after idle or Stop typing").toEqual([[107]]);
      } finally {
        release?.();
        await bridge.dispose();
      }
    });

    /// Scenario: keyboard input holds the real bridge queue while interrupt is armed, then the desktop observes idle followed by fresh work before dispatch. The obsolete Escape is cancelled with a new-work explanation, and a later interrupt is evaluated fresh.
    it("cancels real bridge queued interrupt across an observed new turn", async () => {
      const { say, write, target, keyboard, updatePlanner } = await startPrompt();
      const queue = await realInputQueue(target, write);
      try {
        await keyboard("k");
        await say("interrupt");
        expect(write.mock.calls).toEqual([[target, "k"], guardedWrite(target, "\x1b")]);
        expect(queue.delivered()).toEqual([[107]]);
        updatePlanner({ turn: "idle" });
        await flush();
        updatePlanner({ turn: "working" });
        await flush();
        await queue.release();
        expect(queue.delivered(), "first Escape armed for an obsolete turn must never reach invoke").toEqual([[107]]);
        expect(report()).toHaveTextContent(/started.*(new|something)|new.*(turn|work).*before/i);
        await act(async () => { await vi.advanceTimersByTimeAsync(3_001); });
        await say("interrupt");
        expect(queue.delivered(), "cancelled interrupt must restore the prior latch so a fresh request can run").toEqual([[107], [27]]);
        expect(write.mock.calls).toEqual([[target, "k"], guardedWrite(target, "\x1b"), guardedWrite(target, "\x1b")]);
        expect(report()).toHaveTextContent("Interrupted Planner.");
      } finally {
        await queue.dispose();
      }
    });

    /// Scenario: keyboard input holds the real bridge queue while interrupt is armed, then the agent's daemon status goes working → waiting → working before dispatch (issue #1757). Waiting ends the turn, so the obsolete Escape is cancelled as it is across idle, never delivered into the next turn.
    it("cancels real bridge queued interrupt across a Waiting stop between turns", async () => {
      const { say, write, target, keyboard, updatePlanner } = await startPrompt();
      const queue = await realInputQueue(target, write);
      try {
        await keyboard("k");
        await say("interrupt");
        expect(write.mock.calls).toEqual([[target, "k"], guardedWrite(target, "\x1b")]);
        // The turn each daemon status word gives the pane, as the bridge projects it.
        updatePlanner({ status: "waiting", turn: agentTurn("waiting") });
        await flush();
        updatePlanner({ status: "running", turn: agentTurn("working") });
        await flush();
        await queue.release();
        expect(queue.delivered(), "an Escape armed before the Waiting stop must never reach the next turn").toEqual([[107]]);
        expect(report()).toHaveTextContent(/started.*(new|something)|new.*(turn|work).*before/i);
      } finally {
        await queue.dispose();
      }
    });

    /// Scenario: OpenCode stops working during the pause after the first Escape. The second Escape is cancelled and the outcome row says the interrupt stopped.
    it("stops OpenCode interrupt when the turn ends between steps", async () => {
      const { say, write, target, updatePlanner } = await startPrompt("open_code");
      await say("interrupt");
      expect(write.mock.calls).toEqual([guardedWrite(target, "\x1b")]);
      updatePlanner({ turn: "idle" });
      await act(async () => { await vi.advanceTimersByTimeAsync(FIXTURE_PROMPT_KEYS.open_code!.interrupt[0].pauseAfterMs); });
      await flush();
      expect(write.mock.calls, "second Escape must not reach an idle editor").toEqual([guardedWrite(target, "\x1b")]);
      expect(report()).toHaveTextContent(/not working|stopped interrupting|turn.*ended/i);
    });

    /// Scenario: keep the first interrupt queued or awaiting delivery longer than three seconds, then ask again. The second request is refused immediately and settling transport results in only one Escape.
    it.each(["queued", "in flight"] as const)("reserves interrupt while the first is %s beyond three seconds", async (stage) => {
      const { say, write, target } = await startPrompt();
      const release = holdNextWrite(write);
      if (stage === "queued") await say("draft");
      await say("interrupt");
      const before = [...write.mock.calls];
      await act(async () => { await vi.advanceTimersByTimeAsync(3_001); });
      await say("interrupt");
      expect(write.mock.calls).toEqual(before);
      const refusal = report().textContent;
      await release();
      expect(write.mock.calls.filter(([, bytes]) => bytes === "\x1b"), "pending interrupt must reserve the pane against a second Escape").toEqual([guardedWrite(target, "\x1b")]);
      expect(refusal, "second request must be refused while first remains pending").toMatch(/pending|in flight|already|wait|still interrupting/i);
    });

    /// Scenario: interrupt, then observe a new turn through a voice send, keyboard Enter, or idle-to-working transition. A repeat is still refused before three seconds and accepted after that floor.
    it.each(["voice send", "keyboard Enter", "idle then working"] as const)("allows another interrupt after new-turn evidence from %s and the floor", async (evidence) => {
      const { say, write, keyboard, updatePlanner } = await startPrompt();
      await say("interrupt");
      if (evidence === "voice send") {
        await say("send it");
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
        expect(write.mock.calls.some(([, bytes]) => bytes === "\r")).toBe(true);
      } else if (evidence === "keyboard Enter") await keyboard("\r");
      else {
        updatePlanner({ turn: "idle" });
        await flush();
        updatePlanner({ turn: "working" });
        await flush();
      }
      write.mockClear();
      await say("interrupt");
      expect(write, "new-turn evidence must not remove the three-second floor").not.toHaveBeenCalled();
      await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
      await say("interrupt");
      expect(write).toHaveBeenCalledTimes(1);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /// Scenario: interrupt Planner and observe idle followed by fresh work to release the latch, then close its pane while it disappears and returns as the same incarnation. A repeat interrupt sends nothing before the three-second floor expires and succeeds afterward.
    it("preserves the interrupt repeat floor across same-incarnation fleet disappearance", async () => {
      const { say, write, target, updatePlanner, setAgents, agents } = await startPrompt();
      await say("interrupt");
      const deliveredAt = Date.now();
      expect(write.mock.calls).toEqual([guardedWrite(target, "\x1b")]);
      expect(report()).toHaveTextContent("Interrupted Planner.");

      updatePlanner({ turn: "idle" });
      await flush();
      updatePlanner({ turn: "working" });
      await flush();
      write.mockClear();
      await say("interrupt");
      expect(write, "new-turn evidence must leave the repeat floor active before retirement").not.toHaveBeenCalled();
      expect(report()).toHaveTextContent("Planner was just interrupted — wait a moment before interrupting it again.");

      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      setAgents(agents.filter((agent) => agent.id !== "planner"));
      await flush();
      expect(screen.queryByRole("row", { name: /Open Planner agent$/ })).not.toBeInTheDocument();
      setAgents(agents);
      await flush();
      fireEvent.click(screen.getByRole("row", { name: /Open Planner agent$/ }));
      await say("typing on");
      expect(screen.getByRole("button", { name: /stop typing/i })).toBeVisible();
      await say("interrupt");
      expect(Date.now() - deliveredAt, "the returned incarnation must still be inside the repeat floor").toBeLessThan(VOICE_INTERRUPT_REPEAT_MS);
      expect(write.mock.calls, `fleet disappearance must not admit an early Escape; row: ${report().textContent}`).toEqual([]);
      expect(report()).toHaveTextContent("Planner was just interrupted — wait a moment before interrupting it again.");

      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_INTERRUPT_REPEAT_MS - (Date.now() - deliveredAt)); });
      await say("interrupt");
      expect(write.mock.calls, "the released latch must allow Escape once the repeat floor expires").toEqual([guardedWrite(target, "\x1b")]);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /// Scenario: idle or keyboard Enter is observed while the first Escape acknowledgement is held. That new-turn evidence survives delivery, while the three-second floor still starts when the held Escape settles.
    it.each(["idle then working", "keyboard Enter"] as const)("keeps new-turn evidence during the first interrupt write from %s", async (evidence) => {
      const { say, write, keyboard, updatePlanner } = await startPrompt();
      const release = holdNextWrite(write);
      await say("interrupt");
      expect(write).toHaveBeenCalledTimes(1);
      if (evidence === "keyboard Enter") await keyboard("\r");
      else {
        updatePlanner({ turn: "idle" });
        await flush();
      }
      await act(async () => { await vi.advanceTimersByTimeAsync(3_001); });
      await release();
      if (evidence === "idle then working") {
        updatePlanner({ turn: "working" });
        await flush();
      }
      write.mockClear();
      await say("interrupt");
      expect(write, "evidence must not bypass the floor measured from delivery").not.toHaveBeenCalled();
      await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
      await say("interrupt");
      expect(write, "new-turn evidence seen before acknowledgement must unlock the next interrupt").toHaveBeenCalledTimes(1);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /// Scenario: an old incarnation has a never-settling dictated write and a clear queued behind it. After replacement and re-entering typing mode, the new incarnation can interrupt without inheriting the old line or its pending-command reservation.
    it("runs a prompt command on a replacement despite a never-settling old incarnation write", async () => {
      const { say, write, target, updatePlanner } = await startPrompt();
      write.mockImplementationOnce(() => new Promise<void>(() => undefined));
      await say("old incarnation draft");
      await say("clear the prompt");
      expect(write.mock.calls).toEqual([[target, "old incarnation draft "]]);
      updatePlanner({ spawnedAtMs: 200, turn: "working" });
      await flush();
      await say("typing on");
      expect(screen.getByRole("button", { name: /stop typing/i })).toBeVisible();
      await say("interrupt");
      expect(write.mock.calls.map(([, data]) => data), "replacement must have a fresh command line and reservation").toEqual(["old incarnation draft ", "\x1b"]);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /// Scenario: repeatedly replace an incarnation with a stalled dictated write and a queued clear. The final incarnation starts with a fresh history, can scratch its short new dictation, and releasing retired writes never delivers their queued clears.
    it("starts fresh scratch history after repeatedly replacing stalled incarnations", async () => {
      const { say, write, target, updatePlanner } = await startPrompt();
      const releases: Array<() => void> = [];
      try {
        for (let incarnation = 0; incarnation < 12; incarnation += 1) {
          write.mockImplementationOnce(() => new Promise<void>((resolve) => { releases.push(resolve); }));
          await say(`retired draft ${incarnation}`);
          await say("clear the prompt");
          updatePlanner({ spawnedAtMs: 200 + incarnation, turn: "working" });
          await flush();
          await say("typing on");
        }
        write.mockClear();
        await say("fresh words");
        expect(write.mock.calls).toEqual([[target, "fresh words "]]);
        write.mockClear();
        await say("scratch that");
        expect(write.mock.calls, `retired pending histories must not contaminate the fresh incarnation; row: ${report().textContent}`).toEqual([
          guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("fresh words ".length)),
        ]);
        expect(report()).toHaveTextContent(/Removed .*from Planner's prompt\./);
      } finally {
        await act(async () => { releases.forEach((release) => release()); });
        await flush();
        expect(write.mock.calls.some(([, data]) => data.includes("\x15")), "retiring an index must not authorize a late clear from an old incarnation").toBe(false);
      }
    });

    /// Scenario: create and retire twelve distinct panes after each receives an oversized keyboard draft. Recreating the last pane as a new incarnation must allow scratch of its fresh short dictation instead of inheriting the retired pane's burst history.
    it("starts fresh scratch history after creating and removing many distinct panes", async () => {
      const { say, write, target, setAgents, agents } = await startPrompt();
      const planner = agents.find((agent) => agent.id === "planner")!;
      const others = agents.filter((agent) => agent.id !== "planner");
      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      setAgents(others);
      await flush();
      for (let index = 0; index < 12; index += 1) {
        const pane = { ...planner, id: `retired-${index}`, paneId: `pane-retired-${index}`, spawnedAtMs: 200 + index };
        setAgents([...others, pane]);
        await flush();
        fireEvent.click(screen.getByRole("row", { name: /Open Planner agent$/ }));
        await say("typing on");
        const input = within(screen.getByTestId("agent-pane-overlay")).getByRole("textbox", { name: "Planner terminal input" });
        fireEvent.input(input, { target: { value: "a".repeat(1_000) } });
        await flush();
        expect(write).toHaveBeenLastCalledWith({ ...target, agentId: pane.id }, "a".repeat(1_000));
        fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
        setAgents(others);
        await flush();
      }
      const fresh = { ...planner, id: "retired-11", paneId: "pane-retired-11", spawnedAtMs: 1_000 };
      setAgents([...others, fresh]);
      await flush();
      fireEvent.click(screen.getByRole("row", { name: /Open Planner agent$/ }));
      await say("typing on");
      await say("fresh words");
      expect(write).toHaveBeenLastCalledWith({ ...target, agentId: fresh.id }, "fresh words ");
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls, `removed pane history must not contaminate a recreated pane; row: ${report().textContent}`).toEqual([
        guardedWrite({ ...target, agentId: fresh.id }, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("fresh words ".length)),
      ]);
      expect(report()).toHaveTextContent(/Removed .*from Planner's prompt\./);
      // Twelve complete pane lifecycles exceeded the suite's 30s ceiling under
      // concurrent worker load; retain the full scenario with a bounded budget.
    }, 90_000);

    /// Scenario: queue interrupt for a turn that ends without receiving Escape, then observe fresh work. The cancelled request creates no delivery timestamp and the new interrupt can run immediately.
    it("does not stamp the interrupt repeat floor until Escape is delivered", async () => {
      const { say, write, target, updatePlanner } = await startPrompt();
      const release = holdNextWrite(write);
      await say("draft");
      await say("interrupt");
      updatePlanner({ turn: "idle" });
      await release();
      expect(write.mock.calls).toEqual([[target, "draft "]]);
      updatePlanner({ turn: "working" });
      await flush();
      await say("interrupt");
      expect(write.mock.calls).toEqual([[target, "draft "], guardedWrite(target, "\x1b")]);
      expect(report()).toHaveTextContent("Interrupted Planner.");
    });

    /** Scenario: clear each per-line editor's prompt. Thirty-two verified clear presses reach the pane and the outcome row names the cleared prompt. */
    it.each(["codex", "open_code", "pi"] as const)("clears %s with thirty-two per-line presses", async (agentType) => {
      const { say, write, target } = await startPrompt(agentType);
      await say("clear the prompt");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS[agentType]!.clear.bytes.repeat(32))]);
      expectNoInterruptByte(write);
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
    });

    /** Scenario: clear Claude Code's wrapped editor in bounded writes. The next write waits for the deck-provided pause, and the outcome row confirms completion after both writes. */
    it("clears wrapped rows in writes no larger than maxPressesPerWrite", async () => {
      const { say, write, target } = await startPrompt("claude_code");
      const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
      const pauseBetweenWritesMs = (keys as typeof keys & { pauseBetweenWritesMs?: number }).pauseBetweenWritesMs;
      await say("clear the prompt");
      const chunk = keys.bytes.repeat(keys.maxPressesPerWrite!);
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
      expect(pauseBetweenWritesMs, "Claude's fixture must provide the pause between clear writes").toBeGreaterThan(0);
      await act(async () => { await vi.advanceTimersByTimeAsync(pauseBetweenWritesMs! - 1); });
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk), guardedWrite(target, chunk)]);
      expectNoInterruptByte(write);
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
    });

    /// Scenario: Claude's first clear batch goes out with its acknowledgement held, then keyboard input edits the draft and send it waits behind the clear. Releasing the batch stops the remaining clear and drops the queued Enter with a failed-write explanation.
    it("drops queued send after a partially delivered Claude clear is stopped by keyboard input", async () => {
      const { say, write, target, keyboard } = await startPrompt("claude_code");
      await say("old voice draft");
      write.mockClear();
      const release = holdNextWrite(write);
      await say("clear the prompt");
      const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
      const chunk = keys.bytes.repeat(keys.maxPressesPerWrite!);
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
      await keyboard("private input during clear");
      await say("send it");
      expect(write.mock.calls, "send must wait behind the in-flight clear").toEqual([guardedWrite(target, chunk), [target, "private input during clear"]]);
      await release();
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs! + VOICE_SUBMIT_SETTLE_MS); });
      await flush();
      expect.soft(write.mock.calls, "a partially delivered clear must block the queued Enter").toEqual([guardedWrite(target, chunk), [target, "private input during clear"]]);
      expect.soft(report()).toHaveTextContent(/(?:send|Enter).*(?:dropped|cancelled|canceled|not sent|skipped)|(?:dropped|cancelled|canceled|skipped).*(?:send|Enter)/i);
      expect.soft(report()).toHaveTextContent(/clear|write/i);
    });

    /// Scenario: stop typing by speech, the Stop typing button, or Voice off during Claude's clear pause. No further clear key is written after the user ends typing mode.
    it.each(["typing off", "Stop typing", "Voice off"] as const)("cancels paced clear after %s", async (stop) => {
      const { say, write, target } = await startPrompt("claude_code");
      await say("clear the prompt");
      const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
      const chunk = keys.bytes.repeat(keys.maxPressesPerWrite!);
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
      if (stop === "typing off") await say(stop);
      else fireEvent.click(stop === "Stop typing" ? screen.getByRole("button", { name: /stop typing/i }) : voiceButton());
      await flush();
      expect(screen.queryByRole("button", { name: /stop typing/i })).not.toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs!); });
      await flush();
      expect(write.mock.calls, "stopped typing mode must cancel the second clear write").toEqual([guardedWrite(target, chunk)]);
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
    });

    /// Scenario: queue interrupt behind an outstanding dictated write, then stop typing by speech, button, or Voice off. Settling the earlier write sends no interrupt key.
    it.each(["typing off", "Stop typing", "Voice off"] as const)("cancels queued interrupt after %s", async (stop) => {
      const { say, write, target } = await startPrompt();
      const release = holdNextWrite(write);
      await say("draft");
      await say("interrupt");
      expect(write.mock.calls).toEqual([[target, "draft "]]);
      if (stop === "typing off") await say(stop);
      else fireEvent.click(stop === "Stop typing" ? screen.getByRole("button", { name: /stop typing/i }) : voiceButton());
      await flush();
      expect(screen.queryByRole("button", { name: /stop typing/i })).not.toBeInTheDocument();
      await release();
      expect(write.mock.calls, "queued interrupt must die with typing mode").toEqual([[target, "draft "]]);
    });

    /// Scenario: clear waits behind a dictated write and another prompt command is requested for the same pane. The extra command is refused immediately rather than accumulating more pending work.
    it.each(commands)("bounds the pending prompt queue when $invoke follows a queued clear", async (command) => {
      const { say, write, target } = await startPrompt();
      const release = holdNextWrite(write);
      await say("draft");
      await say("clear the prompt");
      await say(command.said);
      expect(write.mock.calls).toEqual([[target, "draft "]]);
      const refusal = report().textContent;
      await release();
      expect(write.mock.calls.slice(1), "only the original clear may leave the queue").toHaveLength(1);
      expect(write.mock.calls[1][1]).toMatch(/^\x15+$/);
      expect(refusal).toMatch(command.invoke === "scratchLastDictation" ? /pending|already|wait|in progress|busy|nothing to scratch/i : /pending|already|wait|in progress|busy/i);
    });

    /// Scenario: dictate a write, then hold a focus report in the real bridge FIFO and queue scratch behind it. Stop typing before its DELs reach the daemon; after the focus report settles, typing on and scratch must still remove exactly that undelivered scratch's dictated write.
    it("preserves dictation after queued scratch is cancelled by the bridge before delivery", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      const queue = await realInputQueue(target, write, "\x1b[O");
      const text = "kept dictated words ";
      const deletes = FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat(text.length);
      try {
        await say("kept dictated words");
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
        await keyboard("\x1b[O");
        await say("scratch that");
        expect(write.mock.calls).toEqual([[target, text], [target, "\x1b[O"], guardedWrite(target, deletes)]);
        expect(queue.delivered().some((bytes) => bytes.includes(127)), "scratch must still be queued at the bridge").toBe(false);
        await say("typing off");
        await queue.release();
        expect(queue.delivered().some((bytes) => bytes.includes(127)), "cancelled scratch must deliver no DEL").toBe(false);
        await say("typing on");
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
        write.mockClear();
        await say("scratch that");
        expect.soft(write.mock.calls, "undelivered scratch must retain its dictated write for a later scratch").toEqual([guardedWrite(target, deletes)]);
        expect.soft(queue.delivered().filter((bytes) => bytes.includes(127)), "only the retried scratch may deliver DELs").toEqual([Array.from(deletes, (char) => char.charCodeAt(0))]);
        expect.soft(report()).toHaveTextContent(/Removed .*kept dictated words.*from Planner's prompt\./);
      } finally {
        await queue.dispose();
      }
    });

    /// Scenario: open an Antigravity agent, whose served delete key is one press per write 20 ms apart, dictate a short phrase and say "scratch that". Each delete goes out in a write of its own, one per dictated character, and the report says the words were removed.
    it("paces scratch deletes one per write for an agent served a per-write cap (PRD #211)", async () => {
      const { say, write, target, keyboard } = await startPrompt("antigravity");
      const keys = FIXTURE_PROMPT_KEYS.antigravity!.deleteChar;
      expect(keys.maxPressesPerWrite).toBe(1);
      await keyboard("\r");
      await say("agy words");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      write.mockClear();
      await say("scratch that");
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs! * "agy words ".length * 2); });
      await flush();
      expect(write.mock.calls).toEqual(Array.from("agy words ", () => guardedWrite(target, keys.bytes)));
      expect(report()).toHaveTextContent(/Removed .*agy words.*from Planner's prompt\./);
    });

    /// Scenario: open an Antigravity agent, dictate a phrase and say "scratch that", then type by hand after the first paced delete has gone out. The remaining deletes are not sent, the report says removing stopped partway, and a second "scratch that" has nothing left to remove.
    it("stops paced scratch deletes when the prompt changes partway and forgets the prompt (PRD #211)", async () => {
      const { say, write, target, keyboard } = await startPrompt("antigravity");
      const keys = FIXTURE_PROMPT_KEYS.antigravity!.deleteChar;
      await keyboard("\r");
      await say("agy words");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, keys.bytes)]);
      await keyboard("x");
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs! * 20); });
      await flush();
      expect(write.mock.calls.filter(([, data]) => data === keys.bytes), "no delete after the keyboard edit").toHaveLength(1);
      expect(report()).toHaveTextContent(/Stopped removing .*agy words.* partway/);
      write.mockClear();
      await say("scratch that");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/Nothing to scratch/);
    });

    /// Scenario: scratch waits behind an unfinished voice write while the user types a private draft by hand. Releasing the write leaves the keyboard text intact, sends no deletion bytes, and reports refusal.
    it("refuses queued scratch after keyboard input changes the prompt revision", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      const release = holdNextWrite(write);
      await say("voice tail");
      await say("scratch that");
      expect(write.mock.calls).toEqual([[target, "voice tail "]]);
      await keyboard("private keyboard draft");
      await release();
      expect(write.mock.calls, "scratch must not delete the keyboard draft").toEqual([[target, "voice tail "], [target, "private keyboard draft"]]);
      expect(screen.getByRole("textbox", { name: "Planner terminal input" })).toHaveValue("private keyboard draft");
      expect(report()).toHaveTextContent(/nothing.*(removed|scratch)|changed|keyboard|cannot|can't/i);
    });

    /// Scenario: a queued command holds two or three dictations apart in time but releases them together after a private prefix. Scratch refuses the entire over-limit burst, even when its last two writes fit the limit, without sending deletion bytes into the prefix.
    it.each([
      { name: "two writes totaling 801 characters", lengths: [400, 399] },
      { name: "three writes totaling 900 characters", lengths: [299, 299, 299] },
    ])("guards scratch against dictated writes released together after a queued command ($name)", async ({ lengths }) => {
      const { say, write, target, keyboard } = await startPrompt();
      const release = holdNextWrite(write);
      await say("barrier draft");
      await say("interrupt");
      await keyboard("private prefix");
      const texts = lengths.map((length, index) => String.fromCharCode(97 + index).repeat(length));
      for (const text of texts) {
        await say(text);
        await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      }
      expect(write).toHaveBeenCalledTimes(2);
      await release();
      expect(write.mock.calls.slice(2)).toEqual([guardedWrite(target, "\x1b"), ...texts.map((text) => [target, `${text} `])]);
      write.mockClear();
      await say("scratch that");
      expect(write, "coalesced burst must not be scratched into a private prefix").not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/cannot|can't/i);
      expect(report()).toHaveTextContent(/safely|safe|collapsed|paste|together/i);
    });

    /// Scenario: type a private keyboard prefix and dictate an 800-character tail before or exactly at the settle boundary. Scratch refuses the oversized shared burst, but removes only the voice tail when the writes were separated by a full settle.
    it.each([VOICE_STATUS_POLL_MS, VOICE_SUBMIT_SETTLE_MS - 1, VOICE_SUBMIT_SETTLE_MS])("guards scratch after a keyboard prefix with a %i ms landing gap", async (gap) => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("private prefix");
      const keyboardAt = Date.now();
      await act(async () => { await vi.advanceTimersByTimeAsync(gap - VOICE_STATUS_POLL_MS); });
      await say("a".repeat(799));
      expect(Date.now() - keyboardAt).toBe(gap);
      expect(write.mock.calls).toEqual([[target, "private prefix"], [target, `${"a".repeat(799)} `]]);
      write.mockClear();
      await say("scratch that");
      if (gap < VOICE_SUBMIT_SETTLE_MS) {
        expect(write, "keyboard prefix plus voice tail exceeds the literal burst limit").not.toHaveBeenCalled();
        expect(report()).toHaveTextContent(/cannot|can't/i);
        expect(report()).toHaveTextContent(/safe|collapsed|paste|together/i);
      } else {
        expect(write).toHaveBeenCalledWith(...guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat(800)));
        expect(report()).toHaveTextContent(/Removed/);
      }
      expect(screen.getByRole("textbox", { name: "Planner terminal input" })).toHaveValue("private prefix");
    });

    /** Scenario: dictate two writes and scratch twice. Each scratch deletes only its last write, including the trailing space, and names the removed words in the row. */
    it("scratches the last write including its trailing space then the previous write", async () => {
      const { say, write, target } = await startPrompt();
      await say("first sentence");
      await say("second sentence");
      expect(write.mock.calls).toEqual([[target, "first sentence "], [target, "second sentence "]]);
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("second sentence ".length))]);
      expect(report()).toHaveTextContent(/Removed ["“]second sentence ?["”] from Planner's prompt\./);
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("first sentence ".length))]);
      expect(report()).toHaveTextContent(/Removed ["“]first sentence ?["”] from Planner's prompt\./);
      expectNoInterruptByte(write);
      write.mockClear();
      await say("scratch that");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/Nothing to scratch.*\S/i);
    });

    /** Scenario: scratch before any dictation has been written. No bytes reach the pane and the outcome row says there is nothing to remove. */
    it("refuses scratch with empty dictation history", async () => {
      const { say, write } = await startPrompt();
      await say("scratch that");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/Nothing to scratch.*\S/i);
    });

    /** Scenario: change the prompt after dictation through each input path. Scratch refuses to delete text whose position is no longer known. */
    it.each(["keyboard input", "keyboard send", "voice send", "clear", "interrupt", "agent replaced"])(
      "refuses scratch after %s",
      async (change) => {
        const { say, write, keyboard, updatePlanner } = await startPrompt();
        await say("keep these words");
        expect(write).toHaveBeenLastCalledWith(expect.anything(), "keep these words ");
        if (change === "keyboard input") await keyboard("typed by hand");
        if (change === "keyboard send") await keyboard("\r");
        if (change === "voice send") await say("send it");
        if (change === "clear") await say("clear the prompt");
        if (change === "interrupt") await say("interrupt");
        if (change === "agent replaced") {
          updatePlanner({ spawnedAtMs: 200 });
          await flush();
          await say("typing on");
        }
        write.mockClear();
        await say("scratch that");
        expect(write).not.toHaveBeenCalled();
        expect(report()).toHaveTextContent(/Nothing to scratch.*\S/i);
      },
    );

    /** Scenario: scratch a write whose editor may have collapsed it or whose characters require ambiguous deletion counts. Refuse and explain without sending any deletion key. */
    it.each([
      { name: "over the 800 floor despite Codex's 1000 limit", said: "a".repeat(800), limit: undefined },
      { name: "over a lower agent limit", said: "a".repeat(10), limit: 10 },
      { name: "a combining mark", said: "cafe\u0301", limit: undefined },
      { name: "an astral character", said: "hello \u{1f600}", limit: undefined },
    ])("refuses scratch of $name", async ({ said, limit }) => {
      const keys = structuredClone(FIXTURE_PROMPT_KEYS.codex!);
      if (limit !== undefined) keys.deleteChar.maxLiteralWriteChars = limit;
      const { say, write, target } = await startPrompt("codex", { promptKeys: keys });
      await say(said);
      expect(write).toHaveBeenLastCalledWith(target, `${said} `);
      write.mockClear();
      await say("scratch that");
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/scratch|remove/i);
      expect(report()).toHaveTextContent(/cannot|can't|too long|safely|unsafe|collapsed/i);
    });

    /// Scenario: queue an oversized keyboard prefix, 255 small keyboard writes and a short dictated tail behind a held real bridge write, overflowing the 256-entry history. A delayed drain must not certify that truncated burst as safe to scratch or invoke any deletion bytes.
    it("refuses scratch after real bridge delayed drain evicts an unresolved oversized prefix", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      const queue = await realInputQueue(target, write);
      try {
        await keyboard("k");
        await keyboard("a".repeat(1_000));
        for (let index = 0; index < 255; index += 1) await keyboard("q");
        await say("b".repeat(299));
        expect(write.mock.calls).toHaveLength(258);
        expect(queue.delivered(), "all subsequent writes must still be queued behind the held predecessor").toEqual([[107]]);
        await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
        await queue.release();
        expect(queue.delivered()).toHaveLength(258);
        expect(queue.delivered().at(-1)).toEqual(Array.from(new TextEncoder().encode(`${"b".repeat(299)} `)));
        write.mockClear();
        await say("scratch that");
        expect(queue.delivered().filter((data) => data.includes(127)).map((data) => data.length), "evicted unresolved oversized prefix must prevent any DEL invoke").toEqual([]);
        expect(write, "truncated burst must refuse scratch before accepting a guarded deletion").not.toHaveBeenCalled();
        expect(report()).toHaveTextContent(/cannot|can't/i);
        expect(report()).toHaveTextContent(/safe|paste|together|arrived/i);
      } finally {
        await queue.dispose();
      }
    });

    /** Scenario: a write exactly at the eight-hundred-character floor still has a literal deletion count. Scratch accepts it including the final space. */
    it("allows scratch at the 800-character boundary including the trailing space", async () => {
      const { say, write, target } = await startPrompt();
      await say("a".repeat(799));
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat(800))]);
      expect(report()).toHaveTextContent(/Removed .*from Planner's prompt\./);
    });

    /** Scenario: scratch a short literal voice write in every supported editor. The pane receives its own verified delete-character key for each character including the trailing space. */
    it.each(["claude_code", "codex", "open_code", "pi"] as const)("scratches %s with its verified deletion key", async (agentType) => {
      const { say, write, target } = await startPrompt(agentType);
      await say("a short write");
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS[agentType]!.deleteChar.bytes.repeat("a short write ".length))]);
      expectNoInterruptByte(write);
      expect(report()).toHaveTextContent(/Removed ["“]a short write ?["”] from Planner's prompt\./);
    });

    /** Scenario: scratch a write exactly at a lower deck-provided literal limit. Counting the trailing space allows the boundary without relaxing that limit. */
    it("allows scratch exactly at a lower maxLiteralWriteChars", async () => {
      const keys = structuredClone(FIXTURE_PROMPT_KEYS.codex!);
      keys.deleteChar.maxLiteralWriteChars = 10;
      const { say, write, target } = await startPrompt("codex", { promptKeys: keys });
      await say("a".repeat(9));
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, keys.deleteChar.bytes.repeat(10))]);
    });

    /// Scenario: scratch two voice writes that together exceed the literal limit when they landed just before or exactly at the settle boundary, and a pair within the limit. Only the too-close, oversized pair is refused with an explanation and no deletion bytes.
    it.each([
      { name: "the 800-character floor", agentType: "codex" as const, servedLimit: 1000 },
      { name: "a lower deck limit", agentType: "claude_code" as const, servedLimit: 10 },
      { name: "no deck limit", agentType: "claude_code" as const, servedLimit: undefined },
    ].flatMap((limit) => [
      { ...limit, timing: "within settle and over limit", gap: VOICE_SUBMIT_SETTLE_MS - 1, over: true, refused: true },
      { ...limit, timing: "at settle and over limit", gap: VOICE_SUBMIT_SETTLE_MS, over: true, refused: false },
      { ...limit, timing: "within settle and at limit", gap: VOICE_SUBMIT_SETTLE_MS - 1, over: false, refused: false },
    ]))("guards scratch against paste collapse: $timing ($name)", async ({ agentType, servedLimit, gap, over, refused }) => {
      const keys = structuredClone(FIXTURE_PROMPT_KEYS[agentType]!);
      keys.deleteChar.maxLiteralWriteChars = servedLimit;
      const limit = Math.min(800, servedLimit ?? 800);
      const lastLength = Math.floor(limit / 2);
      const first = `${"a".repeat(limit - lastLength + Number(over) - 1)} `;
      const last = `${"b".repeat(lastLength - 1)} `;
      const { say, write, target } = await startPrompt(agentType, { promptKeys: keys });
      await say(first.trimEnd());
      const firstLandedAt = Date.now();
      await act(async () => { await vi.advanceTimersByTimeAsync(gap - VOICE_STATUS_POLL_MS); });
      await say(last.trimEnd());
      expect(Date.now() - firstLandedAt).toBe(gap);
      expect(write.mock.calls).toEqual([[target, first], [target, last]]);
      write.mockClear();
      await say("scratch that");
      if (refused) {
        expect(write).not.toHaveBeenCalled();
        expect(report()).toHaveTextContent(/cannot|can't/i);
        expect(report()).toHaveTextContent(/safely|safe|collapsed|paste|together/i);
      } else {
        expect(write.mock.calls).toEqual([guardedWrite(target, keys.deleteChar.bytes.repeat(last.length))]);
        expect(report()).toHaveTextContent(/Removed .*from Planner's prompt\./);
      }
    });

    /// Scenario: send with keyboard Enter to establish an empty prompt, then dictate and clear two parts whose combined text exceeds the paste limit. Undo restores each original write one settle apart, and scratch removes exactly the second part including its trailing space.
    it.each(["codex", "claude_code"] as const)("restores clear Undo as separate paced writes then scratches only the last write (%s)", async (agentType) => {
      const { say, write, target, keyboard } = await startPrompt(agentType);
      await keyboard("\r");
      const first = `${"a".repeat(400)} `;
      const second = `${"b".repeat(399)} `;
      await say(first.trimEnd());
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      await say(second.trimEnd());
      write.mockClear();
      await say("clear the prompt");
      if (agentType === "claude_code") {
        const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
        const pauseBetweenWritesMs = (keys as typeof keys & { pauseBetweenWritesMs?: number }).pauseBetweenWritesMs;
        const chunk = keys.bytes.repeat(keys.maxPressesPerWrite!);
        expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
        expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
        expect(pauseBetweenWritesMs, "Claude's fixture must provide the pause between clear writes").toBeGreaterThan(0);
        await act(async () => { await vi.advanceTimersByTimeAsync(pauseBetweenWritesMs!); });
        expect(write.mock.calls).toEqual([guardedWrite(target, chunk), guardedWrite(target, chunk)]);
      }
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
      const undo = screen.getByRole("button", { name: "Undo" });
      expect(undo).toBeVisible();
      write.mockClear();
      fireEvent.click(undo);
      await flush();
      expect(write.mock.calls).toEqual([guardedWrite(target, first)]);
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS - 1); });
      expect(write.mock.calls).toEqual([guardedWrite(target, first)]);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(write.mock.calls).toEqual([guardedWrite(target, first), guardedWrite(target, second)]);
      expect(report()).toHaveTextContent("Restored Planner's prompt.");
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS[agentType]!.deleteChar.bytes.repeat(second.length))]);
      expect(report()).toHaveTextContent(/Removed .*from Planner's prompt\./);
    });

    /// Scenario: open a pane whose existing draft is unknown, dictate a voice part, and clear the prompt. Clearing succeeds, but no Undo is offered and the row explains that the whole draft cannot be restored.
    it.each(["codex", "claude_code"] as const)("does not offer clear Undo when the pane's prompt was never seen empty (%s)", async (agentType) => {
      const { say, write, target } = await startPrompt(agentType);
      await say("voice part");
      expect(write).toHaveBeenLastCalledWith(target, "voice part ");
      write.mockClear();
      await say("clear the prompt");
      if (agentType === "claude_code") {
        const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
        const pauseBetweenWritesMs = (keys as typeof keys & { pauseBetweenWritesMs?: number }).pauseBetweenWritesMs;
        expect(pauseBetweenWritesMs, "Claude's fixture must provide the pause between clear writes").toBeGreaterThan(0);
        await act(async () => { await vi.advanceTimersByTimeAsync(pauseBetweenWritesMs!); });
      }
      const keys = FIXTURE_PROMPT_KEYS[agentType]!.clear;
      const chunk = keys.bytes.repeat(agentType === "claude_code" ? keys.maxPressesPerWrite! : 32);
      expect(write.mock.calls).toEqual(agentType === "claude_code" ? [guardedWrite(target, chunk), guardedWrite(target, chunk)] : [guardedWrite(target, chunk)]);
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(report()).toHaveTextContent(/cannot be undone|can't be undone|cannot undo|can't undo/i);
    });

    /// Scenario: establish an empty prompt, dictate and clear voice text, then type a private draft by hand. Undo disappears or refuses the click, and none of the old text is inserted into the new draft.
    it("withdraws clear Undo after keyboard input changes the prompt revision", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("old voice draft");
      await say("clear the prompt");
      expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
      write.mockClear();
      await keyboard("private new draft");
      const undo = screen.queryByRole("button", { name: "Undo" });
      if (undo) {
        fireEvent.click(undo);
        await flush();
      }
      expect(write.mock.calls, "Undo must not retype into the edited prompt").toEqual([[target, "private new draft"]]);
      if (undo) expect(report()).toHaveTextContent(/nothing.*restored|changed|keyboard|cannot|can't/i);
      expect(screen.getByRole("textbox", { name: "Planner terminal input" })).toHaveValue("private new draft");
    });

    /// Scenario: type by hand between Claude's two paced clear writes after clearing a wholly known voice draft. The second clear write is cancelled with an edited-prompt explanation, no Undo is offered and a later clear still treats the prompt as unknown.
    it.each(["immediate Undo", "later ownership"] as const)("does not offer Undo or mark known-empty after keyboard input during paced clear (%s)", async (check) => {
      const { say, write, target, keyboard } = await startPrompt("claude_code");
      await keyboard("\r");
      await say("old voice draft");
      write.mockClear();
      await say("clear the prompt");
      const keys = FIXTURE_PROMPT_KEYS.claude_code!.clear;
      const chunk = keys.bytes.repeat(keys.maxPressesPerWrite!);
      expect(write.mock.calls).toEqual([guardedWrite(target, chunk)]);
      await keyboard("private input during clear");
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs!); });
      await flush();
      expect.soft(write.mock.calls, "edited prompt must not receive the second Ctrl+U batch").toEqual([guardedWrite(target, chunk), [target, "private input during clear"]]);
      expect.soft(report()).toHaveTextContent(/Stopped clearing.*prompt.*(?:edited|changed)/i);
      if (check === "immediate Undo") {
        expect(screen.queryByRole("button", { name: "Undo" }), "keyboard edit during clear must invalidate saved restoration").not.toBeInTheDocument();
        return;
      }
      await say("later voice draft");
      await say("clear the prompt");
      await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs!); });
      await flush();
      expect(screen.queryByRole("button", { name: "Undo" }), "interrupted clear must not establish a known-empty prompt").not.toBeInTheDocument();
      expect(report()).toHaveTextContent(/cannot be undone|can't be undone|cannot undo|can't undo/i);
    });

    /// Scenario: clear a wholly known Claude draft at or over the conservative 64-row bound, and a short wholly known per-line draft. Covered drafts offer working Undo; an oversized draft reports a limited clear, offers no Undo and does not certify the next prompt as known-empty.
    it.each([
      { agentType: "claude_code" as const, name: "short wrapped draft", text: "short draft", covered: true },
      { agentType: "claude_code" as const, name: "exactly 64 narrow wrapped rows", text: "a".repeat(1279), covered: true },
      { agentType: "claude_code" as const, name: "more than 64 narrow wrapped rows", text: "a".repeat(1280), covered: false },
      { agentType: "codex" as const, name: "short per-line draft", text: "short draft", covered: true },
    ])("bounds clear ownership for $name", async ({ agentType, text, covered }) => {
      const { say, write, target, keyboard } = await startPrompt(agentType);
      await keyboard("\r");
      await say(text);
      expect(write).toHaveBeenLastCalledWith(target, `${text} `);
      write.mockClear();
      await say("clear the prompt");
      const keys = FIXTURE_PROMPT_KEYS[agentType]!.clear;
      if (agentType === "claude_code") await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs!); });
      await flush();
      const chunk = keys.bytes.repeat(agentType === "claude_code" ? keys.maxPressesPerWrite! : 32);
      expect(write.mock.calls).toEqual(agentType === "claude_code" ? [guardedWrite(target, chunk), guardedWrite(target, chunk)] : [guardedWrite(target, chunk)]);
      if (covered) {
        fireEvent.click(screen.getByRole("button", { name: "Undo" }));
        await flush();
        expect(write).toHaveBeenLastCalledWith(...guardedWrite(target, `${text} `));
        expect(report()).toHaveTextContent("Restored Planner's prompt.");
      } else {
        expect.soft(screen.queryByRole("button", { name: "Undo" }), "insufficient clear budget must not offer Undo").not.toBeInTheDocument();
        expect.soft(report()).toHaveTextContent(/as far as voice can|partially|may.*remain|may.*left|cannot.*fully|can't.*fully/i);
        await say("later short draft");
        await say("clear the prompt");
        await act(async () => { await vi.advanceTimersByTimeAsync(keys.pauseBetweenWritesMs!); });
        await flush();
        expect.soft(screen.queryByRole("button", { name: "Undo" }), "limited clear must not make a later draft wholly known").not.toBeInTheDocument();
      }
    });

    /// Scenario: hand type more than sixteen logical lines and clear with Codex's fixed per-line budget, then dictate a short draft and clear again. Both clears explain their limited coverage without offering Undo, so an unknown multiline prompt is never certified empty.
    it("does not certify an unknown multiline prompt empty after a per-line clear", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard(Array.from({ length: 17 }, (_, index) => `private line ${index}`).join("\n"));
      write.mockClear();
      await say("clear the prompt");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.clear.bytes.repeat(32))]);
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect.soft(report()).toHaveTextContent(/as far as voice can|partially|may.*remain|may.*left|cannot.*fully|can't.*fully/i);
      await say("later short draft");
      await say("clear the prompt");
      expect.soft(screen.queryByRole("button", { name: "Undo" }), "unknown clear cannot establish a known-empty prompt").not.toBeInTheDocument();
    });

    const mouseButtonReports = [
      { name: "SGR press", data: "\x1b[<0;12;8M" },
      { name: "SGR release", data: "\x1b[<0;12;8m" },
      { name: "SGR click", data: "\x1b[<0;12;8M\x1b[<0;12;8m" },
      { name: "SGR modified click", data: "\x1b[<20;12;8M\x1b[<20;12;8m" },
      { name: "X10 press", data: "\x1b[M !!" },
      { name: "X10 release", data: "\x1b[M#!!" },
    ];

    /// Scenario: after dictating into an empty prompt, receive a mouse button report that could move the cursor, then request scratch or clear, or use a previously offered clear Undo. Scratch sends no deletion keys and Undo cannot restore old words; clearing a cursor-moved prompt must not certify the next draft as wholly known.
    it.each(mouseButtonReports.flatMap((entry) => ["scratch", "clear", "Undo"].map((action) => ({ ...entry, action }))))("ends prompt ownership after $name before $action", async ({ data, action }) => {
      const { say, write, target, keyboard } = await startPrompt("open_code");
      await keyboard("\r");
      await say("remembered voice words");
      if (action === "Undo") {
        await say("clear the prompt");
        expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
      }
      await keyboard(data);
      write.mockClear();
      if (action === "scratch") {
        await say("scratch that");
        expect.soft(write, "a mouse button may move the cursor, so scratch must send no DEL").not.toHaveBeenCalled();
        expect.soft(report()).toHaveTextContent(/nothing.*scratch|cursor|changed/i);
      } else if (action === "clear") {
        await say("clear the prompt");
        expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.open_code!.clear.bytes.repeat(32))]);
        expect.soft(screen.queryByRole("button", { name: "Undo" }), "clear after a cursor move must not offer Undo").not.toBeInTheDocument();
        expect.soft(report()).toHaveTextContent(/cannot be undone|can't be undone|cannot undo|can't undo/i);
        await say("later voice words");
        await say("clear the prompt");
        expect.soft(screen.queryByRole("button", { name: "Undo" }), "clear after a cursor move must not mark the prompt known-empty").not.toBeInTheDocument();
      } else {
        const undo = screen.queryByRole("button", { name: "Undo" });
        if (undo) fireEvent.click(undo);
        await flush();
        expect.soft(write, "a mouse button must prevent restoration at the moved cursor").not.toHaveBeenCalled();
        if (undo) expect.soft(report()).toHaveTextContent(/nothing.*restored|cursor|changed|cannot|can't/i);
      }
    });

    /// Scenario: request voice send and receive a mouse button report during its settle delay. Although a button report ends scratch ownership, the unchanged text still receives exactly one voice Enter when the delay finishes.
    it.each(mouseButtonReports)("keeps voice send pending after $name during the settle", async ({ data }) => {
      const { say, write, target, keyboard } = await startPrompt();
      await say("dictated words");
      await say("send it");
      expect(write.mock.calls).toEqual([[target, "dictated words "]]);
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      await keyboard(data);
      expect(write.mock.calls.filter(([, bytes]) => bytes === "\r"), "a mouse button must not shorten the settle delay").toEqual([]);
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      await flush();
      expect(write.mock.calls).toEqual([[target, "dictated words "], [target, data], [target, "\r"]]);
    });

    /// Scenario: after dictation, receive focus, pure mouse motion or wheel reports, including modified and concatenated reports. These leave the cursor ownership intact so scratch deletes exactly the dictated write.
    it.each([
      { name: "focus in", data: "\x1b[I" },
      { name: "focus out", data: "\x1b[O" },
      { name: "SGR motion", data: "\x1b[<32;12;8M" },
      { name: "SGR modified motion", data: "\x1b[<52;12;8M" },
      { name: "SGR wheel up", data: "\x1b[<64;12;8M" },
      { name: "SGR wheel down", data: "\x1b[<65;12;8M" },
      { name: "SGR modified wheel", data: "\x1b[<84;12;8M" },
      { name: "X10 motion", data: "\x1b[M@!!" },
      { name: "X10 wheel", data: "\x1b[M`!!" },
      { name: "concatenated focus and motion", data: "\x1b[I\x1b[O\x1b[<32;12;8M\x1b[<64;12;8M" },
    ])("preserves scratch after non-edit $name", async ({ data }) => {
      const { say, write, target, keyboard } = await startPrompt();
      await say("remembered voice words");
      await keyboard(data);
      write.mockClear();
      await say("scratch that");
      expect(write.mock.calls).toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("remembered voice words ".length))]);
      expect(report()).toHaveTextContent(/Removed .*remembered voice words.*from Planner's prompt\./);
    });

    const terminalReports = [
      { name: "focus in", data: "\x1b[I" },
      { name: "focus out", data: "\x1b[O" },
      { name: "SGR mouse motion", data: "\x1b[<35;12;8M" },
      { name: "SGR mouse wheel", data: "\x1b[<64;12;8M" },
      { name: "X10 mouse motion", data: "\x1b[M@!!" },
      { name: "concatenated reports", data: "\x1b[I\x1b[O\x1b[<35;12;8M\x1b[<64;12;8M\x1b[M@!!" },
    ];

    /// Scenario: a terminal emits focus, SGR mouse motion or wheel, or X10 mouse motion reports after dictation or after clear, including concatenated reports. Scratch still removes the dictated write and clear Undo still restores it because those reports do not edit the prompt.
    it.each(terminalReports.flatMap((entry) => ["scratch", "Undo"].map((action) => ({ ...entry, action }))))("preserves $action after terminal-only $name", async ({ data, action }) => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("remembered voice words");
      if (action === "Undo") await say("clear the prompt");
      await keyboard(data);
      write.mockClear();
      if (action === "scratch") {
        await say("scratch that");
        expect.soft(write.mock.calls, "terminal reports must not discard scratch history").toEqual([guardedWrite(target, FIXTURE_PROMPT_KEYS.codex!.deleteChar.bytes.repeat("remembered voice words ".length))]);
        expect.soft(report()).toHaveTextContent(/Removed .*remembered voice words.*from Planner's prompt\./);
      } else {
        fireEvent.click(screen.getByRole("button", { name: "Undo" }));
        await flush();
        expect.soft(write.mock.calls, "terminal reports must not invalidate clear Undo").toEqual([guardedWrite(target, "remembered voice words ")]);
        expect.soft(report()).toHaveTextContent("Restored Planner's prompt.");
      }
    });

    /// Scenario: a terminal report is followed by a printable keyboard character in the same input event. Unlike a pure report, that mixed input invalidates both scratch and clear Undo and prevents old words being deleted or restored into the edited draft.
    it.each(terminalReports.flatMap((entry) => ["scratch", "Undo"].map((action) => ({ ...entry, action }))))("invalidates $action after terminal $name plus printable input", async ({ data, action }) => {
      const { say, write, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("remembered voice words");
      if (action === "Undo") await say("clear the prompt");
      await keyboard(`${data}x`);
      write.mockClear();
      if (action === "scratch") await say("scratch that");
      else {
        const undo = screen.queryByRole("button", { name: "Undo" });
        if (undo) fireEvent.click(undo);
        await flush();
      }
      expect(write, "printable input must still invalidate old voice contents").not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(action === "scratch" ? /Nothing to scratch/i : /changed|edited|nothing.*restored/i);
    });

    /// Scenario: click Undo for two voice writes, then type by hand while the first restoration write is outstanding. Settling and pacing the restoration must not insert its second saved part into the edited prompt.
    it("rechecks the Undo revision before later paced restoration writes", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("first old part");
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      await say("second old part");
      await say("clear the prompt");
      write.mockClear();
      const release = holdNextWrite(write);
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      await flush();
      expect(write.mock.calls).toEqual([guardedWrite(target, "first old part ")]);
      await keyboard("private edit during Undo");
      await release();
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
      await flush();
      expect(write.mock.calls, "Undo must recheck ownership after waiting").toEqual([guardedWrite(target, "first old part "), [target, "private edit during Undo"]]);
      expect(report()).toHaveTextContent(/nothing.*restored|changed|keyboard|cannot|can't/i);
    });

    /// Scenario: clear a known voice draft with Undo available, then say typing off. Typing mode ends and the new outcome row removes Undo without retyping the cleared draft.
    it("replaces revision-valid clear Undo after spoken typing off without retyping", async () => {
      const { say, write, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("old voice draft");
      await say("clear the prompt");
      expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
      write.mockClear();
      await say("typing off");
      await flush();
      expect(screen.queryByRole("button", { name: /stop typing/i })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(report()).not.toHaveTextContent("Cleared Planner's prompt.");
      expect(write).not.toHaveBeenCalled();
    });

    /// Scenario: clear a known voice draft, then end typing mode with the Stop typing button. Undo remains a deliberate click and restores the unchanged prompt despite typing mode being off.
    it("allows revision-valid clear Undo after Stop typing", async () => {
      const { say, write, target, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("old voice draft");
      await say("clear the prompt");
      fireEvent.click(screen.getByRole("button", { name: /stop typing/i }));
      await flush();
      expect(screen.queryByRole("button", { name: /stop typing/i })).not.toBeInTheDocument();
      write.mockClear();
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      await flush();
      expect(write.mock.calls).toEqual([guardedWrite(target, "old voice draft ")]);
      expect(report()).toHaveTextContent("Restored Planner's prompt.");
    });

    /// Scenario: send with keyboard Enter to establish an empty prompt, then type by hand between voice writes and clear. No Undo is offered and the outcome row explains that the text cannot be restored.
    it("does not offer clear Undo after keyboard input in the same pane", async () => {
      const { say, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("voice part");
      await keyboard("hand typed part");
      await say("another voice part");
      await say("clear the prompt");
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(report()).toHaveTextContent("Cleared Planner's prompt.");
      expect(report()).toHaveTextContent(/cannot be undone|can't be undone|cannot undo|can't undo/i);
    });

    /// Scenario: send with keyboard Enter, dictate, and interrupt before clearing the prompt. The interrupt ends knowledge of the voice contents, so the row admits clearing cannot be undone and shows no Undo button.
    it("does not offer clear Undo for voice text predating interrupt", async () => {
      const { say, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("voice part");
      await say("interrupt");
      await say("clear the prompt");
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(report()).toHaveTextContent(/cannot be undone|can't be undone|cannot undo|can't undo/i);
    });

    /// Scenario: send with keyboard Enter to establish an empty prompt, then dictate and clear voice text. Letting the ten-second Undo window elapse removes the restoration control without typing anything.
    it("expires clear Undo after its existing ten-second window", async () => {
      const { say, write, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("voice part");
      await say("clear the prompt");
      expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
      write.mockClear();
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_UNDO_WINDOW_MS + 1); });
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(write).not.toHaveBeenCalled();
    });

    /// Scenario: send with keyboard Enter to establish an empty prompt, then dictate and clear voice text. Closing the pane before using Undo prevents the stale restoration and reports that the pane changed.
    it("refuses clear Undo after the cleared pane closes", async () => {
      const { say, write, keyboard } = await startPrompt();
      await keyboard("\r");
      await say("voice part");
      await say("clear the prompt");
      const undo = screen.getByRole("button", { name: "Undo" });
      fireEvent.click(screen.getByRole("button", { name: "Back to dashboard" }));
      write.mockClear();
      fireEvent.click(undo);
      await flush();
      expect(write).not.toHaveBeenCalled();
      expect(report()).toHaveTextContent(/nothing (ran|was sent)|pane.*(closed|changed)|screen.*changed/i);
    });
  });

  /** Scenario: Voice begins visibly off, one press turns it on, and the next press turns it off. */
  it("toggles continuous voice control on and off from the Voice button", async () => {
    const voice = voiceControls({ voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })) });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    // The first paint has not heard back from the microphone yet, so it claims
    // nothing about it. `Voice off` is an observation from here on, not the
    // default that a replacement panel used to render over a live device.
    expect(voiceButton()).toHaveAttribute("aria-pressed", "mixed");
    await flush();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
  });

  /** Scenario: activate Voice and inspect the whole surface. No dialog, command textbox or typed-submit button exists. */
  it("offers no text input or intermediate dialog", async () => {
    const voice = voiceControls({ voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })) });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await turnVoiceOn(voice);

    expect(screen.queryByRole("dialog", { name: "Voice control" })).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Command" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Run command" })).not.toBeInTheDocument();
  });

  /** Scenario: press Voice while transcription is off. The report tells the user to visit Settings → Voice. */
  it("explains how to enable voice when transcription is unavailable", async () => {
    const voice = voiceControls();
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(await screen.findByText(/Settings → Voice/i)).toBeVisible();
    expect(voice.voiceStart).not.toHaveBeenCalled();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByRole("dialog", { name: "Voice control" })).not.toBeInTheDocument();
  });

  /**
   * Scenario: render the daemon with voice available and inspect the surface's
   * shape. The trigger and the report are the two cells of ONE row, and that row
   * is the single element the agent pane's inert walk is told to skip.
   */
  it("renders the trigger and the report as one row carrying one peer marker", () => {
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)))} />);

    const row = screen.getByTestId("voice-row");
    // Both cells inside it: this is what stops the report being a box that
    // floats over the screen the pane is on. `.voice-row`'s height is what every
    // other full-height surface subtracts, and a child that escaped the row
    // would escape the reservation with it.
    expect(row).toContainElement(screen.getByTestId("voice-trigger"));
    expect(row).toContainElement(screen.getByTestId("voice-report"));
    expect(row).toHaveAttribute("data-modal-peer", "voice");
    // ONE marker, on the row — the exemption narrowed rather than moved. A
    // marker left on a child as well would be a second exempt sibling wherever
    // the walk happened to reach it.
    expect(document.querySelectorAll('[data-modal-peer="voice"]')).toHaveLength(1);
    // The live region is still its own element inside the row, so a screen
    // reader is listening before the first sentence lands.
    expect(screen.getByTestId("voice-report")).toHaveAttribute("aria-live", "polite");
    expect(screen.getByTestId("voice-report")).toHaveAttribute("role", "status");
  });

  /**
   * Scenario: PR #1451's hand test — voice is on, a command has just been
   * reported, and the user types on the keyboard instead of talking. Each burst
   * of keys ends a segment that comes back `silent`. The row says nothing about
   * it: no "Heard …", no refusal with milliseconds and levels in it, the last
   * report stays where it was, and no resolver call is spent.
   */
  it("says nothing about a segment with no speech in it", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: heard("show me every agent") }, { outcome: SILENT }, { outcome: SILENT }]);
    const resolveVoice = resolver(result(DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    for (let utterance = 0; utterance < 3; utterance += 1) {
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    }
    expect(voice.voiceStop).toHaveBeenCalledTimes(3);

    const report = screen.getByTestId("voice-report");
    expect(report).toHaveTextContent("Opening the agent dashboard.");
    expect(report).not.toHaveTextContent(SILENT.sentence);
    expect(report).not.toHaveTextContent(/did not hear|make out|ms of speech|loudest/i);
    expect(resolveVoice).toHaveBeenCalledTimes(1);
    // Still on, and the device reopened after every segment.
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
    expect(voice.voiceStart).toHaveBeenCalledTimes(4);
  });

  /**
   * Scenario: the microphone stays open for thirty seconds while the user
   * types and never speaks, so the recording runs to the cap with nobody's
   * speech in it. It is dropped without a word — no "ran to the 30 s limit" —
   * and listening resumes. A capped recording somebody DID speak in still says
   * so (the test below).
   */
  it("drops a capped recording nobody spoke in without a word", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: SILENT, status: { capped: true, capturedMs: 30_000, speech: false } }]);
    const resolveVoice = resolver(result(DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });

    expect(voice.voiceStop).not.toHaveBeenCalled();
    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(VOICE_CAP_DISCARDED)).not.toBeInTheDocument();
    expect(screen.getByTestId("voice-report")).not.toHaveTextContent(/30 s/);
    expect(voice.voiceStart).toHaveBeenCalledTimes(2);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
  });

  /**
   * Scenario: press Voice in a runtime that can resolve commands but has no
   * microphone verbs. It reports how to enable capture and remains visibly off.
   */
  it("does not latch on when the runtime has no microphone capture verbs", async () => {
    const withoutCapture: DeckRuntimeState = runtime(resolver(result(DISPATCH)));
    delete withoutCapture.voiceStart;
    delete withoutCapture.voiceStop;
    delete withoutCapture.voiceStatus;
    delete withoutCapture.voiceCancel;
    render(<DeckShell runtime={withoutCapture} />);

    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(await screen.findByText(VOICE_UNAVAILABLE)).toBeVisible();
    expect(screen.getByTestId("voice-report")).not.toHaveTextContent("Opening the microphone…");
  });

  /** Scenario: open an agent pane and activate Voice beside it. The button stays reachable and no dialog covers the pane. */
  it("keeps the voice control reachable while an agent pane is open", async () => {
    const voice = voiceControls({ voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })) });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    fireEvent.click(screen.getByRole("row", { name: /Open Plan \/ architecture agent$/ }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
    expect(voiceButton().closest("[inert]")).toBeNull();
    await turnVoiceOn(voice);

    expect(screen.queryByRole("dialog", { name: "Voice control" })).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeVisible();
  });

  /** Scenario: VAD finishes an utterance while Voice is on. It executes and capture starts again without another press. */
  it("resolves one utterance and remains on for the next", async () => {
    vi.useFakeTimers();
    const utterance = "show me every agent";
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result(DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    expect(resolveVoice).toHaveBeenCalledWith(utterance);
    expect(screen.getByText(DISPATCH.sentence)).toBeVisible();
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
    expect(voice.voiceStart).toHaveBeenCalledTimes(2);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
    expect(voiceButton()).toHaveTextContent(/voice\s+on/i);
  });

  /** Scenario: turn Voice off while it is listening. Capture is cancelled, not transcribed, so no microphone stays open. */
  it("cancels the microphone when Voice is turned off", async () => {
    const voice = voiceControls({ voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })) });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);
    expect(voice.voiceStop).not.toHaveBeenCalled();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
  });

  /** Scenario: an utterance hits the capture cap while Voice is on. Its audio is discarded unheard, the report says so, and listening resumes. */
  it("discards a capped utterance and continues listening", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("show me every agent"), true);
    const resolveVoice = resolver(result(DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });

    expect(voice.voiceStop).not.toHaveBeenCalled();
    expect(resolveVoice).not.toHaveBeenCalled();
    expect(screen.getByText(VOICE_CAP_DISCARDED)).toBeVisible();
    expect(voice.voiceStart).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("button", { name: "Send the recording" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Discard it" })).not.toBeInTheDocument();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
  });

  /** Scenario: capture is refused after status looked available. Its sentence appears and Voice returns visibly off. */
  it("renders the capture refusal and returns Voice to off", async () => {
    const sentence = "Choose a transcription backend in Settings → Voice to use the microphone.";
    const voice = voiceControls({
      voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })),
      voiceStart: vi.fn(async () => { throw sentence; }),
    });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); await Promise.resolve(); });

    expect(await screen.findByText(sentence)).toBeVisible();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByRole("textbox", { name: "Command" })).not.toBeInTheDocument();
  });

  /** Scenario: VAD completes one recording for each transcription result. The report renders its app-provided sentence. */
  it.each(TRANSCRIPTION_OUTCOMES)("renders the $name transcription outcome's sentence", async ({ outcome }) => {
    vi.useFakeTimers();
    const voice = automaticVoice(outcome);
    const resolveVoice = outcome.kind === "heard"
      ? vi.fn<(utterance: string) => Promise<VoiceResultDto>>(() => new Promise(() => {}))
      : resolver(result(DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    expect(screen.getByText(outcome.sentence)).toBeVisible();
    if (outcome.kind !== "heard") expect(resolveVoice).not.toHaveBeenCalled();
  });

  /** Scenario: a spoken utterance resolves to each closed Rust outcome kind in the Planner's pane. Its sentence is rendered verbatim, and only the dispatch closes the pane onto the dashboard. */
  it.each(OUTCOMES)("displays the $name outcome's rendered sentence", async ({ utterance, outcome }) => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result(outcome));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} initialView={PLANNER_PANE} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await settleHeldAnswer();

    expect(screen.getByText(outcome.sentence)).toBeVisible();
    if (outcome.kind === "dispatch") expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    else expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /** Scenario: speech contains odd casing, punctuation and an inner quote. A no-match report preserves it byte for byte. */
  it("shows the no-match transcript verbatim, including punctuation, casing and an inner quote", async () => {
    vi.useFakeTimers();
    const utterance = 'Go, BACK to "Deck"?!';
    const sentence = 'Heard: “Go, BACK to "Deck"?!” — no matching action.';
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result({ kind: "no_match", transcript: utterance, sentence }));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await settleHeldAnswer();

    expect(screen.getByText(sentence).textContent).toBe(sentence);
  });

  /** Scenario: "Devbox run agent." is heard and matches nothing. The report quotes it once, in the no-match sentence, rather than once as heard and again as unmatched. */
  it("reports what it heard once when the answer already quotes it (PR #1451 hand test)", async () => {
    vi.useFakeTimers();
    const utterance = "Devbox run agent.";
    const sentence = `Heard: “${utterance}” — no matching action.`;
    // The capture sentence exactly as Rust's `handle_audio` renders it.
    const voice = automaticVoice({ kind: "heard", transcript: utterance, sentence: `Heard “${utterance}”` });
    const resolveVoice = resolver(result({ kind: "no_match", transcript: utterance, sentence }));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await settleHeldAnswer();

    const report = screen.getByTestId("voice-report").textContent ?? "";
    expect(report.split(utterance).length - 1, report).toBe(1);
    expect(screen.getByText(sentence)).toBeVisible();
  });

  /** Scenario: a command is heard and runs, and its report names the effect rather than the words. What was heard stays on screen beside it, once. */
  it("keeps what it heard beside an answer that does not quote it", async () => {
    vi.useFakeTimers();
    const utterance = "show me every agent";
    const voice = automaticVoice({ kind: "heard", transcript: utterance, sentence: `Heard “${utterance}”.` });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    const report = screen.getByTestId("voice-report").textContent ?? "";
    expect(report.split(utterance).length - 1, report).toBe(1);
    expect(screen.getByText(DISPATCH.sentence)).toBeVisible();
  });

  /** Resolves "show me every agent" (however it is punctuated) to the dashboard, and anything else to a no-match. */
  function joiningResolver() {
    return vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => (
      /^show me every agent\.?$/i.test(utterance)
        ? result({ ...DISPATCH, transcript: utterance })
        : result({ kind: "no_match", transcript: utterance, sentence: `Heard: “${utterance}” — no matching action.` })
    ));
  }

  /** Scenario: the user says "Show me", pauses long enough to end the utterance, then says "every agent". The halves are joined and the dashboard opens; "Show me" alone is never reported as matching nothing (PR #1451). */
  it("joins a command that matched nothing with the words that follow a pause", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("Show me.") },
      { outcome: heard("every agent"), status: { speech: true } },
    ]);
    const resolveVoice = joiningResolver();
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    expect(screen.queryByText("Heard: “Show me.” — no matching action.")).not.toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toEqual(["Show me.", "Show me every agent"]);
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
    expect(screen.queryByText(/no matching action/)).not.toBeInTheDocument();
  });

  /** Scenario: the user says something that matches no command and stops. The app waits briefly for more, then says it matched nothing. */
  it("reports a command that matched nothing once nothing follows it", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: heard("Set the command to be.") }]);
    render(<DeckShell runtime={runtime(joiningResolver(), voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    const sentence = "Heard: “Set the command to be.” — no matching action.";
    expect(screen.queryByText(sentence)).not.toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_JOIN_WINDOW_MS); });

    expect(screen.getByText(sentence)).toBeVisible();
  });

  /** Scenario: a command that matched nothing is followed by a sound that turns out not to be speech. The app says the command matched nothing rather than waiting on. */
  it("reports a held command when what followed it was not speech", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("Set the command to be.") },
      { outcome: SILENT, status: { speech: true } },
    ]);
    render(<DeckShell runtime={runtime(joiningResolver(), voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });

    expect(voice.voiceStop).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Heard: “Set the command to be.” — no matching action.")).toBeVisible();
  });

  /** Scenario: something the user did not mean as a command is misheard, and straight after it they say a complete command. The command runs; the misheard words do not swallow it (Qodo on PR #1451). */
  it("runs a complete command said straight after words that matched nothing", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("Thanks for watching.") },
      { outcome: heard("show me every agent"), status: { speech: true } },
    ]);
    const resolveVoice = joiningResolver();
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toEqual(["Thanks for watching.", "Thanks for watching show me every agent", "show me every agent"]);
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
    expect(screen.queryByText(/no matching action/)).not.toBeInTheDocument();
  });

  /** Scenario: a command paused in the middle still matches nothing once joined. The whole sentence is reported at once rather than waiting for more (Qodo on PR #1451). */
  it("reports a joined sentence that still matches nothing at once", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("Set the command to be.") },
      { outcome: heard("devbox run agent"), status: { speech: true } },
    ]);
    render(<DeckShell runtime={runtime(joiningResolver(), voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });

    expect(screen.getByText("Heard: “Set the command to be devbox run agent” — no matching action.")).toBeVisible();
  });

  /** Scenario: after a joined sentence that matched nothing, the user goes on speaking. What they say next is worked out on its own, not joined onto the failed sentence (Qodo on PR #1451). */
  it("does not join onto a joined sentence that matched nothing", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("Set the command to be.") },
      { outcome: heard("devbox run agent"), status: { speech: true } },
      { outcome: heard("show me every agent"), status: { speech: true } },
    ]);
    const resolveVoice = joiningResolver();
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 4); });

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toEqual(["Set the command to be.", "Set the command to be devbox run agent", "devbox run agent", "show me every agent"]);
    expect(screen.getByTestId("overview-table-region")).toBeVisible();
  });

  /** Scenario: the user says something that matches no command, then turns voice off before the app has said so. Nothing about it appears afterwards. */
  it("drops a held command when voice is turned off", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: heard("Set the command to be.") }]);
    render(<DeckShell runtime={runtime(joiningResolver(), voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });
    await settleHeldAnswer();

    expect(screen.queryByText(/no matching action/)).not.toBeInTheDocument();
  });

  /** Scenario: a slow Claude result reports its backend and 4.2-second latency together beside the sentence. */
  it("shows backend and latency together", async () => {
    vi.useFakeTimers();
    const utterance = "what time is it?";
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result(
      { kind: "no_match", transcript: utterance, sentence: "No clock command is available." },
      4_200,
      "claude",
    ));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await settleHeldAnswer();

    expect(screen.getByText("claude, 4.2 s")).toBeVisible();
  });

  /** Scenario: no backend call was made. The backend stays visible without an invented zero-duration measurement. */
  it("shows no timing when resolveMs is null", async () => {
    vi.useFakeTimers();
    const utterance = "silence fixture";
    const sentence = "Nothing was sent because the utterance was silent.";
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result({ kind: "transcription_failed", detail: "silence", sentence }, null, "stub"));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    const report = screen.getByTestId("voice-report");
    expect(screen.getByText(sentence)).toBeVisible();
    expect(report).toHaveTextContent("stub");
    expect(report.textContent).not.toMatch(/\b0(?:\.0+)?\s*(?:ms|s)\b/i);
  });

  /** Scenario: a spoken settings command opens the ordinary overlay and its transient report confirms the action. */
  it("opens a daemon overlay through the shell voice dispatch", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("open settings"));
    const resolveVoice = resolver(result(OPEN_SETTINGS_DISPATCH));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    expect(screen.getByTestId("settings-panel")).toBeVisible();
    expect(screen.getByText(OPEN_SETTINGS_DISPATCH.sentence)).toBeVisible();
    expect(screen.queryByText(NOTHING_DISPATCHED)).not.toBeInTheDocument();
  });

  /** Scenario: a stale resolver names an action this build no longer has on the overview. The app reports that it cannot dispatch it without throwing. */
  it("reports a dispatch of an action this build lacks without throwing", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("show evidence drawer"));
    const resolveVoice = resolver(result({
      kind: "dispatch",
      transcript: "show evidence drawer",
      action: "show_evidence_drawer",
      invoke: "toggleEvidenceDrawer",
      params: [],
      sentence: "Showing evidence drawer.",
    }));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} initialView={{ kind: "overview" }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    expect(screen.getByText(NOTHING_DISPATCHED)).toBeVisible();
  });

  /** Scenario: a voice command in the Planner's pane navigates to the overview, then its transient Undo returns to the Planner's pane. */
  it("undoes a dispatched navigation back to the previous view", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("show me every agent"));
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} initialView={PLANNER_PANE} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));

    expect(within(screen.getByTestId("agent-pane-overlay")).getByTestId("terminal-planner")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
  });

  /** Scenario: leave navigation Undo untouched for its complete window. The transient affordance expires. */
  it("expires the navigation undo window", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("show me every agent"));
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} initialView={PLANNER_PANE} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_UNDO_WINDOW_MS); });

    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
  });

  /** Scenario: a unique spoken transcript completes and Voice turns off. Storage never receives it, and no typed path exists. */
  it("never persists a spoken transcript and exposes no typed transcript path", async () => {
    vi.useFakeTimers();
    const utterance = 'SENTINEL spoken voice transcript, "Mixed CASE"?!';
    const sentence = `Heard: “${utterance}” — no matching action.`;
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const voice = automaticVoice(heard(utterance));
    const resolveVoice = resolver(result({ kind: "no_match", transcript: utterance, sentence }));
    render(<DeckShell runtime={runtime(resolveVoice, voice)} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(screen.queryByRole("textbox", { name: "Command" })).not.toBeInTheDocument();
    for (const call of setItem.mock.calls) expect(String(call[1])).not.toContain(utterance);
    expect(JSON.stringify(window.localStorage)).not.toContain(utterance);
  });

  /** Return a resolver whose answer the test controls, to exercise the ordinary multi-second backend window. */
  function deferredResolver() {
    let answer: (value: VoiceResultDto) => void = () => {};
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(
      () => new Promise<VoiceResultDto>((resolve) => { answer = resolve; }),
    );
    return {
      resolveVoice,
      settle: async (value: VoiceResultDto) => {
        await act(async () => { answer(value); await Promise.resolve(); });
      },
    };
  }

  /** Scenario: in the Planner's pane, VAD submits a command, then Voice turns off before resolution. The abandoned answer runs nothing, and the pane stays open. */
  it("does not dispatch a request after Voice is turned off", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("show me every agent"));
    const { resolveVoice, settle } = deferredResolver();
    render(<DeckShell runtime={runtime(resolveVoice, voice)} initialView={PLANNER_PANE} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    fireEvent.click(voiceButton());
    // The press abandons the pipeline immediately — which is what this test is
    // about — but the button waits for Rust to acknowledge the release before
    // it claims the device is closed.
    expect(voiceButton()).toHaveTextContent(/voice\s+stopping/i);
    await flush();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    await settle(result(DISPATCH));

    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /** Scenario: a spoken command starts on the overview, then the user opens the Planner's pane. Nothing runs and the report explains why. */
  it("does not dispatch a request resolved against the screen the user has left", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("open settings"));
    const { resolveVoice, settle } = deferredResolver();
    render(<DeckShell runtime={runtime(resolveVoice, voice)} initialView={{ kind: "overview" }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    fireEvent.click(screen.getByRole("row", { name: /Open Plan \/ architecture agent$/ }));
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
    await settle(result(OPEN_SETTINGS_DISPATCH));

    expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument();
    expect(screen.getByText(SCREEN_MOVED_ON)).toBeVisible();
  });

  /** Two project reviews a test opens by clicking "open A" / "open B", with every approval and start recorded. */
  function reviewHarness() {
    const reviewOf = (path: string, digest: string): ProjectTrust => ({
      kind: "review",
      project: path,
      orchestration: "team",
      state: "never_approved",
      roles: [{ name: "orchestrator", command: `run ${path}`, start: true, clear: true }],
      removedRoles: [],
      digest,
    });
    const trust = {
      projectTrustState: vi.fn(async (target: ProjectTrustTarget) => reviewOf(target.path, target.path === "/work/a" ? "aa" : "bb")),
      approveProjectTrust: vi.fn(async (target: ProjectTrustTarget) => ({ ...reviewOf(target.path, "x"), state: "approved" as const })),
    };
    const started: string[] = [];
    function Reviews() {
      const review = useProjectTrustReview(trust);
      const open = (path: string) => { void review.check({ path, orchestration: "team" }, () => { started.push(path); }); };
      return <>
        {/* voice-registry-exempt: a test harness's stand-ins for a screen's launch */}
        <button type="button" onClick={() => open("/work/a")}>open A</button>
        {/* voice-registry-exempt: a test harness's stand-ins for a screen's launch */}
        <button type="button" onClick={() => open("/work/b")}>open B</button>
        {review.shown && <ProjectTrustDialog review={review.shown} onApprove={(token) => { void review.approve(token); }} onCancel={review.cancel} />}
      </>;
    }
    return { trust, started, Reviews };
  }

  /**
   * PRD #1885 review (auditor 3). Scenario: review A of a project's commands is
   * on screen and the user says "approve project commands"; while that answer
   * is being worked out, A is cancelled and review B opens. When the answer
   * arrives, B is not approved and nothing starts, and the report says the
   * review changed so nothing ran.
   */
  it("does not approve a project commands review that replaced the one the words were spoken against", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("approve project commands"));
    const { resolveVoice, settle } = deferredResolver();
    const reviewOf = (path: string, digest: string): ProjectTrust => ({
      kind: "review",
      project: path,
      orchestration: "team",
      state: "never_approved",
      roles: [{ name: "orchestrator", command: `run ${path}`, start: true, clear: true }],
      removedRoles: [],
      digest,
    });
    const trust = {
      projectTrustState: vi.fn(async (target: ProjectTrustTarget) => reviewOf(target.path, target.path === "/work/a" ? "aa" : "bb")),
      approveProjectTrust: vi.fn(async (target: ProjectTrustTarget) => ({ ...reviewOf(target.path, "x"), state: "approved" as const })),
    };
    const started: string[] = [];
    function Reviews() {
      const review = useProjectTrustReview(trust);
      const open = (path: string) => { void review.check({ path, orchestration: "team" }, () => { started.push(path); }); };
      return <>
        {/* voice-registry-exempt: a test harness's stand-ins for a screen's launch */}
        <button type="button" onClick={() => open("/work/a")}>open A</button>
        {/* voice-registry-exempt: a test harness's stand-ins for a screen's launch */}
        <button type="button" onClick={() => open("/work/b")}>open B</button>
        {review.shown && <ProjectTrustDialog review={review.shown} onApprove={(token) => { void review.approve(token); }} onCancel={review.cancel} />}
      </>;
    }
    render(<><DeckShell runtime={runtime(resolveVoice, voice)} /><Reviews /></>);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/a");
    await completeAutomaticUtterance(voice);

    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
    await act(async () => { fireEvent.click(screen.getByText("open B")); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/b");

    await settle(result({ kind: "dispatch", transcript: "approve project commands", action: "approve_project_commands", invoke: "approveProjectCommands", params: [], sentence: "Approving the project commands." }));
    await flush();

    expect(trust.approveProjectTrust).not.toHaveBeenCalled();
    expect(started).toEqual([]);
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/b");
    expect(screen.getByText(REVIEW_MOVED_ON)).toBeInTheDocument();
    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
  });

  /**
   * Issue #2740. Scenario: review A of a project's commands is on screen and
   * the user says "approve project commands"; while the words are still being
   * transcribed, A is cancelled and review B opens. When the transcription
   * completes, B is not approved and nothing starts, and the report says the
   * review changed so nothing ran.
   */
  it("does not approve a project commands review that replaced the one shown while the words were transcribed", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("approve project commands"));
    let finish: (value: VoiceTranscriptionDto) => void = () => {};
    voice.voiceStop.mockImplementation(() => new Promise<VoiceTranscriptionDto>((resolve) => { finish = resolve; }));
    const approve = { kind: "dispatch" as const, transcript: "approve project commands", action: "approve_project_commands", invoke: "approveProjectCommands", params: [], sentence: "Approving the project commands." };
    const { trust, started, Reviews } = reviewHarness();
    render(<><DeckShell runtime={runtime(resolver(result(approve)), voice)} /><Reviews /></>);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/a");
    await completeAutomaticUtterance(voice);

    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
    await act(async () => { fireEvent.click(screen.getByText("open B")); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/b");
    await act(async () => { finish(transcription(heard("approve project commands"))); await Promise.resolve(); });
    await flush();

    expect(trust.approveProjectTrust).not.toHaveBeenCalled();
    expect(started).toEqual([]);
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/b");
    expect(screen.getByText(REVIEW_MOVED_ON)).toBeInTheDocument();
    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
  });

  const APPROVE_REVIEW = { kind: "dispatch" as const, transcript: "approve project commands", action: "approve_project_commands", invoke: "approveProjectCommands", params: [], sentence: "Approving the project commands." };

  /**
   * Issue #2740. Scenario: review A is on screen; the user says "approve
   * project commands", the review closes and the orchestration starts, and
   * then — before or after the review has gone — they say "open settings".
   * Settings opens either way: the approval's own closing of the review does
   * not refuse the next command.
   */
  it.each([
    ["after the review closed", false],
    ["while the review was still closing", true],
  ])("opens settings said %s after a spoken approval", async (_when, early) => {
    vi.useFakeTimers();
    const mic = scriptedVoice();
    const answers: Record<string, VoiceResultDto> = { "approve project commands": result(APPROVE_REVIEW), "open settings": result(OPEN_SETTINGS_DISPATCH) };
    const { trust, started, Reviews } = reviewHarness();
    render(<><DeckShell runtime={runtime(vi.fn(async (said: string) => answers[said]), mic.voice)} /><Reviews /></>);

    await turnVoiceOn(mic.voice);
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    await poll();
    mic.say("approve project commands");
    if (early) mic.onset();
    mic.say("open settings");
    await poll();
    await flush();
    expect(trust.approveProjectTrust).toHaveBeenCalledTimes(1);
    expect(started).toEqual(["/work/a"]);
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    await poll();
    await poll();
    expect(screen.getByTestId("settings-panel")).toBeInTheDocument();
    expect(screen.queryByText(REVIEW_MOVED_ON)).toBeNull();
  });

  /**
   * Issue #2740. Scenario: review A is on screen and the user starts saying
   * "approve project commands"; while they speak, A is cancelled and review B
   * opens. B is not approved, nothing starts, and the report says the review
   * changed. Said again in a recording that starts with B on screen, it
   * approves B.
   */
  it("approves only a review that was on screen for the whole of the spoken approval", async () => {
    vi.useFakeTimers();
    const mic = scriptedVoice();
    const { trust, started, Reviews } = reviewHarness();
    render(<><DeckShell runtime={runtime(resolver(result(APPROVE_REVIEW)), mic.voice)} /><Reviews /></>);

    await turnVoiceOn(mic.voice);
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    mic.speaking();
    await poll();
    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
    await act(async () => { fireEvent.click(screen.getByText("open B")); await Promise.resolve(); await Promise.resolve(); });
    mic.say("approve project commands");
    await poll();
    expect(trust.approveProjectTrust).not.toHaveBeenCalled();
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/b");
    expect(screen.getByText(REVIEW_MOVED_ON)).toBeInTheDocument();

    mic.say("approve project commands");
    await poll();
    await flush();
    expect(trust.approveProjectTrust).toHaveBeenCalledTimes(1);
    expect(started).toEqual(["/work/b"]);
  });

  /**
   * PR #2752 review (Qodo). Scenario: with no review on screen, the user says
   * "approve project commands"; before the microphone has taken the words,
   * review A opens. Nothing is approved and the report says the review
   * changed: the words were said before A was on screen.
   */
  it("does not let a review that appeared after the words were spoken take them", async () => {
    vi.useFakeTimers();
    const mic = scriptedVoice();
    const { trust, started, Reviews } = reviewHarness();
    render(<><DeckShell runtime={runtime(resolver(result(APPROVE_REVIEW)), mic.voice)} /><Reviews /></>);

    await turnVoiceOn(mic.voice);
    mic.onset();
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-project")).toHaveTextContent("/work/a");
    mic.say("approve project commands");
    await poll();
    await flush();
    expect(trust.approveProjectTrust).not.toHaveBeenCalled();
    expect(started).toEqual([]);
    expect(screen.getByText(REVIEW_MOVED_ON)).toBeInTheDocument();
  });

  /**
   * PR #2752 review (Qodo, Greptile). Scenario: review A is on screen and the
   * user says "open the overview and approve project commands"; while the
   * words are transcribed, A is cancelled and review B opens. The overview
   * opens, the approval step is refused, and B is not approved.
   */
  it("holds a chain's later approval step to the review the sentence was spoken against", async () => {
    vi.useFakeTimers();
    const said = "open the overview and approve project commands";
    const voice = automaticVoice(heard(said));
    let finish: (value: VoiceTranscriptionDto) => void = () => {};
    voice.voiceStop.mockImplementation(() => new Promise<VoiceTranscriptionDto>((resolve) => { finish = resolve; }));
    type ChainStep = Extract<VoiceResultDto["outcome"], { kind: "chain" }>["steps"][number];
    const steps: ChainStep[] = [
      { said: "open the overview", action: "open_overview", invoke: "openOverview", params: [], sentence: "Opening the agent dashboard.", screen: "overview" },
      { said: "approve project commands", action: "approve_project_commands", invoke: "approveProjectCommands", params: [], sentence: "Approving the project commands.", screen: "overview" },
    ];
    const { trust, started, Reviews } = reviewHarness();
    render(<><DeckShell runtime={runtime(resolver(result({ kind: "chain", transcript: said, steps, sentence: "Opening the agent dashboard, then approving the project commands." })), voice)} /><Reviews /></>);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(screen.getByText("open A")); await Promise.resolve(); await Promise.resolve(); });
    await completeAutomaticUtterance(voice);
    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
    await act(async () => { fireEvent.click(screen.getByText("open B")); await Promise.resolve(); await Promise.resolve(); });
    await act(async () => { finish(transcription(heard(said))); await Promise.resolve(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_CHAIN_SETTLE_MS * 2); });
    await flush();

    expect(trust.approveProjectTrust).not.toHaveBeenCalled();
    expect(started).toEqual([]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent("Step 2 (“approve project commands”) was refused: the project commands review changed. Step 1 (“open the overview”) ran.");
    await act(async () => { fireEvent.click(within(screen.getByTestId("project-trust-dialog")).getByRole("button", { name: "Cancel" })); await Promise.resolve(); });
  });

  /** Two connected decks, each asking the "Let agents stop the deck?" question, deck A shown first while it asks. */
  function askingFleet(base: VoiceRuntime, aAsking: boolean, revisionA = 1): VoiceRuntime["fleet"] {
    const ask = (requestId: string, paneName: string) => ({ requestId, key: "stop-deck", paneId: "p-1", paneName, folder: "/srv/app", askedAt: "2026-12-08T00:00:00Z" });
    const [deck] = base.fleet;
    return [
      { ...deck, connection: { ...deck.connection, agentPermissions: { revision: revisionA, requests: aAsking ? [ask("aa".repeat(16), "coder on A")] : [], stopDeckAllowed: aAsking ? undefined : false } } },
      { ...deck, connection: { ...deck.connection, deckId: "lab-deck", agentPermissions: { revision: 1, requests: [ask("bb".repeat(16), "coder on B")] } } },
    ] as unknown as VoiceRuntime["fleet"];
  }

  const LET_AGENTS_STOP = { kind: "dispatch" as const, transcript: "let agents stop the deck", action: "let_agents_stop_deck", invoke: "letAgentsStopDeck", params: [], sentence: "Letting agents stop the deck." };

  /**
   * PR #2733 review (Qodo, inline 4840424269). Scenario: deck A's "Let agents
   * stop the deck?" question is on screen and the user says "let agents stop
   * the deck"; while the words are still being transcribed, another client
   * answers deck A and deck B's question takes its place. When the
   * transcription completes, neither deck is answered, and the user is told
   * the question changed after they spoke.
   */
  it("answers neither deck's stop question when another deck's replaced it during transcription", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("let agents stop the deck"));
    let finish: (value: VoiceTranscriptionDto) => void = () => {};
    voice.voiceStop.mockImplementation(() => new Promise<VoiceTranscriptionDto>((resolve) => { finish = resolve; }));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);

    /* Another client answers deck A while the words are transcribed. */
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await act(async () => { finish(transcription(heard("let agents stop the deck"))); await Promise.resolve(); });
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
  });

  /** {@link askingFleet} with only deck A able to ask: deck B has no question. */
  function aloneFleet(base: VoiceRuntime, revisionA: number): VoiceRuntime["fleet"] {
    return askingFleet(base, true, revisionA).map((deck, at) => at === 0 ? deck : { ...deck, connection: { ...deck.connection, agentPermissions: { revision: 1, requests: [] } } }) as unknown as VoiceRuntime["fleet"];
  }

  /** A microphone whose one stop waits for the test: `finish` hands it the transcription. */
  function pendingStopVoice(said: string) {
    const voice = automaticVoice(heard(said));
    const stop: { finish: (value: VoiceTranscriptionDto) => void } = { finish: () => {} };
    voice.voiceStop.mockImplementation(() => new Promise<VoiceTranscriptionDto>((resolve) => { stop.finish = resolve; }));
    return { voice, finish: () => stop.finish(transcription(heard(said))) };
  }

  /** The user puts the stop question away with Esc, once its keys have armed. */
  async function putQuestionAway() {
    await act(async () => { await vi.advanceTimersByTimeAsync(AGENT_PERMISSION_KEYS_ARM_MS * 2); });
    await act(async () => { fireEvent.keyDown(window, { key: "Escape" }); await Promise.resolve(); await Promise.resolve(); });
  }

  /**
   * PR #2733 audit round 6, P2. Scenario: deck A's stop question is on screen
   * and the user says "let agents stop the deck"; while the words are being
   * transcribed, they press Esc, and an agent asks again, so the same
   * question comes back. When the transcription completes, nothing is
   * answered and the user is told the question changed.
   */
  it("does not answer a stop question put away and asked again while its answer was transcribed", async () => {
    vi.useFakeTimers();
    const { voice, finish } = pendingStopVoice("let agents stop the deck");
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 1) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);

    await putQuestionAway();
    expect(screen.queryByTestId("agent-permission-pane")).toBeNull();
    view.rerender(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await act(async () => { finish(); await Promise.resolve(); });
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 audit round 6, P2. Scenario: deck A's stop question is on screen
   * and the user says "let agents stop the deck"; while the answer is being
   * worked out (after the transcription), they press Esc and an agent asks
   * again, so the same question comes back. When the answer arrives, nothing
   * is answered and the user is told the question changed.
   */
  it("does not answer a stop question put away and asked again while its answer was resolved", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("let agents stop the deck"));
    const { resolveVoice, settle } = deferredResolver();
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 1) }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await flush();
    expect(resolveVoice).toHaveBeenCalledWith("let agents stop the deck");

    await putQuestionAway();
    view.rerender(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await settle(result(LET_AGENTS_STOP));
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 audit round 6, P2. Scenario: decks A and B both ask, A's question
   * on screen; the user says "let agents stop the deck", and while the words
   * are transcribed they press Esc (B's question shows), then an agent on A
   * asks again (A's question is back). When the transcription completes,
   * neither deck is answered and the user is told the question changed.
   */
  it("answers neither deck when the stop question went from A to B and back while the answer was transcribed", async () => {
    vi.useFakeTimers();
    const { voice, finish } = pendingStopVoice("let agents stop the deck");
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);

    await putQuestionAway();
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await act(async () => { finish(); await Promise.resolve(); });
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 audit round 6, P2 (control). Scenario: deck A's stop question is
   * on screen and the user says "let agents stop the deck"; while the words
   * are transcribed, the deck's state moves on (its revision changes) but the
   * same question stays on screen throughout. When the transcription
   * completes, deck A is answered.
   */
  it("answers a stop question that stayed on screen while the app redrew it during transcription", async () => {
    vi.useFakeTimers();
    const { voice, finish } = pendingStopVoice("let agents stop the deck");
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 1) }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);

    view.rerender(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 2) }} />);
    view.rerender(<DeckShell runtime={{ ...base, fleet: aloneFleet(base, 3) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await act(async () => { finish(); await Promise.resolve(); });
    await flush();

    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), true);
    expect(screen.queryByText(AGENT_PERMISSION_CHANGED)).toBeNull();
  });

  /**
   * PR #2733 review (Qodo, inline 4840424269). Scenario: the user says "let
   * agents" while deck A's question is on screen, pauses, and deck B's
   * question replaces it before they finish with "stop the deck". The two
   * halves are joined, but they were spoken against different questions, so
   * neither deck is answered and the user is told the question changed.
   */
  it("answers neither deck's stop question from words joined across a change of question", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("let agents") },
      { outcome: heard("stop the deck"), status: { speech: true } },
    ]);
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => (
      /^let agents stop the deck$/i.test(utterance)
        ? result({ ...LET_AGENTS_STOP, transcript: utterance })
        : result({ kind: "no_match", transcript: utterance, sentence: `Heard: “${utterance}” — no matching action.` })
    ));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });
    await flush();

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toContain("let agents stop the deck");
    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * A microphone whose status reads the test answers by hand, in any order:
   * each poll's read waits in `pending` until `answer` resolves it. Its stops
   * answer `outcomes` in turn.
   */
  function handVoice(outcomes: VoiceTranscriptionOutcomeDto[]) {
    const pending: Array<(status: Partial<VoiceStatusDto>) => void> = [];
    const voiceStart = vi.fn(async () => voiceStatus({ state: "recording", available: true, backend: "remote" }));
    let stopped = 0;
    const voice = voiceControls({
      voiceStart,
      voiceStatus: vi.fn(() => voiceStart.mock.calls.length === 0
        ? Promise.resolve(voiceStatus({ available: true, backend: "remote" }))
        : new Promise<VoiceStatusDto>((resolve) => {
          pending.push((status) => resolve(voiceStatus({ state: "recording", available: true, backend: "remote", ...status })));
        })),
      voiceStop: vi.fn(async () => transcription(outcomes[Math.min(stopped++, outcomes.length - 1)])),
    });
    /** One more poll tick: its read joins `pending`, and its index is returned. */
    const tick = async () => {
      const before = pending.length;
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
      expect(pending.length).toBe(before + 1);
      return before;
    };
    const answer = async (index: number, status: Partial<VoiceStatusDto>) => {
      await act(async () => { pending[index](status); await Promise.resolve(); });
      await flush();
    };
    /** How many status reads have been asked so far. */
    const reads = () => pending.length;
    return { voice, tick, answer, reads };
  }

  /**
   * PR #2733 audit P1. Scenario: a runtime that reports no speech detection
   * at all (`speech` omitted) is recording while deck A's stop question is on
   * screen; deck B's question replaces it before the recording's done status
   * arrives. Neither deck is answered, and the user is told the question
   * changed.
   */
  it("audit_no_speech_runtime_must_not_answer_a_replacement_question", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("let agents stop the deck"));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await completeAutomaticUtterance(voice);
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 audit P1. Scenario: a status read asked while deck A's question
   * showed and nobody had spoken comes back late, saying `speech: false`,
   * after the user spoke and deck B's question replaced A's; the recording
   * then ends with `speech: true`. Neither deck is answered.
   */
  it("audit_delayed_no_speech_status_must_not_rebind_spoken_answer", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("let agents stop the deck")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    const silentRead = await tick();
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    await answer(silentRead, { speech: false });
    await answer(await tick(), { state: "done", speech: true });

    expect(voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 audit P1. Scenario: two status reads overlap while deck A's
   * question shows; the newer says `speech: true` first, deck B's question
   * replaces A's, and only then does the older read return `speech: false`.
   * When the recording ends, neither deck is answered.
   */
  it("answers neither deck's stop question when an older silent status arrives after a newer speaking one", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("let agents stop the deck")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    const older = await tick();
    const newer = await tick();
    await answer(newer, { speech: true });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    await answer(older, { speech: false });
    await answer(await tick(), { state: "done", speech: true });

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 review (Qodo, inline 4841109693). Scenario: the user switches
   * from deck A's stop question to deck B's while the microphone records,
   * before it has reported any speech (it says `speech: false`), then speaks
   * "let agents stop the deck". Neither deck is answered and the user is told
   * the question changed; saying it again, in the next recording segment,
   * answers deck B.
   */
  it("answers neither deck when the question changes while recording, then answers the next utterance", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("let agents stop the deck"), heard("let agents stop the deck")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    await answer(await tick(), { speech: false });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await answer(await tick(), { speech: false });
    await answer(await tick(), { speech: true });
    await answer(await tick(), { state: "done", speech: true });

    expect(voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();

    /* The next utterance's segment started after the change: it answers B. */
    await answer(await tick(), { state: "done", speech: true });
    expect(voice.voiceStop).toHaveBeenCalledTimes(2);
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith("lab-deck", "bb".repeat(16), true);
  });

  /**
   * PR #2733 review R1. Scenario: with deck A's stop question on screen, the
   * user says "open the overview and let agents stop the deck" in an agent's
   * pane; the first
   * step runs, and deck B's question replaces A's before the second step.
   * The second step answers neither deck, and the row says it was refused
   * and that the first step ran.
   */
  it("holds a chain's later stop-question step to the question the sentence was spoken against", async () => {
    vi.useFakeTimers();
    const said = "open the overview and let agents stop the deck";
    const voice = automaticVoice(heard(said));
    type ChainStep = Extract<VoiceResultDto["outcome"], { kind: "chain" }>["steps"][number];
    const steps: ChainStep[] = [
      { said: "open the overview", action: "open_overview", invoke: "openOverview", params: [], sentence: "Opening the agent dashboard.", screen: "agent" },
      { said: "let agents stop the deck", action: "let_agents_stop_deck", invoke: "letAgentsStopDeck", params: [], sentence: "Letting agents stop the deck.", screen: "overview" },
    ];
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result({ kind: "chain", transcript: said, steps, sentence: "Opening the agent dashboard, then letting agents stop the deck." })), voice), answerAgentPermission } as VoiceRuntime;
    /* Said in the Planner's pane, which the first step closes. */
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} initialView={PLANNER_PANE} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    await flush();
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_CHAIN_SETTLE_MS * 2); });
    await flush();

    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByTestId("voice-report")).toHaveTextContent("Step 2 (“let agents stop the deck”) was refused: the question on screen changed around the time you spoke. Step 1 (“open the overview”) ran.");
  });

  /**
   * PR #2733 review R7. Scenario: the user says "um" while deck A's question
   * is replaced by deck B's, then, in the next recording segment, "let agents
   * stop the deck". The joined sentence matches nothing, so the new words are
   * tried alone; they were spoken entirely against deck B's question, so
   * they answer deck B.
   */
  it("answers with the new words' own question when a joined sentence falls back to them", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("um"), status: { speech: true } },
      { outcome: heard("let agents stop the deck"), status: { speech: true } },
    ]);
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => (
      /^let agents stop the deck$/i.test(utterance)
        ? result({ ...LET_AGENTS_STOP, transcript: utterance })
        : result({ kind: "no_match", transcript: utterance, sentence: `Heard: “${utterance}” — no matching action.` })
    ));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    await completeAutomaticUtterance(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });
    await flush();

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toEqual(["um", "um let agents stop the deck", "let agents stop the deck"]);
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith("lab-deck", "bb".repeat(16), true);
  });

  /** Both decks of {@link askingFleet}, neither asking the "Let agents stop the deck?" question. */
  function quietFleet(base: VoiceRuntime): VoiceRuntime["fleet"] {
    return askingFleet(base, false).map((deck) => ({ ...deck, connection: { ...deck.connection, agentPermissions: { revision: 1, requests: [] } } })) as unknown as VoiceRuntime["fleet"];
  }

  /**
   * PR #2733 review (narrowing of Qodo 4841109693's rule to replacement).
   * Scenario: voice is listening with no "Let agents stop the deck?" question
   * on screen; deck A's question pops up while the microphone records, and
   * the user says "let agents stop the deck". Deck A is answered: a question
   * that appears during the recording binds it, it does not make it unsure.
   */
  it("answers the stop question that appeared while the microphone was recording", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("let agents stop the deck"));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: quietFleet(base) }} />);

    await turnVoiceOn(voice);
    expect(screen.queryByTestId("agent-permission-pane")).toBeNull();
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);
    await flush();

    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), true);
    expect(screen.queryByText(AGENT_PERMISSION_CHANGED)).toBeNull();
  });

  /**
   * PR #2733 review (narrowing). Scenario: voice is listening with no stop
   * question on screen; deck A's question appears while the microphone
   * records, and deck B's replaces it before the recording ends. Neither deck
   * is answered: once the recording is bound to the question that appeared,
   * a replacement leaves it unsure.
   */
  it("answers neither deck when a question that appeared while recording is then replaced", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("let agents stop the deck")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: quietFleet(base) }} />);

    await turnVoiceOn(voice);
    await answer(await tick(), { speech: false });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await answer(await tick(), { speech: false });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await answer(await tick(), { state: "done", speech: true });

    expect(voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 review (narrowing). Scenario: with no stop question on screen
   * the user says "let agents", pauses while deck A's question pops up, and
   * finishes with "stop the deck". The joined sentence was spoken against no
   * question and then deck A's, so it answers deck A.
   */
  it("answers the stop question that appeared between two joined halves of a sentence", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([
      { outcome: heard("let agents") },
      { outcome: heard("stop the deck"), status: { speech: true } },
    ]);
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => (
      /^let agents stop the deck$/i.test(utterance)
        ? result({ ...LET_AGENTS_STOP, transcript: utterance })
        : result({ kind: "no_match", transcript: utterance, sentence: `Heard: “${utterance}” — no matching action.` })
    ));
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: quietFleet(base) }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS * 2); });
    await flush();

    expect(resolveVoice.mock.calls.map(([utterance]) => utterance)).toContain("let agents stop the deck");
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), true);
  });

  const KEEP_IT_TO_ME = { kind: "dispatch" as const, transcript: "keep it to me", action: "keep_deck_stop_to_me", invoke: "keepDeckStopToMe", params: [], sentence: "Keeping stopping the deck to you." };

  /**
   * PR #2733 review, round 5 (the strict rule). Scenario: decks A and B both
   * ask "Let agents stop the deck?", A's shown first; the user says "let
   * agents stop the deck", which answers A and brings up B's question while
   * the next recording is already open. The user's first "keep it to me" to B
   * is refused, because B's question took A's place during that recording;
   * said again, it answers B.
   */
  it("round5_answering_deck_a_refuses_the_first_answer_to_deck_b_once", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: heard("let agents stop the deck") }, { outcome: heard("keep it to me") }, { outcome: heard("keep it to me") }]);
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => result(utterance === "keep it to me" ? KEEP_IT_TO_ME : LET_AGENTS_STOP));
    const answerAgentPermission = vi.fn(async (_deckId: string, _requestId: string, allowed: boolean) => ({ allowed, alreadyAnswered: false }));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await completeAutomaticUtterance(voice);
    await flush();
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), true);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");

    /* The first answer to B: its recording opened while A's question showed. */
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    await flush();
    expect(voice.voiceStop).toHaveBeenCalledTimes(2);
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();

    /* Said again, in a recording that opened with B's question on screen. */
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    await flush();
    expect(voice.voiceStop).toHaveBeenCalledTimes(3);
    expect(answerAgentPermission).toHaveBeenCalledTimes(2);
    expect(answerAgentPermission).toHaveBeenLastCalledWith("lab-deck", "bb".repeat(16), false);
  });

  /**
   * PR #2733 review, round 5 (reviewer 2, carried audio). Scenario: decks A
   * and B both ask, A's shown; the user says "let agents stop the deck" and,
   * while those words are still being transcribed and A's question still
   * shows, says it again. The first answers A and brings up B's question; the
   * repetition, recorded while A's question showed, does not answer B.
   */
  it("round5_a_repetition_spoken_while_deck_a_showed_does_not_answer_deck_b", async () => {
    vi.useFakeTimers();
    const voice = sequencedVoice([{ outcome: heard("let agents stop the deck") }, { outcome: heard("let agents stop the deck") }]);
    let finish: (value: VoiceTranscriptionDto) => void = () => {};
    let stops = 0;
    voice.voiceStop.mockImplementation(() => {
      stops += 1;
      return stops === 1
        ? new Promise<VoiceTranscriptionDto>((resolve) => { finish = resolve; })
        : Promise.resolve(transcription(heard("let agents stop the deck")));
    });
    const answerAgentPermission = vi.fn(async (_deckId: string, _requestId: string, allowed: boolean) => ({ allowed, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    await completeAutomaticUtterance(voice);
    /* Still transcribing, with A's question on screen: the repetition is being recorded now. */
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    await act(async () => { finish(transcription(heard("let agents stop the deck"))); await Promise.resolve(); });
    await flush();
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), true);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");

    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    await flush();
    expect(voice.voiceStop).toHaveBeenCalledTimes(2);
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /** Three connected decks, A, B and C, each asking the stop question while `asking` says so (A's is shown first, then B's, then C's). */
  function threeDecks(base: VoiceRuntime, asking: [boolean, boolean, boolean]): VoiceRuntime["fleet"] {
    const ids = ["aa", "bb", "cc"] as const;
    const [deck] = base.fleet;
    return ids.map((id, index) => ({
      ...deck,
      connection: {
        ...deck.connection,
        ...(index === 0 ? {} : { deckId: `deck-${id}` }),
        agentPermissions: asking[index]
          ? { revision: 1, requests: [{ requestId: id.repeat(16), key: "stop-deck", paneId: "p-1", paneName: `coder on ${id}`, folder: "/srv/app", askedAt: "2026-12-08T00:00:00Z" }] }
          : { revision: 2, requests: [], stopDeckAllowed: false },
      },
    })) as unknown as VoiceRuntime["fleet"];
  }

  /**
   * Decks A, B and C all ask the stop question; the user answers A by voice
   * with "keep it to me", and A's save is held until `save` is called (or
   * forever). Answers what the three-deck probes share.
   */
  async function answerDeckAOfThree(outcomes: VoiceTranscriptionOutcomeDto[]) {
    const { voice, tick, answer, reads } = handVoice(outcomes);
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(async (utterance) => (
      utterance === "keep it to me" ? result(KEEP_IT_TO_ME)
        : utterance === "open settings" ? result(OPEN_SETTINGS_DISPATCH)
          : result({ ...LET_AGENTS_STOP, transcript: utterance })
    ));
    let save: () => void = () => {};
    const answerAgentPermission = vi.fn((_deckId: string, _requestId: string, allowed: boolean) => (
      _requestId === "aa".repeat(16)
        ? new Promise<{ allowed: boolean; alreadyAnswered: boolean }>((resolve) => { save = () => resolve({ allowed, alreadyAnswered: false }); })
        : Promise.resolve({ allowed, alreadyAnswered: false })
    ));
    const base = { ...runtime(resolveVoice, voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: threeDecks(base, [true, true, true]) }} />);
    await turnVoiceOn(voice);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on aa");
    await answer(await tick(), { state: "done", speech: true });
    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).toHaveBeenCalledWith(base.fleet[0].connection.deckId, "aa".repeat(16), false);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on bb");
    /* Another client answers B: C's question takes its place. */
    const replaceBWithC = () => {
      view.rerender(<DeckShell runtime={{ ...base, fleet: threeDecks(base, [true, false, true]) }} />);
      expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on cc");
    };
    return { voice, tick, answer, reads, answerAgentPermission, replaceBWithC, save: () => save() };
  }

  /**
   * PR #2733 audit, round 5 (P2, three-deck substitution). Scenario: decks A,
   * B and C all ask; the user answers A with "keep it to me" and, while A's
   * answer is still being saved, starts saying "let agents stop the deck" with
   * B's question on screen (in a recording that began with it there); another
   * client answers B and C's question takes its place. A's save then
   * finishes. Neither B nor C is answered: nothing treats C's arrival as the
   * result of the user's own answer to A.
   */
  it("round5_three_deck_substitution_is_refused", async () => {
    vi.useFakeTimers();
    const { tick, answer, answerAgentPermission, replaceBWithC, save } = await answerDeckAOfThree([heard("keep it to me"), SILENT, heard("let agents stop the deck")]);
    /* A recording that starts with B's question on screen. */
    await answer(await tick(), { state: "done", speech: true });
    const speaking = await tick();
    replaceBWithC();
    await act(async () => { save(); await Promise.resolve(); });
    await flush();
    await answer(speaking, { state: "done", speech: true });

    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on cc");
  });

  /**
   * PR #2733 audit, round 5 (P2, the voice-toggle variant). Scenario: decks
   * A, B and C all ask; the user answers A with "keep it to me" and A's save
   * never finishes; voice is switched off, a minute passes, and voice is
   * switched on again with B's question on screen. Another client answers B
   * and C's question takes its place while the user says "let agents stop the
   * deck". C is not answered.
   */
  it("round5_three_deck_substitution_after_a_voice_toggle_is_refused", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer, reads, answerAgentPermission, replaceBWithC } = await answerDeckAOfThree([heard("keep it to me"), heard("let agents stop the deck")]);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); await Promise.resolve(); });
    await flush();
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    const asked = reads();
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); await Promise.resolve(); });
    /* Turning voice on reads the microphone's status first. */
    expect(reads()).toBe(asked + 1);
    await answer(asked, { state: "idle" });
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
    expect(voice.voiceStart.mock.calls.length).toBeGreaterThan(2);

    const speaking = await tick();
    replaceBWithC();
    await answer(speaking, { state: "done", speech: true });

    expect(answerAgentPermission).toHaveBeenCalledTimes(1);
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * PR #2733 review, round 5 (the strict rule's scope). Scenario: deck A's
   * stop question is on screen when the microphone starts; another client
   * answers it and deck B's question takes its place while the user says
   * "open settings". Settings opens: a recording made unsure by the question
   * changing refuses only an answer to the question, and nothing is answered.
   */
  it("round5_an_unrelated_command_runs_after_the_question_changed", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("open settings")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(OPEN_SETTINGS_DISPATCH)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);

    await turnVoiceOn(voice);
    await answer(await tick(), { speech: false });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await answer(await tick(), { state: "done", speech: true });

    expect(voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("settings-panel")).toBeInTheDocument();
    expect(screen.queryByText(AGENT_PERMISSION_CHANGED)).toBeNull();
    expect(answerAgentPermission).not.toHaveBeenCalled();
  });
  /**
   * PR #2733 audit, round 4 (P1; reviewer M3). Scenario: voice is listening
   * with no stop question on screen; between two of the microphone's status
   * reads, deck A's question appears and deck B's replaces it; the user's
   * "let agents stop the deck" then ends the recording. Neither deck is
   * answered, and the user is told the question changed.
   */
  it("round4_stop_question_appeared_and_replaced_between_two_status_reads_is_refused", async () => {
    vi.useFakeTimers();
    const { voice, tick, answer } = handVoice([heard("let agents stop the deck")]);
    const answerAgentPermission = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const base = { ...runtime(resolver(result(LET_AGENTS_STOP)), voice), answerAgentPermission } as VoiceRuntime;
    const view = render(<DeckShell runtime={{ ...base, fleet: quietFleet(base) }} />);

    await turnVoiceOn(voice);
    await answer(await tick(), { speech: false });
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, true) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on A");
    view.rerender(<DeckShell runtime={{ ...base, fleet: askingFleet(base, false, 2) }} />);
    expect(screen.getByTestId("agent-permission-pane")).toHaveTextContent("coder on B");
    await answer(await tick(), { state: "done", speech: true });

    expect(voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(answerAgentPermission).not.toHaveBeenCalled();
    expect(screen.getByText(AGENT_PERMISSION_CHANGED)).toBeInTheDocument();
  });

  /**
   * A microphone that outlives the panel in front of it.
   *
   * Every other fake in this file answers from inside the call it is in; this
   * one keeps the state Rust's `CaptureSession` keeps, so a panel can vanish
   * while the device is still open. That is what a hard webview reload, a
   * crashed web-content process or a destroyed window does to a passive-effect
   * cleanup: the cleanup may not run at all, and if it does its asynchronous
   * IPC may never reach Rust.
   *
   * `voiceStart` refuses the way the live command refuses, because that refusal
   * is the whole of why a stale session matters — `CaptureState::accepts_start`
   * takes idle, done and failed and nothing else, so a panel that renders
   * `Voice off` over a live recording cannot get out of it by pressing the
   * button.
   */
  function survivingMicrophone() {
    let state: VoiceStatusDto["state"] = "idle";
    let swallowNextRelease = false;
    let rejectNextRelease = false;
    const live = { available: true, backend: "remote" as const };
    const controls = voiceControls({
      voiceStatus: vi.fn(async () => voiceStatus({ ...live, state })),
      voiceStart: vi.fn(async () => {
        if (state === "recording" || state === "transcribing") {
          throw "cannot start the microphone: a recording is already running";
        }
        state = "recording";
        return voiceStatus({ ...live, state });
      }),
      voiceStop: vi.fn(async () => {
        state = "done";
        return transcription(heard("show me every agent"));
      }),
      voiceCancel: vi.fn(() => {
        if (swallowNextRelease) {
          swallowNextRelease = false;
          // The webview went away mid-call: Rust never hears it, and the
          // promise never settles.
          return new Promise<VoiceStatusDto>(() => {});
        }
        if (rejectNextRelease) {
          rejectNextRelease = false;
          return Promise.reject("the microphone call failed: the device would not let go");
        }
        state = "idle";
        return Promise.resolve(voiceStatus({ ...live, state }));
      }),
    });
    return {
      controls,
      state: () => state,
      /** The next release never reaches Rust, the way a lost webview's does not. */
      loseTheNextRelease: () => { swallowNextRelease = true; },
      /** The next release is refused while Rust continues holding the session. */
      refuseTheNextRelease: () => { rejectNextRelease = true; },
    };
  }

  /**
   * Scenario: voice is on, the webview is lost so the panel's own release never
   * completes, and a replacement panel mounts against the microphone Rust is
   * still holding. The new panel reconciles rather than rendering `Voice off`
   * over a live device, and the next press opens a microphone instead of being
   * refused.
   */
  it("reconciles a replacement panel against the microphone the lost one left open", async () => {
    const mic = survivingMicrophone();
    const first = render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);

    await turnVoiceOn(mic.controls);
    expect(mic.state()).toBe("recording");

    mic.loseTheNextRelease();
    first.unmount();
    await flush();
    expect(mic.state()).toBe("recording");

    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);
    await flush();

    expect(mic.state()).toBe("idle");
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");

    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); await Promise.resolve(); });

    expect(mic.state()).toBe("recording");
    expect(voiceButton()).toHaveTextContent(/voice\s+on/i);
  });

  /**
   * Scenario: a replacement panel finds the recording its predecessor left
   * open, but Rust refuses the reconcile release. The button must keep a
   * not-released presentation instead of claiming the microphone is off.
   */
  it("does not claim Voice off when mount reconciliation cannot release the microphone", async () => {
    const mic = survivingMicrophone();
    const first = render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);

    await turnVoiceOn(mic.controls);
    mic.loseTheNextRelease();
    first.unmount();
    await flush();
    expect(mic.state()).toBe("recording");

    mic.refuseTheNextRelease();
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);
    await flush();

    expect(mic.state()).toBe("recording");
    expect(voiceButton()).not.toHaveTextContent(/voice\s+off/i);
    expect(voiceButton().querySelector("svg.lucide-mic-off")).toBeNull();
    expect(voiceButton()).not.toHaveAttribute("aria-pressed", "false");
  });

  /**
   * Scenario: the reconcile above could not release the device, and the user
   * presses Voice. The press must RETRY the release rather than try to start a
   * recording Rust would refuse, and the button must end at off once it works.
   *
   * The recovery half of the case above: a presentation that never resolves is
   * only half a fix, and the press that looks like *turn it on* is the one the
   * user has.
   */
  it("retries the release when the button is pressed after a failed reconcile", async () => {
    const mic = survivingMicrophone();
    const first = render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);

    await turnVoiceOn(mic.controls);
    mic.loseTheNextRelease();
    first.unmount();
    await flush();

    mic.refuseTheNextRelease();
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);
    await flush();
    expect(mic.state()).toBe("recording");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(/press voice again/i);

    await act(async () => { fireEvent.click(voiceButton()); });
    await flush();

    // The retry released it, and nothing tried to start a second recording
    // over the one Rust was holding.
    expect(mic.state()).toBe("idle");
    expect(mic.controls.voiceStart).toHaveBeenCalledTimes(1);
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
  });

  /**
   * Scenario: the mount reconcile's status read fails, so the panel settles to
   * off knowing nothing — and the press that follows finds a session Rust IS
   * holding and cannot release. The press must not fall through to
   * `voiceStart`, which `accepts_start` refuses anyway, and must not leave the
   * button off over a device that is open.
   *
   * The sibling of the mount-reconcile case, on the path that HAS a press to
   * report against — `turnOn` reconciles again for exactly this reason. It used
   * to end at `off` with an error sentence beside it, which is a better answer
   * than silence and is still the wrong word on the only indication the
   * microphone is open.
   */
  it("does not claim Voice off when a press cannot release the held microphone", async () => {
    const refusal = "the microphone call failed: the device would not let go";
    // Rust is already holding a recording no panel in this test ever started —
    // a session that outlived the webview that opened it.
    let firstStatus = true;
    const voice = voiceControls({
      voiceStatus: vi.fn(async () => {
        if (firstStatus) {
          firstStatus = false;
          // The mount reconcile learns nothing, so it settles to off: this is
          // the state the press starts from.
          throw "the status call failed";
        }
        return voiceStatus({ state: "recording", available: true, backend: "local" });
      }),
      voiceStart: vi.fn(async () => { throw "cannot start the microphone: a recording is already running"; }),
      voiceCancel: vi.fn(async () => { throw refusal; }),
    });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);
    await flush();
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);

    await act(async () => { fireEvent.click(voiceButton()); });
    await flush();

    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);
    expect(voice.voiceStart).not.toHaveBeenCalled();
    expect(voiceButton()).not.toHaveTextContent(/voice\s+off/i);
    expect(voiceButton().querySelector("svg.lucide-mic-off")).toBeNull();
    expect(voiceButton()).not.toHaveAttribute("aria-pressed", "false");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(refusal);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(/press voice again/i);
  });

  /**
   * Scenario: the panel is freshly mounted and the microphone has not answered
   * yet. The button says it is finding out rather than claiming the device is
   * closed, and settles to off once the answer arrives.
   */
  it("does not claim Voice off before the microphone has answered", async () => {
    const mic = survivingMicrophone();
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), mic.controls)} />);

    expect(voiceButton()).not.toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "mixed");

    await flush();

    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
  });

  /**
   * Scenario: turn Voice off and hold the release in flight. The button must
   * not say `Voice off` until Rust has acknowledged the device is gone, and a
   * second press meanwhile must not race the release.
   */
  it("does not claim Voice off until the release has completed", async () => {
    let release: (status: VoiceStatusDto) => void = () => {};
    const voice = voiceControls({
      voiceStatus: vi.fn(async () => voiceStatus({ available: true, backend: "remote" })),
      voiceCancel: vi.fn(() => new Promise<VoiceStatusDto>((resolve) => { release = resolve; })),
    });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });

    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);
    expect(voiceButton()).not.toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");

    // Serialised rather than racing: nothing is started over a device Rust has
    // not let go of, and no second release is fired at it either.
    await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });
    expect(voice.voiceStart).toHaveBeenCalledTimes(1);
    expect(voice.voiceCancel).toHaveBeenCalledTimes(1);

    await act(async () => { release(voiceStatus()); await Promise.resolve(); });

    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
  });

  /**
   * Scenario: releasing the microphone is refused. The button keeps saying the
   * device may still be open, the report carries the refusal and says to press
   * again, and pressing again releases it.
   */
  it("keeps a truthful indication and retries when the release is refused", async () => {
    const refusal = "the microphone call failed: the device would not let go";
    let refuse = true;
    let started = false;
    const voice = voiceControls({
      voiceStatus: vi.fn(async () => voiceStatus({
        state: started ? "recording" : "idle",
        available: true,
        backend: "remote",
      })),
      voiceStart: vi.fn(async () => {
        started = true;
        return voiceStatus({ state: "recording", available: true, backend: "remote" });
      }),
      voiceCancel: vi.fn(async () => {
        if (refuse) throw refusal;
        started = false;
        return voiceStatus();
      }),
    });
    render(<DeckShell runtime={runtime(resolver(result(DISPATCH)), voice)} />);

    await turnVoiceOn(voice);
    await act(async () => { fireEvent.click(voiceButton()); });
    await flush();

    expect(voiceButton()).not.toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(refusal);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(/press voice again/i);

    refuse = false;
    await act(async () => { fireEvent.click(voiceButton()); });
    await flush();

    expect(started).toBe(false);
    expect(voiceButton()).toHaveTextContent(/voice\s+off/i);
    expect(voiceButton()).toHaveAttribute("aria-pressed", "false");
  });
});

describe("voice reading (PRD #1497, decisions 1–7 of 2026-10-09)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    window.localStorage.clear();
    window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: false, media: query, onchange: null,
      addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
    })));
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  /**
   * A system voice that records each utterance. Silent, it never finishes
   * one, so the app stays "speaking"; otherwise each ends on the next tick, so
   * everything queued is heard in turn.
   */
  function synth(silent: boolean, finished: string[]) {
    const spoken: string[] = [];
    vi.stubGlobal("SpeechSynthesisUtterance", class { onend: (() => void) | null = null; onerror: (() => void) | null = null; constructor(public text: string) {} });
    vi.stubGlobal("speechSynthesis", {
      speak: vi.fn((utterance: { text: string; onend: (() => void) | null }) => {
        spoken.push(utterance.text);
        if (!silent) setTimeout(() => {
          finished.push(utterance.text);
          utterance.onend?.();
        }, 0);
      }),
      cancel: vi.fn(),
    });
    return spoken;
  }

  function dispatchOf(said: string): VoiceResultDto {
    const [action, invoke, sentence] = said === "reading on" ? ["reading_on", "startReading", "Reading on."]
      : said === "reading off" ? ["reading_off", "stopReading", "Reading off."]
      : said === "typing on" ? ["dictation_on", "startDictation", "Typing on."]
      : ["open_settings", "openSettings", "Opening Settings."];
    return result({ kind: "dispatch", transcript: said, action, invoke, params: [], sentence }, null, "local");
  }

  const NOTICE = "Each finished turn's reply is sent to api.openai.com to be summarised.";

  /**
   * The deck shell with voice on and nothing said yet. `reading` is the
   * Reading switch the settings document starts with; `notice` whether its
   * one-time notice was shown.
   */
  async function mount({ reading = "off", notice = "pending", openPane = false, typing = false, silent = true, holdNotice = false, holdStart, question, questionBridge, runTitle }: { reading?: "on" | "off"; notice?: "pending" | "shown"; openPane?: boolean; typing?: boolean; silent?: boolean; holdNotice?: boolean; holdStart?: Promise<void>; question?: PendingQuestionDto; questionBridge?: Pick<DeckRuntimeState, "resolveVoiceQuestion" | "sendVoiceAnswer" | "cancelVoiceAnswer">; runTitle?: string } = {}) {
    const finished: string[] = [];
    const spoken = synth(silent, finished);
    const steps: Parameters<typeof sequencedVoice>[0] = [];
    const voice = sequencedVoice(steps);
    if (holdStart) {
      const start = voice.voiceStart.getMockImplementation()!;
      voice.voiceStart.mockImplementationOnce(async () => {
        await holdStart;
        return start();
      });
    }
    const resolveVoice = vi.fn(async (said: string) => dispatchOf(said));
    const deck = runtime(resolveVoice, voice);
    Object.assign(deck, questionBridge);
    if (typing) {
      const snapshot = {
        ...deck.snapshot,
        agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? {
          ...agent, displayName: "Planner", status: "running" as const,
          writeLease: "write" as const, agentType: "codex" as const, turn: "working" as const,
          promptKeys: FIXTURE_PROMPT_KEYS.codex, spawnedAtMs: 100,
        } : agent),
      };
      deck.snapshot = snapshot;
      deck.fleet = [snapshot];
    }
    /* PRD #1631 — the open agent waits on `question`, which voice answers. */
    if (question) {
      const snapshot = {
        ...deck.snapshot,
        agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? { ...agent, status: "needs_input" as const, pendingQuestion: question } : agent),
      };
      deck.snapshot = snapshot;
      deck.fleet = [snapshot];
    }
    /* Issue #1668 — Planner is a role of an orchestration run titled `runTitle`. */
    if (runTitle) {
      const snapshot = {
        ...deck.snapshot,
        agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? { ...agent, tab: { kind: "orchestration" as const, name: "build", roleIndex: 0, roleName: "planner", isStartRole: true, displayTitle: runTitle } } : agent),
      };
      deck.snapshot = snapshot;
      deck.fleet = [snapshot];
    }
    let sessions = 0;
    const stopped: number[] = [];
    const sinks = new Map<string, (sentence: { kind: string; text: string; bare?: string }) => void>();
    const consentOn = new Set<() => void>();
    const reader = {
      declareVoiceScreen: vi.fn(),
      voiceSpeechPlan: vi.fn(async () => ({ kind: "system" as const })),
      voiceSpeechAudio: vi.fn(async () => new ArrayBuffer(0)),
      /* As the Rust side does (audit A5), a start is refused until the
         settings on disk have the switch on and the notice recorded. */
      voiceReadingStart: vi.fn(async (target: { agentId: string }, onSentence: (sentence: { kind: string; text: string; bare?: string }) => void) => {
        if (document.voice?.reading !== "on" || document.voice.reading_notice !== "shown") return { kind: "not_enabled" as const, sentence: "Reading is off." };
        sinks.set(target.agentId, onSentence);
        return { kind: "started" as const, session: ++sessions };
      }),
      voiceReadingStop: vi.fn(async (session: number) => { stopped.push(session); }),
      onVoiceReadingConsentOff: vi.fn(async () => () => undefined),
      onVoiceReadingConsentOn: vi.fn(async (listener: () => void) => {
        consentOn.add(listener);
        return () => { consentOn.delete(listener); };
      }),
    };
    Object.assign(deck, reader);
    let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS, voice: { ...DEFAULT_VOICE_SETTINGS, reading, reading_notice: notice } };
    deck.getSettings = vi.fn(async () => ({ settings: structuredClone(document), path: undefined }));
    const saved: DesktopSettingsDto[] = [];
    /* With `holdNotice`, the save that records the notice waits until the
       test releases it, so what happens before it reaches the settings shows. */
    let releaseNotice: () => void = () => undefined;
    const noticeHeld = new Promise<void>((resolve) => { releaseNotice = resolve; });
    deck.saveSettings = vi.fn(async (next: DesktopSettingsDto) => {
      if (holdNotice && next.voice?.reading_notice === "shown" && document.voice?.reading_notice !== "shown") await noticeHeld;
      document = structuredClone(next);
      // As the Rust side reports a save that leaves the switch on.
      if (document.voice?.reading === "on") for (const listener of consentOn) listener();
      saved.push(structuredClone(next));
      return structuredClone(document);
    });
    const view = render(<DeckShell runtime={deck} />);
    await flush();
    if (openPane) fireEvent.click(screen.getByRole("row", { name: /^(\d+\. )?Open (prd-1401 \/ )?(Planner|Plan \/ architecture) agent$/ }));
    await turnVoiceOn(voice);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    await flush();
    const say = async (said: string) => {
      const before = voice.voiceStop.mock.calls.length;
      steps.push({ outcome: heard(said) });
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
      await flush();
      await flush();
      expect(voice.voiceStop).toHaveBeenCalledTimes(before + 1);
    };
    /** Let a speaking voice finish what it is saying, sentence by sentence. */
    const drain = async () => {
      for (let tick = 0; tick < 5; tick += 1) {
        await act(async () => { await vi.advanceTimersByTimeAsync(1); });
        await flush();
      }
    };
    const agents = deck.snapshot.agents.map((agent) => agent.id);
    /** PRD #1631 — the open agent starts waiting on `asked`, as a later snapshot reports it. */
    const ask = async (asked: PendingQuestionDto) => {
      const snapshot = {
        ...deck.snapshot,
        agents: deck.snapshot.agents.map((agent) => agent.id === "planner" ? { ...agent, status: "needs_input" as const, pendingQuestion: asked } : agent),
      };
      deck.snapshot = snapshot;
      deck.fleet = [snapshot];
      view.rerender(<DeckShell runtime={{ ...deck }} />);
      await flush();
    };
    return { deck, voice, steps, reader, spoken, finished, stopped, sinks, say, drain, saved, agents, ask, document: () => document, releaseNotice: () => releaseNotice(), sessions: () => sessions };
  }

  /** Scenario (decisions 1–3): on the deck with no pane open, saying "reading on" turns the Settings switch on through the settings save, reads every agent on the deck, says "Reading on.", and shows the reading indicator. */
  it("turns Reading on by voice from any screen and reads every agent on the deck", async () => {
    const h = await mount();
    expect(screen.queryByTestId("voice-reading-indicator")).toBeNull();
    await h.say("reading on");
    expect(h.document().voice?.reading).toBe("on");
    expect(h.reader.voiceReadingStart.mock.calls.map(([target]) => target.agentId).sort()).toEqual([...h.agents].sort());
    expect(h.spoken[0]).toBe(NOTICE);
    expect(within(screen.getByTestId("voice-indicators")).getByTestId("voice-reading-indicator")).toHaveTextContent("Reading aloud");
  });

  /** Scenario (decision 5): the first time Reading is turned on the app says and shows where replies go and records that it did; turned off and on again, it is not said again. */
  it("says the one-time notice once", async () => {
    const h = await mount({ silent: false });
    await h.say("reading on");
    await h.drain();
    expect(h.spoken).toContain(NOTICE);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(NOTICE);
    expect(h.document().voice?.reading_notice).toBe("shown");
    await h.say("reading off");
    await h.say("reading on");
    await h.drain();
    expect(h.spoken.filter((text) => text === NOTICE)).toHaveLength(1);
  });

  /** Scenario (decision 5): with the notice already shown, turning Reading on says only "Reading on.". */
  it("does not say the notice once it was shown", async () => {
    const h = await mount({ notice: "shown" });
    await h.say("reading on");
    expect(h.spoken).toEqual(["Reading on."]);
  });

  /** Scenario (decision 2): saying "reading off" turns the switch off through the same save, stops every agent's session, cuts speech off and says "Reading off."; the indicator goes. */
  it("turns Reading off by voice and stops every session", async () => {
    const h = await mount({ reading: "on", notice: "shown" });
    await act(async () => { h.sinks.get(h.agents[0])!({ kind: "turn", text: "Agent: being said." }); });
    await flush();
    expect(h.spoken).toEqual(["Agent: being said."]);
    const cancels = vi.mocked(speechSynthesis.cancel).mock.calls.length;
    await h.say("reading off");
    expect(h.document().voice?.reading).toBe("off");
    expect(h.stopped).toHaveLength(h.agents.length);
    expect(vi.mocked(speechSynthesis.cancel).mock.calls.length).toBeGreaterThan(cancels);
    expect(h.spoken.at(-1)).toBe("Reading off.");
    expect(screen.queryByTestId("voice-reading-indicator")).toBeNull();
  });

  /** Scenario: "reading on" with Reading already on is refused in plain words and saves nothing. */
  it("refuses reading on when Reading is on", async () => {
    const on = await mount({ reading: "on", notice: "shown" });
    await on.say("reading on");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(READING_ALREADY_ON);
    expect(on.saved).toEqual([]);
  });

  /** Scenario: "reading off" with Reading already off is refused in plain words. */
  it("refuses reading off when Reading is off", async () => {
    const h = await mount();
    await h.say("reading off");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(READING_ALREADY_OFF);
    expect(h.saved).toEqual([]);
  });

  /** Scenario (decision 3): with Reading on, opening an agent's pane and then Settings neither ends reading nor says "Reading off."; the indicator stays on every screen. */
  it("keeps reading through panes and Settings", async () => {
    const h = await mount({ reading: "on", notice: "shown" });
    fireEvent.click(screen.getByRole("row", { name: /Open Plan \/ architecture agent$/ }));
    await flush();
    expect(screen.getByTestId("voice-reading-indicator")).toBeInTheDocument();
    await h.say("open settings");
    expect(h.stopped).toEqual([]);
    expect(h.spoken).not.toContain("Reading off.");
    expect(screen.getByTestId("voice-reading-indicator")).toBeInTheDocument();
  });

  /** Scenario: turning voice off turns the microphone off and leaves Reading on: nothing is stopped and "Reading off." is not said. */
  it("leaves reading on through voice off", async () => {
    const h = await mount({ reading: "on", notice: "shown" });
    await act(async () => { fireEvent.click(voiceButton()); });
    await flush();
    expect(h.stopped).toEqual([]);
    expect(h.spoken).not.toContain("Reading off.");
    expect(screen.getByTestId("voice-reading-indicator")).toBeInTheDocument();
  });

  /** Scenario (decision 4, issue #1667): with the Planner's pane open, the Planner's summary is said without its name, and another agent's summary and error are not said at all, while every agent stays subscribed. */
  it("reads only the agent whose pane is open, without its name", async () => {
    const h = await mount({ reading: "on", notice: "shown", openPane: true, silent: false });
    const other = h.agents.find((agent) => agent !== "planner")!;
    await act(async () => {
      h.sinks.get(other)!({ kind: "turn", text: `${other}: built.`, bare: "Built." });
      h.sinks.get("planner")!({ kind: "turn", text: "Planner: planned.", bare: "Planned." });
      h.sinks.get(other)!({ kind: "blocked", text: `The ${other} stopped with an error.`, bare: "Stopped with an error." });
    });
    await h.drain();
    expect(h.spoken).toEqual(["Planned."]);
    expect(h.reader.voiceReadingStart).toHaveBeenCalledTimes(h.agents.length);
    expect(h.stopped).toEqual([]);
  });

  /** Scenario (decision 1): Settings → Voice names the switch Reading, and turning it on there reads the deck's agents and says the one-time notice, as saying "reading on" does. */
  it("turns Reading on from its Settings row", async () => {
    const h = await mount({ silent: false });
    await h.say("open settings");
    fireEvent.click(screen.getByTestId("settings-section-voice"));
    const group = screen.getByRole("radiogroup", { name: "Reading" });
    await act(async () => { fireEvent.click(within(group).getByRole("radio", { name: "On" })); });
    await h.drain();
    expect(h.document().voice?.reading).toBe("on");
    expect(h.sessions()).toBe(h.agents.length);
    expect(h.spoken.slice(0, 2)).toEqual([NOTICE, "Reading on."]);
  });

  /** Scenario (audit A5): the first time Reading is turned on, the notice is shown and queued to be said ahead of everything reading says, and no agent is subscribed while the record that it was shown has not reached the settings; once it has, the deck's agents are read. */
  it("subscribes nothing before the notice is shown and recorded", async () => {
    const h = await mount({ silent: false, holdNotice: true });
    await h.say("reading on");
    await h.drain();
    expect(h.document().voice?.reading).toBe("on");
    expect(screen.getByTestId("voice-report")).toHaveTextContent(NOTICE);
    expect(h.spoken[0]).toBe(NOTICE);
    expect(h.document().voice?.reading_notice).toBe("pending");
    expect(h.sessions()).toBe(0);
    await act(async () => { h.releaseNotice(); });
    await flush();
    await h.drain();
    expect(h.document().voice?.reading_notice).toBe("shown");
    expect(h.sessions()).toBe(h.agents.length);
    expect(h.spoken.filter((text) => text === NOTICE)).toHaveLength(1);
  });

  /** Scenario (decision 6): typing mode on with Reading on shows both indicators side by side on the one indicator row. */
  it("shows typing and reading on one row", async () => {
    const h = await mount({ reading: "on", notice: "shown", openPane: true, typing: true });
    await h.say("typing on");
    const row = screen.getByTestId("voice-indicators");
    expect(within(row).getByTestId("voice-typing-indicator")).toHaveTextContent("Typing to Planner");
    expect(within(row).getByTestId("voice-reading-indicator")).toBeInTheDocument();
  });

  /**
   * Scenario (question/desktop/014, PRD #1631): the open agent waits on a
   * permission prompt and reading is turned on, so the app speaks. A "yes"
   * recorded while it spoke — which may be the app reading the prompt aloud —
   * is not offered to the question: nothing is resolved against it, no
   * countdown starts and nothing is sent, and it goes on declared as heard
   * while speaking. Said again once the app is quiet, "yes" is the question's
   * and its countdown starts.
   */
  it("question/desktop/014: an answer heard while the app spoke is not taken", async () => {
    const question: PendingQuestionDto = {
      id: "q-1", kind: "permission", channel: "held", answerable: true, revision: 1,
      tool: { name: "Bash", detail: "touch x" },
      questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
        { index: 1, label: "Yes", role: "allow_once", answerable: true },
        { index: 3, label: "No", role: "deny", answerable: true },
      ] }],
    };
    const h = await mount({ openPane: true, silent: false, question });
    const resolveVoiceQuestion = vi.fn(async (_target: VoiceQuestionTarget, said: string): Promise<QuestionResultDto> => said === "yes"
      ? { verdict: { kind: "answered", form: [{ questionIndex: 0, optionIndices: [1] }], complete: true, summary: "“Yes” (allow once) — touch x" }, resolveMs: 1, backend: "stub" }
      : { verdict: { kind: "not_answer" }, resolveMs: 1, backend: "stub" });
    const sendVoiceAnswer = vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" }));
    Object.assign(h.deck, { resolveVoiceQuestion, sendVoiceAnswer, cancelVoiceAnswer: vi.fn(async () => undefined) });
    await h.say("reading on");
    await h.drain();
    await h.say("yes");
    expect(resolveVoiceQuestion).not.toHaveBeenCalled();
    expect(screen.queryByTestId("voice-question")).toBeNull();
    expect(h.reader.declareVoiceScreen.mock.calls.at(-1)![5]).toEqual({ reading: true, speaking: true });
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS); });
    expect(sendVoiceAnswer).not.toHaveBeenCalled();

    await h.say("yes");
    expect(resolveVoiceQuestion).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("voice-question")).toHaveTextContent("“Yes” (allow once) — touch x — sending in 5 s");
  });

  /** Scenario: with Voice and Reading on, hold transcription or fresh microphone startup open while the agent's held permission prompt is read aloud and finishes. The app's own "yes, go ahead" in that recording must not resolve the question, open a confirmation, start a countdown or send an answer. The same words in a later quiet recording still start the answer countdown. */
  it.each(["transcription", "microphone startup"])("question/desktop/017: speech finished during %s still overlaps the recording", async (during) => {
    const question: PendingQuestionDto = {
      id: "q-1", kind: "permission", channel: "held", answerable: true, revision: 1,
      tool: { name: "Bash", detail: "touch x" },
      questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
        { index: 1, label: "Yes", role: "allow_once", answerable: true },
        { index: 3, label: "No", role: "deny", answerable: true },
      ] }],
    };
    let release: () => void = () => undefined;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    const h = await mount({ reading: "on", notice: "shown", openPane: true, silent: false, question, holdStart: during === "microphone startup" ? pending : undefined });
    const resolveVoiceQuestion = vi.fn(async (): Promise<QuestionResultDto> => ({
      verdict: { kind: "answered", form: [{ questionIndex: 0, optionIndices: [1] }], complete: true, summary: "“Yes” (allow once) — touch x" },
      resolveMs: 1, backend: "stub",
    }));
    const sendVoiceAnswer = vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" }));
    Object.assign(h.deck, { resolveVoiceQuestion, sendVoiceAnswer, cancelVoiceAnswer: vi.fn(async () => undefined) });
    h.deck.resolveVoice.mockImplementation(async (said) => result({ kind: "no_match", transcript: said, sentence: "Heard while the app was speaking — nothing dispatched." }));

    if (during === "transcription") {
      const stop = h.voice.voiceStop.getMockImplementation()!;
      h.voice.voiceStop.mockImplementationOnce(async () => {
        const captured = await stop();
        await pending;
        return captured;
      });
      h.steps.push({ outcome: SILENT });
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
      expect(h.voice.voiceStop).toHaveBeenCalledTimes(1);
    } else {
      expect(h.voice.voiceStop).not.toHaveBeenCalled();
      expect(screen.getByText("Opening the microphone…")).toBeInTheDocument();
    }
    expect(h.voice.voiceStart).toHaveBeenCalledTimes(1);

    const prompt = "Permission needed: say yes, go ahead to allow Bash.";
    await act(async () => { h.sinks.get("planner")!({ kind: "permission", text: prompt }); });
    await h.drain();
    expect(h.spoken).toEqual([prompt]);
    expect(h.finished).toEqual([prompt]);
    // The speech ended before the pending capture operation completed.
    expect(h.voice.voiceStart).toHaveBeenCalledTimes(1);
    expect(resolveVoiceQuestion).not.toHaveBeenCalled();
    await act(async () => { release(); });
    await flush();
    expect(h.voice.voiceStart).toHaveBeenCalledTimes(during === "transcription" ? 2 : 1);

    await h.say("yes, go ahead");
    expect(resolveVoiceQuestion, "Reading's finished speech is still in the recording and must not answer the question").not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog", { name: "Always allow?" })).toBeNull();
    expect(screen.queryByTestId("voice-question")).toBeNull();
    expect(h.reader.declareVoiceScreen.mock.calls.at(-1)![5]).toEqual({ reading: true, speaking: true });
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS); });
    expect(sendVoiceAnswer).not.toHaveBeenCalled();
    expect(h.deck.sendTerminalInput).not.toHaveBeenCalled();

    await h.say("yes, go ahead");
    expect(resolveVoiceQuestion).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("voice-question")).toHaveTextContent("“Yes” (allow once) — touch x — sending in 5 s");
  });

  /** Scenario: With a permission answer in the recording, hold voiceStop pending and start then finish a permission announcement before the backend reports the recording split. That answer must not resolve, arm or send. Speech starting after the split — while the stopped utterance is still being transcribed, or once voiceStop has resolved — is not in that recording, so the old answer stays eligible and its countdown starts. */
  it.each(["before the recording split", "after the split but before voiceStop resolves", "after voiceStop resolves"] as const)("question/desktop/017: speech starting %s belongs to the correct segment", async (when) => {
    const question: PendingQuestionDto = {
      id: "q-1", kind: "permission", channel: "held", answerable: true, revision: 1,
      tool: { name: "Bash", detail: "touch x" },
      questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
        { index: 1, label: "Yes", role: "allow_once", answerable: true },
        { index: 3, label: "No", role: "deny", answerable: true },
      ] }],
    };
    const resolveVoiceQuestion = vi.fn(async (): Promise<QuestionResultDto> => ({
      verdict: { kind: "answered", form: [{ questionIndex: 0, optionIndices: [1] }], complete: true, summary: "“Yes” (allow once) — touch x" },
      resolveMs: 1, backend: "stub",
    }));
    const sendVoiceAnswer = vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" }));
    const h = await mount({
      reading: "on", notice: "shown", openPane: true, silent: false, question,
      questionBridge: { resolveVoiceQuestion, sendVoiceAnswer, cancelVoiceAnswer: vi.fn(async () => undefined) },
    });
    h.deck.resolveVoice.mockImplementation(async (said) => result({ kind: "no_match", transcript: said, sentence: "Heard while the app was speaking — nothing dispatched." }));
    let split: () => void = () => undefined;
    const splitting = new Promise<void>((resolve) => { split = resolve; });
    let release: () => void = () => undefined;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    const stop = h.voice.voiceStop.getMockImplementation()!;
    /* The backend splits the recording, reports it, and only then transcribes. */
    h.voice.voiceStop.mockImplementationOnce(async (onSplit) => {
      await splitting;
      onSplit?.();
      await pending;
      return stop();
    });
    expect(h.spoken).toEqual([]);
    h.steps.push({ outcome: heard("yes") });
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    expect(h.voice.voiceStop).toHaveBeenCalledTimes(1);
    expect(resolveVoiceQuestion).not.toHaveBeenCalled();

    const prompt = "Permission needed: say yes to allow Bash.";
    const announce = async () => {
      await act(async () => { h.sinks.get("planner")!({ kind: "permission", text: prompt }); });
      await h.drain();
      expect(h.spoken).toEqual([prompt]);
      expect(h.finished).toEqual([prompt]);
    };
    if (when === "before the recording split") await announce();
    await act(async () => { split(); });
    await flush();
    if (when === "after the split but before voiceStop resolves") {
      await announce();
      expect(resolveVoiceQuestion, "voiceStop is still pending while the app speaks").not.toHaveBeenCalled();
    }
    await act(async () => { release(); });
    await flush();
    await flush();
    if (when === "after voiceStop resolves") await announce();

    if (when === "before the recording split") {
      expect(resolveVoiceQuestion, "speech before the split is in the stopped buffer and must not answer").not.toHaveBeenCalled();
      expect(screen.queryByRole("dialog", { name: "Always allow?" })).toBeNull();
      expect(screen.queryByTestId("voice-question")).toBeNull();
      expect(h.reader.declareVoiceScreen.mock.calls.at(-1)![5]).toEqual({ reading: true, speaking: true });
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS); });
      expect(sendVoiceAnswer).not.toHaveBeenCalled();
      expect(h.deck.sendTerminalInput).not.toHaveBeenCalled();
    } else {
      expect(resolveVoiceQuestion, "speech after the split is not in the stopped buffer and must not mark it").toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("voice-question")).toHaveTextContent("“Yes” (allow once) — touch x — sending in 5 s");
    }
  });

  /** Scenario: the backend never reports the recording split. A permission announcement that starts and finishes while voiceStop is pending still marks the stopped recording, so its "yes" is not taken: a missing split signal fails closed. */
  it("question/desktop/017: without a split signal, speech before voiceStop resolves still overlaps", async () => {
    const question: PendingQuestionDto = {
      id: "q-1", kind: "permission", channel: "held", answerable: true, revision: 1,
      tool: { name: "Bash", detail: "touch x" },
      questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
        { index: 1, label: "Yes", role: "allow_once", answerable: true },
        { index: 3, label: "No", role: "deny", answerable: true },
      ] }],
    };
    const resolveVoiceQuestion = vi.fn(async (): Promise<QuestionResultDto> => ({
      verdict: { kind: "answered", form: [{ questionIndex: 0, optionIndices: [1] }], complete: true, summary: "“Yes” (allow once) — touch x" },
      resolveMs: 1, backend: "stub",
    }));
    const sendVoiceAnswer = vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" }));
    const h = await mount({
      reading: "on", notice: "shown", openPane: true, silent: false, question,
      questionBridge: { resolveVoiceQuestion, sendVoiceAnswer, cancelVoiceAnswer: vi.fn(async () => undefined) },
    });
    h.deck.resolveVoice.mockImplementation(async (said) => result({ kind: "no_match", transcript: said, sentence: "Heard while the app was speaking — nothing dispatched." }));
    let release: () => void = () => undefined;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    const stop = h.voice.voiceStop.getMockImplementation()!;
    h.voice.voiceStop.mockImplementationOnce(async () => {
      await pending;
      return stop();
    });
    h.steps.push({ outcome: heard("yes") });
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_STATUS_POLL_MS); });
    expect(h.voice.voiceStop).toHaveBeenCalledTimes(1);

    const prompt = "Permission needed: say yes to allow Bash.";
    await act(async () => { h.sinks.get("planner")!({ kind: "permission", text: prompt }); });
    await h.drain();
    expect(h.finished).toEqual([prompt]);
    await act(async () => { release(); });
    await flush();
    await flush();

    expect(resolveVoiceQuestion).not.toHaveBeenCalled();
    expect(screen.queryByTestId("voice-question")).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS); });
    expect(sendVoiceAnswer).not.toHaveBeenCalled();
  });

  /** A held permission prompt for `touch x`, as `question/desktop/018` puts it on the open agent. */
  const WAITING: PendingQuestionDto = {
    id: "q-1", kind: "permission", channel: "held", answerable: true, revision: 1,
    tool: { name: "Bash", detail: "touch x" },
    questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
      { index: 1, label: "Yes", role: "allow_once", answerable: true },
      { index: 3, label: "No", role: "deny", answerable: true },
    ] }],
  };
  /** Every utterance resolves as the submit command, as issue #1246's fast path answers "go ahead", "send it" and "enter". */
  const submits = (said: string) => result({ kind: "dispatch", transcript: said, action: "submit_prompt", invoke: "submitAgentPrompt", params: [], sentence: "Sent." }, null, "local");
  /** The Enters pressed in Planner's pane. */
  const enters = (deck: DeckRuntimeState) => vi.mocked(deck.sendTerminalInput).mock.calls.filter(([, data]) => data === VOICE_DICTATION_SUBMIT);

  /**
   * Scenario (question/desktop/018, PRD #1631): Planner's pane is open and
   * Planner waits on a permission prompt. The user says "go ahead", "send it"
   * or "enter", the Commands backend says it is not an answer to the
   * question, and the utterance resolves as the submit command. Enter in the
   * agent's dialog would pick its highlighted option with no grounding,
   * countdown or "always allow" confirmation, so nothing is pressed and the
   * row says the question is waiting: answer it, or use the keyboard.
   */
  it.each(["go ahead", "send it", "enter"])("question/desktop/018: %s presses nothing while a question waits", async (said) => {
    const resolveVoiceQuestion = vi.fn(async (): Promise<QuestionResultDto> => ({ verdict: { kind: "not_answer" }, resolveMs: 1, backend: "stub" }));
    const sendVoiceAnswer = vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" }));
    const h = await mount({
      openPane: true, question: WAITING,
      questionBridge: { resolveVoiceQuestion, sendVoiceAnswer, cancelVoiceAnswer: vi.fn(async () => undefined) },
    });
    h.deck.resolveVoice.mockImplementation(async (heard) => submits(heard));
    await h.say(said);
    expect(resolveVoiceQuestion).toHaveBeenCalledTimes(1);
    expect(h.deck.resolveVoice).toHaveBeenCalledWith(said);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS + VOICE_DICTATION_SEND_MS * 2); });
    await flush();
    expect(enters(h.deck)).toEqual([]);
    expect(sendVoiceAnswer).not.toHaveBeenCalled();
    expect(screen.getByTestId("voice-report")).toHaveTextContent(voiceQuestionWaitingNoEnter("Plan / architecture", "voice", questionOptionsToSay(WAITING)));
    expect(screen.getByTestId("voice-report")).not.toHaveTextContent("Sent.");
  });

  /**
   * Scenario (question/desktop/018): the same three phrases with Planner's
   * pane open and no question waiting still press Enter in its prompt, as
   * issue #1246 made them do — the refusal is only for a waiting question.
   */
  it.each(["go ahead", "send it", "enter"])("question/desktop/018: %s still submits with no question waiting", async (said) => {
    const h = await mount({ openPane: true });
    h.deck.resolveVoice.mockImplementation(async (heard) => submits(heard));
    await h.say(said);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS); });
    await flush();
    expect(enters(h.deck)).toHaveLength(1);
    expect(enters(h.deck)[0][0]).toMatchObject({ agentId: "planner" });
    expect(screen.getByTestId("voice-report")).not.toHaveTextContent("is waiting on a question");
  });

  /** "type run the tests" as the submit-less dictation row resolves it. */
  const dictates = (heard: string) => result({
    kind: "dispatch", transcript: heard, action: "dictate_to_agent", invoke: "dictateToAgent",
    params: [{ name: "prefix", kind: "spoken_prefix", spoken: "type", value: heard.replace(/^type /, ""), label: heard.replace(/^type /, "") }],
    sentence: `Typed: “${heard.replace(/^type /, "")}”.`,
  }, null, "local");
  /** Every byte voice handed to Planner's pane. */
  const written = (deck: DeckRuntimeState) => vi.mocked(deck.sendTerminalInput).mock.calls.map(([, data]) => data);
  const notAnswer = () => vi.fn(async (): Promise<QuestionResultDto> => ({ verdict: { kind: "not_answer" }, resolveMs: 1, backend: "stub" }));
  const answering = (resolveVoiceQuestion: ReturnType<typeof notAnswer>) => ({
    resolveVoiceQuestion,
    sendVoiceAnswer: vi.fn(async (): Promise<AnswerOutcomeDto> => ({ kind: "answered", sentence: "Allowed: touch x" })),
    cancelVoiceAnswer: vi.fn(async () => undefined),
  });

  /**
   * Scenario (question/desktop/018): Planner waits on a permission prompt and
   * the user says "type run the tests", which is not an answer to it. A typed
   * key in the agent's dialog can pick an option, so not one byte is written
   * to the pane, no countdown starts, and the row says nothing was typed
   * because the question is waiting: answer it by voice, or use the keyboard.
   */
  it("question/desktop/018: a dictation types nothing while a question waits", async () => {
    const resolveVoiceQuestion = notAnswer();
    const h = await mount({ openPane: true, typing: true, question: WAITING, questionBridge: answering(resolveVoiceQuestion) });
    h.deck.resolveVoice.mockImplementation(async (heard) => dictates(heard));
    await h.say("type run the tests");
    expect(resolveVoiceQuestion).toHaveBeenCalledTimes(1);
    expect(written(h.deck)).toEqual([]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(voiceQuestionWaitingNoTyping("Planner", "voice", questionOptionsToSay(WAITING)));
    expect(screen.getByTestId("voice-report")).not.toHaveTextContent("sending in");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS + VOICE_SUBMIT_SETTLE_MS * 2); });
    await flush();
    expect(written(h.deck)).toEqual([]);
  });

  /**
   * Scenario (question/desktop/018): Planner is a role of the orchestration
   * run titled prd-1401 and waits on a permission prompt. "type run the
   * tests" types nothing, and the row names the agent as Reading and voice's
   * lists do, "prd-1401 Planner", as does the name the question's own
   * sentences are given (issue #1668).
   */
  it("question/desktop/018: the refusal names an orchestration agent by its run title", async () => {
    const resolveVoiceQuestion = notAnswer();
    const h = await mount({ openPane: true, typing: true, question: WAITING, questionBridge: answering(resolveVoiceQuestion), runTitle: "prd-1401" });
    h.deck.resolveVoice.mockImplementation(async (heard) => dictates(heard));
    await h.say("type run the tests");
    expect(written(h.deck)).toEqual([]);
    expect((resolveVoiceQuestion.mock.calls[0] as unknown[] | undefined)?.[0]).toMatchObject({ agentId: "planner", agent: "prd-1401 Planner" });
    expect(screen.getByTestId("voice-report")).toHaveTextContent(voiceQuestionWaitingNoTyping("prd-1401 Planner", "voice", questionOptionsToSay(WAITING)));
  });

  /**
   * Scenario (question/desktop/018): with Planner's pane open and no question
   * waiting, "type run the tests" still types the words and starts the
   * five-second countdown, which then presses Enter.
   */
  it("question/desktop/018: a dictation still types with no question waiting", async () => {
    const h = await mount({ openPane: true, typing: true });
    h.deck.resolveVoice.mockImplementation(async (heard) => dictates(heard));
    await h.say("type run the tests");
    expect(written(h.deck)).toEqual(["run the tests "]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent("sending in 5 s");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS + VOICE_SUBMIT_SETTLE_MS * 2); });
    await flush();
    expect(enters(h.deck)).toHaveLength(1);
  });

  /**
   * Scenario (question/desktop/018): "type run the tests" is typed into
   * Planner's prompt with no question waiting, and Planner starts waiting on a
   * permission prompt during the countdown. When the countdown runs out
   * nothing is pressed, and the row says the question is waiting.
   */
  it("question/desktop/018: a countdown presses nothing once a question arrives", async () => {
    const h = await mount({ openPane: true, typing: true, questionBridge: answering(notAnswer()) });
    h.deck.resolveVoice.mockImplementation(async (heard) => dictates(heard));
    await h.say("type run the tests");
    expect(written(h.deck)).toEqual(["run the tests "]);
    await h.ask(WAITING);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS + VOICE_SUBMIT_SETTLE_MS * 2); });
    await flush();
    expect(enters(h.deck)).toEqual([]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(voiceQuestionWaitingNoEnter("Planner", "voice", questionOptionsToSay(WAITING)));
  });

  /** Claude Code's Bash prompt as the user saw it: Yes, the keyboard-only "Yes, and switch to auto mode", No. */
  const AUTO_MODE: PendingQuestionDto = {
    id: "q-auto", kind: "permission", channel: "held", answerable: true, revision: 1,
    tool: { name: "Bash", detail: "git push origin main" },
    questions: [{ prompt: "Allow Bash?", multiSelect: false, options: [
      { index: 1, label: "Yes", role: "allow_once", answerable: true },
      { index: 2, label: "Yes, and switch to auto mode", role: "allow_always", answerable: false, screenNumbers: [2] },
      { index: 3, label: "No", role: "deny", answerable: true, screenNumbers: [2, 3] },
    ] }],
  };
  /** Planner in typing mode: "typing on" enters it, "send it" submits, anything else is dictated. */
  const typingMode = (h: Awaited<ReturnType<typeof mount>>) => h.deck.resolveVoice.mockImplementation(async (heard) => heard === "typing on" ? result({ kind: "dispatch", transcript: heard, action: "dictation_on", invoke: "startDictation", params: [], sentence: "Typing on." }, null, "local")
    : heard === "send it" ? submits(heard)
    : result({ kind: "dispatch", transcript: heard, action: "dictate_to_agent", invoke: "dictateToAgent", params: [{ name: "prefix", kind: "spoken_prefix", spoken: "", value: heard, label: heard }], sentence: `Typed: “${heard}”.` }, null, "local"));

  /**
   * Scenario (question/desktop/029, PR #1698 — the user's own case): typing
   * mode is on for Planner, and Planner waits on Claude Code's prompt with
   * Yes, "Yes, and switch to auto mode" and No. The user says "Yes". It is
   * offered to the question although typing mode is on, and the countdown
   * names the option it will send; nothing is typed into the pane, and typing
   * mode stays on. Once the answer is sent and the question is gone, what the
   * user says is typed again.
   */
  it("question/desktop/029: in typing mode an option said out loud answers the question", async () => {
    const resolveVoiceQuestion = vi.fn(async (_target: unknown, said: string): Promise<QuestionResultDto> => said === "Yes"
      ? { verdict: { kind: "answered", form: [{ questionIndex: 0, optionIndices: [1] }], complete: true, summary: "“Yes” (allow once) — git push origin main" }, resolveMs: null, backend: "local" }
      : { verdict: { kind: "not_answer" }, resolveMs: 1, backend: "stub" });
    const bridge = { ...answering(resolveVoiceQuestion as unknown as ReturnType<typeof notAnswer>) };
    const h = await mount({ openPane: true, typing: true, question: AUTO_MODE, questionBridge: bridge });
    typingMode(h);
    await h.say("typing on");
    expect(screen.getByTestId("voice-typing-indicator")).toHaveTextContent("Typing to Planner");
    await h.say("Yes");
    /* Offered to the question, matched on this machine only: typing mode sends nothing to the Commands service. */
    expect(resolveVoiceQuestion).toHaveBeenCalledWith(expect.objectContaining({ questionId: "q-auto" }), "Yes", [], undefined, true);
    expect(screen.getByTestId("voice-question")).toHaveTextContent("“Yes” (allow once) — git push origin main — sending in 5 s.");
    expect(written(h.deck)).toEqual([]);
    expect(screen.getByTestId("voice-typing-indicator")).toHaveTextContent("Typing to Planner");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_DICTATION_SEND_MS + VOICE_SUBMIT_SETTLE_MS); });
    await flush();
    expect(bridge.sendVoiceAnswer).toHaveBeenCalledTimes(1);
    expect(written(h.deck)).toEqual([]);
    /* The agent took the answer: the question is gone, and typing goes on. */
    await h.ask(undefined as unknown as PendingQuestionDto);
    expect(screen.getByTestId("voice-typing-indicator")).toHaveTextContent("Typing to Planner");
    await h.say("run the tests");
    expect(written(h.deck)).toEqual(["run the tests "]);
  });

  /**
   * Scenario (question/desktop/030, PR #1698): typing mode is on and Planner
   * waits on the same prompt. "run the tests" is no option, so nothing is
   * typed, and the row lists what can be said — Yes with its number and No
   * by name, since Claude may leave the auto-mode option before it out, and
   * the keyboard-only one left out. "send it" presses nothing.
   * Typing mode stays on throughout.
   */
  it("question/desktop/030: in typing mode words that are no option are refused, listing the options", async () => {
    const h = await mount({ openPane: true, typing: true, question: AUTO_MODE, questionBridge: answering(notAnswer()) });
    typingMode(h);
    await h.say("typing on");
    await h.say("run the tests");
    expect(written(h.deck)).toEqual([]);
    const refusal = "Nothing was typed — Planner is waiting on a question. Answer it by saying an option or its number — 1 “Yes”, “No” — or use the keyboard.";
    expect(screen.getByTestId("voice-report")).toHaveTextContent(refusal);
    expect(voiceQuestionWaitingNoTyping("Planner", "voice", "1 “Yes”, “No”")).toBe(refusal);
    await h.say("send it");
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS * 2); });
    await flush();
    expect(written(h.deck)).toEqual([]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent("Nothing was pressed — Planner is waiting on a question. Answer it by saying an option or its number — 1 “Yes”, “No” — or use the keyboard.");
    expect(screen.getByTestId("voice-typing-indicator")).toHaveTextContent("Typing to Planner");
  });

  /**
   * Scenario (question/desktop/018): Planner is working and waits on a
   * permission prompt. "interrupt", "clear the prompt" and "scratch that"
   * each press keys in the agent's prompt — in its dialog, `Esc` denies the
   * prompt — so none of them writes anything, and the row says the question
   * is waiting.
   */
  it.each([
    { said: "interrupt", action: "interrupt_agent", invoke: "interruptAgent" },
    { said: "clear the prompt", action: "clear_prompt", invoke: "clearAgentPrompt" },
    { said: "scratch that", action: "scratch_that", invoke: "scratchLastDictation" },
  ])("question/desktop/018: $said presses nothing while a question waits", async ({ said, action, invoke }) => {
    const h = await mount({ openPane: true, typing: true, question: WAITING, questionBridge: answering(notAnswer()) });
    h.deck.resolveVoice.mockImplementation(async (heard) => result({ kind: "dispatch", transcript: heard, action, invoke, params: [], sentence: "Done." }, null, "local"));
    await h.say(said);
    await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_SUBMIT_SETTLE_MS * 4); });
    await flush();
    expect(written(h.deck)).toEqual([]);
    expect(screen.getByTestId("voice-report")).toHaveTextContent(voiceQuestionWaitingNoEnter("Planner", "voice", questionOptionsToSay(WAITING)));
  });

  /**
   * Scenario (question/desktop/018): the refusal's last sentence says how to
   * answer, and it sends the user to voice only where voice takes the
   * answer: an open terminal, typing mode or not (PR #1698), listing the
   * options with their numbers when there are any. A hidden terminal says to
   * open it, and a question voice cannot answer at all says to use the
   * keyboard.
   */
  it("question/desktop/018: the refusal names what to do for each way voice cannot answer", () => {
    const pane = { deckId: "d", agentId: "planner", label: "Planner", question: WAITING };
    expect(questionReach(pane, true)).toBe("voice");
    expect(questionReach({ ...pane, terminalHidden: true }, true)).toBe("hidden");
    expect(questionReach(pane, false)).toBe("keyboard");
    expect(questionReach({ ...pane, question: { ...WAITING, answerable: false } }, true)).toBe("keyboard");
    expect(questionOptionsToSay(WAITING)).toBe("1 “Yes”, 3 “No”");
    // Claude may leave the auto-mode option out, so No's number is not
    // certain and it is named alone (PR #1698).
    expect(questionOptionsToSay(AUTO_MODE)).toBe("1 “Yes”, “No”");
    expect(voiceQuestionNextStep("voice")).toBe("Answer it by voice, or use the keyboard.");
    expect(voiceQuestionNextStep("voice", "1 “Yes”, 3 “No”")).toBe("Answer it by saying an option or its number — 1 “Yes”, 3 “No” — or use the keyboard.");
    expect(voiceQuestionNextStep("hidden", "1 “Yes”")).toBe("Open its terminal to answer it, or use the keyboard.");
    expect(voiceQuestionNextStep("keyboard", "1 “Yes”")).toBe("Answer it with the keyboard.");
    expect(voiceQuestionWaitingNoEnter("Planner", "hidden")).toBe("Nothing was pressed — Planner is waiting on a question. Open its terminal to answer it, or use the keyboard.");
  });

  /** Scenario (D8): an utterance recorded while the app was speaking is declared with `speaking`, so Rust drops it unless it is "stop" or "quiet". */
  it("declares the utterance heard while the app spoke", async () => {
    const h = await mount();
    await h.say("reading on");
    await h.say("open settings");
    const last = h.reader.declareVoiceScreen.mock.calls.at(-1)!;
    expect(last[5]).toEqual({ reading: true, speaking: true });
  });
});

/**
 * PRD #1790 stage 2, desktop audit (auditor 2) — a spoken interrupted work
 * action acts on the dialog it was spoken to or on nothing. The utterance is
 * declared against the open dialog's deck, daemon process, opening, listed
 * items and selection; an answer that comes back after any of those moved is
 * refused, whatever dialog is open by then.
 */
describe("interrupted work by voice, against the dialog it was said to", () => {
  function deferredResolver() {
    let answer: (value: VoiceResultDto) => void = () => {};
    const resolveVoice = vi.fn<(utterance: string) => Promise<VoiceResultDto>>(() => new Promise<VoiceResultDto>((resolve) => { answer = resolve; }));
    return { resolveVoice, settle: async (value: VoiceResultDto) => { await act(async () => { answer(value); await Promise.resolve(); }); } };
  }

  const LAST = { kind: "attempt_ended", ts_ms: 1_795_082_400_000 };
  const unitNamed = (id: string, name: string): InterruptedItem => ({ id, kind: "unit", name, last_entry: LAST, reports: [], progress: { attempts: 1, delegations: 0, delegations_done: 0 } });
  /** Each deck's daemon lists two units of its own; every dismissal and reclaim is recorded. */
  function bridgeOf(lists: Record<string, InterruptedList>) {
    const sent: { verb: string; deckId: string; args: unknown[] }[] = [];
    const answered = <T,>(target: InterruptedTarget, answer: T) => ({ outcome: "answered" as const, instance: target.instance, answer });
    const bridge = {
      interruptedWorkList: vi.fn(async (target: InterruptedTarget) => answered(target, structuredClone(lists[target.deckId]))),
      interruptedWorkShow: vi.fn(async () => ({ outcome: "unsupported" as const })),
      interruptedWorkReclaim: vi.fn(async (target: InterruptedTarget, id: string, dryRun: boolean) => {
        sent.push({ verb: "reclaim", deckId: target.deckId, args: [id, dryRun] });
        return answered(target, { id, dry_run: dryRun, verdict: "would-remove", message: "Reclaim would remove its worktree and keep its branch." } as ReclaimOutcome);
      }),
      interruptedWorkDismiss: vi.fn(async (target: InterruptedTarget, ids: string[]) => {
        sent.push({ verb: "dismiss", deckId: target.deckId, args: [ids] });
        return answered(target, { dismissed: ids.map((id) => ({ id })), refused: [] } as DismissOutcome);
      }),
    } as unknown as DeckBridge;
    return { bridge, sent };
  }

  function decks(): DeckSnapshot[] {
    const a = createFixtureSnapshot("connected");
    const b = createFixtureSnapshot("connected");
    return [
      { ...a, connection: { ...a.connection, deckId: "deck-a", deckKind: "remote", socketPath: "dev@alpha", name: "alpha", incarnation: "process-a" } },
      { ...b, agents: [], connection: { ...b.connection, deckId: "deck-b", deckKind: "remote", socketPath: "dev@beta", name: "beta", incarnation: "process-b" } },
    ];
  }

  function Shell({ base, fleet, bridge }: { base: VoiceRuntime; fleet: DeckSnapshot[]; bridge: DeckBridge }) {
    const interruptedWork = useInterruptedWork(bridge, fleet);
    return <DeckShell runtime={{ ...base, snapshot: fleet[0], fleet, ...(interruptedWork ? { interruptedWork } : {}) }} initialView={{ kind: "overview" }} />;
  }

  const groupOf = (deckId: string) => screen.getAllByTestId("daemon-group").find((group) => group.getAttribute("data-daemon-id") === deckId)!;
  async function openOn(deckId: string) {
    await act(async () => { fireEvent.click(within(groupOf(deckId)).getByTestId("interrupted-banner-show")); });
    await flush();
    expect(screen.getAllByTestId("interrupted-row").length).toBeGreaterThan(0);
  }
  async function closeDialog() {
    await act(async () => { fireEvent.click(screen.getByTestId("interrupted-close")); });
  }
  const dismissal = (said?: string) => result({
    kind: "dispatch",
    transcript: said === undefined ? "dismiss it" : `dismiss ${said}`,
    action: "dismiss_interrupted",
    invoke: "dismissInterrupted",
    params: said === undefined ? [] : [{ name: "item", kind: "filter_text", spoken: said, value: said, label: said }],
    sentence: "Asking whether to dismiss it.",
  } as VoiceResultDto["outcome"]);

  const lists = () => ({
    "deck-a": { items: [unitNamed("w-a-1", "alpha-one"), unitNamed("w-a-2", "alpha-two")] },
    "deck-b": { items: [unitNamed("w-b-1", "beta-one"), unitNamed("w-b-2", "beta-two")] },
  });

  async function start(utterance: string) {
    vi.useFakeTimers();
    const voice = automaticVoice(heard(utterance));
    const { resolveVoice, settle } = deferredResolver();
    const { bridge, sent } = bridgeOf(lists());
    render(<Shell base={runtime(resolveVoice, voice)} fleet={decks()} bridge={bridge} />);
    await flush();
    await turnVoiceOn(voice);
    return { voice, settle, sent };
  }

  /** Scenario: deck A's dialog is open and the user says "dismiss the first one"; while that is worked out, they close A's dialog and open deck B's. When the answer arrives neither deck is asked anything, no question opens in B's dialog, and the report says the list changed so nothing ran. */
  it("refuses an answer once another deck's dialog replaced the one it was said to", async () => {
    const { voice, settle, sent } = await start("dismiss the first one");
    await openOn("deck-a");
    await completeAutomaticUtterance(voice);
    await closeDialog();
    await openOn("deck-b");
    await settle(dismissal("the first one"));
    await flush();
    expect(sent).toEqual([]);
    expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
    expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
  });

  /** Issue #2740. Scenario: deck A's dialog is open and the user says "dismiss the first one"; while the words are still being transcribed, they close A's dialog and open deck B's. When the transcription completes neither deck is asked anything, no question opens in B's dialog, and the report says the list changed so nothing ran. */
  it("refuses an answer once another deck's dialog replaced the one shown while it was transcribed", async () => {
    vi.useFakeTimers();
    const voice = automaticVoice(heard("dismiss the first one"));
    let finish: (value: VoiceTranscriptionDto) => void = () => {};
    voice.voiceStop.mockImplementation(() => new Promise<VoiceTranscriptionDto>((resolve) => { finish = resolve; }));
    const { bridge, sent } = bridgeOf(lists());
    render(<Shell base={runtime(resolver(dismissal("the first one")), voice)} fleet={decks()} bridge={bridge} />);
    await flush();
    await turnVoiceOn(voice);
    await openOn("deck-a");
    await completeAutomaticUtterance(voice);
    await closeDialog();
    await openOn("deck-b");
    await act(async () => { finish(transcription(heard("dismiss the first one"))); await Promise.resolve(); });
    await flush();
    expect(sent).toEqual([]);
    expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
    expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
  });

  /** Scenario: the same deck's dialog is closed and opened again while "dismiss the first one" is worked out: it is another opening, so the answer is refused and nothing is asked or sent. */
  it("refuses an answer once the same deck's dialog was closed and opened again", async () => {
    const { voice, settle, sent } = await start("dismiss the first one");
    await openOn("deck-a");
    await completeAutomaticUtterance(voice);
    await closeDialog();
    await openOn("deck-a");
    await settle(dismissal("the first one"));
    await flush();
    expect(sent).toEqual([]);
    expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
    expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
  });

  /** Scenario: "dismiss it" is said with the first row selected; while it is worked out the user selects the second row. The answer is refused rather than applied to the row selected now. */
  it("refuses an answer once the selection it would act on moved", async () => {
    const { voice, settle, sent } = await start("dismiss it");
    await openOn("deck-a");
    await completeAutomaticUtterance(voice);
    await act(async () => { fireEvent.click(screen.getAllByTestId("interrupted-row")[1]); });
    await settle(dismissal());
    await flush();
    expect(sent).toEqual([]);
    expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
    expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
  });

  describe("issue #2740: consecutive spoken actions and replacements", () => {
    const named = (said: string, invoke: string, item?: string) => result({
      kind: "dispatch",
      transcript: said,
      action: invoke,
      invoke,
      params: item === undefined ? [] : [{ name: "item", kind: "filter_text", spoken: item, value: item, label: item }],
      sentence: "Asking.",
    } as VoiceResultDto["outcome"]);
    const SHOW = named("show interrupted work on alpha", "showInterruptedWork");
    const ANSWERS: Record<string, VoiceResultDto> = {
      "dismiss the first one": named("dismiss the first one", "dismissInterrupted", "the first one"),
      "dismiss the second one": named("dismiss the second one", "dismissInterrupted", "the second one"),
      "dismiss the ninth one": named("dismiss the ninth one", "dismissInterrupted", "the ninth one"),
      "reclaim the first one": named("reclaim the first one", "reclaimInterrupted", "the first one"),
      "show interrupted work on alpha": { ...SHOW, outcome: { ...SHOW.outcome, params: [{ name: "deck", kind: "deck_ref", spoken: "alpha", value: "deck-a", label: "alpha" }] } as VoiceResultDto["outcome"] },
    };
    const resolveBy = vi.fn(async (said: string) => ANSWERS[said]);

    /** The interrupted work harness with a microphone that reports speech; deck A's list is listed again with `relist`'s items once `release` is called. */
    async function scripted(options: { relist?: InterruptedItem[] } = {}) {
      vi.useFakeTimers();
      const mic = scriptedVoice();
      const { bridge, sent } = bridgeOf(lists());
      let release: () => void = () => {};
      if (options.relist) {
        const relisted = options.relist;
        const listOf = bridge.interruptedWorkList as unknown as ReturnType<typeof vi.fn>;
        const first = listOf.getMockImplementation() as (target: InterruptedTarget) => Promise<unknown>;
        let calls = 0;
        listOf.mockImplementation(async (target: InterruptedTarget) => {
          calls += 1;
          /* The dashboard's own listing at start; the dialog's at opening waits for `release`. */
          if (target.deckId !== "deck-a" || calls <= 2) return first(target);
          await new Promise<void>((resolve) => { release = resolve; });
          return { outcome: "answered" as const, instance: target.instance, answer: { items: relisted } };
        });
      }
      render(<Shell base={runtime(resolveBy, mic.voice)} fleet={decks()} bridge={bridge} />);
      await flush();
      await turnVoiceOn(mic.voice);
      return { ...mic, sent, release: async () => { await act(async () => { release(); await Promise.resolve(); }); await flush(); } };
    }

    /** Scenario: deck A's dialog is open and the user says "dismiss the first one", which asks about alpha-one; once that question is on screen they say "dismiss the second one". The second answer is worked out against the question it was said to, and asks about alpha-two. */
    it("runs a second spoken action said after the first one changed the dialog", async () => {
      const { voice, say } = await scripted();
      await openOn("deck-a");
      say("dismiss the first one");
      await poll();
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-one");
      /* The panel's own change to the dialog started a fresh segment, with no transcription of the one it ended. */
      expect((voice as VoiceControls & { voiceBoundary: ReturnType<typeof vi.fn> }).voiceBoundary).toHaveBeenCalledTimes(2);
      expect(voice.voiceStop).toHaveBeenCalledTimes(1);
      say("dismiss the second one");
      await poll();
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-two");
      expect(screen.queryByText(INTERRUPTED_MOVED_ON)).toBeNull();
    });

    /** Scenario: deck A's dialog is open and the user says "reclaim the first one"; the reclaim check opens for alpha-one and reports its verdict. Said after that, "dismiss the second one" asks about alpha-two rather than being refused as said to a dialog that changed. */
    it("runs a spoken action said after a spoken reclaim check opened", async () => {
      const { say, sent } = await scripted();
      await openOn("deck-a");
      say("reclaim the first one");
      await poll();
      expect(screen.getByTestId("interrupted-reclaim-view")).toBeInTheDocument();
      expect(sent).toContainEqual({ verb: "reclaim", deckId: "deck-a", args: ["w-a-1", true] });
      say("dismiss the second one");
      await poll();
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-two");
      expect(screen.queryByText(INTERRUPTED_MOVED_ON)).toBeNull();
    });

    /** Scenario: deck A's dialog is open and the user says "dismiss the ninth one", which names no item and changes nothing; the user then clicks the second row. The click's change is not counted as the spoken action's own, so the microphone is not asked to start afresh for it. */
    it("does not count a click's change as a refused spoken action's own", async () => {
      const { voice, say } = await scripted();
      const boundaries = (voice as VoiceControls & { voiceBoundary: ReturnType<typeof vi.fn> }).voiceBoundary;
      await openOn("deck-a");
      say("dismiss the ninth one");
      await poll();
      expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
      const before = boundaries.mock.calls.length;
      await act(async () => { fireEvent.click(screen.getAllByTestId("interrupted-row")[1]); await Promise.resolve(); });
      await flush();
      expect(screen.getAllByTestId("interrupted-row")[1]).toHaveAttribute("aria-pressed", "true");
      expect(boundaries).toHaveBeenCalledTimes(before);
    });

    /** Scenario: as above, but the user had already started speaking when the first action changed the dialog. Those words are not taken as said to the new question: "dismiss the second one" is refused, the question still names alpha-one, and the report says the list changed. */
    it("does not relabel words already being spoken when the panel's own action changed the dialog", async () => {
      const { voice, say, onset } = await scripted();
      await openOn("deck-a");
      say("dismiss the first one");
      onset();
      say("dismiss the second one");
      await poll();
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-one");
      await poll();
      expect(voice.voiceStop).toHaveBeenCalledTimes(2);
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-one");
      expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
    });

    /** Scenario: the user says "show interrupted work on alpha"; the dialog opens with the list the dashboard had, and a moment later the daemon lists it again with a new item first. Said after that, "dismiss the first one" asks about the new first item. */
    it("runs a spoken action said after the panel's own show listed the dialog again", async () => {
      const { say, release } = await scripted({ relist: [unitNamed("w-a-0", "alpha-zero"), unitNamed("w-a-1", "alpha-one")] });
      say("show interrupted work on alpha");
      await poll();
      expect(screen.getAllByTestId("interrupted-row")[0]).toHaveTextContent("alpha-one");
      await release();
      expect(screen.getAllByTestId("interrupted-row")[0]).toHaveTextContent("alpha-zero");
      say("dismiss the first one");
      await poll();
      expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-zero");
    });

    /** Scenario: as above, but the user switches voice off and on before the daemon lists the dialog again. The listing is no longer the spoken show's own, so "dismiss the first one" said into the recording it changed is refused once rather than taken as said to the new list. */
    it("does not count a change after voice was switched off and on as the panel's own", async () => {
      const { voice, say, release } = await scripted({ relist: [unitNamed("w-a-0", "alpha-zero"), unitNamed("w-a-1", "alpha-one")] });
      say("show interrupted work on alpha");
      await poll();
      await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });
      await flush();
      await act(async () => { fireEvent.click(voiceButton()); await Promise.resolve(); });
      await flush();
      expect(voice.voiceCancel).toHaveBeenCalled();
      expect(voiceButton()).toHaveAttribute("aria-pressed", "true");
      await release();
      say("dismiss the first one");
      await poll();
      expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
      expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
    });

    /** Scenario: as above, but the daemon lists the dialog again only after the window an operation's own change is counted in. "dismiss the first one" said into the recording it changed is refused once. */
    it("does not count a change after its window as the panel's own", async () => {
      const { say, release } = await scripted({ relist: [unitNamed("w-a-0", "alpha-zero"), unitNamed("w-a-1", "alpha-one")] });
      say("show interrupted work on alpha");
      await poll();
      await act(async () => { await vi.advanceTimersByTimeAsync(VOICE_OWN_DIALOG_CHANGE_MS + VOICE_STATUS_POLL_MS); });
      await release();
      say("dismiss the first one");
      await poll();
      expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
      expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
    });

    /** Scenario: deck A's dialog is open and the user starts saying "dismiss the first one"; while they speak, they close it and open deck B's. Nothing is asked in either dialog, and the report says the list changed. */
    it("refuses an answer once another deck's dialog replaced the one shown while it was spoken", async () => {
      const { say, speaking, sent } = await scripted();
      await openOn("deck-a");
      speaking();
      await poll();
      await closeDialog();
      await openOn("deck-b");
      say("dismiss the first one");
      await poll();
      expect(sent).toEqual([]);
      expect(screen.queryByTestId("interrupted-dismiss-question")).toBeNull();
      expect(screen.getByText(INTERRUPTED_MOVED_ON)).toBeInTheDocument();
    });
  });

  /** Scenario: the control case — nothing moved while "dismiss the first one" was worked out, so the dialog it was said to asks whether to dismiss alpha-one, and sends nothing until the person confirms. */
  it("asks about the item named when nothing moved", async () => {
    const { voice, settle, sent } = await start("dismiss the first one");
    await openOn("deck-a");
    await completeAutomaticUtterance(voice);
    await settle(dismissal("the first one"));
    await flush();
    expect(screen.getByTestId("interrupted-dismiss-question")).toHaveTextContent("alpha-one");
    expect(sent).toEqual([]);
  });
});
