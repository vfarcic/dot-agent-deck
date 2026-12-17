import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { AGENTS_STOPPED_BY_RESTART, AUTO_RESTORE_CONVERSATIONS, AUTO_RESTORE_RUNNING } from "./lib/agentIdentity";
import type { AgentSession, DeckRuntimeState, DeckSnapshot } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";
import { useInterruptedWork } from "./hooks/useInterruptedWork";
import type { DeckBridge } from "./lib/bridge";
import type { AutoRestoreStatus, InterruptedTarget } from "./lib/interruptedWork";
import { AUTO_RESTORE_NOT_RESTORED } from "./lib/agentIdentity";

/**
 * PR #2646 review G2 — the restart notice, per deck: what one deck's daemon
 * says it brought back neither hides nor dismisses another deck's stopped
 * agents.
 */
function deckOf(deckId: string, process: string, name: string): DeckSnapshot {
  const snapshot = createFixtureSnapshot("connected");
  return {
    ...snapshot,
    connection: { ...snapshot.connection, deckId, incarnation: process },
    agents: [{ ...snapshot.agents[0], id: "1", daemonId: deckId, displayName: name, tab: { kind: "dashboard" }, incarnation: process } as AgentSession],
  };
}

function runtimeOf(decks: DeckSnapshot[], auto?: { deckId: string; instance: string; name: string; phase?: "running" | "settled"; decided?: string[] }): DeckRuntimeState {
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
    ...(auto ? { interruptedWork: { decks: { [auto.deckId]: { instance: auto.instance, list: { items: [], auto_restore: { process: auto.instance, phase: auto.phase ?? "settled", claimed: [], ...(auto.decided ? { decided_runs: auto.decided } : {}), outcomes: auto.phase === "running" ? [] : [{ attempt: "r/1", name: auto.name, outcome: "restored" }] } } } } } } : {}),
  } as unknown as DeckRuntimeState;
}

const before = [deckOf("deck-a", "a-1", "alpha"), deckOf("deck-b", "b-1", "bravo")];
/** Both decks restarted; deck B's daemon brought its agent back, deck A's says nothing. */
const after = [deckOf("deck-a", "a-2", "alpha-new"), deckOf("deck-b", "b-2", "bravo")];
/** Deck B's daemon accounts for the agents of the process it replaced (audit B6's `decided_runs`). */
const autoB = { deckId: "deck-b", instance: "b-2", name: "bravo", decided: ["b-1"] };
const stoppedA = `${AGENTS_STOPPED_BY_RESTART}: alpha.`;
const backB = `${AUTO_RESTORE_CONVERSATIONS}: bravo.`;
const toasts = () => screen.queryAllByTestId("restart-toast").map((toast) => toast.textContent ?? "");
const dismiss = (words: string) => {
  const toast = screen.getAllByTestId("restart-toast").find((one) => one.textContent?.includes(words));
  fireEvent.click(within(toast as HTMLElement).getByRole("button", { name: "Dismiss restart notice" }));
};

describe("the restart notice of several decks", () => {
  beforeEach(() => window.localStorage.clear());

  async function restarted() {
    const view = render(<DeckShell runtime={runtimeOf(before)} initialView={{ kind: "overview" }} />);
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf(after, autoB)} initialView={{ kind: "overview" }} />); });
    return view;
  }

  /** Scenario: two decks restart, and only deck B's daemon brought its agent back. The app shows deck B's outcomes and, beside them, that deck A's agent was stopped; deck B's agent is not called stopped. */
  it("shows one deck's outcomes beside another's stopped agents", async () => {
    await restarted();
    expect(toasts().join("\n")).toContain(stoppedA);
    expect(toasts().join("\n")).toContain(backB);
    expect(toasts().join("\n")).not.toMatch(/were stopped: [^.]*bravo/);
  });

  /** Scenario: with both notices up, dismissing deck B's outcomes leaves deck A's stopped agent on screen, and dismissing deck A's leaves deck B's outcomes. Deck B's dismissed outcomes do not turn its agents into stopped ones. */
  it.each([[backB, stoppedA], [stoppedA, backB]])("dismisses only the notice pressed (%s)", async (pressed, left) => {
    const view = await restarted();
    dismiss(pressed);
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf(after, autoB)} initialView={{ kind: "overview" }} />); });
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toContain(left);
  });

  /** Scenario: deck B reports a running restore and then its completed outcome while connected. The same notice updates to name the returned conversation, and dismissing it keeps subsequent listings of that process from raising it again. */
  it("journal/restore/111 updates a running notice until dismissed", async () => {
    const view = render(<DeckShell runtime={runtimeOf(after, { ...autoB, phase: "running" })} />);
    expect(toasts().join("\n")).toContain(AUTO_RESTORE_RUNNING);
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf(after, autoB)} />); });
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toContain(backB);
    expect(toasts()[0]).not.toContain(AUTO_RESTORE_RUNNING);
    dismiss(backB);
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf(after, autoB)} />); });
    expect(toasts()).toHaveLength(0);
  });

  /** Scenario: deck B's unread restart result remains visible when its deck disconnects or is removed, its list becomes empty or unavailable, or interrupted-work support is unavailable. It never falls back to calling that deck's returned agent stopped; dismissing the retained result keeps it dismissed after the deck reconnects. */
  it.each(["disconnected", "empty", "unavailable", "unsupported"] as const)("journal/restore/111 keeps unread outcomes when the listing is %s", async (listing) => {
    const view = await restarted();
    const connected = runtimeOf(after, autoB);
    const interrupted = connected.interruptedWork!;
    const absent: DeckRuntimeState = {
      ...connected,
      ...(listing === "disconnected" ? { fleet: [after[0]] } : {}),
      interruptedWork: listing === "unsupported" ? undefined : {
        ...interrupted,
        decks: listing === "disconnected" ? {} : {
          "deck-b": { instance: autoB.instance, list: listing === "empty" ? { items: [] } : undefined },
        },
      },
    };
    await act(async () => { view.rerender(<DeckShell runtime={absent} />); });
    expect(toasts().join("\n")).toContain(backB);
    expect(toasts().join("\n")).toContain(stoppedA);
    expect(toasts().join("\n")).not.toMatch(/were stopped: [^.]*bravo/);
    dismiss(backB);
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toContain(stoppedA);
    await act(async () => { view.rerender(<DeckShell runtime={connected} />); });
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toContain(stoppedA);
  });

  /** Scenario: an automatic restart brings bravo back and its notice stays unread while beta starts in that process. A later restart with automatic restore off must show beta as stopped beside the old result, and dismissing the old automatic result must preserve beta's stopped notice. */
  it.each(["shown", "after-dismissal"] as const)("journal/restore/164 preserves a later non-automatic restart's stopped agents (%s)", async (checkpoint) => {
    const view = await restarted();
    dismiss(stoppedA);
    const withBeta = { ...after[1], agents: [...after[1].agents, { ...after[1].agents[0], id: "2", paneId: "beta-pane", displayName: "beta" }] };
    const runningBeta = runtimeOf([after[0], withBeta], autoB);
    await act(async () => { view.rerender(<DeckShell runtime={runningBeta} />); });
    const switchedOff = runtimeOf([after[0], deckOf("deck-b", "b-3", "new-shell")]);
    switchedOff.interruptedWork = { ...runningBeta.interruptedWork!, decks: { "deck-b": { instance: "b-3", list: { items: [], auto_restore: { process: "b-3", phase: "off", claimed: [], outcomes: [] } } } } };
    await act(async () => { view.rerender(<DeckShell runtime={switchedOff} />); });
    const stoppedBeta = `${AGENTS_STOPPED_BY_RESTART}: bravo, beta.`;
    if (checkpoint === "shown") {
      expect(toasts().join("\n")).toContain(backB);
      expect(toasts().join("\n"), "an old automatic outcome must not hide a later restart's stopped beta").toContain(stoppedBeta);
    } else {
      dismiss(backB);
      expect(toasts().join("\n"), "dismissing the older automatic outcome must not erase the later stopped beta").toContain(stoppedBeta);
      expect(toasts().join("\n")).not.toContain(backB);
    }
  });

  /** Scenario: the client sees beta on B, disconnects while C stops beta with automatic restore off, and reconnects only to D with an automatic result for gamma started on C. Beta remains visibly stopped beside gamma's result and survives dismissal of that result; no C snapshot is delivered. */
  it.each(["shown", "after-dismissal"] as const)("journal/restore/180 preserves beta across an unobserved intermediate restart (%s)", async (checkpoint) => {
    const processB = deckOf("deck-b", "process-b", "beta");
    const view = render(<DeckShell runtime={runtimeOf([processB])} initialView={{ kind: "overview" }} />);
    expect(screen.getAllByText("beta").length).toBeGreaterThan(0);
    const disconnected: DeckSnapshot = { ...processB, connection: { ...processB.connection, status: "disconnected" } };
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf([disconnected])} initialView={{ kind: "overview" }} />); });
    // C decides B's run with restore off, starts gamma, then restarts into
    // D. This disconnected client never receives C's snapshot or listing.
    const processD = deckOf("deck-b", "process-d", "gamma");
    const reconnected = runtimeOf([processD], { deckId: "deck-b", instance: "process-d", name: "gamma" });
    await act(async () => { view.rerender(<DeckShell runtime={reconnected} />); });
    const gammaResult = `${AUTO_RESTORE_CONVERSATIONS}: gamma.`;
    const stoppedBeta = `${AGENTS_STOPPED_BY_RESTART}: beta.`;
    expect(toasts().join("\n")).toContain(gammaResult);
    if (checkpoint === "after-dismissal") {
      dismiss(gammaResult);
      await act(async () => { view.rerender(<DeckShell runtime={reconnected} />); });
      expect(toasts().join("\n")).not.toContain(gammaResult);
    }
    expect(toasts().join("\n"), `D's gamma-only result must preserve beta stopped by unseen C (${checkpoint})`).toContain(stoppedBeta);
  });

  /** Scenario: the app sees beta on B and misses C, and D's automatic restore decided both B's and C's runs. D's result accounts for beta, so beta is not called stopped beside it, and dismissing D's result leaves no notice. */
  it("an automatic result covering several runs replaces each run's stopped agents", async () => {
    const processB = deckOf("deck-b", "process-b", "beta");
    const view = render(<DeckShell runtime={runtimeOf([processB])} initialView={{ kind: "overview" }} />);
    const disconnected: DeckSnapshot = { ...processB, connection: { ...processB.connection, status: "disconnected" } };
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf([disconnected])} initialView={{ kind: "overview" }} />); });
    const reconnected = runtimeOf([deckOf("deck-b", "process-d", "gamma")], { deckId: "deck-b", instance: "process-d", name: "gamma", decided: ["process-b", "process-c"] });
    await act(async () => { view.rerender(<DeckShell runtime={reconnected} />); });
    const gammaResult = `${AUTO_RESTORE_CONVERSATIONS}: gamma.`;
    expect(toasts()).toEqual([expect.stringContaining(gammaResult)]);
    expect(toasts().join("\n")).not.toContain(AGENTS_STOPPED_BY_RESTART);
    dismiss(gammaResult);
    await act(async () => { view.rerender(<DeckShell runtime={reconnected} />); });
    expect(toasts()).toHaveLength(0);
  });

  /** Scenario: a failed automatic plan reports an excluded agent but withdraws its coverage of the old run because the resumable beta never started. Beta stays named as stopped beside that outcome and after the person dismisses the automatic notice. */
  it("journal/restore/215 an unpersisted plan with no decided runs preserves the stopped conversation", async () => {
    const processB = deckOf("deck-b", "process-b", "never-started-215");
    const view = render(<DeckShell runtime={runtimeOf([processB])} initialView={{ kind: "overview" }} />);
    const replacement = deckOf("deck-b", "process-c", "unused");
    replacement.agents = [];
    // Contract control for the daemon regression: a failed plan can clear
    // decided_runs so the outcome of an excluded agent cannot hide beta.
    const runtime = runtimeOf([replacement], { deckId: "deck-b", instance: "process-c", name: "excluded-task-215", decided: [] });
    const auto = runtime.interruptedWork!.decks["deck-b"].list!.auto_restore!;
    auto.outcomes = [{ attempt: "process-b/2", name: "excluded-task-215", outcome: "not_restored", reason: "command-prompt" }];
    await act(async () => { view.rerender(<DeckShell runtime={runtime} />); });
    const stopped = `${AGENTS_STOPPED_BY_RESTART}: never-started-215.`;
    expect(toasts().join("\n")).toContain("excluded-task-215");
    expect(toasts().join("\n")).toContain(stopped);
    dismiss("excluded-task-215");
    await act(async () => { view.rerender(<DeckShell runtime={runtime} />); });
    expect(toasts().join("\n")).toContain(stopped);
  });

  /** Scenario: a replacement daemon reports a newer restart outcome for deck B before the person dismisses its previous result. Both process results remain independently dismissible, and dismissing either result never resurrects the stopped-agent notice those results superseded. */
  it.each(["older", "newer"] as const)("journal/restore/111 keeps both processes' outcomes when dismissing the %s first", async (first) => {
    const view = await restarted();
    dismiss(stoppedA);
    const replacement = runtimeOf([after[0], deckOf("deck-b", "b-3", "bravo-next")], { ...autoB, instance: "b-3", name: "bravo-next", decided: ["b-2"] });
    const newer = `${AUTO_RESTORE_CONVERSATIONS}: bravo-next.`;
    await act(async () => { view.rerender(<DeckShell runtime={replacement} />); });
    expect(toasts().join("\n")).toContain(backB);
    expect(toasts().join("\n")).toContain(newer);
    expect(toasts()).toHaveLength(2);
    expect(toasts().join("\n")).not.toContain(AGENTS_STOPPED_BY_RESTART);
    const [pressed, left] = first === "older" ? [backB, newer] : [newer, backB];
    dismiss(pressed);
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toContain(left);
    expect(toasts()[0]).not.toContain(AGENTS_STOPPED_BY_RESTART);
    dismiss(left);
    await act(async () => { view.rerender(<DeckShell runtime={replacement} />); });
    expect(toasts()).toHaveLength(0);
  });
});

/**
 * Issue #2862 — one daemon process as the app's bridge sees it: it lists its
 * automatic restore's status, and keeps a closed notice closed for as long as
 * it runs, whichever app asks.
 */
function daemonProcess(process: string, outcomes: AutoRestoreStatus["outcomes"]) {
  const status: AutoRestoreStatus = { process, phase: "settled", claimed: [], outcomes };
  const bridge = {
    interruptedWorkList: vi.fn(async (target: InterruptedTarget) => ({ outcome: "answered", instance: target.instance, answer: { items: [], auto_restore: structuredClone(status) } })),
    dismissRestartNotice: vi.fn(async (target: InterruptedTarget) => {
      if (target.instance === process) status.dismissed = true;
    }),
  } as unknown as DeckBridge;
  return { bridge, status };
}

function App({ decks, bridge }: { decks: DeckSnapshot[]; bridge: DeckBridge }) {
  const interruptedWork = useInterruptedWork(bridge, decks);
  return <DeckShell runtime={{ ...runtimeOf(decks), ...(interruptedWork ? { interruptedWork } : {}) }} initialView={{ kind: "overview" }} />;
}

describe("issue #2862: one restart's notice across starts of the app", () => {
  beforeEach(() => window.localStorage.clear());
  const left = [{ attempt: "r/1", name: "dispatcher", outcome: "not_restored", reason: "computer-restarted" }];
  const started = async (bridge: DeckBridge, process: string) => {
    const decks = [deckOf("deck-a", process, "unrelated")];
    const view = render(<App decks={decks} bridge={bridge} />);
    await act(async () => undefined);
    return { view, decks };
  };

  /** Scenario: a restart left an agent behind. The app is closed without closing the notice and started again, and the notice is back; then the notice is closed, the app started again against the same daemon process, and it stays closed. A new daemon process raises its own. */
  it("journal/restore/290 a closed notice stays closed when the app starts again", async () => {
    const { bridge } = daemonProcess("a-1", left);
    const first = await started(bridge, "a-1");
    expect(toasts().join("\n")).toContain(AUTO_RESTORE_NOT_RESTORED);
    first.view.unmount();
    const second = await started(bridge, "a-1");
    expect(toasts().join("\n"), "nobody closed it, so it comes back").toContain(AUTO_RESTORE_NOT_RESTORED);
    await act(async () => dismiss(AUTO_RESTORE_NOT_RESTORED));
    expect(toasts()).toHaveLength(0);
    second.view.unmount();
    const third = await started(bridge, "a-1");
    expect(toasts(), "closed for that restart, whichever start of the app closed it").toHaveLength(0);
    third.view.unmount();
    await started(daemonProcess("a-2", left).bridge, "a-2");
    expect(toasts().join("\n"), "a later restart raises its own").toContain(AUTO_RESTORE_NOT_RESTORED);
  });

  /** Scenario: the notice names an agent as not brought back while the app runs. The agent is restored by hand, so the daemon's next listing has nothing left to say, and the notice goes without being closed. */
  it("journal/restore/291 a notice goes once its daemon has nothing left to say", async () => {
    const { bridge, status } = daemonProcess("a-1", structuredClone(left));
    const { view, decks } = await started(bridge, "a-1");
    expect(toasts().join("\n")).toContain("dispatcher");
    status.outcomes = [];
    /* Any action on the list asks for it again; here the deck reconnects. */
    await act(async () => view.rerender(<App decks={[{ ...decks[0], connection: { ...decks[0].connection, status: "disconnected" } }]} bridge={bridge} />));
    expect(toasts().join("\n"), "a listing that is away says nothing either way").toContain("dispatcher");
    await act(async () => view.rerender(<App decks={decks} bridge={bridge} />));
    expect(toasts()).toHaveLength(0);
  });
});
