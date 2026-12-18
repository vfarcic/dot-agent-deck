import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopAgentDto, DesktopSnapshotDto, ObservedDeckDto, TerminalAttachResult } from "./bridge";
import type { AgentTarget, DeckAction, DeckFleet } from "../types";

const invoke = vi.fn();
const listeners = new Map<string, (event: { payload: unknown }) => void>();

class MockChannel<T> {
  onmessage?: (value: T) => void;
}

vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: MockChannel }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, callback: (event: { payload: unknown }) => void) => {
    listeners.set(name, callback);
    return () => listeners.delete(name);
  }),
}));

const snapshot: DesktopSnapshotDto = {
  connection: {
    status: "connected",
    deckId: "deck-000000000000dec1",
    socketPath: "/tmp/deck.sock",
    deckKind: "local",
    clientProtocolVersion: 6,
    serverProtocolVersion: 6,
    clientBuildVersion: "0.1.0",
    daemonBuildVersion: "0.1.0",
    runningAgentCount: 1,
  },
  agents: [{
    id: "agent-1",
    paneId: "pane-1",
    displayName: "Builder",
    cwd: "/tmp/project",
    rows: 32,
    cols: 120,
    agentType: "codex",
    status: "working",
    activeTool: { name: "apply_patch", detail: "desktop/src/App.tsx" },
    toolCount: 4,
    tab: { kind: "orchestration", name: "dot-agent-deck", roleIndex: 1, roleName: "coder", isStartRole: false, displayTitle: "dot-agent-deck" },
  }],
  protocolVersion: 6,
  source: "daemon",
};

/**
 * The LOCAL deck's target for a bare agent id.
 *
 * Every terminal seam on the bridge takes the composite `(deckId, agentId)`
 * since PRD #1105's cross-deck pane, and every call site below predates it and
 * meant "the daemon this fixture is on". This says that once instead of
 * scattering the fixture's deck id through a hundred calls; the tests that are
 * ABOUT crossing decks build their targets explicitly.
 */
const on = (agentId: string): AgentTarget => ({ deckId: snapshot.connection.deckId!, agentId, incarnation: undefined });

describe("TauriDeckBridge", () => {
  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") return { sessionId: "session-7", agentId: "agent-1", generation: 7, reused: false };
      return { ok: true };
    });
  });

  afterEach(() => vi.restoreAllMocks());

  /** Scenario: preview a close on a remote deck, then receive its cleanup report after its card has gone. The notification reaches the fleet-wide listener even while the local deck is selected; unrelated broadcasts produce no notice. */
  it("previews worktrees on the named deck and forwards kept reports from unselected decks", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const kept = vi.fn();
    const unsubscribe = await bridge.subscribe(vi.fn(), vi.fn(), kept);
    await bridge.connect();
    const report = { path: "/remote/project-dispatch", confirmed_dirty: true };
    const preview = { kept: report, keepWorktree: "/remote/project-dispatch" };
    invoke.mockResolvedValueOnce(preview);
    expect(await bridge.previewWorktreeClose("remote", ["pane-41", "pane-42"], "process-a")).toEqual(preview);
    expect(invoke).toHaveBeenLastCalledWith("desktop_worktree_close_preview", { deckId: "remote", paneIds: ["pane-41", "pane-42"], incarnation: "process-a" });
    expect(kept).not.toHaveBeenCalled();
    const emit = (payload: unknown) => listeners.get("desktop://daemon-event")?.({ payload });
    emit({ kind: "unrecognised", deck: "remote", ...report });
    emit({ kind: "worktree_kept", deck: "remote", path: 42, confirmed_dirty: true });
    expect(kept).not.toHaveBeenCalled();
    emit({ kind: "worktree_kept", deck: "remote", ...report });
    emit({ kind: "worktree_kept", deck: snapshot.connection.deckId, path: "/local/kept", confirmed_dirty: false });
    // Issue #1958: a keep the user asked for carries `on_request`, and only `true` is read as one.
    emit({ kind: "worktree_kept", deck: "remote", path: "/remote/asked", confirmed_dirty: false, on_request: true });
    emit({ kind: "worktree_kept", deck: "remote", path: "/remote/not-asked", confirmed_dirty: false, on_request: "yes" });
    expect(kept.mock.calls).toEqual([
      [{ deckId: "remote", ...report }],
      [{ deckId: snapshot.connection.deckId, path: "/local/kept", confirmed_dirty: false }],
      [{ deckId: "remote", path: "/remote/asked", confirmed_dirty: false, on_request: true }],
      [{ deckId: "remote", path: "/remote/not-asked", confirmed_dirty: false }],
    ]);
    unsubscribe();
    emit({ kind: "worktree_kept", deck: "remote", ...report });
    expect(kept).toHaveBeenCalledTimes(4);
    await bridge.dispose();
  });

  /** Scenario: Open a card listed before a same-build restart. A backend that checks the card incarnation refuses it with the gone sentence; keyboard input rejects as not attached and no PTY bytes move. */
  it("opening a stale card preserves its incarnation and transfers no PTY bytes", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const listed = structuredClone(snapshot);
    listed.agents[0].incarnation = "process-a";
    const gone = "that agent is gone (the deck restarted)";
    const output = vi.fn();
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return listed;
      if (command === "desktop_terminal_attach") {
        if (args?.incarnation === "process-a") throw new Error(gone);
        (args?.onOutput as MockChannel<ArrayBuffer>).onmessage?.(new Uint8Array([66]).buffer);
        return { sessionId: "successor-session", agentId: "agent-1", generation: 8, reused: false };
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    const updates = vi.fn();
    await bridge.subscribe(updates, output);
    const [view] = await bridge.connect();
    const card = view.agents[0];
    const oldTarget = { deckId: card.daemonId!, agentId: card.id, incarnation: card.incarnation };
    await bridge.setShownTerminals([oldTarget]).catch(() => undefined);
    await expect(bridge.sendTerminalInput(on("agent-1"), "old-card-input")).rejects.toThrow("Terminal for agent-1 is not attached.");
    expect(output.mock.calls.filter(([event]) => event.stream === "output" && event.data.length > 0), "stale card must receive no successor PTY output").toEqual([]);
    expect(invoke.mock.calls.filter(([command]) => command === "desktop_terminal_write"), "stale card must send no PTY input").toEqual([]);
    expect(JSON.stringify(output.mock.calls)).toContain(gone);
    await bridge.dispose();
  });

  it("maps nullable daemon metadata honestly and uses session IDs for terminal RPCs", async () => {
    const { TauriDeckBridge, mapDesktopSnapshot } = await import("./bridge");
    const incompatible = structuredClone(snapshot);
    incompatible.connection.status = "incompatible";
    incompatible.connection.error = "protocol mismatch";
    delete incompatible.agents[0].cwd;
    delete incompatible.agents[0].displayName;
    delete incompatible.agents[0].activeTool;
    const mappedIncompatible = mapDesktopSnapshot(incompatible);
    expect(mappedIncompatible).toMatchObject({
      health: "failed",
      connection: { status: "error", daemonDetected: true, runningAgentCount: 1 },
      agents: [{ displayName: "Coder", model: "Unavailable", task: "Task metadata unavailable from the daemon" }],
    });
    // An unreported cwd is ABSENT on the model, not the daemon's stand-in word:
    // that word is a directory name the daemon can legitimately report, so a
    // sentinel spelled in it is one an agent can forge (M8 audit).
    expect(mappedIncompatible.agents[0]?.cwd).toBeUndefined();

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    const [view] = await bridge.connect();
    // PRD #745 M7: attach is demand-driven, so a test that needs a session has
    // to declare the terminal shown. This test is about the DTO mapping and the
    // session-id RPCs, not about what triggers an attach.
    await bridge.setShownTerminals([on("agent-1")]);

    expect(view.agents[0]).toMatchObject({ role: "Coder", model: "Unavailable", duration: "—", writeLease: "unknown", activeTool: "apply_patch" });
    const attachCall = invoke.mock.calls.find(([command]) => command === "desktop_terminal_attach");
    expect(attachCall?.[1]).toMatchObject({ agentId: "agent-1" });
    const channel = attachCall?.[1].onOutput as MockChannel<ArrayBuffer>;
    channel.onmessage?.(new Uint8Array([65, 66]).buffer);
    expect(output).toHaveBeenCalledWith(expect.objectContaining({ agentId: "agent-1", data: new Uint8Array([65, 66]) }));

    await bridge.sendTerminalInput(on("agent-1"), "x");
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_write", { sessionId: "session-7", data: [120] });

    await bridge.resizeTerminal(on("agent-1"), 130, 35);
    await bridge.resizeTerminal(on("agent-1"), 140, 40);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("desktop_terminal_resize", { sessionId: "session-7", cols: 140, rows: 40 }));
    expect(invoke).not.toHaveBeenCalledWith("desktop_terminal_resize", { sessionId: "session-7", cols: 130, rows: 35 });
    await bridge.dispose();
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_detach", { sessionId: "session-7" });
  });

  /** Scenario: show agent-1's terminal, then agent-2's, then agent-1's again (PRD #2662 M4, substrate/sleep/012). The terminal left on screen stays attached but is told to the daemon as hidden, so its agent may sleep; showing it again tells the daemon it is shown, which wakes it; a fresh attach needs no such call. */
  it("tells the daemon which attached terminals are on screen", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      return { ok: true };
    });
    const shownCalls = () => invoke.mock.calls.filter(([command]) => command === "desktop_terminal_set_shown").map(([, args]) => args);
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();

    await bridge.setShownTerminals([on("agent-1")]);
    expect(shownCalls()).toEqual([]);
    await bridge.setShownTerminals([on("agent-2")]);
    expect(shownCalls()).toEqual([{ sessionId: "session-agent-1", shown: false }]);
    await bridge.setShownTerminals([on("agent-1")]);
    expect(shownCalls()).toEqual([
      { sessionId: "session-agent-1", shown: false },
      { sessionId: "session-agent-2", shown: false },
      { sessionId: "session-agent-1", shown: true },
    ]);
    // Nothing shown flushes every warm terminal: detached, not hidden.
    invoke.mockClear();
    await bridge.setShownTerminals([]);
    expect(shownCalls()).toEqual([]);
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_detach", { sessionId: "session-agent-1" });
    await bridge.dispose();
  });

  /** Scenario: show agent-1's terminal and, while its attach is still on its way, show agent-2's instead (PRD #2662 M4, substrate/sleep/012, review R5-6). Once agent-1's attach completes, the daemon is told its terminal is hidden, so a terminal that went warm mid-attach does not keep its agent awake. */
  it("tells the daemon a terminal that went warm while attaching is hidden", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    let finishFirst: (() => void) | undefined;
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        const result = { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
        if (agentId === "agent-1") {
          return new Promise((resolve) => {
            finishFirst = () => resolve(result);
          });
        }
        return result;
      }
      return { ok: true };
    });
    const shownCalls = () => invoke.mock.calls.filter(([command]) => command === "desktop_terminal_set_shown").map(([, args]) => args);
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();

    const first = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(finishFirst).toBeDefined());
    await bridge.setShownTerminals([on("agent-2")]);
    expect(shownCalls()).toEqual([]);
    finishFirst?.();
    await first;
    await vi.waitFor(() => expect(shownCalls()).toEqual([{ sessionId: "session-agent-1", shown: false }]));
    await bridge.dispose();
  });

  /** Scenario: show agent-1's terminal, switch to agent-2 and straight back to agent-1 while the daemon is still answering the hide (PRD #2662 M4, Qodo finding 12). The show is sent only once the hide is answered, so the daemon ends with agent-1's terminal shown rather than hidden. */
  it("sends one terminal's hide and show in order, the latest last", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    // What the daemon last recorded per session, as each call lands.
    const recorded = new Map<string, boolean>();
    const held: Array<() => void> = [];
    let holdNext = false;
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      if (command === "desktop_terminal_set_shown") {
        const land = () => recorded.set(String(args?.sessionId), Boolean(args?.shown));
        if (holdNext) {
          holdNext = false;
          return new Promise((resolve) => held.push(() => { land(); resolve({ ok: true }); }));
        }
        land();
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);

    holdNext = true;
    const away = bridge.setShownTerminals([on("agent-2")]);
    await vi.waitFor(() => expect(held).toHaveLength(1));
    const back = bridge.setShownTerminals([on("agent-1")]);
    await Promise.resolve();
    held.shift()?.();
    await away;
    await back;
    await vi.waitFor(() => expect(recorded.get("session-agent-1")).toBe(true));
    const sent = invoke.mock.calls.filter(([command, args]) => command === "desktop_terminal_set_shown" && args.sessionId === "session-agent-1").map(([, args]) => args.shown);
    expect(sent).toEqual([false, true]);
    await bridge.dispose();
  });

  /** Scenario: switch away from agent-1's terminal and back, and the call telling the daemon it is shown again fails once (PRD #2662 M4, Qodo finding 11). With nothing else happening on screen, the desktop app sends it again shortly and the daemon records the terminal as shown. */
  it("sends a failed shown update again without another switch", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    let failShow = 1;
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      if (command === "desktop_terminal_set_shown" && args?.shown === true && failShow > 0) {
        failShow -= 1;
        throw new Error("the daemon did not answer");
      }
      return { ok: true };
    });
    const shownCalls = () => invoke.mock.calls.filter(([command]) => command === "desktop_terminal_set_shown").map(([, args]) => args);
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    await bridge.setShownTerminals([on("agent-2")]);
    await bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(
      () => expect(shownCalls().filter((args) => args.sessionId === "session-agent-1" && args.shown === true)).toHaveLength(2),
      { timeout: 3000 },
    );
    await bridge.dispose();
  });

  /** Scenario: switch away from agent-1's terminal while the daemon keeps failing the call that hides it, so the desktop app is waiting out a growing backoff before trying the hide again; then switch back to agent-1 (review R8-5). The show is sent at once rather than after the backoff, and switching back resolves without waiting it out. */
  it("sends a show at once when it arrives during a failed hide's backoff", async () => {
    const { TauriDeckBridge, SHOWN_RETRY_FIRST_MS } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      if (command === "desktop_terminal_set_shown" && args?.sessionId === "session-agent-1" && args?.shown === false) {
        throw new Error("the daemon did not answer");
      }
      return { ok: true };
    });
    const agentOneCalls = () => invoke.mock.calls.filter(([command, args]) => command === "desktop_terminal_set_shown" && args.sessionId === "session-agent-1").map(([, args]) => args.shown);
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    await bridge.setShownTerminals([on("agent-2")]);
    // Three failed hides: the worker now waits 4 × the first wait.
    await vi.waitFor(() => expect(agentOneCalls().filter((shown) => shown === false)).toHaveLength(3), { timeout: 5000 });
    const asked = Date.now();
    await bridge.setShownTerminals([on("agent-1")]);
    const took = Date.now() - asked;
    expect(agentOneCalls().at(-1)).toBe(true);
    expect(took).toBeLessThan(SHOWN_RETRY_FIRST_MS * 2);
    await bridge.dispose();
  });

  /** Scenario: switch away from agent-1's terminal and the daemon never answers the hide, then switch back to agent-1 while the hide is still waiting (Qodo finding 4883751554). The hide gives up at its deadline, and the show is sent straight after it rather than after a retry wait, so agent-1's terminal ends shown. */
  it("sends a show at once when the hide before it timed out", async () => {
    const { TauriDeckBridge, SHOWN_RETRY_FIRST_MS } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    let timeOutHide: (() => void) | undefined;
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      if (command === "desktop_terminal_set_shown" && args?.sessionId === "session-agent-1" && args?.shown === false) {
        // No reply from the daemon: the Rust side gives up at its deadline.
        return new Promise((_resolve, reject) => {
          timeOutHide = () => reject(new Error("the deck did not answer the visibility update in time"));
        });
      }
      return { ok: true };
    });
    const agentOneCalls = () => invoke.mock.calls.filter(([command, args]) => command === "desktop_terminal_set_shown" && args.sessionId === "session-agent-1").map(([, args]) => args.shown);
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    const away = bridge.setShownTerminals([on("agent-2")]);
    await vi.waitFor(() => expect(timeOutHide).toBeDefined());
    const back = bridge.setShownTerminals([on("agent-1")]);
    await Promise.resolve();
    expect(agentOneCalls()).toEqual([false]);
    timeOutHide?.();
    await vi.waitFor(() => expect(agentOneCalls()).toEqual([false, true]), { timeout: SHOWN_RETRY_FIRST_MS / 2, interval: 5 });
    await away;
    await back;
    await bridge.dispose();
  });

  /** Scenario: switch away from agent-1's terminal while the daemon has not yet answered the hide, then close the deck window so its terminals are let go, and the hide then fails (review R9-3). Nothing is left waiting to try the hide again for a terminal that is gone. */
  it("arms no retry for a failed shown update whose terminal was let go meanwhile", async () => {
    const { TauriDeckBridge, SHOWN_RETRY_FIRST_MS } = await import("./bridge");
    const two = structuredClone(snapshot);
    two.agents.push({ ...structuredClone(snapshot.agents[0]), id: "agent-2", paneId: "pane-2", displayName: "Reviewer" });
    let failHide: (() => void) | undefined;
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return two;
      if (command === "desktop_terminal_attach") {
        const agentId = String(args?.agentId);
        return { sessionId: `session-${agentId}`, agentId, generation: 1, reused: false };
      }
      if (command === "desktop_terminal_set_shown" && args?.sessionId === "session-agent-1" && args?.shown === false) {
        return new Promise((_resolve, reject) => {
          failHide = () => reject(new Error("the deck did not answer the visibility update in time"));
        });
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    const updates = () => (bridge as unknown as { shownUpdates: Map<string, unknown> }).shownUpdates;
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    const away = bridge.setShownTerminals([on("agent-2")]);
    await vi.waitFor(() => expect(failHide).toBeDefined());
    await bridge.dispose();
    failHide?.();
    await away;
    await vi.waitFor(() => expect(updates().size).toBe(0), { timeout: SHOWN_RETRY_FIRST_MS / 2, interval: 5 });
  });

  // Issue #953's driver tier caught this in the real window: typing
  // `echo dad-driver-…` reached bash as `echo dadd-river-…`. Every keystroke is
  // its own `desktop_terminal_write` command, and Tauri runs each async command
  // as its own task, so two in flight at once reach the terminal writer's lock
  // in whichever order the runtime schedules them. The model here is exactly
  // that: a write lands on the PTY when ITS command runs, and the test runs the
  // second keystroke's command first — the scheduling that garbled the line.
  it("delivers keystrokes to the PTY in the order they were typed, however the commands are scheduled", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const pty: string[] = [];
    const inFlight: { data: number[]; run: () => void }[] = [];
    invoke.mockImplementation(async (command: string, args?: { data?: number[] }) => {
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") return { sessionId: "session-7", agentId: "agent-1", generation: 7, reused: false };
      if (command === "desktop_terminal_write") {
        const data = args?.data ?? [];
        return new Promise<void>((resolve) => {
          inFlight.push({ data, run: () => { pty.push(String.fromCharCode(...data)); resolve(); } });
        });
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);

    // Typed faster than a command round trip, as xterm delivers a quick typist.
    const typed = [bridge.sendTerminalInput(on("agent-1"), "-"), bridge.sendTerminalInput(on("agent-1"), "d")];
    // Run whatever is in flight, newest first, until everything has landed.
    for (let turn = 0; turn < 10 && pty.length < 2; turn += 1) {
      await vi.waitFor(() => expect(inFlight.length).toBeGreaterThan(0));
      inFlight.splice(0).reverse().forEach(({ run }) => run());
    }
    await Promise.all(typed);

    expect(pty.join("")).toBe("-d");
    await bridge.dispose();
  });

  it("keeps later keystrokes flowing after one write fails", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    invoke.mockImplementationOnce(async () => {
      throw new Error("pipe closed");
    });

    await expect(bridge.sendTerminalInput(on("agent-1"), "a")).rejects.toThrow("pipe closed");
    await bridge.sendTerminalInput(on("agent-1"), "b");

    expect(invoke).toHaveBeenLastCalledWith("desktop_terminal_write", { sessionId: "session-7", data: [98] });
    await bridge.dispose();
  });

  /// Scenario: a keyboard write holds the real per-session input queue while a control key is accepted. Idle or Stop typing invalidates the control's precondition before the keyboard write settles, so no stale control reaches Tauri and later keyboard input still flows.
  it.each([
    { name: "interrupt after idle", control: "\x1b" },
    { name: "interrupt after Stop typing", control: "\x1b" },
    { name: "clear after Stop typing", control: "\x15".repeat(32) },
  ])("cancels queued terminal input at the invoke boundary: $name", async ({ control }) => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    let release!: () => void;
    invoke.mockImplementation((command: string, args?: { data?: number[] }) => {
      if (command === "desktop_terminal_write" && args?.data?.[0] === 107) {
        return new Promise<void>((resolve) => { release = resolve; });
      }
      return Promise.resolve({ ok: true });
    });
    const keyboard = bridge.sendTerminalInput(on("agent-1"), "k");
    await vi.waitFor(() => expect(release).toBeTypeOf("function"));
    let allowed = true;
    const precondition = vi.fn(() => allowed);
    // The third argument is the proposed API; the cast keeps RED executable
    // against the current two-argument implementation without production edits.
    const guardedInput = bridge.sendTerminalInput.bind(bridge) as
      (target: AgentTarget, data: string, precondition?: () => boolean) => Promise<void>;
    const queued = guardedInput(on("agent-1"), control, precondition).catch(() => undefined);
    const laterKeyboard = bridge.sendTerminalInput(on("agent-1"), "z");
    expect(precondition, "precondition must wait until the real input queue drains").not.toHaveBeenCalled();
    expect(invoke.mock.calls.filter(([command]) => command === "desktop_terminal_write")).toHaveLength(1);
    allowed = false;
    release();
    await Promise.all([keyboard, queued, laterKeyboard]);
    try {
      const writes = invoke.mock.calls.filter(([command]) => command === "desktop_terminal_write").map(([, args]) => args.data);
      expect(writes, "cancelled control must never invoke desktop_terminal_write").toEqual([[107], [122]]);
      expect(precondition).toHaveBeenCalledTimes(1);
    } finally {
      await bridge.dispose();
    }
  });

  /// Scenario: a valid guarded control waits behind a held keyboard write, then dispatches once the queue drains. The precondition is evaluated immediately before its own invoke and ordinary keyboard order remains intact.
  it("delivers valid guarded input only after evaluating its precondition at invoke", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    const events: string[] = [];
    let release!: () => void;
    invoke.mockImplementation((command: string, args?: { data?: number[] }) => {
      if (command !== "desktop_terminal_write") return Promise.resolve({ ok: true });
      events.push(`invoke:${args?.data?.join(",")}`);
      if (args?.data?.[0] === 107) return new Promise<void>((resolve) => { release = resolve; });
      return Promise.resolve();
    });
    const keyboard = bridge.sendTerminalInput(on("agent-1"), "k");
    await vi.waitFor(() => expect(release).toBeTypeOf("function"));
    const guardedInput = bridge.sendTerminalInput.bind(bridge) as
      (target: AgentTarget, data: string, precondition?: () => boolean) => Promise<void>;
    const queued = guardedInput(on("agent-1"), "\x1b", () => { events.push("precondition"); return true; });
    const laterKeyboard = bridge.sendTerminalInput(on("agent-1"), "z");
    expect(events).toEqual(["invoke:107"]);
    release();
    await Promise.all([keyboard, queued, laterKeyboard]);
    try {
      expect(events).toEqual(["invoke:107", "precondition", "invoke:27", "invoke:122"]);
    } finally {
      await bridge.dispose();
    }
  });

  it("clears sessions synchronously so StrictMode replay can reattach while detach is pending", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // PRD #745 M7: the session under test is the one the shown terminal asks
    // for. The property is unchanged — `dispose()` clears `sessions`
    // synchronously, so the reattach below goes through while its detach is
    // still pending — only the trigger moved off `connect()`.
    await bridge.setShownTerminals([on("agent-1")]);

    let releaseDetach!: () => void;
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_terminal_detach") return new Promise<void>((resolve) => { releaseDetach = resolve; });
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") return { sessionId: "session-8", agentId: "agent-1", generation: 8, reused: false };
      return { ok: true };
    });

    const disposing = bridge.dispose();
    const reconnecting = bridge.connect();
    await reconnecting;
    await bridge.setShownTerminals([on("agent-1")]);
    expect(invoke.mock.calls.filter(([command]) => command === "desktop_terminal_attach")).toHaveLength(2);
    releaseDetach();
    await disposing;
  });

  it("surfaces a sanitized per-agent notice without failing the snapshot when terminal attach fails", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") throw new Error("secret token at /Users/private/project");
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    await expect(bridge.connect()).resolves.toMatchObject([{ agents: [{ id: "agent-1" }] }]);
    // PRD #745 M7: the attach that fails is the one the shown terminal asked
    // for, and asking must not surface the failure as a rejection either.
    await expect(bridge.setShownTerminals([on("agent-1")])).resolves.toBeUndefined();

    const terminal = vi.fn();
    await bridge.subscribe(vi.fn(), terminal);
    expect(terminal).toHaveBeenCalledWith({
      agentId: "agent-1",
      // PRD #1105's security audit: every chunk carries the daemon that produced
      // it, stamped at the one funnel they all pass through, because the
      // runtime keys its retained buffers by `(deckId, agentId)`.
      deckId: "deck-000000000000dec1",
      data: new Uint8Array(),
      stream: "error",
      operation: "append",
      // PRD #1666 part 2 (G-fix6): a failed attach asserts nothing about
      // whether the agent is running.
      message: "Terminal attach failed; reconnect to retry its terminal.",
    });
    expect(JSON.stringify(terminal.mock.calls)).not.toContain("secret token");
    expect(JSON.stringify(terminal.mock.calls)).not.toContain("/Users/private");
    await bridge.dispose();
  });

  it("replaces replay on in-process reattach and drops stale generation output and state", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    let attachGeneration = 7;
    let resolveSecondAttach!: (result: TerminalAttachResult) => void;
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") {
        if (attachGeneration === 8) {
          return new Promise<TerminalAttachResult>((resolve) => { resolveSecondAttach = resolve; });
        }
        return {
          sessionId: `session-${attachGeneration}`,
          agentId: "agent-1",
          generation: attachGeneration,
          reused: false,
        };
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // PRD #745 M7: demand-driven attach. Nothing else about this test changes —
    // it is the only coverage of the generation guards.
    await bridge.setShownTerminals([on("agent-1")]);

    const firstAttach = invoke.mock.calls.find(([command]) => command === "desktop_terminal_attach");
    const firstChannel = firstAttach?.[1].onOutput as MockChannel<ArrayBuffer>;
    firstChannel.onmessage?.(new TextEncoder().encode("old\r\n").buffer);

    listeners.get("desktop://terminal-state")?.({
      payload: {
        sessionId: "session-7",
        agentId: "agent-1",
        generation: 7,
        state: "end",
      },
    });

    attachGeneration = 8;
    const reconnecting = bridge.connect();
    // The `end` event above dropped agent-1's session while the terminal stayed
    // on screen. Re-declaring the unchanged shown set is what brings it back —
    // `connect()` no longer attaches anything of its own.
    const reattaching = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => {
      expect(invoke.mock.calls.filter(([command]) => command === "desktop_terminal_attach")).toHaveLength(2);
    });
    const attachCalls = invoke.mock.calls.filter(([command]) => command === "desktop_terminal_attach");
    const secondChannel = attachCalls[1][1].onOutput as MockChannel<ArrayBuffer>;
    secondChannel.onmessage?.(new TextEncoder().encode("old\r\nnew\r\n").buffer);
    resolveSecondAttach({ sessionId: "session-8", agentId: "agent-1", generation: 8, reused: false });
    await Promise.all([reconnecting, reattaching]);

    const callsBeforeStaleEvents = output.mock.calls.length;
    firstChannel.onmessage?.(new TextEncoder().encode("stale-channel").buffer);
    listeners.get("desktop://terminal-state")?.({
      payload: {
        sessionId: "session-7",
        agentId: "agent-1",
        generation: 7,
        state: "error",
        message: "stale-state",
      },
    });
    expect(output).toHaveBeenCalledTimes(callsBeforeStaleEvents);

    const generationEight = output.mock.calls
      .map(([event]) => event)
      .filter((event) => event.generation === 8);
    expect(generationEight).toHaveLength(1);
    expect(generationEight[0]).toMatchObject({ operation: "replace", generation: 8 });
    expect(Array.from(generationEight[0].data)).toEqual(Array.from(new TextEncoder().encode("old\r\nnew\r\n")));

    secondChannel.onmessage?.(new TextEncoder().encode("live\r\n").buffer);
    const liveEvent = output.mock.calls.at(-1)?.[0];
    expect(liveEvent).toMatchObject({ generation: 8, operation: "append" });
    expect(Array.from(liveEvent.data)).toEqual(Array.from(new TextEncoder().encode("live\r\n")));
    await bridge.dispose();
  });

  it("rejects an explicit daemon start with the crate's sentence", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockRejectedValue("daemon start timed out");

    const bridge = new TauriDeckBridge();
    await expect(bridge.runAction({ type: "start_daemon" })).rejects.toThrow("daemon start timed out");
    await bridge.dispose();
  });

  /// Scenario: A start that failed rejects with its failure kind and technical detail beside the sentence (PR #1623 review);
  /// the bridge rethrows it as a StartDaemonError carrying both, so the detail reaches a disclosure.
  it("keeps a failed start's technical detail", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const { StartDaemonError } = await import("./actionError");
    invoke.mockRejectedValue({ message: "Could not start the daemon on this machine.", failure: "start-failed", detail: "spawn: No such file or directory" });

    const bridge = new TauriDeckBridge();
    const rejection = await bridge.runAction({ type: "start_daemon" }).catch((cause: unknown) => cause);
    expect(rejection).toBeInstanceOf(StartDaemonError);
    expect(rejection).toMatchObject({ message: "Could not start the daemon on this machine.", failure: "start-failed", detail: "spawn: No such file or directory" });
    await bridge.dispose();
  });

  it("starts the named deck's daemon through desktop_start_daemon (issue #1490)", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockResolvedValue({ outcome: "started", host: "deploy@build-box:2222", snapshot });

    const bridge = new TauriDeckBridge();
    await expect(bridge.runAction({ type: "start_daemon", deckId: "deck-0123456789abcdef" })).resolves.toEqual({ ok: true });
    expect(invoke).toHaveBeenCalledWith("desktop_start_daemon", { deckId: "deck-0123456789abcdef" });
    await bridge.dispose();
  });

  /**
   * PRD #819 M6 rewrote this test where its premise was destroyed rather than
   * deleting the assertion. It used to set `projectCwd` — the desktop crate's
   * own guess at a project directory, from its compile-time manifest dir and
   * then from the app process's `current_dir()` — and assert the header adopted
   * it. That tier is gone: on a remote daemon it named a directory on the wrong
   * machine, and nothing said so.
   *
   * What survives is the shape of the fallback. With agents, the daemon's
   * reported cwd leads, exactly as before. With none, the last known daemon cwd
   * carries; with neither, the header says so rather than inventing a path.
   */
  /** Scenario (PRD #1258 M4): a connected deck's host answer is mapped through, kept across a snapshot that carries none, and dropped when the deck stops being connected. */
  it("keeps a connected deck's last host answer and drops it once the deck disconnects", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const hostMetrics = { status: "available" as const, metrics: { disks: [{ role: "working_root", freeBytes: 1, totalBytes: 2 }], sampledAtMs: 1, sampleAgeMs: 5 } };
    const first = mapDesktopSnapshot({ ...structuredClone(snapshot), hostMetrics });
    expect(first.hostMetrics).toEqual(hostMetrics);
    const kept = mapDesktopSnapshot(structuredClone(snapshot), first);
    expect(kept.hostMetrics).toEqual(hostMetrics);
    const disconnected = structuredClone(snapshot);
    disconnected.connection.status = "disconnected";
    expect(mapDesktopSnapshot(disconnected, first).hostMetrics).toBeUndefined();
  });

  /**
   * Issue #1757 (Qodo on PR #2250): a Waiting agent's node is `active`, so the
   * snapshot's `currentNode` has to point at it too. It used to search for
   * `running` alone, so a fleet whose only work under way was Waiting reported
   * node 1 while node 2 was the active one.
   */
  /** Scenario (issue #1757): a fleet whose only agent with work under way is Waiting reports that agent's node as current, and the active stage and the current node agree. */
  it("points currentNode at a Waiting agent when it is the only one with work under way", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const fleet = structuredClone(snapshot);
    const base = fleet.agents[0];
    fleet.agents = [
      { ...base, id: "agent-1", paneId: "pane-1", status: "idle" },
      { ...base, id: "agent-2", paneId: "pane-2", status: "waiting" },
      { ...base, id: "agent-3", paneId: "pane-3", status: "idle" },
    ];
    const mapped = mapDesktopSnapshot(fleet);
    expect(mapped.stages.map((stage) => stage.status)).toEqual(["queued", "active", "queued"]);
    expect(mapped.currentNode).toBe(2);
    expect(mapped.stages[mapped.currentNode - 1].status).toBe("active");
  });

  /** Scenario (issue #1757): the control — a Running agent is still the current node, and an earlier active agent wins over a later Waiting one. */
  it("still points currentNode at a Running agent, and at the first agent with work under way", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const fleet = structuredClone(snapshot);
    const base = fleet.agents[0];
    fleet.agents = [
      { ...base, id: "agent-1", paneId: "pane-1", status: "idle" },
      { ...base, id: "agent-2", paneId: "pane-2", status: "idle" },
      { ...base, id: "agent-3", paneId: "pane-3", status: "working" },
    ];
    expect(mapDesktopSnapshot(fleet).currentNode).toBe(3);
    fleet.agents[2] = { ...fleet.agents[2], status: "waiting" };
    fleet.agents[1] = { ...fleet.agents[1], status: "working" };
    const mixed = mapDesktopSnapshot(fleet);
    expect(mixed.stages.map((stage) => stage.status)).toEqual(["queued", "active", "active"]);
    expect(mixed.currentNode).toBe(2);
    // Nothing under way at all keeps the floor of node 1.
    fleet.agents = fleet.agents.map((agent) => ({ ...agent, status: "idle" }));
    expect(mapDesktopSnapshot(fleet).currentNode).toBe(1);
  });

  /** Scenario (issue #1757): only Running and Waiting count as work under way; every other status, Needs input included, does not. */
  it("treats only Running and Waiting as work under way", async () => {
    const { isWorkUnderWay } = await import("./bridge");
    const statuses = ["queued", "running", "needs_input", "waiting", "idle", "passed", "failed", "stopped", "blocked"] as const;
    expect(statuses.filter((status) => isWorkUnderWay(status))).toEqual(["running", "waiting"]);
  });

  it("falls back through daemon-sourced cwds only, and says so when there are none", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const empty = structuredClone(snapshot);
    empty.agents = [];

    // Nothing from the daemon at all: an honest absence, not a guessed path.
    expect(mapDesktopSnapshot(empty)).toMatchObject({
      repo: "No active project",
      worktree: "No active project",
    });

    // A previous snapshot's daemon-reported cwd still carries, so the header
    // does not blink to "No active project" when the last agent exits.
    const previous = mapDesktopSnapshot(structuredClone(snapshot));
    expect(previous.worktree).toBe(snapshot.agents[0].cwd);
    expect(mapDesktopSnapshot(empty, previous)).toMatchObject({
      worktree: snapshot.agents[0].cwd,
    });

    // And a snapshot carrying the removed key is not a way back in: it is not
    // part of the DTO any more, so nothing reads it.
    const withRemovedKey = { ...empty, projectCwd: "/Users/someone/dev/gui" } as typeof empty;
    expect(mapDesktopSnapshot(withRemovedKey).worktree).toBe("No active project");
  });

  /**
   * PRD #819 M6: the two project verbs go straight to the daemon through their
   * own Tauri commands, with the path passed through verbatim. There is no
   * client-side list behind them and no local fallback when the daemon does not
   * answer — a fallback is exactly what would reinstate the
   * silently-wrong-filesystem behaviour on the least tested path.
   */
  /**
   * Scenario (PRD #1223): the New agent dialog's deck step declared with an
   * utterance travels to `desktop_voice_resolve` as `deckStep`, beside the
   * screen and the dialog declarations; with none declared it is `null`, which
   * Rust reads as "every deck eligible".
   */
  it("sends the declared deck step with the utterance it was declared for", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValue({ outcome: { kind: "no_match", sentence: "", transcript: "" } });

    const deckStep = [{ deckId: "deck-local" }, { deckId: "deck-build", reason: "No daemon is listening on the configured socket." }];
    bridge.declareVoiceScreen("overview", undefined, undefined, deckStep);
    await bridge.resolveVoice("new agent on the build box");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "new agent on the build box", screen: "overview", directories: null, newAgent: null, deckStep, endpoints: null, dictation: null, reading: null, dashboard: null });

    bridge.declareVoiceScreen("overview");
    await bridge.resolveVoice("new agent");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "new agent", screen: "overview", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading: null, dashboard: null });
  });

  /**
   * Scenario (PRD #1195): the Deck selector's section declared with an
   * utterance travels to `desktop_voice_resolve` as `endpoints`, which is what
   * Rust resolves "switch deck to …" against instead of reading `desktop.toml`,
   * so a deck added and not yet written is still one voice can name.
   */
  it("sends the declared Deck selector section with the utterance it was declared for", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValue({ outcome: { kind: "no_match", sentence: "", transcript: "" } });

    const endpoints = { remote: [{ id: "newbox01", host: "new-box", port: 22 }], selection: "local" };
    bridge.declareVoiceScreen("overview", undefined, undefined, undefined, endpoints);
    await bridge.resolveVoice("switch deck to the new box");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "switch deck to the new box", screen: "overview", directories: null, newAgent: null, deckStep: null, endpoints, dictation: null, reading: null, dashboard: null });
  });

  /**
   * Scenario (PRD #1260): the dictation mode's target declared with an
   * utterance travels to `desktop_voice_resolve` as `dictation`, which is what
   * keeps that utterance off the Commands backend; the next declaration made
   * without one sends `null` again, so the mode never outlives the panel's own
   * state.
   */
  it("sends the declared dictation target with the utterance it was declared for", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValue({ outcome: { kind: "no_match", sentence: "", transcript: "" } });

    const dictation = { deckId: "deck-local", agentId: "coder" };
    bridge.declareVoiceScreen("agent", undefined, undefined, undefined, undefined, dictation);
    await bridge.resolveVoice("run the tests");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "run the tests", screen: "agent", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation, reading: null, dashboard: null });

    bridge.declareVoiceScreen("agent");
    await bridge.resolveVoice("type on");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "type on", screen: "agent", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading: null, dashboard: null });
  });

  /**
   * Scenario (PRD #1497): reading mode and whether the app was speaking,
   * declared with an utterance, travel to `desktop_voice_resolve` as
   * `reading`; a declaration without them sends `null` again.
   */
  it("sends the declared reading state with the utterance it was declared for", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValue({ outcome: { kind: "no_match", sentence: "", transcript: "" } });

    const reading = { reading: true, speaking: true };
    bridge.declareVoiceScreen("agent", undefined, undefined, undefined, undefined, undefined, reading);
    await bridge.resolveVoice("stop");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "stop", screen: "agent", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading, dashboard: null });

    bridge.declareVoiceScreen("agent");
    await bridge.resolveVoice("stop");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "stop", screen: "agent", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading: null, dashboard: null });
  });

  /** Scenario (PR #2491, 2026-11-25): the agent dashboard's view and Needs you only, declared with an utterance on it, are sent with that utterance, and not with the next one declared without them. */
  it("sends the declared dashboard with the utterance it was declared for", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValue({ outcome: { kind: "no_match", sentence: "", transcript: "" } });

    const dashboard = { view: "table" as const, needsYouOnly: true };
    bridge.declareVoiceScreen("overview", undefined, undefined, undefined, undefined, undefined, undefined, dashboard);
    await bridge.resolveVoice("show all cards");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "show all cards", screen: "overview", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading: null, dashboard });

    bridge.declareVoiceScreen("overview");
    await bridge.resolveVoice("show all cards");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_resolve", { utterance: "show all cards", screen: "overview", directories: null, newAgent: null, deckStep: null, endpoints: null, dictation: null, reading: null, dashboard: null });
  });

  /**
   * Scenario (PRD #1261): answering a numbered choice sends the utterance, the
   * row it completes and the offered list to `desktop_voice_choice` with the
   * declaration last stated — and hands back the OFFERED entry Rust selected,
   * so the deck identity keeps the keys it was given on the way in.
   */
  it("answers a numbered choice through desktop_voice_choice", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const offered = [
      { name: "agent", kind: "agent_ref", spoken: "atlas", value: "atlas-a", label: "Atlas" },
      { name: "agent", kind: "agent_ref", spoken: "atlas", value: "atlas-b", label: "Atlas" },
    ];
    invoke.mockResolvedValue({ kind: "selected", candidate: { ...offered[1] } });

    bridge.declareVoiceScreen("overview");
    const answer = await bridge.answerVoiceChoice("two", "open_agent", offered);
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_choice", { utterance: "two", action: "open_agent", offered, directories: null, newAgent: null, deckStep: null, endpoints: null });
    expect(answer).toEqual({ kind: "selected", candidate: offered[1] });
    expect(answer.kind === "selected" && answer.candidate).toBe(offered[1]);

    invoke.mockResolvedValue({ kind: "not_answer" });
    expect(await bridge.answerVoiceChoice("open the tester", "open_agent", offered)).toEqual({ kind: "not_answer" });
  });

  /**
   * Scenario (PRD #2374, PR #2378 review): two offered agents share an id on
   * two daemons. Rust selects the build box's, and the bridge hands back that
   * offered entry, not the first one with the same id.
   */
  it("hands back the chosen daemon's entry when two offered agents share an id", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const offered = [
      { name: "agent", kind: "agent_ref", spoken: "coder", value: "1", label: "Coder on Local daemon", deckId: "deck-local" },
      { name: "agent", kind: "agent_ref", spoken: "coder", value: "1", label: "Coder on build box", deckId: "deck-build" },
    ];
    invoke.mockResolvedValue({ kind: "selected", candidate: { ...offered[1] } });
    bridge.declareVoiceScreen("overview");
    const answer = await bridge.answerVoiceChoice("two", "open_agent", offered);
    expect(answer.kind === "selected" && answer.candidate).toBe(offered[1]);
  });

  /**
   * Scenario (PRD #1195): Rust resolves "switch deck to the build box", whose
   * row reaches it through a jump host, and omits the row's absent SSH user,
   * socket and key from the deck identity. The bridge hands the webview every
   * address key, the absent ones as `undefined` and the jump host as sent, and
   * leaves a param with no identity as it came.
   */
  it("gives a switch's deck identity every address key", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const plain = { name: "agent", kind: "agent_ref", spoken: "coder", value: "a-1", label: "coder" };
    invoke.mockResolvedValue({
      outcome: {
        kind: "dispatch", transcript: "switch deck to the build box", action: "switch_deck", invoke: "switchDeck", sentence: "Showing build-box.",
        params: [{ name: "deck", kind: "deck_ref", spoken: "build box", value: "buildbox01", label: "build-box", deckIdentity: { host: "build-box", port: 22, jump: "bastion" } }, plain],
      },
      resolveMs: 1,
      backend: "stub",
    });
    const result = await bridge.resolveVoice("switch deck to the build box");
    if (result.outcome.kind !== "dispatch") throw new Error(result.outcome.kind);
    const identity = result.outcome.params[0].deckIdentity!;
    expect(identity).toEqual({ host: "build-box", user: undefined, port: 22, socket: undefined, identity: undefined, jump: "bastion" });
    expect(Object.keys(identity).sort()).toEqual(["host", "identity", "jump", "port", "socket", "user"]);
    expect(result.outcome.params[1]).toEqual(plain);
  });

  /**
   * Scenario (issue #1198): the live bridge asks the crate's `desktop_features`
   * command which experimental surfaces to show and passes its answer through;
   * a field the reply leaves out, or carries as anything but `true`, reads as
   * hidden rather than shown.
   */
  it("reads the experimental surfaces from desktop_features, hiding what the reply does not show", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();

    invoke.mockResolvedValueOnce({ showFleetView: false });
    await expect(bridge.desktopFeatures()).resolves.toEqual({ showFleetView: false });
    expect(invoke).toHaveBeenLastCalledWith("desktop_features");

    invoke.mockResolvedValueOnce({ showFleetView: 1 });
    await expect(bridge.desktopFeatures()).resolves.toEqual({ showFleetView: false });
    await bridge.dispose();
  });

  /// Scenario: A connected cluster deck's snapshot names its deck's id as the incarnation and the daemon process beside it; the mapped connection keeps both. A disconnected one keeps neither, and a machine deck's snapshot, which names no process, maps none.
  it("PRD #2662 M9a: maps a connected cluster deck's process beside its incarnation", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const cluster = structuredClone(snapshot);
    cluster.connection.status = "connected";
    cluster.connection.incarnation = "deck-agent-ids";
    cluster.connection.process = "process-a";
    expect(mapDesktopSnapshot(cluster).connection).toMatchObject({ incarnation: "deck-agent-ids", process: "process-a" });
    const gone = structuredClone(cluster);
    gone.connection.status = "disconnected";
    expect(mapDesktopSnapshot(gone).connection).not.toHaveProperty("process");
    const machine = structuredClone(cluster);
    delete machine.connection.process;
    expect(mapDesktopSnapshot(machine).connection).not.toHaveProperty("process");
  });

  /// Scenario: Stop a daemon, then send Stop, orchestration close and a voice answer from a listed card through the live bridge. Agent-directed IPC retains the incarnation that the snapshot row carried.
  it("sends stop_daemon and preserves the listed incarnation on card actions through the live bridge", async () => {
    const { TauriDeckBridge, mapDesktopSnapshot } = await import("./bridge");
    const bridge = new TauriDeckBridge();

    await bridge.runAction({ type: "stop_daemon", deckId: "deck-000000000000dec1" });

    // Issue #1073: the deck goes through untouched — the crate resolves it.
    expect(invoke).toHaveBeenCalledWith("desktop_run_action", { action: { type: "stop_daemon", deckId: "deck-000000000000dec1" } });
    const listed = mapDesktopSnapshot({ ...snapshot, agents: [{ ...snapshot.agents[0], incarnation: "listed-process-a" }] }).agents[0];
    expect(listed.incarnation).toBe("listed-process-a");
    for (const action of [
      { type: "stop_agent", deckId: listed.daemonId, agentId: listed.id, incarnation: listed.incarnation },
      { type: "stop_orchestration", deckId: listed.daemonId, roles: [{ agentId: listed.id, name: listed.role, incarnation: listed.incarnation }] },
    ] satisfies DeckAction[]) {
      await bridge.runAction(action);
      expect(invoke).toHaveBeenLastCalledWith("desktop_run_action", { action });
    }
    await bridge.sendVoiceAnswer({ deckId: listed.daemonId, agentId: listed.id, agent: listed.role, questionId: "q-1", incarnation: listed.incarnation }, [], false, "lease-test");
    expect(invoke).toHaveBeenLastCalledWith("desktop_voice_answer_question", {
      deckId: listed.daemonId, agentId: listed.id, agent: listed.role, questionId: "q-1", incarnation: "listed-process-a",
      form: [], confirmedAlways: false, lease: "lease-test", revision: null,
    });
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M3): start a plain agent on a named deck through the
   * live bridge. The action reaches `desktop_run_action` exactly as sent —
   * `deckId` included, since the crate is what resolves it — and the id the
   * target deck minted comes back on the result instead of being dropped.
   */
  it("forwards start_agent with its deck and returns the started agent's id", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValueOnce({ ok: true, agentId: "7", snapshot: {} });

    const action = {
      type: "start_agent",
      deckId: "deck-00000000000b0x01",
      command: "claude",
      cwd: "/home/dev/code/repo",
      displayName: "repo",
      rows: 30,
      cols: 110,
    } as const;
    const result = await bridge.runAction(action);

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("desktop_run_action", { action });
    expect(result).toEqual({ ok: true, agentId: "7" });
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1666 part 2, G-fix7): a start answered by daemon process A
   * hands back the id AND process A, so the caller can wait for that agent
   * rather than any agent the id names; a start from a deck that named no
   * process carries the key holding `undefined`, and a stop carries no key.
   */
  it("returns the daemon process that answered a start beside the id it minted", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValueOnce({ ok: true, agentId: "7", agentIncarnation: "process-a", snapshot: {} });
    invoke.mockResolvedValueOnce({ ok: true, agentId: "8", agentIncarnation: null, snapshot: {} });
    invoke.mockResolvedValueOnce({ ok: true, agentId: "7", snapshot: {} });

    const named = await bridge.runAction({ type: "start_agent", deckId: "deck-00000000000b0x01" });
    const unnamed = await bridge.runAction({ type: "start_orchestration", deckId: "deck-00000000000b0x01", path: "/srv/repo", orchestration: "tdd" });
    const stopped = await bridge.runAction({ type: "stop_agent", deckId: "deck-00000000000b0x01", agentId: "7", incarnation: "process-a" });

    expect(named).toEqual({ ok: true, agentId: "7", agentIncarnation: "process-a" });
    expect(unnamed.agentId).toBe("8");
    expect("agentIncarnation" in unnamed && unnamed.agentIncarnation === undefined).toBe(true);
    expect("agentIncarnation" in stopped).toBe(false);
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M7): start a `schedule` authoring agent through the
   * live bridge. `authoringKind` reaches `desktop_run_action` exactly as sent,
   * beside the daemon, the directory and the resolved command.
   */
  it("forwards an authoring start_agent with its kind untouched", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValueOnce({ ok: true, agentId: "3", snapshot: {} });

    const action = { type: "start_agent", deckId: "deck-00000000000b0x01", command: "claude", cwd: "/srv/repo", displayName: "repo", authoringKind: "schedule" } as const;
    const result = await bridge.runAction(action);

    expect(invoke).toHaveBeenCalledWith("desktop_run_action", { action });
    expect(result).toEqual({ ok: true, agentId: "3" });
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M6): launch an orchestration and ask a daemon for a
   * directory's orchestrations through the live bridge. The launch reaches
   * `desktop_run_action` exactly as sent and hands back the start role's id;
   * the query reaches its own command with the daemon and the path verbatim.
   */
  it("forwards start_orchestration and the orchestrations query untouched", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValueOnce({ ok: true, agentId: "9", snapshot: {} });
    invoke.mockResolvedValueOnce({ kind: "not_project" });

    const action = { type: "start_orchestration", deckId: "deck-00000000000b0x01", path: "/srv/repo", orchestration: "loop", displayTitle: "repo-orchestrator-1", configRevision: "rev-1" } as const;
    expect(await bridge.runAction(action)).toEqual({ ok: true, agentId: "9" });
    expect(await bridge.newAgentOrchestrations("deck-00000000000b0x02", "/srv/other/")).toEqual({ kind: "not_project" });

    expect(invoke).toHaveBeenNthCalledWith(1, "desktop_run_action", { action });
    expect(invoke).toHaveBeenNthCalledWith(2, "desktop_new_agent_orchestrations", { deckId: "deck-00000000000b0x02", path: "/srv/other/" });
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 audit F6): a launch fails and the crate could not
   * confirm every role stopped, so it rejects with `{ message,
   * unconfirmedStops }`. The bridge rethrows that as a `LaunchCleanupError`
   * carrying both; a bare-string rejection — every other failure — is
   * rethrown as exactly the value it was.
   */
  it("rethrows a launch that could not confirm its cleanup as a LaunchCleanupError, and anything else untouched", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const { LaunchCleanupError } = await import("./actionError");
    const bridge = new TauriDeckBridge();
    const action = { type: "start_orchestration", deckId: "deck-00000000000b0x01", path: "/srv/repo", orchestration: "loop" } as const;
    invoke.mockRejectedValueOnce({ message: "failed to start orchestration role builder: refused", unconfirmedStops: ["reviewer", "planner"] });

    const structured = await bridge.runAction(action).catch((cause: unknown) => cause);
    expect(structured).toBeInstanceOf(LaunchCleanupError);
    expect((structured as InstanceType<typeof LaunchCleanupError>).message).toBe("failed to start orchestration role builder: refused");
    expect((structured as InstanceType<typeof LaunchCleanupError>).unconfirmedStops).toEqual(["reviewer", "planner"]);

    invoke.mockRejectedValueOnce("failed to start orchestration role builder: refused; stopped 1 already-started role(s)");
    await expect(bridge.runAction(action)).rejects.toBe("failed to start orchestration role builder: refused; stopped 1 already-started role(s)");
    await bridge.dispose();
  });

  /**
   * Scenario: the crate refuses a start because its deck is not one the app
   * observes. The bridge surfaces that refusal as a rejection and sends
   * nothing else — no second attempt, and no deck filled in from the
   * selection.
   */
  it("surfaces a refused start_agent without retrying it elsewhere", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockRejectedValueOnce(new Error("that daemon is not one this app is observing: deck-ffffffffffffffff"));

    await expect(bridge.runAction({ type: "start_agent", deckId: "deck-ffffffffffffffff" }))
      .rejects.toThrow("that daemon is not one this app is observing");

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("desktop_run_action", { action: { type: "start_agent", deckId: "deck-ffffffffffffffff" } });
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M4): the New agent dialog's two queries through the
   * live bridge. Each reaches its own command with the daemon it names; a typed
   * path goes through exactly as given, trailing slash included, and a listing
   * of the daemon's home sends an explicit null path. The crate's answers come
   * back untouched.
   */
  it("forwards the New agent queries with their deck and path verbatim", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const listing = { kind: "listing", path: "/srv/work", displayPath: "/srv/work", entries: [], truncated: false };
    invoke.mockResolvedValueOnce(listing);
    invoke.mockResolvedValueOnce({ kind: "unsupported" });
    invoke.mockResolvedValueOnce({ kind: "unsupported", desktopAgents: [] });

    expect(await bridge.listDirectories("deck-00000000000b0x01", "/srv/work/")).toEqual(listing);
    expect(await bridge.listDirectories("deck-00000000000b0x01")).toEqual({ kind: "unsupported" });
    expect(await bridge.newAgentOptions("deck-00000000000b0x02")).toEqual({ kind: "unsupported", desktopAgents: [] });

    expect(invoke).toHaveBeenNthCalledWith(1, "desktop_list_directories", { deckId: "deck-00000000000b0x01", path: "/srv/work/" });
    expect(invoke).toHaveBeenNthCalledWith(2, "desktop_list_directories", { deckId: "deck-00000000000b0x01", path: null });
    expect(invoke).toHaveBeenNthCalledWith(3, "desktop_new_agent_options", { deckId: "deck-00000000000b0x02" });
    await bridge.dispose();
  });

  /**
   * Scenario (issue #1240): a listing with options reaches the crate with them
   * under `options`, verbatim; the same listing without options carries no
   * `options` key at all, which is the PRD #1223 invoke.
   */
  it("forwards listing options only when given", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const listing = { kind: "listing", path: "/srv", displayPath: "/srv", entries: [], truncated: false };
    invoke.mockResolvedValue(listing);

    await bridge.listDirectories("deck-00000000000b0x01", "/srv", { includeHidden: true, includeSymlinks: true, filter: "work" });
    await bridge.listDirectories("deck-00000000000b0x01", "/srv");

    expect(invoke).toHaveBeenNthCalledWith(1, "desktop_list_directories", { deckId: "deck-00000000000b0x01", path: "/srv", options: { includeHidden: true, includeSymlinks: true, filter: "work" } });
    expect(invoke).toHaveBeenNthCalledWith(2, "desktop_list_directories", { deckId: "deck-00000000000b0x01", path: "/srv" });
    await bridge.dispose();
  });

  /**
   * Scenario: an action the crate answers with no agent id, and one where a
   * malformed value sits in that field. Neither result carries an `agentId`,
   * so a caller never reads a non-string as the agent to open.
   */
  it("reports agentId only when the crate returned a string", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    invoke.mockResolvedValueOnce({ ok: true });
    invoke.mockResolvedValueOnce({ ok: true, agentId: 42 });

    expect(await bridge.runAction({ type: "stop_daemon", deckId: "deck-000000000000dec1" })).not.toHaveProperty("agentId");
    expect(await bridge.runAction({ type: "start_agent", deckId: "deck-000000000000dec1" })).not.toHaveProperty("agentId");
    await bridge.dispose();
  });

  /**
   * PRD #1487 M5: Upgrade and Replace daemon are one command, scoped to the
   * deck they were pressed on, and the restart answer goes back by the run's
   * id and the question's. No `restart_daemon` action exists any more. The
   * call names its own attempt, and only events carrying that attempt reach
   * its caller — not another deck's, and not another run on the same deck
   * (Qodo 4208054166).
   */
  it("upgrades a daemon through desktop_upgrade_daemon and answers the question with desktop_upgrade_decide", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const outcome = { outcome: "installed-not-restarted", installedVersion: "0.45.0", reason: { kind: "no-daemon-running" } };
    let attemptId = "";
    invoke.mockImplementation(async (command: string, args?: { attemptId?: string }) => {
      if (command !== "desktop_upgrade_daemon") return undefined;
      attemptId = args?.attemptId ?? "";
      // Another deck's run, and another run on this deck, must not reach this one's dialog.
      listeners.get("desktop://upgrade-progress")?.({ payload: { deckId: "deck-other", attemptId: "attempt-other", upgradeId: "upgrade-9", progress: { stage: "installing" } } });
      listeners.get("desktop://upgrade-decision")?.({ payload: { deckId: "deck-000000000000dec1", attemptId: "attempt-other", upgradeId: "upgrade-8", questionId: 4, atStake: { agents: [], roles: [] }, stale: false } });
      listeners.get("desktop://upgrade-progress")?.({ payload: { deckId: "deck-000000000000dec1", attemptId, upgradeId: "upgrade-3", progress: { stage: "restarting" } } });
      listeners.get("desktop://upgrade-decision")?.({ payload: { deckId: "deck-000000000000dec1", attemptId, upgradeId: "upgrade-3", questionId: 5, atStake: { agents: [], roles: [] }, stale: false } });
      return outcome;
    });
    const heard: unknown[] = [];

    await expect(bridge.upgradeDaemon("deck-000000000000dec1", (event) => heard.push(event))).resolves.toEqual(outcome);
    expect(attemptId).toMatch(/^[A-Za-z0-9_-]{1,64}$/);
    expect(invoke).toHaveBeenCalledWith("desktop_upgrade_daemon", { deckId: "deck-000000000000dec1", attemptId });
    expect(heard).toEqual([
      { type: "progress", deckId: "deck-000000000000dec1", attemptId, upgradeId: "upgrade-3", progress: { stage: "restarting" } },
      { type: "decision", deckId: "deck-000000000000dec1", attemptId, upgradeId: "upgrade-3", questionId: 5, atStake: { agents: [], roles: [] }, stale: false },
    ]);
    // The run's listeners go with it.
    expect(listeners.has("desktop://upgrade-progress")).toBe(false);
    expect(listeners.has("desktop://upgrade-decision")).toBe(false);

    await bridge.decideUpgrade("upgrade-3", 5, "keep-current");
    expect(invoke).toHaveBeenCalledWith("desktop_upgrade_decide", { upgradeId: "upgrade-3", questionId: 5, choice: "keep-current" });
    expect(invoke).not.toHaveBeenCalledWith("desktop_run_action", expect.objectContaining({ action: expect.objectContaining({ type: "restart_daemon" }) }));
    await bridge.dispose();
  });

  /**
   * Scenario: press Upgrade on a deck twice, the second while the first run
   * is asking its restart question. The second call is refused before it
   * registers anything, so it never hears or answers the first run's
   * question, and only the first run reaches the crate; once the first run
   * ends the deck can be upgraded again (PRD #1487, Qodo 4208054166).
   */
  it("refuses a second upgrade of a deck without letting it hear the first run's question", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const { UPGRADE_ALREADY_RUNNING } = await import("./upgrade");
    const event = await import("@tauri-apps/api/event");
    const listen = vi.mocked(event.listen);
    const original = listen.getMockImplementation();
    // Every registration kept, so two runs' listeners can coexist.
    const registered: { name: string; callback: (event: { payload: unknown }) => void }[] = [];
    listen.mockImplementation((async (name: string, callback: (event: { payload: unknown }) => void) => {
      const entry = { name, callback };
      registered.push(entry);
      return () => registered.splice(registered.indexOf(entry), 1);
    }) as never);
    const broadcast = (name: string, payload: unknown) => registered.filter((entry) => entry.name === name).forEach((entry) => entry.callback({ payload }));
    let finishFirst!: () => void;
    let asked!: () => void;
    const questionAsked = new Promise<void>((resolve) => { asked = resolve; });
    invoke.mockImplementation(async (command: string, args?: { attemptId?: string }) => {
      if (command !== "desktop_upgrade_daemon") return undefined;
      broadcast("desktop://upgrade-decision", { deckId: "deck-000000000000dec1", attemptId: args?.attemptId, upgradeId: "upgrade-1", questionId: 1, atStake: { agents: [{ id: "7", label: "coder" }], roles: [] }, stale: false });
      asked();
      await new Promise<void>((resolve) => { finishFirst = resolve; });
      return { outcome: "installed-not-restarted", installedVersion: "0.45.0", reason: { kind: "kept-by-user", atStake: { agents: [], roles: [] } } };
    });
    const bridge = new TauriDeckBridge();
    try {
      const firstHeard: unknown[] = [];
      const secondHeard: unknown[] = [];
      const first = bridge.upgradeDaemon("deck-000000000000dec1", (heard) => firstHeard.push(heard));
      await questionAsked;
      const listenersBefore = listen.mock.calls.length;

      await expect(bridge.upgradeDaemon("deck-000000000000dec1", (heard) => secondHeard.push(heard))).rejects.toThrow(UPGRADE_ALREADY_RUNNING);
      expect(listen.mock.calls.length).toBe(listenersBefore);
      // The first run asks again while the refused call is settling.
      const firstAttempt = (invoke.mock.calls.find(([command]) => command === "desktop_upgrade_daemon")?.[1] as { attemptId: string }).attemptId;
      broadcast("desktop://upgrade-decision", { deckId: "deck-000000000000dec1", attemptId: firstAttempt, upgradeId: "upgrade-1", questionId: 2, atStake: { agents: [], roles: [] }, stale: true });

      expect(secondHeard).toEqual([]);
      expect(firstHeard.map((heard) => (heard as { questionId: number }).questionId)).toEqual([1, 2]);
      expect(invoke.mock.calls.filter(([command]) => command === "desktop_upgrade_daemon")).toHaveLength(1);
      expect(invoke).not.toHaveBeenCalledWith("desktop_upgrade_decide", expect.anything());

      finishFirst();
      await first;
      expect(registered).toEqual([]);
      // The deck is free again once the first run has ended.
      invoke.mockImplementation(async (command: string) => (command === "desktop_upgrade_daemon" ? { outcome: "installed-not-restarted", installedVersion: "0.45.0", reason: { kind: "no-daemon-running" } } : undefined));
      await expect(bridge.upgradeDaemon("deck-000000000000dec1", () => {})).resolves.toMatchObject({ outcome: "installed-not-restarted" });
    } finally {
      if (original) listen.mockImplementation(original);
      await bridge.dispose();
    }
  });

  /**
   * Scenario: start an upgrade while one of its two event listeners fails to
   * register. The upgrade is refused without being sent, and the listener
   * that did register is removed with it rather than left listening (PRD
   * #1487, Qodo #14).
   */
  it("removes a registered upgrade listener when the other fails to register", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const event = await import("@tauri-apps/api/event");
    const listen = vi.mocked(event.listen);
    const original = listen.getMockImplementation();
    listen.mockImplementation((async (name: string, callback: (event: { payload: unknown }) => void) => {
      if (name === "desktop://upgrade-decision") throw new Error("listen refused");
      listeners.set(name, callback);
      return () => listeners.delete(name);
    }) as never);
    const bridge = new TauriDeckBridge();
    try {
      await expect(bridge.upgradeDaemon("deck-000000000000dec1", () => {})).rejects.toThrow("listen refused");
      expect(listeners.has("desktop://upgrade-progress")).toBe(false);
      expect(invoke).not.toHaveBeenCalledWith("desktop_upgrade_daemon", expect.anything());
    } finally {
      if (original) listen.mockImplementation(original);
      await bridge.dispose();
    }
  });

  /**
   * A cross-layer pin, not a table lookup. `DesktopAgentDto["status"]` mirrors
   * the Rust union, and `map_agent` emits `"running"` for an agent whose hook
   * state has not arrived yet — `record_without_hook_state_is_still_running`
   * in `desktop/src-tauri/src/dto.rs` pins exactly that. `DAEMON_STATUS` had no
   * `running` key, so that agent fell through the unknown-status default and a
   * live agent the daemon called running was labelled "waiting" on every screen
   * that reads status. Every member of the union is asserted, so the next
   * addition on the Rust side has to be answered here rather than silently
   * absorbed by the fallthrough.
   */
  it("maps every status the desktop DTO declares, including the hookless `running`", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const expected: Record<DesktopAgentDto["status"], string> = {
      running: "running",
      thinking: "running",
      working: "running",
      compacting: "running",
      waiting_for_input: "needs_input",
      waiting: "waiting",
      idle: "idle",
      error: "failed",
      blocked: "blocked",
      unknown: "idle",
    };

    for (const [daemonStatus, deckStatus] of Object.entries(expected)) {
      const dto = structuredClone(snapshot);
      dto.agents[0].status = daemonStatus as DesktopAgentDto["status"];
      expect(mapDesktopSnapshot(dto).agents[0]?.status, `daemon status "${daemonStatus}"`).toBe(deckStatus);
    }

    // The fallthrough itself is "idle" for a status this build has never
    // heard of — a newer daemon may add one without a protocol bump.
    const future = structuredClone(snapshot);
    future.agents[0].status = "hyperthinking" as DesktopAgentDto["status"];
    expect(mapDesktopSnapshot(future).agents[0]?.status).toBe("idle");
  });

  /**
   * Issue #1678. The daemon's background aggregate reaches the tile as counts
   * and an instant, and the bridge checks every number first: the DTO is an
   * assertion about a shape, so a count that is not a non-negative integer in
   * the daemon's `u32` range drops the whole reading, and a `sinceMs` that is
   * not a finite number drops only the duration.
   */
  it("background work crosses the bridge only as validated counts and an instant", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const withBackground = (background: unknown) => {
      const dto = structuredClone(snapshot);
      dto.agents[0].status = "idle";
      dto.agents[0].background = background as DesktopAgentDto["background"];
      return mapDesktopSnapshot(dto).agents[0]?.background;
    };

    expect(withBackground({ commands: 2, subagents: 1, sinceMs: 1_700_000_000_000 })).toEqual({ commands: 2, subagents: 1, sinceMs: 1_700_000_000_000 });
    expect(withBackground({ commands: 0, subagents: 1 })).toEqual({ commands: 0, subagents: 1 });
    expect(withBackground({ commands: 0xffff_ffff, subagents: 0 })).toEqual({ commands: 0xffff_ffff, subagents: 0 });
    // Absent, and the daemon's explicit zero, both show nothing.
    expect(withBackground(undefined)).toBeUndefined();
    expect(withBackground({ commands: 0, subagents: 0, sinceMs: 1 })).toBeUndefined();
    // A count the daemon could not have sent drops the reading.
    for (const bad of [-1, 1.5, 0x1_0000_0000, Number.NaN, Number.POSITIVE_INFINITY, "2", null]) {
      expect(withBackground({ commands: bad, subagents: 1 })).toBeUndefined();
      expect(withBackground({ commands: 1, subagents: bad })).toBeUndefined();
    }
    expect(withBackground("2 commands")).toBeUndefined();
    expect(withBackground(null)).toBeUndefined();
    // An unusable instant drops the duration and keeps the counts.
    for (const bad of [Number.NaN, Number.NEGATIVE_INFINITY, "1700000000000", null]) {
      expect(withBackground({ commands: 1, subagents: 0, sinceMs: bad })).toEqual({ commands: 1, subagents: 0 });
    }
  });

  /**
   * Issue #714. A quota-blocked agent is alive and its provider refuses it: it
   * must read as neither `failed` (nothing crashed) nor `waiting` (that is what
   * hid it), keep its reason beside the status and only there, and put the run
   * into `attention` rather than `failed`.
   */
  it("blocked daemon status is a distinct agent status", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const dto = structuredClone(snapshot);
    dto.agents[0].status = "blocked";
    dto.agents[0].blocked = { kind: "credits_depleted", detectedAtMs: 1_700_000_000_000, detail: "purchase more credits" };
    const mapped = mapDesktopSnapshot(dto);
    expect(mapped.agents[0]?.status).toBe("blocked");
    expect(mapped.agents[0]?.blocked).toEqual({ kind: "credits_depleted", detectedAtMs: 1_700_000_000_000, detail: "purchase more credits" });
    expect(mapped.health).toBe("attention");

    // A kind this build does not know degrades to `unknown`, not to a guess.
    const future = structuredClone(dto);
    future.agents[0].blocked = { kind: "future_kind", detectedAtMs: 1 };
    expect(mapDesktopSnapshot(future).agents[0]?.blocked).toEqual({ kind: "unknown", detectedAtMs: 1 });

    // The provider's reset rides along when it gave one.
    const resetting = structuredClone(dto);
    resetting.agents[0].blocked = { kind: "usage_limit", detectedAtMs: 1, resetsAtMs: 7_200_000 };
    expect(mapDesktopSnapshot(resetting).agents[0]?.blocked).toEqual({ kind: "usage_limit", detectedAtMs: 1, resetsAtMs: 7_200_000 });

    // The reason never outlives the status it explains.
    const cleared = structuredClone(dto);
    cleared.agents[0].status = "thinking";
    expect(mapDesktopSnapshot(cleared).agents[0]?.blocked).toBeUndefined();
  });

  /** Scenario: a fetched agent record carries the daemon's launcher warning, the next fetch after the daemon cleared it (the agent exited, or a new launch in the pane went through the launcher) carries none, and the tile's session drops it rather than keeping the earlier one; a conversation reset leaves the record's warning in place, so the session keeps it (PRD #1790 PR C). */
  it("journal/restore/138 follows the record's launcher warning from fetch to fetch", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const reason = "it was started outside the deck's launcher.";
    const warned = structuredClone(snapshot);
    warned.agents[0].restoreWarning = reason;
    const first = mapDesktopSnapshot(warned);
    expect(first.agents[0]?.restoreWarning).toBe(reason);
    const reset = structuredClone(warned);
    reset.agents[0].lastUserPrompt = undefined;
    expect(mapDesktopSnapshot(reset, first).agents[0]?.restoreWarning).toBe(reason);
    const cleared = structuredClone(snapshot);
    delete cleared.agents[0].restoreWarning;
    expect(mapDesktopSnapshot(cleared, first).agents[0]?.restoreWarning).toBeUndefined();
    const nulled = structuredClone(warned);
    nulled.agents[0].restoreWarning = null;
    expect(mapDesktopSnapshot(nulled, first).agents[0]?.restoreWarning).toBeUndefined();
  });

  /// Scenario: A refresh has already read A's coordinator and warning while waiting for host metrics; the watcher reconnects to B and publishes B's ordinary agent first. When the held A snapshot arrives, the fleet shown to the dashboard must keep B's card without A's badge or warning; an ordered same-process update is the no-restart control.
  it("journal/restore/213 keeps B's cards when A's held refresh snapshot arrives late", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const old = structuredClone(snapshot);
    old.connection.incarnation = "process-a";
    old.agents[0].incarnation = "process-a";
    old.agents[0].displayName = "Old coordinator A";
    old.agents[0].tab = { kind: "orchestration", name: "old-team", roleIndex: 0, roleName: "coordinator", isStartRole: true };
    old.agents[0].restoreWarning = "it was started outside the deck's launcher.";
    invoke.mockImplementation(async (command: string) => command === "desktop_bootstrap" ? old : { ok: true });
    const bridge = new TauriDeckBridge();
    const updates = vi.fn();
    await bridge.subscribe(updates, vi.fn());
    try {
      const [initial] = await bridge.connect();
      expect(initial.agents[0]).toMatchObject({ displayName: "Old coordinator A", isStartRole: true, restoreWarning: old.agents[0].restoreWarning });
      const emit = (payload: DesktopSnapshotDto) => listeners.get("desktop://snapshot")?.({ payload });
      const visible = () => (updates.mock.calls.at(-1)?.[0] as DeckFleet)[0].agents;

      // Control: a later record from the same process changes the visible card.
      const control = structuredClone(old);
      control.agents[0].displayName = "Current coordinator A";
      emit(control);
      expect(visible()[0].displayName).toBe("Current coordinator A");

      const successor = structuredClone(old);
      successor.connection.incarnation = "process-b";
      successor.agents[0].incarnation = "process-b";
      successor.agents[0].displayName = "Ordinary B";
      successor.agents[0].tab = { kind: "dashboard" };
      delete successor.agents[0].restoreWarning;
      emit(successor);
      const expected = [{ displayName: "Ordinary B", incarnation: "process-b", isStartRole: false }];
      expect(visible()).toMatchObject(expected);
      expect(visible()[0].restoreWarning).toBeUndefined();

      // This is the refresh's old ListAgents result, emitted only after its
      // host-metrics join finishes. Neither event channel carries a revision.
      emit(old);
      expect(visible(), "late A refresh must not replace B's ordinary card with A's coordinator, badge and warning").toMatchObject(expected);
      expect(visible()[0].restoreWarning).toBeUndefined();
    } finally {
      await bridge.dispose();
    }
  });

  /// Scenario: The same daemon reports a warned launch, then a later launcher decision clears the warning while an older refresh is still waiting for host metrics. Snapshots carry their read-time sequence, so the old refresh arriving last must leave the dashboard card's warning cleared. A still newer snapshot reporting another unshimmed launch must show its warning again.
  it("journal/restore/214 keeps the newer same-process warning decision after a late snapshot", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const warned = structuredClone(snapshot);
    warned.snapshotSeq = 1;
    warned.connection.incarnation = "same-process";
    warned.agents[0].incarnation = "same-process";
    warned.agents[0].restoreWarning = "it was started outside the deck's launcher.";
    invoke.mockImplementation(async (command: string) => command === "desktop_bootstrap" ? warned : { ok: true });
    const bridge = new TauriDeckBridge();
    const updates = vi.fn();
    await bridge.subscribe(updates, vi.fn());
    try {
      const [initial] = await bridge.connect();
      expect(initial.agents[0].restoreWarning).toBe(warned.agents[0].restoreWarning);
      const emit = (payload: DesktopSnapshotDto) => listeners.get("desktop://snapshot")?.({ payload });
      const visible = () => (updates.mock.calls.at(-1)?.[0] as DeckFleet)[0].agents[0];
      const lateRefresh = structuredClone(warned);
      lateRefresh.snapshotSeq = 2;
      const cleared = structuredClone(warned);
      cleared.snapshotSeq = 3;
      delete cleared.agents[0].restoreWarning;
      emit(cleared);
      // No-restart control: a fresh authoritative decision clears the warning.
      expect(visible().restoreWarning).toBeUndefined();
      expect(visible().incarnation).toBe("same-process");
      emit(lateRefresh);
      expect(visible().restoreWarning, "late same-process refresh must not resurrect the older launch warning").toBeUndefined();

      // A newer unshimmed launch in the same process is a genuine new warning.
      const warnedAgain = structuredClone(warned);
      warnedAgain.snapshotSeq = 4;
      emit(warnedAgain);
      expect(visible().restoreWarning, "a newer same-process snapshot must show a genuine new launch warning").toBe(warnedAgain.agents[0].restoreWarning);
    } finally {
      await bridge.dispose();
    }
  });

  /// Scenario: Refresh reads a warned coordinator and waits while the watcher publishes a newer ordinary agent from B, or a cleared warning from the same process. When the held bootstrap returns, the fleet handed to the dashboard must keep the newer card and connected status; an ordered bootstrap still updates the card.
  it.each([
    { spec: "221", restart: true },
    { spec: "222", restart: false },
  ])("journal/restore/$spec keeps the newer fleet when a held bootstrap returns (restart=$restart)", async ({ restart }) => {
    const { TauriDeckBridge } = await import("./bridge");
    const warned = structuredClone(snapshot);
    warned.snapshotSeq = 9;
    warned.connection.incarnation = "process-a";
    warned.agents[0].incarnation = "process-a";
    warned.agents[0].displayName = "Old coordinator A";
    warned.agents[0].tab = { kind: "orchestration", name: "old-team", roleIndex: 0, roleName: "coordinator", isStartRole: true };
    warned.agents[0].restoreWarning = "it was started outside the deck's launcher.";
    invoke.mockImplementation(async (command: string) => command === "desktop_bootstrap" ? warned : { ok: true });
    const bridge = new TauriDeckBridge();
    let visible: DeckFleet = [];
    await bridge.subscribe((fleet) => { visible = fleet; }, vi.fn());
    try {
      visible = await bridge.connect();
      expect(visible[0].agents[0].restoreWarning).toBe(warned.agents[0].restoreWarning);

      // Control: an ordered bootstrap is still authoritative and connected.
      const control = structuredClone(warned);
      control.snapshotSeq = 10;
      control.agents[0].displayName = "Current coordinator A";
      invoke.mockResolvedValueOnce(control);
      visible = await bridge.connect();
      expect(visible[0].agents[0].displayName).toBe("Current coordinator A");
      expect(visible[0].connection.status).toBe("connected");

      const held = structuredClone(control);
      held.snapshotSeq = 11;
      let release!: (dto: DesktopSnapshotDto) => void;
      let started!: () => void;
      const bootstrapStarted = new Promise<void>((resolve) => { started = resolve; });
      invoke.mockImplementationOnce(() => {
        started();
        return new Promise<DesktopSnapshotDto>((resolve) => { release = resolve; });
      });
      const refresh = bridge.connect();
      await bootstrapStarted;
      const newer = structuredClone(control);
      newer.snapshotSeq = 12;
      if (restart) {
        newer.connection.incarnation = "process-b";
        newer.agents[0].incarnation = "process-b";
        newer.agents[0].displayName = "Ordinary B";
        newer.agents[0].tab = { kind: "dashboard" };
      }
      delete newer.agents[0].restoreWarning;
      listeners.get("desktop://snapshot")?.({ payload: newer });
      expect(visible[0].agents[0].restoreWarning).toBeUndefined();
      const expected = structuredClone(visible);

      // Bootstrap emits its snapshot and returns that same DTO after its join.
      listeners.get("desktop://snapshot")?.({ payload: held });
      expect(visible).toEqual(expected);
      release(held);
      // useDeckRuntime's Refresh adopts the fleet returned from connect().
      visible = await refresh;
      expect.soft(visible, "late bootstrap must return the newer fleet instead of its old coordinator or warning").toEqual(expected);
      expect.soft(visible[0].agents[0].restoreWarning, "late bootstrap must not resurrect the cleared launcher warning").toBeUndefined();
      expect(visible[0].connection.status).toBe("connected");
    } finally {
      await bridge.dispose();
    }
  });

  /**
   * Issue #714 (review). The run graph built from the same snapshot must agree
   * with the tile: a blocked agent is a `blocked` node, never `queued`, and it
   * stops being one once the daemon reports it working again.
   */
  it("a blocked agent is a blocked run-graph node, not a queued one", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const dto = structuredClone(snapshot);
    dto.agents[0].status = "blocked";
    dto.agents[0].blocked = { kind: "usage_limit", detectedAtMs: 1 };
    const mapped = mapDesktopSnapshot(dto);
    expect(mapped.agents[0]?.status).toBe("blocked");
    expect(mapped.stages[0]?.status).toBe("blocked");

    const working = structuredClone(dto);
    working.agents[0].status = "thinking";
    expect(mapDesktopSnapshot(working).stages[0]?.status).toBe("active");
  });

  it("sends allow_build_mismatch through the live bridge", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();

    await bridge.runAction({ type: "allow_build_mismatch" });

    expect(invoke).toHaveBeenCalledWith("desktop_run_action", { action: { type: "allow_build_mismatch" } });
    await bridge.dispose();
  });

  /**
   * Issue #801. The webview cannot tell a stamp mismatch from a protocol
   * mismatch by reading the message, so the crate says which it is and the flag
   * has to survive the mapping — every Connect anyway affordance is gated on it.
   */
  it("carries the stamp-only mismatch flag through to the connection view", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");

    const stampOnly = structuredClone(snapshot);
    stampOnly.connection.status = "incompatible";
    stampOnly.connection.error = "build mismatch: desktop is a, deck is b. Connect anyway to keep this one.";
    stampOnly.connection.buildStampMismatchOnly = true;
    expect(mapDesktopSnapshot(stampOnly).connection).toMatchObject({ status: "error", buildStampMismatchOnly: true });

    const protocolMismatch = structuredClone(snapshot);
    protocolMismatch.connection.status = "incompatible";
    protocolMismatch.connection.error = "protocol mismatch: desktop expects 8, deck reports 7";
    protocolMismatch.connection.buildStampMismatchOnly = false;
    expect(mapDesktopSnapshot(protocolMismatch).connection.buildStampMismatchOnly).toBe(false);
  });

  /**
   * Issue #801. The new ordinary case: two builds from different commits that
   * name the SAME release. The crate connects with no error at all, so nothing
   * downstream may invent one — no override flag, and the healthy fallback
   * message rather than a mismatch note. Both stamps still ride along so the
   * difference stays discoverable on hover.
   */
  /** Scenario: Maps a same-release stamp difference as an ordinary healthy connection. */
  it("maps a same-release stamp difference as an ordinary healthy connection", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const sameRelease = structuredClone(snapshot);
    sameRelease.connection.status = "connected";
    sameRelease.connection.clientBuildVersion = "0.39.0-49-ga0165f8";
    sameRelease.connection.daemonBuildVersion = "0.39.0-g1ea0fe7";
    sameRelease.connection.buildStampMismatchOnly = false;
    delete sameRelease.connection.error;

    const mapped = mapDesktopSnapshot(sameRelease);

    expect(mapped.connection).toMatchObject({
      status: "connected",
      message: "Daemon responding",
      buildStampMismatchOnly: false,
      clientBuildVersion: "0.39.0-49-ga0165f8",
      daemonBuildVersion: "0.39.0-g1ea0fe7",
    });
    expect(mapped.connection.message).not.toContain("mismatch");
    expect(mapped.health).toBe("healthy");
  });

  /**
   * The whole point of the override: connected, and STILL saying so. The crate
   * keeps the mismatch in `error` on the bypass path, and this mapping is what
   * would drop it — a `connected` status used to be enough to reach for the
   * "Daemon responding" fallback, which would have made the caveat invisible
   * the moment it mattered.
   */
  it("keeps the build-mismatch caveat visible after connecting anyway", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const overridden = structuredClone(snapshot);
    overridden.connection.status = "connected";
    overridden.connection.daemonBuildVersion = "v0.39.0";
    overridden.connection.buildStampMismatchOnly = true;
    overridden.connection.error = "build mismatch: desktop is v0.38.0-50-gf118e99, daemon is v0.39.0. Connected anyway for this session; protocol 8 matched on both sides.";

    const mapped = mapDesktopSnapshot(overridden);

    expect(mapped.connection.status).toBe("connected");
    expect(mapped.connection.message).toContain("build mismatch");
    expect(mapped.connection.message).toContain("Connected anyway for this session");
    expect(mapped.health).toBe("healthy");
  });

  /**
   * The fallback the crate never actually triggers today. It used to hardcode
   * `Protocol mismatch` for every incompatible status, so the first caller to
   * make it reachable would have been told to compare protocol versions that
   * matched (issue #801).
   */
  /** Scenario: Names the check that actually failed when the crate sent no message. */
  it("names the check that actually failed when the crate sent no message", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");

    const stampOnly = structuredClone(snapshot);
    stampOnly.connection.status = "incompatible";
    stampOnly.connection.clientBuildVersion = "v0.38.0-50-gf118e99";
    stampOnly.connection.daemonBuildVersion = "v0.39.0";
    stampOnly.connection.buildStampMismatchOnly = true;
    delete stampOnly.connection.error;
    const stampMapped = mapDesktopSnapshot(stampOnly).connection;
    // In the user's terms (CLAUDE.md rule 21); the builds go to the disclosure.
    expect(stampMapped.message).toContain("could misread some of what this daemon reports");
    expect(stampMapped.message).not.toMatch(/mismatch|protocol|v0\.3/i);
    expect(stampMapped.detail).toContain("Builds: app v0.38.0-50-gf118e99, daemon v0.39.0.");

    const protocolMismatch = structuredClone(snapshot);
    protocolMismatch.connection.status = "incompatible";
    protocolMismatch.connection.serverProtocolVersion = 7;
    delete protocolMismatch.connection.error;
    const protocolMapped = mapDesktopSnapshot(protocolMismatch).connection;
    expect(protocolMapped.message).toContain("cannot work together");
    expect(protocolMapped.message).not.toMatch(/mismatch|protocol|\d/i);
    expect(protocolMapped.detail).toContain("Protocol: app 6, daemon 7.");
  });

  /** Scenario: Carries the crate's technical detail beside its sentence, and only beside its own sentence. */
  it("carries the crate's technical detail beside its sentence", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const refused = structuredClone(snapshot);
    refused.connection.status = "incompatible";
    refused.connection.error = "This daemon is older than this app.";
    refused.connection.errorDetail = "The daemon lacks these declared compatibility breaks: 505-x.";
    expect(mapDesktopSnapshot(refused).connection.detail).toBe("The daemon lacks these declared compatibility breaks: 505-x.");

    const healthy = structuredClone(snapshot);
    expect(mapDesktopSnapshot(healthy).connection.detail).toBeUndefined();
  });

  it("carries the daemon identity and the daemon's own tab membership onto the agent model", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");

    const mapped = mapDesktopSnapshot(structuredClone(snapshot));

    // `deckId` is the daemon identity the handshake reports, and agent ids are
    // per-daemon integers — so nothing may key on `id` alone. It is NOT
    // `socketPath`: that is the label, and two decks can share one (PRD 742 M5).
    expect(mapped.agents[0]).toMatchObject({
      daemonId: "deck-000000000000dec1",
      activeTool: "apply_patch",
      activeToolDetail: "desktop/src/App.tsx",
      tab: { kind: "orchestration", name: "dot-agent-deck", roleIndex: 1, roleName: "coder", isStartRole: false, displayTitle: "dot-agent-deck" },
    });
    expect(mapped.agents[0].daemonId).not.toBe(snapshot.connection.socketPath);
    expect(mapped.connection.socketPath).toBe("/tmp/deck.sock");
  });

  /**
   * PRD #745 M8. The three fields the daemon has always sent and the desktop
   * has always dropped: the last user prompt (which also replaces the
   * hardcoded task placeholder), the write lease, and the orchestration tab's
   * own cwd.
   */
  it("carries the daemon's last prompt, write lease and orchestration cwd onto the agent model", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const reported = structuredClone(snapshot);
    reported.agents[0].lastUserPrompt = "Surface the honest fields.";
    reported.agents[0].writeLease = "read";
    reported.agents[0].tab = { kind: "orchestration", name: "dot-agent-deck", roleIndex: 1, roleName: "coder", isStartRole: false, displayTitle: "dot-agent-deck", cwd: "/work/deck" };

    const mapped = mapDesktopSnapshot(reported);

    expect(mapped.agents[0]).toMatchObject({
      lastUserPrompt: "Surface the honest fields.",
      writeLease: "read",
      // The prompt is the honest answer to "what was this asked to do", so it
      // leads the daemon's assignment line ahead of the active-tool restatement.
      task: "Surface the honest fields.",
      tab: { kind: "orchestration", cwd: "/work/deck" },
    });
  });

  /**
   * The absent case for all three. Absence stays absent — `"unknown"` is the
   * lease's sentinel, reversed at the overview's own boundary — and the task
   * line falls back to the active tool exactly as it always did.
   */
  it("reports no prompt, no lease and no orchestration cwd when the daemon sent none", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");

    const mapped = mapDesktopSnapshot(structuredClone(snapshot));

    expect(mapped.agents[0]?.lastUserPrompt).toBeUndefined();
    expect(mapped.agents[0]?.writeLease).toBe("unknown");
    expect(mapped.agents[0]?.task).toBe("Active tool: apply_patch · desktop/src/App.tsx");
    expect(mapped.agents[0]?.tab).toMatchObject({ kind: "orchestration" });
    expect((mapped.agents[0]?.tab as { cwd?: string }).cwd).toBeUndefined();
  });

  /**
   * PRD #745 M9. The daemon's `last_activity_ms` reaches the agent model as the
   * same integer — no reformatting, no relative wording, no sentinel — because
   * only the render seam knows what "now" is and only it can weigh the two
   * clocks. Absence travels as absence, which is what an older daemon and a
   * restarted one both produce.
   */
  it("carries the daemon's last-activity instant through unchanged, and absence as absence", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const reported = structuredClone(snapshot);
    reported.agents[0].lastActivityMs = 1_756_684_800_123;

    expect(mapDesktopSnapshot(reported).agents[0]?.lastActivityMs).toBe(1_756_684_800_123);
    expect(mapDesktopSnapshot(structuredClone(snapshot)).agents[0]?.lastActivityMs).toBeUndefined();
  });

  /**
   * PRD #745 M11, the same contract for the spawn instant: the same integer
   * through to the agent model, and absence as absence — which is what a daemon
   * that did not spawn the agent, and one predating the field, both produce.
   */
  it("carries the daemon's spawn instant through unchanged, and absence as absence", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const reported = structuredClone(snapshot);
    reported.agents[0].spawnedAtMs = 1_756_684_800_123;

    expect(mapDesktopSnapshot(reported).agents[0]?.spawnedAtMs).toBe(1_756_684_800_123);
    expect(mapDesktopSnapshot(structuredClone(snapshot)).agents[0]?.spawnedAtMs).toBeUndefined();
  });

  /**
   * Issue #1496: the authoring kind the daemon recorded reaches the agent model
   * unchanged, and absence as absence — what an ordinary agent and a daemon
   * predating the field both produce. The dashboard's kind filter reads it.
   */
  it("carries the daemon's recorded authoring kind through unchanged, and absence as absence", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const reported = structuredClone(snapshot);
    reported.agents[0].authoringKind = "schedule";

    expect(mapDesktopSnapshot(reported).agents[0]?.authoringKind).toBe("schedule");
    expect(mapDesktopSnapshot(structuredClone(snapshot)).agents[0]?.authoringKind).toBeUndefined();
  });

  /**
   * PRD #745 + issue #856. `cli` is the BINARY the agent runs, and it is the
   * DAEMON's answer carried through untouched — never the wire identity beside
   * it (rendering `agentType` printed `claude_code` and `open_code`, neither of
   * which anybody types) and never a lookup in this app's own copy of the agent
   * registry.
   *
   * The second half is the load-bearing one. `cliName` here names a binary no
   * `AgentSpec` in this build holds while `agentType` is a perfectly ordinary
   * `claude_code`, so a local lookup — which is what this used to do — answers
   * `claude` and fails the assertion. And where the daemon named NO binary the
   * cell is left empty rather than filled with the daemon's old generic word: a
   * word reads as a fact about the agent, absence reads as "the daemon did not
   * say", and absence is what is true.
   */
  it("carries the CLI binary the daemon reported, and never derives one locally", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const claude = structuredClone(snapshot);
    claude.agents[0].agentType = "claude_code";
    claude.agents[0].cliName = "claude-next";
    // Outside an orchestration the daemon's role label is derived from the wire
    // identity, which this leaves untouched.
    claude.agents[0].tab = { kind: "dashboard" };

    expect(mapDesktopSnapshot(claude).agents[0]?.cli).toBe("claude-next");
    expect(mapDesktopSnapshot(claude).agents[0]?.role).toBe("Claude code");

    const unnamed = structuredClone(snapshot);
    unnamed.agents[0].agentType = "claude_code";
    delete unnamed.agents[0].cliName;
    expect(mapDesktopSnapshot(unnamed).agents[0]?.cli).toBeUndefined();
  });

  /**
   * PRD #1541. What the voice surface needs to press keys at an agent reaches
   * the agent model: its type, whether it is mid-turn, and the DECK's prompt
   * keys — copied through, and absent where the daemon sent none even for a
   * type this app knows keys for (the #856 principle: no local table).
   */
  it("carries the agent type, turn and the deck's prompt keys, and absent keys as absent", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const keys = {
      interrupt: [{ bytes: "\u001b", pauseAfterMs: 300 }, { bytes: "\u001b", pauseAfterMs: 0 }],
      clear: { bytes: "\u0015", presses: "per_line" as const },
      deleteChar: { bytes: "\u007f" },
    };
    const reported = structuredClone(snapshot);
    reported.agents[0].agentType = "open_code";
    reported.agents[0].status = "thinking";
    reported.agents[0].promptKeys = keys;
    const agent = mapDesktopSnapshot(reported).agents[0];
    expect(agent?.agentType).toBe("open_code");
    expect(agent?.turn).toBe("working");
    expect(agent?.promptKeys).toEqual(keys);

    const keyless = structuredClone(snapshot);
    keyless.agents[0].agentType = "claude_code";
    keyless.agents[0].status = "running";
    delete keyless.agents[0].promptKeys;
    const bare = mapDesktopSnapshot(keyless).agents[0];
    expect(bare?.promptKeys).toBeUndefined();
    // `running` is the crate's word for "no hook state": not evidence of a turn.
    expect(bare?.turn).toBeUndefined();
  });

  /// Scenario: A connected deck's reply lists an orchestration role whose agent exited; the mapped snapshot carries it for the
  /// overview to draw. A deck that is not connected, and a reply that lists none, carry none.
  it("carries the exited orchestration roles of a connected deck only (issue #1965)", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const endedRoles = [{ paneId: "4", agentId: "4", roleIndex: 1, roleName: "reviewer", orchestrationId: "run", orchestrationName: "orch", reason: "its command exited (code 1)", headline: "reviewer exited: its command exited (code 1)", lastOutput: ["boom"] }];
    const connected = structuredClone(snapshot);
    connected.connection.status = "connected";
    connected.endedRoles = endedRoles;
    expect(mapDesktopSnapshot(connected).endedRoles).toEqual(endedRoles);

    const disconnected = structuredClone(connected);
    disconnected.connection.status = "disconnected";
    expect(mapDesktopSnapshot(disconnected).endedRoles).toBeUndefined();

    const none = structuredClone(snapshot);
    none.connection.status = "connected";
    expect(mapDesktopSnapshot(none).endedRoles).toBeUndefined();
  });

  /**
   * The M8 audit's cwd finding. `src/agent_pty.rs` accepts any non-empty,
   * bounded, control-free working directory, so `"Unavailable"` — the daemon's
   * own stand-in word — is a directory an agent can genuinely be launched in.
   * While the bridge wrote that word for ABSENCE, such an agent had its real,
   * reported directory erased at the overview's boundary into a blank cell with
   * no hover text. The reported value now survives, and it is a candidate for
   * the snapshot's repo directory like any other.
   */
  it("does not erase a reported working directory that spells the daemon's stand-in word", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const collides = structuredClone(snapshot);
    collides.agents[0].cwd = "Unavailable";

    const mapped = mapDesktopSnapshot(collides);

    expect(mapped.agents[0]?.cwd).toBe("Unavailable");
    expect(mapped.worktree).toBe("Unavailable");
  });

  /**
   * Scenario (issue #1637): the daemon reports a hook-binary notice in a live
   * snapshot. `mapDesktopSnapshot` carries it onto the connection the deck
   * view and the overview render, and a snapshot without notices carries none.
   */
  it("carries the daemon's hook-binary notices onto the mapped connection", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const notice = {
      binary: "/opt/homebrew/bin/dot-agent-deck",
      agents: ["Claude Code", "Codex"],
      version: "0.45.1",
      daemonVersion: "0.46.0",
      reason: "older" as const,
      remedy: "Run:",
      command: "brew upgrade dot-agent-deck",
    };
    const withNotice = structuredClone(snapshot);
    withNotice.connection.hookBinaryNotices = [notice];
    expect(mapDesktopSnapshot(withNotice).connection.hookBinaryNotices).toEqual([notice]);
    expect(mapDesktopSnapshot(snapshot).connection.hookBinaryNotices).toBeUndefined();
  });

  /**
   * Scenario (issue #2330): a connected deck's live snapshot lists an in-deck
   * approval request. `mapDesktopSnapshot` carries it onto the connection the
   * review opens from; a snapshot without requests, and one from a deck that
   * is not connected, carry none.
   */
  it("carries a connected deck's approval requests onto the mapped connection", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const request = { id: 4, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch" };
    const withRequest = structuredClone(snapshot);
    withRequest.connection.trustRequests = [request];
    expect(mapDesktopSnapshot(withRequest).connection.trustRequests).toEqual([request]);
    expect(mapDesktopSnapshot(snapshot).connection.trustRequests).toBeUndefined();
    const away = structuredClone(withRequest);
    away.connection.status = "disconnected";
    expect(mapDesktopSnapshot(away).connection.trustRequests).toBeUndefined();
  });

  /**
   * The M8 audit's prompt finding, at the seam that closes it. The deck renders
   * `task` straight into a DOM text node, so the bridge — not the tile — makes
   * it a display copy: sanitised of controls and bidi overrides, and clamped to
   * the prompt budget, whatever the daemon sent. The active-tool restatement
   * goes through the same seam.
   */
  it("projects the assignment line as a bounded, sanitised display copy of the prompt", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");
    const { DISPLAY_LIMITS } = await import("./displayText");
    const hostile = structuredClone(snapshot);
    hostile.agents[0].lastUserPrompt = `\u202eEVIL\u0007${"p".repeat(70_000)}`;

    const mapped = mapDesktopSnapshot(hostile);

    const task = mapped.agents[0]?.task ?? "";
    expect(task).not.toContain("\u202e");
    expect(task).not.toContain("\u0007");
    expect(Array.from(task).length).toBe(DISPLAY_LIMITS.prompt + 1);
    // The RAW prompt stays on its own field: the overview applies its own
    // budgets to it, including the longer one for the hover copy.
    expect(mapped.agents[0]?.lastUserPrompt).toBe(hostile.agents[0].lastUserPrompt);

    // And the fallback branch is bounded too — a tool detail is the agent's own
    // command line, and was equally raw on this path before M8 touched it.
    const tooling = structuredClone(snapshot);
    tooling.agents[0].activeTool = { name: "bash", detail: `\u202erm -rf ${"x".repeat(1_000)}` };
    const toolTask = mapDesktopSnapshot(tooling).agents[0]?.task ?? "";
    expect(toolTask).not.toContain("\u202e");
    expect(Array.from(toolTask).length).toBe(DISPLAY_LIMITS.prompt + 1);
  });

  /**
   * PRD #745 M8. No daemon tracks a retry count or a per-agent git branch, so
   * live mode reports neither: no attempt on a run-graph node, and no branch
   * instead of the literal "Unavailable" the topbar once printed as one.
   */
  it("fabricates no attempt count and no branch in live mode", async () => {
    const { mapDesktopSnapshot } = await import("./bridge");

    const mapped = mapDesktopSnapshot(structuredClone(snapshot));

    expect(mapped.stages[0]?.attempt).toBeUndefined();
    expect(mapped.branch).toBeUndefined();
    // And a previous snapshot cannot smuggle one back in: the field is not
    // carried forward, so a fixture-shaped value can never become live data.
    const carried = mapDesktopSnapshot(structuredClone(snapshot), { ...mapped, branch: "main" });
    expect(carried.branch).toBeUndefined();
  });

  /** Scenario: the person's restore confirmation targets a specific daemon process, interrupted item and attempt. The bridge passes Continue and Only as distinct wire values and returns that process's final outcome. */
  it.each(["continue", "only"] as const)("journal/restore/009 sends one %s restore to the named daemon", async (mode) => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const target = { deckId: "deck-remote", instance: "restore-process" };
    const answer = { dry_run: false, restored: [{ attempt: "restore-desktop/8", agent_id: "41", pane_id: "pane-41", name: "restore-second", first_message_posted: true, recorded: true }], refused: [] };
    const reply = { outcome: "answered", instance: target.instance, answer };
    invoke.mockResolvedValueOnce(reply);
    expect(await bridge.interruptedWorkRestore(target, "w-abcdefgh-0000000000000003", ["restore-desktop/8"], mode, false)).toEqual(reply);
    expect(invoke.mock.calls).toEqual([["interrupted_work_restore", {
      deckId: "deck-remote", instanceId: "restore-process",
      id: "w-abcdefgh-0000000000000003", agents: ["restore-desktop/8"], mode, dryRun: false,
    }]]);
  });

  /** Scenario: Start over sends the one displayed attempt to the selected daemon, without a resume mode, caller identity or session id. Its final answer comes back with the daemon process it belongs to. */
  it("journal/restore/009 sends one Start-over bridge request", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const target = { deckId: "deck-remote", instance: "restore-process" };
    const reply = { outcome: "answered", instance: target.instance, answer: { dry_run: false, started: { attempt: "restore-desktop/8", agent_id: "41", pane_id: "pane-41", name: "restore-second", first_message_posted: true, recorded: true }, refused: null } };
    invoke.mockResolvedValueOnce(reply);
    expect(await bridge.interruptedWorkStartOver(target, "w-abcdefgh-0000000000000003", "restore-desktop/8", false)).toEqual(reply);
    expect(invoke.mock.calls).toEqual([["interrupted_work_start_over", {
      deckId: "deck-remote", instanceId: "restore-process",
      id: "w-abcdefgh-0000000000000003", agent: "restore-desktop/8", dryRun: false,
    }]]);
  });

  /** Scenario: a dry run reports the attempts a restore would bring back or that Start over would start one, while starting no pane. A newer daemon's additional outcome fields survive the webview envelope. */
  it("journal/restore/009 preserves dry-run and additive outcome fields", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const target = { deckId: "deck-remote", instance: "restore-process" };
    // Deliberately generic metadata: no open-PR field is committed yet.
    const restored = { outcome: "answered", instance: target.instance, answer: {
      dry_run: true, restored: [], refused: [], would_restore: ["restore-desktop/8"],
      future_metadata: { value: "from a newer daemon" },
    } };
    invoke.mockResolvedValueOnce(restored);
    expect(await bridge.interruptedWorkRestore(target, "w", ["restore-desktop/8"], "only", true)).toEqual(restored);
    const started = { outcome: "answered", instance: target.instance, answer: {
      dry_run: true, started: null, refused: null, would_start: true,
      future_metadata: { value: "from a newer daemon" },
    } };
    invoke.mockResolvedValueOnce(started);
    expect(await bridge.interruptedWorkStartOver(target, "w", "restore-desktop/8", true)).toEqual(started);
    expect(invoke.mock.calls).toEqual([
      ["interrupted_work_restore", { deckId: target.deckId, instanceId: target.instance, id: "w", agents: ["restore-desktop/8"], mode: "only", dryRun: true }],
      ["interrupted_work_start_over", { deckId: target.deckId, instanceId: target.instance, id: "w", agent: "restore-desktop/8", dryRun: true }],
    ]);
  });

  /** Scenario: a daemon with no restore capability answers unsupported, and an unreadable bridge reply is handled as unsupported instead of being mistaken for a completed restore. */
  it("journal/restore/009 reads unsupported and malformed restore replies safely", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const target = { deckId: "deck-remote", instance: "restore-process" };
    for (const raw of [{ outcome: "unsupported" }, { ok: true }, null, { outcome: "answered", instance: "restore-process", answer: {} }]) {
      invoke.mockResolvedValueOnce(raw);
      expect(await bridge.interruptedWorkRestore(target, "w", ["restore-desktop/8"], "only", false)).toEqual({ outcome: "unsupported" });
      invoke.mockResolvedValueOnce(raw);
      expect(await bridge.interruptedWorkStartOver(target, "w", "restore-desktop/8", false)).toEqual({ outcome: "unsupported" });
    }
  });
});

describe("FixtureDeckBridge scenarios", () => {
  const search = window.location.search;
  afterEach(() => window.history.replaceState({}, "", `/${search}`));

  it("reaches the crowded scenario from ?state=crowded", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=crowded");
    const { createDeckBridge } = await import("./bridge");

    const bridge = createDeckBridge("fixture");
    const [view] = await bridge.connect();

    expect(view.agents).toHaveLength(15);
    expect(view.connection.status).toBe("connected");
    expect(new Set(view.agents.map((agent) => agent.tab.kind))).toEqual(new Set(["orchestration", "mode", "dashboard"]));

    // PRD #745 M7: the fixture preview drives the same screens as the live
    // bridge, so it has to answer the attach seam too — as a no-op, since it
    // owns no PTYs. Nothing in the UI may have to know which bridge it holds.
    await expect(bridge.setShownTerminals(view.agents.map((agent) => on(agent.id)))).resolves.toBeUndefined();
    await expect(bridge.setShownTerminals([])).resolves.toBeUndefined();
  });

  /**
   * Scenario (issue #1198): the browser preview hides every experimental
   * surface by default, as a shipped build does, and `?experimental=1` shows
   * them all — read per call, so rewriting the URL changes the answer without
   * a new bridge.
   */
  it("hides the experimental surfaces unless ?experimental=1", async () => {
    window.history.replaceState({}, "", "/?fixture=1");
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");

    await expect(bridge.desktopFeatures()).resolves.toEqual({ showFleetView: false });

    window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    await expect(bridge.desktopFeatures()).resolves.toEqual({ showFleetView: true });

    window.history.replaceState({}, "", "/?fixture=1&experimental=0");
    await expect(bridge.desktopFeatures()).resolves.toEqual({ showFleetView: false });
  });

  /**
   * Scenario: the preview's microphone, scripted from the URL. A `?voice=`
   * holding only blank phrases is a microphone that hears nothing, so polls
   * after a start keep reporting `recording` and never an utterance. A real
   * phrase is heard on the first poll, and no `?voice=` at all still says the
   * one canned utterance.
   */
  it("hears nothing from a ?voice= script that holds only blank phrases", async () => {
    const { createDeckBridge, FIXTURE_SETTINGS_KEY } = await import("./bridge");
    const { fixtureVoiceScript, FIXTURE_VOICE_UTTERANCE } = await import("../data/fixture");
    expect(fixtureVoiceScript("?fixture=1")).toEqual([FIXTURE_VOICE_UTTERANCE]);
    expect(fixtureVoiceScript("?fixture=1&voice=%20%20%20%20")).toEqual([]);
    expect(fixtureVoiceScript("?fixture=1&voice=&voice=send%20it")).toEqual(["send it"]);

    window.localStorage.setItem(FIXTURE_SETTINGS_KEY, JSON.stringify({ version: 1, voice: { activation: "toggle", intent: "claude", transcription: "remote" } }));
    try {
      window.history.replaceState({}, "", "/?fixture=1&voice=%20%20%20%20");
      const silent = createDeckBridge("fixture");
      await silent.voiceStart();
      for (let poll = 0; poll < 3; poll += 1) expect((await silent.voiceStatus()).state).toBe("recording");

      window.history.replaceState({}, "", "/?fixture=1&voice=send%20it");
      const speaking = createDeckBridge("fixture");
      await speaking.voiceStart();
      expect((await speaking.voiceStatus()).state).toBe("done");
    } finally {
      window.localStorage.removeItem(FIXTURE_SETTINGS_KEY);
    }
  });

  it("treats ?state=empty as a healthy daemon owning nothing, not as a disconnected one", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=empty");
    const { createDeckBridge } = await import("./bridge");

    const [view] = await createDeckBridge("fixture").connect();

    expect(view.connection.status).toBe("connected");
    expect(view.agents).toHaveLength(0);
  });

  /**
   * Scenario (PRD #1321): the docs fleet preview is reachable from
   * `?state=docs-fleet` and shows two answering decks, each agent carrying
   * the id of the deck it is listed under, with only `/home/dev` paths.
   */
  it("reaches the two-deck docs fleet from ?state=docs-fleet", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=docs-fleet");
    const { createDeckBridge } = await import("./bridge");

    const fleet = await createDeckBridge("fixture").connect();

    expect(fleet).toHaveLength(2);
    for (const deck of fleet) {
      expect(deck.connection.status).toBe("connected");
      expect(deck.agents.length).toBeGreaterThan(0);
      for (const agent of deck.agents) {
        expect(agent.daemonId).toBe(deck.connection.deckId);
        expect(agent.cwd?.startsWith("/home/dev/")).toBe(true);
      }
    }
    expect(new Set(fleet.map((deck) => deck.connection.deckId)).size).toBe(2);
  });

  /**
   * Scenario (PRD #1321): the docs scenario's running implementation agent
   * carries a fixed transcript, so its open pane shows an agent at work rather
   * than a blank terminal — and the text has no clock time in it.
   */
  it("gives the docs implementation agent a fixed, timestamp-free transcript", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=docs");
    const { createDeckBridge } = await import("./bridge");

    const [view] = await createDeckBridge("fixture").connect();
    const agent = view.agents.find((candidate) => candidate.displayName === "Desktop implementation")!;

    expect(agent.transcript).toContain("RetryPayment");
    expect(agent.transcript).not.toMatch(/\d{1,2}:\d{2}/);
    const [again] = await createDeckBridge("fixture").connect();
    expect(again.agents.find((candidate) => candidate.displayName === "Desktop implementation")!.transcript).toBe(agent.transcript);
  });

  /**
   * Scenario (PRD #1223 M3): in the three-deck fleet preview, start a plain
   * agent on the REMOTE deck, which is not the selected one. The result
   * carries the id that daemon minted; the fleet the bridge emits lists the new
   * agent on that daemon and nowhere else, as a running agent with the name and
   * directory it was started with; and a fresh `connect()` still shows it.
   */
  it("starts a fixture agent on the daemon it names and lists it in that daemon's fleet entry", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const { FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    const bridge = createDeckBridge("fixture");
    const before = await bridge.connect();
    const localBefore = before.find((deck) => deck.connection.deckId === FIXTURE_DAEMON_ID)!.agents.length;
    const fleets: DeckFleet[] = [];
    await bridge.subscribe((fleet) => fleets.push(fleet), () => {});

    const result = await bridge.runAction({ type: "start_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, command: "claude --model haiku", cwd: "/home/dev/code/repo", displayName: "repo" });

    expect(result.ok).toBe(true);
    expect(result.agentId).toBeDefined();
    const emitted = fleets.at(-1)!;
    const remote = emitted.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)!;
    const started = remote.agents.find((agent) => agent.id === result.agentId);
    expect(started).toMatchObject({ daemonId: FIXTURE_REMOTE_DAEMON_ID, displayName: "repo", cwd: "/home/dev/code/repo", cli: "claude", status: "running", tab: { kind: "dashboard" } });
    const local = emitted.find((deck) => deck.connection.deckId === FIXTURE_DAEMON_ID)!;
    expect(local.agents).toHaveLength(localBefore);
    expect(local.agents.some((agent) => agent.displayName === "repo")).toBe(false);

    const again = await bridge.connect();
    expect(again.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)!.agents.some((agent) => agent.id === result.agentId)).toBe(true);
    await bridge.dispose();
  });

  /**
   * Scenario: the fixture deck mints ids the way a daemon does — per deck,
   * the next integer none of its agents holds — so two starts on one deck get
   * two ids, and the first agent on a daemon with no numeric ids is `1`.
   */
  it("mints a fresh per-deck id for every fixture start", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const { FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();

    const first = await bridge.runAction({ type: "start_agent", deckId: FIXTURE_REMOTE_DAEMON_ID });
    const second = await bridge.runAction({ type: "start_agent", deckId: FIXTURE_REMOTE_DAEMON_ID });

    expect(first.agentId).toBe("1");
    expect(second.agentId).toBe("2");
    await bridge.dispose();
  });

  /**
   * Scenario: start a fixture agent on a daemon id the preview does not show,
   * and on a daemon it shows as unreachable. Both are refused — the first with
   * the crate's own `DeckScope::resolve` wording — and no deck's agent list
   * changes: nothing falls back to the selected deck.
   */
  it("refuses a fixture start on an unknown or unreachable deck and starts nothing", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const { FIXTURE_UNREACHABLE_DAEMON_ID } = await import("../data/fixture");
    const bridge = createDeckBridge("fixture");
    const counts = (fleet: DeckFleet) => fleet.map((deck) => deck.agents.length);
    const before = counts(await bridge.connect());

    await expect(bridge.runAction({ type: "start_agent", deckId: "deck-ffffffffffffffff" })).rejects.toThrow("that daemon is not one this app is observing");
    await expect(bridge.runAction({ type: "start_agent", deckId: FIXTURE_UNREACHABLE_DAEMON_ID })).rejects.toThrow("not connected");

    expect(counts(await bridge.connect())).toEqual(before);
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M4): browse the fleet preview's remote deck. Its home
   * is its own (not the local deck's), holding a project directory and an
   * ordinary one; a typed path with a trailing slash answers in the daemon's
   * canonical spelling, one level deeper holds a directory with no
   * subdirectories, and the root has no parent. A relative path, a path the
   * deck does not have, an unreachable deck and an unknown one are each
   * refused in the wording the live app uses.
   */
  /** Scenario: Lists each fixture deck's own directory tree and refuses what the live app refuses. */
  it("lists each fixture deck's own directory tree and refuses what the live app refuses", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const { FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID, FIXTURE_UNREACHABLE_DAEMON_ID } = await import("../data/fixture");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();

    const home = await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID);
    expect(home).toMatchObject({ kind: "listing", path: "/home/build", parent: "/home", truncated: false });
    expect(home.kind === "listing" && home.entries).toEqual([
      { path: "/home/build/demo-project", displayName: "demo-project", isProject: true },
      { path: "/home/build/scratch", displayName: "scratch", isProject: false },
    ]);
    expect(await bridge.listDirectories(FIXTURE_DAEMON_ID)).toMatchObject({ path: "/home/dev" });
    const scratch = await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/home/build/scratch/");
    expect(scratch).toMatchObject({ kind: "listing", path: "/home/build/scratch", parent: "/home/build" });
    expect(await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/home/build/scratch/notes")).toMatchObject({ entries: [] });
    // Issue #1240: `notes` holds a hidden directory and a symlink, listed only when asked for.
    const widened = await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/home/build/scratch/notes", { includeHidden: true, includeSymlinks: true });
    expect(widened.kind === "listing" && widened.entries).toEqual([
      { path: "/home/build/scratch/notes/.drafts", displayName: ".drafts", isProject: false },
      { path: "/home/build/demo-project", displayName: "latest", isProject: true, isSymlink: true },
    ]);
    const filtered = await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/home/build/scratch/notes", { includeHidden: true, includeSymlinks: true, filter: "LAT" });
    expect(filtered.kind === "listing" && filtered.entries.map((entry) => entry.displayName)).toEqual(["latest"]);
    const root = await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/");
    expect(root).not.toHaveProperty("parent");

    await expect(bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "home/build")).rejects.toThrow("enter an absolute directory path");
    await expect(bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID, "/home/dev")).rejects.toThrow("unresolved");
    await expect(bridge.listDirectories(FIXTURE_UNREACHABLE_DAEMON_ID)).rejects.toThrow("not connected");
    await expect(bridge.listDirectories("deck-ffffffffffffffff")).rejects.toThrow("that daemon is not one this app is observing");
    await bridge.dispose();
  });

  /**
   * Scenario: the fleet preview's decks answer the options query with their
   * own default command — the remote deck configures one, the local deck does
   * not — and a start on the local deck with a command makes that the local
   * deck's last command and nobody else's; a blank start does not replace it.
   */
  it("answers fixture options per deck and remembers each deck's last command", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const { FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();

    expect(await bridge.newAgentOptions(FIXTURE_REMOTE_DAEMON_ID)).toMatchObject({ kind: "deck", defaultCommand: "claude" });
    expect(await bridge.newAgentOptions(FIXTURE_DAEMON_ID)).not.toHaveProperty("defaultCommand");

    await bridge.runAction({ type: "start_agent", deckId: FIXTURE_DAEMON_ID, command: "codex --model gpt-5.6-sol", cwd: "/home/dev/scratch" });
    await bridge.runAction({ type: "start_agent", deckId: FIXTURE_DAEMON_ID, cwd: "/home/dev/scratch" });

    expect(await bridge.newAgentOptions(FIXTURE_DAEMON_ID)).toMatchObject({ lastCommand: "codex --model gpt-5.6-sol" });
    expect(await bridge.newAgentOptions(FIXTURE_REMOTE_DAEMON_ID)).not.toHaveProperty("lastCommand");
    await bridge.dispose();
  });

  /**
   * Scenario: `?older=` plays a named fixture deck as one from before PRD
   * #1223. That deck's connection carries the crate's `newAgentReason` and it
   * answers both queries "unsupported" — the options with a registry to fall
   * back on — while the daemon beside it answers as before; `?older=1` plays
   * every deck that way.
   */
  it("plays the daemons ?older= names as decks without the new queries", async () => {
    const { FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    window.history.replaceState({}, "", `/?fixture=1&state=fleet&older=${encodeURIComponent(FIXTURE_REMOTE_DAEMON_ID)}`);
    const { createDeckBridge, FIXTURE_NO_LISTING_REASON } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    const fleet = await bridge.connect();
    expect(fleet.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.connection.newAgentReason).toBe(FIXTURE_NO_LISTING_REASON);
    expect(fleet.find((deck) => deck.connection.deckId === FIXTURE_DAEMON_ID)?.connection.newAgentReason).toBeUndefined();

    expect(await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID)).toEqual({ kind: "unsupported" });
    const older = await bridge.newAgentOptions(FIXTURE_REMOTE_DAEMON_ID);
    expect(older.kind).toBe("unsupported");
    expect(older.kind === "unsupported" && older.desktopAgents.map((agent) => agent.id)).toEqual(["claude", "opencode", "pi", "codex", "devin", "agy"]);
    expect(await bridge.listDirectories(FIXTURE_DAEMON_ID)).toMatchObject({ kind: "listing" });
    await bridge.dispose();

    window.history.replaceState({}, "", "/?fixture=1&state=fleet&older=1");
    const every = createDeckBridge("fixture");
    await every.connect();
    expect(await every.listDirectories(FIXTURE_DAEMON_ID)).toEqual({ kind: "unsupported" });
    expect((await every.newAgentOptions(FIXTURE_DAEMON_ID)).kind).toBe("unsupported");
    await every.dispose();
  });

  /**
   * Scenario (PRD #1223 M6): `?nonunix=` plays a named fixture deck as one
   * built for a non-Unix platform. It lists directories and answers the options
   * query — so the New agent flow can reach its form — but withholds its
   * orchestrations with the crate's reason and refuses a launch.
   */
  it("plays the daemons ?nonunix= names as decks that cannot launch configured roles", async () => {
    const { FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    window.history.replaceState({}, "", `/?fixture=1&state=fleet&nonunix=${encodeURIComponent(FIXTURE_REMOTE_DAEMON_ID)}`);
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    const fleet = await bridge.connect();
    expect(fleet.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.connection.newAgentReason).toBeUndefined();
    expect(await bridge.listDirectories(FIXTURE_REMOTE_DAEMON_ID)).toMatchObject({ kind: "listing" });
    expect((await bridge.newAgentOptions(FIXTURE_REMOTE_DAEMON_ID)).kind).toBe("deck");
    expect(await bridge.newAgentOrchestrations(FIXTURE_REMOTE_DAEMON_ID, "/home/build/demo-project")).toMatchObject({ kind: "unsupported", reason: expect.stringContaining("configured commands") });
    await expect(bridge.runAction({ type: "start_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, path: "/home/build/demo-project", orchestration: "demo-loop" })).rejects.toThrow("configured commands");
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1223 M7): both of the fleet preview's decks list the three
   * authoring kinds, and neither reports a flag the dialog would read (issue
   * #193). An authoring start on the remote deck adds the agent and
   * records its command; played as an older deck, the same start is refused
   * in the crate's own words and adds nothing.
   */
  it("lists every authoring kind on each fixture deck and refuses an authoring start on an older one", async () => {
    const { FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();
    for (const deckId of [FIXTURE_REMOTE_DAEMON_ID, FIXTURE_DAEMON_ID]) {
      const options = await bridge.newAgentOptions(deckId);
      expect(options).toMatchObject({ authoringKinds: ["schedule", "dispatcher", "add-deck"] });
      expect(options).not.toHaveProperty("experimental");
    }
    const started = await bridge.runAction({ type: "start_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, command: "claude", cwd: "/home/build/scratch", displayName: "scratch", authoringKind: "dispatcher" });
    expect(started.agentId).toBeDefined();
    // Issue #1496: recorded on the agent, as the live daemon records it.
    const remote = (await bridge.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID);
    expect(remote?.agents.find((agent) => agent.id === started.agentId)?.authoringKind).toBe("dispatcher");
    expect(await bridge.newAgentOptions(FIXTURE_REMOTE_DAEMON_ID)).toMatchObject({ lastCommand: "claude" });
    await bridge.dispose();

    window.history.replaceState({}, "", `/?fixture=1&state=fleet&older=${encodeURIComponent(FIXTURE_REMOTE_DAEMON_ID)}`);
    const older = createDeckBridge("fixture");
    const before = (await older.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.length;
    await expect(older.runAction({ type: "start_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, command: "claude", cwd: "/home/build/scratch", authoringKind: "schedule" }))
      .rejects.toThrow("cannot start a `schedule` agent");
    const after = (await older.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.length;
    expect(after).toBe(before);
    await older.dispose();
  });

  /**
   * Scenario (PRD #1223 M6): the fleet preview's `demo-project` defines the
   * `demo-loop` orchestration on each deck, and every other directory is an
   * ordinary one. Launching it on the remote deck adds both roles to THAT
   * deck under the run's title and one orchestration id, and answers the
   * start role; played as an older deck, the query withholds with the crate's
   * reason and the launch is refused and adds nothing.
   */
  it("answers a fixture deck's orchestrations and launches one on the named deck", async () => {
    const { FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();
    expect(await bridge.newAgentOrchestrations(FIXTURE_REMOTE_DAEMON_ID, "/home/build/scratch")).toEqual({ kind: "not_project" });
    const answer = await bridge.newAgentOrchestrations(FIXTURE_REMOTE_DAEMON_ID, "/home/build/demo-project");
    expect(answer).toMatchObject({ kind: "project", path: "/home/build/demo-project", orchestrations: [{ name: "demo-loop" }] });

    const started = await bridge.runAction({ type: "start_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, path: "/home/build/demo-project", orchestration: "demo-loop", displayTitle: "demo-project-orchestrator-1" });
    const fleet = await bridge.connect();
    const roles = fleet.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.filter((agent) => agent.tab.kind === "orchestration" && agent.tab.displayTitle === "demo-project-orchestrator-1") ?? [];
    expect(roles.map((agent) => agent.displayName)).toEqual(["planner", "builder"]);
    expect(new Set(roles.map((agent) => agent.tab.kind === "orchestration" ? agent.tab.orchestrationId : undefined)).size).toBe(1);
    expect(started.agentId).toBe(roles.find((agent) => agent.isStartRole)?.id);
    await bridge.dispose();

    window.history.replaceState({}, "", `/?fixture=1&state=fleet&older=${encodeURIComponent(FIXTURE_REMOTE_DAEMON_ID)}`);
    const older = createDeckBridge("fixture");
    const before = (await older.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.length;
    expect(await older.newAgentOrchestrations(FIXTURE_REMOTE_DAEMON_ID, "/home/build/demo-project")).toMatchObject({ kind: "unsupported", reason: expect.stringContaining("configured commands") });
    await expect(older.runAction({ type: "start_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, path: "/home/build/demo-project", orchestration: "demo-loop" }))
      .rejects.toThrow("configured commands");
    const after = (await older.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.length;
    expect(after).toBe(before);
    await older.dispose();
  });

  /**
   * Scenario (PRD #1223 audit V4): the fixture project that defines `twin-loop`
   * twice. The dialog never offers it, but the action boundary is what a
   * direct caller or a frontend regression reaches — so a launch naming it is
   * refused with the dialog's reason and starts nothing, while the uniquely
   * named `solo-loop` in the same project still launches.
   */
  it("refuses a fixture launch naming an orchestration the project defines twice", async () => {
    const { FIXTURE_REMOTE_DAEMON_ID } = await import("../data/fixture");
    window.history.replaceState({}, "", "/?fixture=1&state=fleet");
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    await bridge.connect();
    const project = "/home/build/scratch/twin-project";
    const roleCount = async () => (await bridge.connect()).find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)?.agents.length;
    const before = await roleCount();

    await expect(bridge.runAction({ type: "start_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, path: project, orchestration: "twin-loop" }))
      .rejects.toThrow("defines more than one orchestration named twin-loop");
    expect(await roleCount()).toBe(before);

    await bridge.runAction({ type: "start_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, path: project, orchestration: "solo-loop" });
    expect(await roleCount()).toBeGreaterThan(before!);
    await bridge.dispose();
  });

  it("falls back to the four-agent scenario for an unknown ?state=", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=nonsense");
    const { createDeckBridge } = await import("./bridge");

    const [view] = await createDeckBridge("fixture").connect();

    expect(view.agents).toHaveLength(4);
    expect(view.connection.status).toBe("connected");
  });
});

/**
 * PRD #745 M7 — demand-driven attach.
 *
 * Rendering a terminal and attaching a PTY are unrelated today.
 * `TauriDeckBridge.attachAgents` attaches every agent in the snapshot that is
 * not already in its private `attached` set — never anything mounted — and it
 * fires from `connect()`, from every `desktop://snapshot` event, and from
 * `runAction`'s `start_daemon` branch. Each attach opens a real daemon
 * `AttachStream` socket, and an `AttachStream` replays the full scrollback
 * before it streams, so a screen that displays no output still costs one
 * socket and one replay per agent.
 *
 * These tests pin the replacement, whose shape is declarative on purpose:
 * `setShownTerminals(agentIds)` states the whole set of terminals currently on
 * screen, because the two facts the daemon and the overview need cannot be
 * expressed by an imperative `showTerminal` at all — "nine are shown at once"
 * and "now none is".
 *
 * The decided semantics, which every test below pins some corner of:
 *
 * - Shown terminals are always attached, and shown terminals are NOT capped.
 *   Nine visible deck tiles means nine attaches, exactly as today; the daemon
 *   must not change.
 * - Leaving a terminal does not detach it — it moves into a bounded *warm*
 *   set and stays attached, so coming back costs no scrollback replay.
 * - The warm set, and only the warm set, is bounded by `MAX_WARM_TERMINALS`
 *   (exported from `bridge.ts` so the bound the tests drive and the bound the
 *   implementation enforces cannot drift). Beyond it, evict least-recently-used
 *   with a full teardown.
 * - When the shown set becomes empty, the warm set flushes to zero — which is
 *   what makes "the overview attaches no PTYs" true even when you arrive at it
 *   from a nine-tile deck, rather than "zero new, up to three lingering".
 */
describe("TauriDeckBridge demand-driven attach (PRD 745 M7)", () => {
  /** The nine-agent fleet the PRD costs out: nine sockets, nine replays. */
  const FLEET_SIZE = 9;

  const fleetSnapshot = (count = FLEET_SIZE): DesktopSnapshotDto => {
    const dto = structuredClone(snapshot);
    dto.connection.runningAgentCount = count;
    dto.agents = Array.from({ length: count }, (_, index) => {
      const agent = structuredClone(snapshot.agents[0]);
      agent.id = `agent-${index + 1}`;
      agent.paneId = `pane-${index + 1}`;
      agent.displayName = `Agent ${index + 1}`;
      return agent;
    });
    return dto;
  };

  const fleetAgentIds = (count = FLEET_SIZE) => Array.from({ length: count }, (_, index) => `agent-${index + 1}`);

  const attachCalls = () => invoke.mock.calls.filter(([command]) => command === "desktop_terminal_attach");
  const attachedAgentIds = () => attachCalls().map(([, args]) => args.agentId as string);
  const detachCalls = () => invoke.mock.calls.filter(([command]) => command === "desktop_terminal_detach");
  const detachedSessionIds = () => detachCalls().map(([, args]) => args.sessionId as string);
  /**
   * Session ids embed the agent they belong to (`session-<agentId>-<gen>`), so
   * a detach can be attributed without predicting the generation — which is not
   * predictable when several attaches are in flight at once.
   */
  const detachedAgentIds = () => detachedSessionIds().map((sessionId) => /^session-(agent-\d+)-\d+$/.exec(sessionId)?.[1] ?? sessionId);

  /**
   * The eager path is fire-and-forget (`void this.attachAgents(...)`) and gets
   * to `invoke` after a handful of microtask ticks, so a *negative* assertion
   * has to outlive them or it passes for the wrong reason. A macrotask turn
   * drains the microtask queue; three of them leave no room for doubt.
   */
  const settle = async () => {
    for (let turn = 0; turn < 3; turn += 1) {
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  };

  let generation = 0;

  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
    generation = 0;
    invoke.mockImplementation(async (command: string, args?: { agentId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        generation += 1;
        const agentId = args?.agentId ?? "";
        return { sessionId: `session-${agentId}-${generation}`, agentId, generation, reused: false } satisfies TerminalAttachResult;
      }
      return { ok: true };
    });
  });

  afterEach(() => vi.restoreAllMocks());

  /**
   * Installs the fleet mock with a switch that leaves one nominated agent's
   * `desktop_terminal_attach` unresolved, plus the function that finally
   * resolves it. Same in-flight trick the replay test uses inline, hoisted
   * because the two tests below both need an attach still pending when the
   * shown set changes underneath it. `hold` is armed *after* `connect()` so
   * that today's eager attach still resolves and the zero-attach baseline
   * fails on an assertion rather than hanging.
   */
  const holdableAttach = () => {
    let heldAgentId: string | undefined;
    let release: (() => void) | undefined;
    let fail: (() => void) | undefined;
    invoke.mockImplementation(async (command: string, args?: { agentId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        generation += 1;
        const agentId = args?.agentId ?? "";
        const result: TerminalAttachResult = { sessionId: `session-${agentId}-${generation}`, agentId, generation, reused: false };
        if (agentId === heldAgentId) {
          return new Promise<TerminalAttachResult>((resolve, reject) => {
            release = () => resolve(result);
            fail = () => reject(new Error("the daemon is not answering"));
          });
        }
        return result;
      }
      return { ok: true };
    });
    return {
      hold: (agentId: string) => { heldAgentId = agentId; },
      release: () => release?.(),
      /** Settle the held attach with a rejection instead of a session. */
      fail: () => fail?.(),
    };
  };

  /**
   * Scenario: bring the bridge up against a nine-agent daemon and push a
   * further snapshot at it, exactly as the overview does — subscribe, connect,
   * fire `desktop://snapshot` — while showing no terminal at all. Not one
   * `desktop_terminal_attach` may be invoked. This is the property the whole
   * PRD rests on: "shows no output" and "opens no PTYs" are different claims,
   * and only the first comes free.
   */
  it("attaches zero terminals for a nine-agent snapshot while no terminal is shown", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());

    const [view] = await bridge.connect();
    expect(view.agents).toHaveLength(FLEET_SIZE);

    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await settle();

    expect(attachedAgentIds()).toEqual([]);
    await bridge.dispose();
  });

  /**
   * Scenario: connect against a nine-agent daemon and do nothing else — no
   * snapshot event, no terminal shown. `connect()` is one of the three eager
   * call sites and must attach nothing on its own.
   */
  it("attaches nothing from connect() alone", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());

    await bridge.connect();
    await settle();

    expect(attachedAgentIds()).toEqual([]);
    await bridge.dispose();
  });

  /**
   * Scenario: connect against a daemon owning no agents, then fire a
   * `desktop://snapshot` carrying nine brand-new ones. The snapshot listener is
   * another eager call site, and a fix that only addressed `connect()` would
   * leave it attaching the whole fleet — so it is asserted separately.
   */
  it("attaches nothing when a snapshot event brings new agents", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const empty = fleetSnapshot(0);
    invoke.mockImplementation(async (command: string, args?: { agentId?: string }) => {
      if (command === "desktop_bootstrap") return empty;
      if (command === "desktop_terminal_attach") {
        generation += 1;
        const agentId = args?.agentId ?? "";
        return { sessionId: `session-${agentId}-${generation}`, agentId, generation, reused: false } satisfies TerminalAttachResult;
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    expect(attachedAgentIds()).toEqual([]);

    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await settle();

    expect(attachedAgentIds()).toEqual([]);
    await bridge.dispose();
  });

  /**
   * Scenario: with nine agents in the snapshot and none attached, declare one
   * terminal shown. Exactly one attach is invoked and it names exactly that
   * agent — demand drives attach, and demand for one agent does not drag in its
   * eight neighbours.
   */
  it("attaches the shown agent, and only the shown agent", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-4")]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-4"]);
    expect(detachCalls()).toHaveLength(0);
    await bridge.dispose();
  });

  /**
   * Scenario: read the exported warm bound and hold it to being a real bound —
   * at least 2, so bouncing between two agents you have left is free, and
   * strictly smaller than the nine-agent fleet, so it cannot quietly drift back
   * to holding everything warm. Every behavioural test below drives off this
   * constant rather than a literal, so raising it moves the tests with it.
   */
  it("exports the warm-set bound as a constant that genuinely bounds the fleet", async () => {
    const { MAX_WARM_TERMINALS } = await import("./bridge");

    expect(Number.isInteger(MAX_WARM_TERMINALS)).toBe(true);
    expect(MAX_WARM_TERMINALS).toBeGreaterThanOrEqual(2);
    expect(MAX_WARM_TERMINALS).toBeLessThan(FLEET_SIZE);
  });

  /**
   * Scenario: show agents one at a time, so each one shown pushes the previous
   * one into the warm set. Nothing is evicted while the warm set is merely full
   * (`MAX_WARM_TERMINALS` agents left behind, one still shown); the very next
   * agent shown overflows it and detaches the *least recently used* left
   * terminal — `agent-1` — rather than whichever one was convenient. The bound
   * caps only what you have left: one shown plus `MAX_WARM_TERMINALS` warm stay
   * attached throughout.
   */
  it("evicts the least recently used terminal once the warm bound is exceeded", async () => {
    const { TauriDeckBridge, MAX_WARM_TERMINALS } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    // Showing agent-k one at a time leaves agents 1..k-1 warm, so the warm set
    // is exactly full after MAX_WARM_TERMINALS + 1 agents and overflows on the
    // next one.
    const untilFull = fleetAgentIds(MAX_WARM_TERMINALS + 1);
    for (const agentId of untilFull) await bridge.setShownTerminals([on(agentId)]);
    await settle();
    expect(attachedAgentIds()).toEqual(untilFull);
    expect(detachCalls()).toHaveLength(0);

    const overflowing = `agent-${MAX_WARM_TERMINALS + 2}`;
    await bridge.setShownTerminals([on(overflowing)]);
    await settle();

    expect(attachedAgentIds()).toEqual([...untilFull, overflowing]);
    // One over the bound, so exactly one eviction, and it is the first left.
    expect(detachedSessionIds()).toEqual(["session-agent-1-1"]);
    // One shown plus a full warm set survive; the cap governs the warm set only.
    expect(attachCalls().length - detachCalls().length).toBe(MAX_WARM_TERMINALS + 1);

    // The evicted agent is genuinely gone, not merely detached on the daemon:
    // writing to it must fail rather than reach a dead session id.
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).rejects.toThrow(/not attached/);
    await bridge.dispose();
  });

  /**
   * Scenario: show one terminal, show a second so the first goes warm, then go
   * back to the first — inside the bound. No second attach is invoked for it,
   * nothing is detached, and no fresh `replace` reaches the pane. This is the
   * entire reason the warm set exists: bouncing between agents must not pay a
   * scrollback replay each way.
   */
  it("does not re-attach a terminal revisited inside the bound", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-1")]);
    await bridge.setShownTerminals([on("agent-2")]);
    const replacesBeforeRevisit = output.mock.calls.filter(([event]) => event.agentId === "agent-1" && event.operation === "replace").length;

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-1", "agent-2"]);
    expect(detachCalls()).toHaveLength(0);
    // A warm terminal comes back as it was left: no re-attach, so no replay.
    const replacesAfterRevisit = output.mock.calls.filter(([event]) => event.agentId === "agent-1" && event.operation === "replace").length;
    expect(replacesAfterRevisit).toBe(replacesBeforeRevisit);
    await bridge.dispose();
  });

  /**
   * Scenario: show all nine agents at once, the way the daemon mounts a terminal
   * on every tile. All nine attach, **nothing** is detached, and every one of
   * them can still be written to — the warm bound governs terminals you have
   * left, never terminals on screen, so a three-deep bound must not kill six
   * visible panes. The PRD forbids altering the daemon, and this is that
   * guarantee in test form.
   */
  it("never evicts a shown terminal, however many are shown at once", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals(fleetAgentIds().map((agentId) => on(agentId)));
    await settle();

    expect(attachedAgentIds().sort()).toEqual(fleetAgentIds().sort());
    expect(detachCalls()).toHaveLength(0);
    // Not merely "no detach was invoked": every one still resolves to a live
    // session, so none was dropped client-side either.
    for (const agentId of fleetAgentIds()) {
      await expect(bridge.sendTerminalInput(on(agentId), "x")).resolves.toBeUndefined();
    }
    await bridge.dispose();
  });

  /**
   * Scenario: show a nine-agent deck, then carry that same whole shown set
   * through the commits that open and close one agent's overlay. Neither
   * commit may attach, detach, evict, or replay a terminal, and all nine
   * original sessions must remain writable throughout the round trip.
   */
  it("keeps all nine deck terminals attached across an overlay round trip", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();

    const shown = fleetAgentIds();
    await bridge.setShownTerminals(shown.map((agentId) => on(agentId)));
    await settle();
    const attachesBeforeOverlay = attachCalls().length;
    const detachesBeforeOverlay = detachCalls().length;
    const replaysBeforeOverlay = output.mock.calls.filter(([event]) => event.operation === "replace").length;

    // Opening over the daemon and closing back to it preserve the daemon's whole
    // declaration. Re-declaring it here is intentionally conservative: even
    // if a render owner invokes the bridge for an unchanged commit, the bridge
    // must make the same no-cost decision as an effect that does not re-fire.
    await bridge.setShownTerminals(shown.map((agentId) => on(agentId)));
    await bridge.setShownTerminals(shown.map((agentId) => on(agentId)));
    await settle();

    expect(attachCalls()).toHaveLength(attachesBeforeOverlay);
    expect(detachCalls()).toHaveLength(detachesBeforeOverlay);
    expect(output.mock.calls.filter(([event]) => event.operation === "replace")).toHaveLength(replaysBeforeOverlay);
    for (const agentId of shown) {
      await expect(bridge.sendTerminalInput(on(agentId), "x")).resolves.toBeUndefined();
    }
    await bridge.dispose();
  });

  /**
   * Scenario: start on the terminal-free overview, open one agent's overlay,
   * then close it back to the overview. The open commit attaches and replays
   * exactly that one agent rather than the nine-agent fleet, and the close
   * commit detaches exactly that session when the shown set returns to empty.
   */
  it("attaches exactly one terminal for an overview-origin overlay", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();

    await bridge.setShownTerminals([]);
    await settle();
    expect(attachCalls()).toHaveLength(0);
    expect(detachCalls()).toHaveLength(0);

    await bridge.setShownTerminals([on("agent-4")]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-4"]);
    expect(detachCalls()).toHaveLength(0);
    expect(output.mock.calls.filter(([event]) => event.operation === "replace")).toHaveLength(1);

    await bridge.setShownTerminals([]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-4"]);
    expect(detachedAgentIds()).toEqual(["agent-4"]);
    expect(output.mock.calls.filter(([event]) => event.operation === "replace")).toHaveLength(1);
    await expect(bridge.sendTerminalInput(on("agent-4"), "x")).rejects.toThrow(/not attached/);
    await bridge.dispose();
  });

  /**
   * Scenario: the overview is showing the local deck first, then opens the
   * same-id agent on build-box. Opening costs one attach naming build-box and
   * closing costs one detach of that exact session — no selection switch and
   * no attach to the local namesake.
   */
  it("attaches and detaches exactly one terminal on the cross-deck pane's own deck", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const remoteDeckId = "deck-00000000000000b2";
    const target = { deckId: remoteDeckId, agentId: "agent-4" };
    invoke.mockImplementation(async (command: string, args?: { agentId?: string | typeof target; deckId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        const agentId = typeof args?.agentId === "string" ? args.agentId : args?.agentId?.agentId ?? "";
        const deckId = args?.deckId ?? (typeof args?.agentId === "object" ? args.agentId.deckId : "missing-deck");
        return { sessionId: `session-${deckId}-${agentId}`, agentId, generation: 1, reused: false } satisfies TerminalAttachResult;
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const setShownTargets = bridge.setShownTerminals.bind(bridge) as unknown as (targets: Array<{ deckId: string; agentId: string }>) => Promise<void>;

    await setShownTargets([target]);
    await settle();
    await setShownTargets([]);
    await settle();

    const attaches = attachCalls();
    const detaches = detachCalls();
    await bridge.dispose();

    expect(attaches).toHaveLength(1);
    expect(attaches[0][1]).toMatchObject({ deckId: remoteDeckId, agentId: "agent-4" });
    expect(detaches).toHaveLength(1);
    expect(detaches[0][1]).toEqual({ sessionId: `session-${remoteDeckId}-agent-4` });
  });

  /**
   * Scenario: build-box's cross-deck Planner is attached while another deck is
   * selected, selection moves again, and build-box then emits output. No detach
   * occurs; the bytes and applied geometry remain stamped with build-box, not
   * either mutable selection.
   */
  it("keeps a cross-deck session's output and geometry on its creating deck across selection moves", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const remoteDeckId = "deck-00000000000000b2";
    const movedDeckId = "deck-00000000000000c3";
    const target = { deckId: remoteDeckId, agentId: "agent-4" };
    invoke.mockImplementation(async (command: string, args?: { agentId?: string | typeof target; deckId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        const agentId = typeof args?.agentId === "string" ? args.agentId : args?.agentId?.agentId ?? "";
        return {
          sessionId: `session-${remoteDeckId}-${agentId}`,
          agentId,
          generation: 7,
          reused: false,
          appliedRows: 48,
          appliedCols: 160,
        } satisfies TerminalAttachResult;
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    const geometry = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    bridge.onTerminalGeometry(geometry);
    await bridge.connect();
    const setShownTargets = bridge.setShownTerminals.bind(bridge) as unknown as (targets: Array<{ deckId: string; agentId: string }>) => Promise<void>;
    await setShownTargets([target]);
    await settle();

    const moved = fleetSnapshot();
    moved.connection.deckId = movedDeckId;
    moved.connection.socketPath = "dev@third-box";
    moved.fleet = [movedDeckId, remoteDeckId];
    listeners.get("desktop://snapshot")?.({ payload: moved });
    expect(detachCalls()).toHaveLength(0);

    const channel = attachCalls()[0][1].onOutput as MockChannel<ArrayBuffer>;
    channel.onmessage?.(new TextEncoder().encode("sentinel-from-build-box").buffer);
    const live = output.mock.calls.map(([event]) => event).find((event) => new TextDecoder().decode(event.data).includes("sentinel-from-build-box"));

    await bridge.dispose();

    expect.soft(live).toMatchObject({ agentId: "agent-4", deckId: remoteDeckId, operation: "append" });
    expect.soft(geometry).toHaveBeenCalledWith("agent-4", 48, 160, remoteDeckId, undefined);
  });

  /**
   * Scenario: deck A and deck B both attach an agent named `agent-4`. Typing
   * and resizing through a newly-created identity for B resolve by composite
   * value and use B's session only, never the selected deck's namesake.
   */
  it("routes input and geometry to the requested deck when two attached agents share an id", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const localDeckId = snapshot.connection.deckId!;
    const remoteDeckId = "deck-00000000000000b2";
    type Target = { deckId: string; agentId: string };
    const local: Target = { deckId: localDeckId, agentId: "agent-4" };
    const remote: Target = { deckId: remoteDeckId, agentId: "agent-4" };
    invoke.mockImplementation(async (command: string, args?: { agentId?: string | Target; deckId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        const agentId = typeof args?.agentId === "string" ? args.agentId : args?.agentId?.agentId ?? "";
        const deckId = args?.deckId ?? (typeof args?.agentId === "object" ? args.agentId.deckId : "missing-deck");
        return { sessionId: `session-${deckId}-${agentId}`, agentId, generation: deckId === localDeckId ? 1 : 2, reused: false } satisfies TerminalAttachResult;
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const setShownTargets = bridge.setShownTerminals.bind(bridge) as unknown as (targets: Target[]) => Promise<void>;
    const sendToTarget = bridge.sendTerminalInput.bind(bridge) as unknown as (target: Target, data: string) => Promise<void>;
    const resizeTarget = bridge.resizeTerminal.bind(bridge) as unknown as (target: Target, cols: number, rows: number) => Promise<void>;
    await setShownTargets([local, remote]);
    await settle();

    try {
      // A distinct object with the same values proves lookup is composite-key
      // based, not accidental object identity from the shown declaration.
      await expect(sendToTarget({ ...remote }, "keys-for-build-box")).resolves.toBeUndefined();
      const writes = invoke.mock.calls.filter(([command]) => command === "desktop_terminal_write");
      expect(writes).toEqual([[
        "desktop_terminal_write",
        { sessionId: `session-${remoteDeckId}-agent-4`, data: Array.from(new TextEncoder().encode("keys-for-build-box")) },
      ]]);

      await resizeTarget({ ...remote }, 160, 48);
      await vi.waitFor(() => {
        expect(invoke).toHaveBeenCalledWith("desktop_terminal_resize", {
          sessionId: `session-${remoteDeckId}-agent-4`,
          cols: 160,
          rows: 48,
        });
      });
      expect(invoke).not.toHaveBeenCalledWith("desktop_terminal_resize", expect.objectContaining({
        sessionId: `session-${localDeckId}-agent-4`,
      }));
    } finally {
      await bridge.dispose();
    }
  });

  /**
   * Scenario: show all nine agents, then declare that none is shown — the
   * deck→overview transition. All nine detach and none survives as warm, so the
   * overview really does hold zero PTYs however you arrived at it. Nothing new
   * is attached on the way out.
   */
  it("flushes every warm terminal when the shown set becomes empty", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals(fleetAgentIds().map((agentId) => on(agentId)));
    await settle();
    const attachesWhileShown = attachCalls().length;

    await bridge.setShownTerminals([]);
    await settle();

    expect(detachedAgentIds().sort()).toEqual(fleetAgentIds().sort());
    expect(attachCalls()).toHaveLength(attachesWhileShown);
    for (const agentId of fleetAgentIds()) {
      await expect(bridge.sendTerminalInput(on(agentId), "x")).rejects.toThrow(/not attached/);
    }
    await bridge.dispose();
  });

  /**
   * Scenario: show all nine agents but hold one agent's terminal attach
   * unresolved, declare that none is shown while that attach is still in
   * flight, and only then let it resolve. The late arrival must be detached
   * rather than installed — a flush has to cancel pending attaches as well as
   * tear down live ones, or the overview holds exactly one live PTY behind a
   * screen whose whole claim is that it holds none.
   */
  it("cancels an attach still in flight when the shown set becomes empty", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const heldAgentId = "agent-5";
    const attach = holdableAttach();
    const resolvedAgentIds = fleetAgentIds().filter((agentId) => agentId !== heldAgentId);

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    attach.hold(heldAgentId);
    const showing = bridge.setShownTerminals(fleetAgentIds().map((agentId) => on(agentId)));
    await vi.waitFor(() => expect(attachedAgentIds().sort()).toEqual(fleetAgentIds().sort()));
    await settle();

    // agent-5 is still mid-attach; the other eight are live.
    const flushing = bridge.setShownTerminals([]);
    // The flush must not block behind the pending attach — the eight that did
    // resolve tear down straight away.
    await vi.waitFor(() => expect(detachedAgentIds().sort()).toEqual(resolvedAgentIds.sort()));

    attach.release();
    await Promise.allSettled([showing, flushing]);
    await settle();

    // The late attach is detached, not installed.
    expect(detachedAgentIds().sort()).toEqual(fleetAgentIds().sort());
    expect(attachCalls()).toHaveLength(FLEET_SIZE);
    await expect(bridge.sendTerminalInput(on(heldAgentId), "x")).rejects.toThrow(/not attached/);
    // And its scrollback never lands in a pane that is no longer on screen.
    const replays = output.mock.calls.filter(([event]) => event.agentId === heldAgentId && event.operation === "replace");
    expect(replays).toHaveLength(0);
    await bridge.dispose();
  });

  /**
   * Scenario: show one agent but hold its terminal attach unresolved, then show
   * others one at a time until it is pushed out of the warm set, and only then
   * let its attach resolve. The same hazard on the narrower path: an eviction
   * that tears down installed sessions only finds nothing for an agent still
   * mid-attach, so that agent installs itself afterwards and the warm bound is
   * quietly exceeded by a terminal nobody is looking at.
   */
  it("cancels an attach still in flight when the agent is evicted from the warm set", async () => {
    const { TauriDeckBridge, MAX_WARM_TERMINALS } = await import("./bridge");
    const heldAgentId = "agent-1";
    const attach = holdableAttach();

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    attach.hold(heldAgentId);
    const showing = bridge.setShownTerminals([on(heldAgentId)]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual([heldAgentId]));

    // Leaving it moves it into the warm set; MAX_WARM_TERMINALS + 1 further
    // agents shown one at a time overflow that set and make it the least
    // recently used — all while its first attach is still unresolved.
    for (let index = 2; index <= MAX_WARM_TERMINALS + 2; index += 1) {
      await bridge.setShownTerminals([on(`agent-${index}`)]);
    }
    await settle();

    attach.release();
    await Promise.allSettled([showing]);
    await settle();

    expect(detachedAgentIds()).toEqual([heldAgentId]);
    await expect(bridge.sendTerminalInput(on(heldAgentId), "x")).rejects.toThrow(/not attached/);
    // The bound holds: one shown plus a full warm set, and the evicted agent
    // did not reinstate itself on the way out.
    expect(attachCalls()).toHaveLength(MAX_WARM_TERMINALS + 2);
    expect(attachCalls().length - detachCalls().length).toBe(MAX_WARM_TERMINALS + 1);
    const replays = output.mock.calls.filter(([event]) => event.agentId === heldAgentId && event.operation === "replace");
    expect(replays).toHaveLength(0);
    await bridge.dispose();
  });

  /**
   * Scenario: show an agent, let it stream output, push it out of the warm set
   * by showing others one at a time, then show it again while its second attach
   * is still in flight and let the daemon replay the whole scrollback. The
   * replay must reach the pane as a single `replace` at the new generation —
   * never an `append` — and the dead channel from the evicted attach must be
   * ignored, or an evict-and-return round trip duplicates every line the agent
   * has ever printed.
   */
  it("replays an evicted terminal as a replace, not a duplicate append", async () => {
    const { TauriDeckBridge, MAX_WARM_TERMINALS } = await import("./bridge");
    let releaseReattach!: () => void;
    let holdAgentId: string | undefined;
    invoke.mockImplementation(async (command: string, args?: { agentId?: string }) => {
      if (command === "desktop_bootstrap") return fleetSnapshot();
      if (command === "desktop_terminal_attach") {
        generation += 1;
        const agentId = args?.agentId ?? "";
        const result: TerminalAttachResult = { sessionId: `session-${agentId}-${generation}`, agentId, generation, reused: false };
        if (agentId === holdAgentId) {
          return new Promise<TerminalAttachResult>((resolve) => { releaseReattach = () => resolve(result); });
        }
        return result;
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-1")]);
    const firstChannel = attachCalls()[0][1].onOutput as MockChannel<ArrayBuffer>;
    firstChannel.onmessage?.(new TextEncoder().encode("first\r\n").buffer);
    const firstGeneration = attachCalls().length;

    // Push agent-1 out of the warm set: one agent shown at a time, so agent-1
    // is the least recently used the moment the warm set overflows.
    for (let index = 2; index <= MAX_WARM_TERMINALS + 2; index += 1) {
      await bridge.setShownTerminals([on(`agent-${index}`)]);
    }
    expect(detachedSessionIds()).toEqual([`session-agent-1-${firstGeneration}`]);

    // Come back to it. The daemon replays everything before it streams.
    holdAgentId = "agent-1";
    const reshowing = bridge.setShownTerminals([on("agent-1")]);
    // agent-1 already appears once in the attach log from before its eviction,
    // so the wait has to be for a SECOND attach naming it, not for any.
    await vi.waitFor(() => expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(2));
    const secondChannel = attachCalls().filter(([, args]) => args.agentId === "agent-1").at(-1)?.[1].onOutput as MockChannel<ArrayBuffer>;
    expect(secondChannel).not.toBe(firstChannel);
    secondChannel.onmessage?.(new TextEncoder().encode("first\r\nsecond\r\n").buffer);
    releaseReattach();
    await reshowing;

    const reattachGeneration = attachCalls().length;
    const replays = output.mock.calls
      .map(([event]) => event)
      .filter((event) => event.agentId === "agent-1" && event.generation === reattachGeneration);
    expect(replays).toHaveLength(1);
    expect(replays[0]).toMatchObject({ operation: "replace", generation: reattachGeneration });
    expect(new TextDecoder().decode(replays[0].data)).toBe("first\r\nsecond\r\n");

    // The evicted attach's channel is dead; anything it emits must be dropped.
    const callsBeforeStale = output.mock.calls.length;
    firstChannel.onmessage?.(new TextEncoder().encode("stale\r\n").buffer);
    expect(output).toHaveBeenCalledTimes(callsBeforeStale);

    // And writes now route through the NEW session, not the evicted one.
    await bridge.sendTerminalInput(on("agent-1"), "x");
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_write", { sessionId: `session-agent-1-${reattachGeneration}`, data: [120] });
    await bridge.dispose();
  });

  /**
   * Scenario (issue #1073, Qodo on PR #2259): show two terminals, let one
   * attach and hold the other's attach in flight, then stop their deck's
   * daemon and only then let the held attach resolve. The installed session is
   * forgotten, and the late attach is detached rather than installed, so no
   * input reaches the stopped daemon and the next declaration re-attaches.
   */
  it("forgets the stopped deck's sessions, an attach still in flight included", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();

    attach.hold("agent-2");
    const showing = bridge.setShownTerminals([on("agent-1"), on("agent-2")]);
    await vi.waitFor(() => expect(attachedAgentIds().sort()).toEqual(["agent-1", "agent-2"]));
    await settle();
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();

    await bridge.runAction({ type: "stop_daemon", deckId: on("agent-1").deckId });
    attach.release();
    await Promise.allSettled([showing]);
    await settle();

    expect(detachedAgentIds()).toContain("agent-2");
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).rejects.toThrow(/not attached/);
    await expect(bridge.sendTerminalInput(on("agent-2"), "x")).rejects.toThrow(/not attached/);
    await bridge.dispose();
  });

  /**
   * Scenario (issue #1073, Qodo on PR #2259): hold one terminal's attach in
   * flight, stop its deck's daemon, then have the held attach REJECT. The stop
   * cancelled that attempt, so its failure is not delivered to the pane as an
   * attach error.
   */
  it("delivers no attach error for an attempt the deck's stop cancelled", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();
    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();

    attach.hold("agent-2");
    const showing = bridge.setShownTerminals([on("agent-2")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-2"]));

    await bridge.runAction({ type: "stop_daemon", deckId: on("agent-2").deckId });
    attach.fail();
    await Promise.allSettled([showing]);
    await settle();

    const errors = output.mock.calls.filter(([event]) => event.agentId === "agent-2" && event.stream === "error");
    expect(errors).toHaveLength(0);
    await bridge.dispose();
  });

  /**
   * Scenario (issue #1073, the agent reviewer on PR #2259): hold one agent's
   * attach in flight, push it out of the warm set, then show it again, which
   * queues a replay behind the outstanding attach BEFORE any stop. Then stop
   * its deck's daemon and let the held attach resolve. The queued replay was
   * declared against the daemon that is now stopped, so it is dropped with the
   * deck's other sessions rather than attaching after the stop.
   */
  it("drops a replay queued before the deck's stop", async () => {
    const { TauriDeckBridge, MAX_WARM_TERMINALS } = await import("./bridge");
    const attach = holdableAttach();
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();

    attach.hold("agent-1");
    const showing = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1"]));
    for (let index = 2; index <= MAX_WARM_TERMINALS + 2; index += 1) {
      await bridge.setShownTerminals([on(`agent-${index}`)]);
    }
    const reshowing = bridge.setShownTerminals([on("agent-1")]);
    await settle();
    expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(1);

    await bridge.runAction({ type: "stop_daemon", deckId: on("agent-1").deckId });
    attach.release();
    await Promise.allSettled([showing, reshowing]);
    await settle();

    expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(1);
    await bridge.dispose();
  });

  /**
   * Scenario (PRD #1487, Qodo 4200693875): show a terminal on the deck, then
   * upgrade its daemon three times. A failure that left the old daemon
   * answering keeps the session usable; a restart that failed verifying after
   * the old daemon accepted (`oldDaemonGone`) forgets it, as a restart does, so
   * input no longer reaches the gone daemon and the next snapshot re-attaches.
   */
  it("forgets the deck's terminal sessions after any upgrade whose old daemon may be gone", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();

    const base = invoke.getMockImplementation()!;
    let outcome: unknown;
    invoke.mockImplementation(async (command: string, args?: { agentId?: string }) =>
      command === "desktop_upgrade_daemon" ? outcome : base(command, args),
    );
    const deckId = on("agent-1").deckId;

    outcome = { outcome: "failed", stage: "restarting", reason: "refused", installedVersion: "0.45.0", oldDaemonGone: false };
    await bridge.upgradeDaemon(deckId, () => {});
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();

    outcome = { outcome: "failed", stage: "verifying", reason: "the new daemon did not answer", installedVersion: "0.45.0", oldDaemonGone: true };
    await bridge.upgradeDaemon(deckId, () => {});
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).rejects.toThrow(/not attached/);

    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await vi.waitFor(() => expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(2));
    await settle();
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    await bridge.dispose();
  });

  /**
   * Scenario: show one terminal, let its attach land, then have the daemon end
   * that session while the pane is still on screen — `handleTerminalState`
   * drops it, so input stops reaching the daemon — and fire a
   * `desktop://snapshot` event. The snapshot must re-assert the invariant
   * "everything currently shown is attached": a SECOND attach naming that
   * agent, a live session behind it, and a pane that takes input again.
   * Deleting the eager attach from the listener removed this healing by
   * accident, and the shown-terminals effect cannot restore it — a dead session
   * does not change the derived shown set, so nothing re-fires until the user
   * toggles a tab.
   */
  it("re-attaches a shown terminal whose daemon session ended, on the next snapshot", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    const firstGeneration = attachCalls().length;
    expect(attachedAgentIds()).toEqual(["agent-1"]);
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();

    // The daemon ends the session under a terminal that is still on screen.
    listeners.get("desktop://terminal-state")?.({
      payload: {
        agentId: "agent-1",
        sessionId: `session-agent-1-${firstGeneration}`,
        generation: firstGeneration,
        state: "end",
      },
    });
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).rejects.toThrow(/not attached/);

    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });

    // agent-1 already appears once in the attach log from before its session
    // ended, so the wait has to be for a SECOND attach naming it, not for any —
    // `toContain` would pass on the dead one and prove nothing.
    await vi.waitFor(() => expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(2));
    await settle();

    // Usable again, and through the NEW session rather than the dead one.
    const reattachGeneration = attachCalls().length;
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_write", { sessionId: `session-agent-1-${reattachGeneration}`, data: [120] });
    // Healing the dead pane must not drag in the eight nobody is looking at.
    expect(attachedAgentIds()).toEqual(["agent-1", "agent-1"]);
    await bridge.dispose();
  });

  /**
   * Scenario: a deck lists agent-1 as an agent whose start failed for good
   * (PRD #2662 M9a). Its shown terminal attaches once and the deck ends that
   * stream after sending the pane; the next snapshots attach it no more,
   * where any other ended terminal is attached again, so its pane keeps what
   * it showed and nothing replays it over and over.
   */
  it("does not re-attach the terminal of an agent whose start failed once the deck ended it", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const failed = () => {
      const dto = fleetSnapshot();
      dto.agents[0].startFailedLine = "Did not start: the cluster has no room for the agent";
      return dto;
    };
    listeners.get("desktop://snapshot")?.({ payload: failed() });
    await settle();

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    const firstGeneration = attachCalls().length;
    expect(attachedAgentIds()).toEqual(["agent-1"]);

    listeners.get("desktop://terminal-state")?.({
      payload: { agentId: "agent-1", sessionId: `session-agent-1-${firstGeneration}`, generation: firstGeneration, state: "end" },
    });
    listeners.get("desktop://snapshot")?.({ payload: failed() });
    await settle();
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-1"]);
    await bridge.dispose();
  });

  /**
   * Scenario: a keyboard write and guarded Escape are queued behind an unresolved
   * old-session write when the daemon ends that session and the pane reattaches.
   * Fresh keyboard input invokes through the new session without waiting for the
   * old acknowledgement. The obsolete keyboard write and control reject without
   * crossing into the replacement, including after the old write finally settles.
   */
  it("never writes a keystroke queued for an ended session through the session that replaced it", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    let release: (() => void) | undefined;
    const base = invoke.getMockImplementation()!;
    invoke.mockImplementation(async (command: string, args?: { sessionId?: string; data?: number[] }) => {
      if (command === "desktop_terminal_write" && !release) {
        return new Promise<void>((resolve) => {
          release = resolve;
        });
      }
      return base(command, args);
    });
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    const firstGeneration = attachCalls().length;

    const slow = bridge.sendTerminalInput(on("agent-1"), "a");
    const queued = bridge.sendTerminalInput(on("agent-1"), "b");
    queued.catch(() => undefined);
    const precondition = vi.fn(() => true);
    const obsoleteControl = bridge.sendTerminalInput(on("agent-1"), "\x1b", precondition);
    obsoleteControl.catch(() => undefined);
    await vi.waitFor(() => expect(release).toBeDefined());

    listeners.get("desktop://terminal-state")?.({
      payload: { agentId: "agent-1", sessionId: `session-agent-1-${firstGeneration}`, generation: firstGeneration, state: "end" },
    });
    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await vi.waitFor(() => expect(attachedAgentIds().filter((agentId) => agentId === "agent-1")).toHaveLength(2));
    await settle();
    const reattachGeneration = attachCalls().length;

    const fresh = bridge.sendTerminalInput(on("agent-1"), "fresh");
    try {
      await settle();
      const replacementWrites = () => invoke.mock.calls.filter(
        ([command, args]) => command === "desktop_terminal_write" && args.sessionId === `session-agent-1-${reattachGeneration}`,
      );
      expect(replacementWrites(), "new session input must invoke without waiting for the old session's unresolved write").toEqual([
        ["desktop_terminal_write", { sessionId: `session-agent-1-${reattachGeneration}`, data: [102, 114, 101, 115, 104] }],
      ]);
      await fresh;
      expect(precondition, "obsolete control must not evaluate its guard or cross into the replacement").not.toHaveBeenCalled();
    } finally {
      release?.();
      await slow;
      await expect(queued).rejects.toThrow(/not attached/);
      await expect(obsoleteControl).rejects.toThrow(/not attached/);
      await fresh;
      expect(invoke.mock.calls.filter(([command, args]) => command === "desktop_terminal_write" && args.data.includes(27)), "obsolete queued Escape must never reach either session").toEqual([]);
      await bridge.dispose();
    }
  });

  /**
   * Scenario: with one of nine agents shown and its session perfectly healthy,
   * fire a `desktop://snapshot` event. Re-asserting the invariant re-declares
   * the SHOWN set and nothing else, so a healthy snapshot costs no attach at
   * all and the other eight agents stay unattached. The counterpart to the test
   * above: healing a dead pane on every snapshot must not become the eager
   * fleet attach this PRD deleted, by the back door.
   */
  it("re-declares only the shown set on a snapshot event, never the fleet", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    const attachesWhileShown = attachCalls().length;
    expect(attachedAgentIds()).toEqual(["agent-1"]);

    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await settle();

    expect(attachCalls()).toHaveLength(attachesWhileShown);
    expect(attachedAgentIds()).toEqual(["agent-1"]);
    expect(detachCalls()).toHaveLength(0);
    // Not merely "no attach was invoked": the eight have no session either.
    for (const agentId of fleetAgentIds().filter((agentId) => agentId !== "agent-1")) {
      await expect(bridge.sendTerminalInput(on(agentId), "x")).rejects.toThrow(/not attached/);
    }
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    await bridge.dispose();
  });


  /**
   * Scenario: show one agent, then show another so the first goes warm — left
   * behind but still attached — and have the daemon end the warm one's session
   * while nobody is looking at it. A `desktop://snapshot` must NOT heal it. The
   * invariant a snapshot re-asserts is "everything SHOWN is attached", never
   * "everything attached is alive": healing off screen would spend a socket and
   * a full scrollback replay on a pane nobody can see, and re-declaring the
   * snapshot's own agents instead of the shown set is exactly how that creeps
   * back in. Showing it again is what brings it back (PRD #745 M7).
   */
  it("leaves a warm terminal whose session ended dead until it is shown again", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    await bridge.setShownTerminals([on("agent-1")]);
    const warmGeneration = attachCalls().length;
    await bridge.setShownTerminals([on("agent-2")]);
    await settle();
    expect(attachedAgentIds()).toEqual(["agent-1", "agent-2"]);

    listeners.get("desktop://terminal-state")?.({
      payload: {
        agentId: "agent-1",
        sessionId: `session-agent-1-${warmGeneration}`,
        generation: warmGeneration,
        state: "end",
      },
    });
    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-1", "agent-2"]);
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).rejects.toThrow(/not attached/);

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    expect(attachedAgentIds()).toEqual(["agent-1", "agent-2", "agent-1"]);
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    await bridge.dispose();
  });
  /**
   * Scenario: hold a shown agent's attach unresolved, re-declare the same shown
   * set while it is still in flight — the shape a snapshot event takes once it
   * re-asserts the invariant — and only then let the attach land. Exactly one
   * attach may reach the daemon and exactly one scrollback may reach the pane:
   * `attachAgents` marks an agent attached before it invokes, so a pending
   * attach filters itself out of the next declaration. Without that, re-
   * asserting the invariant on every snapshot would open a second socket and
   * replay the same scrollback twice for one terminal.
   */
  it("does not attach twice when the shown set is re-declared while an attach is in flight", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();

    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    attach.hold("agent-1");
    const showing = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1"]));

    const redeclaring = bridge.setShownTerminals([on("agent-1")]);
    await settle();
    expect(attachedAgentIds()).toEqual(["agent-1"]);

    attach.release();
    await Promise.all([showing, redeclaring]);
    await settle();

    expect(attachedAgentIds()).toEqual(["agent-1"]);
    expect(detachCalls()).toHaveLength(0);
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    const replays = output.mock.calls.filter(([event]) => event.agentId === "agent-1" && event.operation === "replace");
    expect(replays).toHaveLength(1);
    await bridge.dispose();
  });

  /**
   * Scenario: hold one agent's `desktop_terminal_attach` unresolved, as a
   * stalled daemon would, then hide and re-show that terminal five times. Each
   * hide evicts it — eviction deletes `attached` and `pendingAttachments`,
   * because that marking IS how an in-flight attach is cancelled — so nothing
   * in the installed state stops the next show from starting a second command.
   * Exactly one `desktop_terminal_attach` may be outstanding all the same: the
   * Rust side serialises every agent through one attach gate with no timeout
   * and no cancellation, so one command per cycle grows a channel, a closure, a
   * promise and a queued command without bound, and becomes an attach/detach
   * storm if the daemon ever recovers (PRD #745 M7).
   */
  it("starts no second attach while one is still outstanding, however often the terminal is hidden and re-shown", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    attach.hold("agent-1");
    const showing = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1"]));

    for (let cycle = 0; cycle < 5; cycle += 1) {
      await bridge.setShownTerminals([]);
      await bridge.setShownTerminals([on("agent-1")]);
    }
    await settle();

    // One command, not six. And no detach either: the evictions found no
    // session to tear down, so nothing was queued behind the stall in either
    // direction.
    expect(attachedAgentIds()).toEqual(["agent-1"]);
    expect(detachCalls()).toHaveLength(0);

    attach.release();
    await Promise.allSettled([showing]);
    await bridge.dispose();
  });

  /**
   * Scenario: the counterpart to the test above — the same hide/reshow race,
   * but the daemon answers. The suppressed declaration must be coalesced rather
   * than dropped: when the outstanding attach settles it is cancelled (the pane
   * it belonged to is gone, so it detaches as an orphan), and exactly one
   * replacement attach follows for the terminal that IS on screen. Suppressing
   * without replaying would trade an unbounded queue for a dead pane, which is
   * the same defect the snapshot re-declaration above exists to fix.
   */
  it("attaches once more after the outstanding attach settles when the terminal was re-shown meanwhile", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    // Whatever attaches below is demand-driven: connect() left nothing behind.
    expect(attachedAgentIds()).toEqual([]);

    attach.hold("agent-1");
    const showing = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1"]));

    // Away and straight back, faster than the attach round trip.
    await bridge.setShownTerminals([]);
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    expect(attachedAgentIds()).toEqual(["agent-1"]);

    attach.release();
    // The queued declaration is replayed, so a SECOND attach names agent-1.
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1", "agent-1"]));
    attach.release();
    await Promise.allSettled([showing]);
    await settle();

    // The first session belonged to a pane that had gone; it is detached rather
    // than installed, and the pane on screen now takes input through the second.
    expect(detachedSessionIds()).toEqual(["session-agent-1-1"]);
    await expect(bridge.sendTerminalInput(on("agent-1"), "x")).resolves.toBeUndefined();
    expect(invoke).toHaveBeenCalledWith("desktop_terminal_write", { sessionId: "session-agent-1-2", data: [120] });
    await bridge.dispose();
  });

  /**
   * Scenario: hold agent-1's `desktop_terminal_attach` unresolved and never
   * release it — the daemon accepted the attach and went silent. The guard
   * above then suppresses every later declaration for that agent, and the
   * replay that would lift the suppression is itself waiting on the invocation
   * that never settles, so the pane is dead for the life of the process.
   * Reconnect must genuinely re-arm it: `useDeckRuntime` memoizes the bridge on
   * `mode` and `reconnect()` calls `connect()` rather than disposing, so if
   * `connect()` does not clear the guard the user's only remedy silently does
   * nothing (PRD #745 M7).
   */
  it("re-arms an attach that never settled when the user reconnects", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const attach = holdableAttach();

    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();

    attach.hold("agent-1");
    const showing = bridge.setShownTerminals([on("agent-1")]);
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1"]));

    // Away and back while the daemon stays silent: suppressed, as designed.
    await bridge.setShownTerminals([]);
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    expect(attachedAgentIds()).toEqual(["agent-1"]);

    // The first invocation stays outstanding for the whole test — it is the
    // thing being recovered from. Re-pointing `hold` at an agent that is never
    // shown only says the NEXT attach is answered, as a daemon that came back
    // would answer it.
    attach.hold("agent-2");

    // What the Reconnect button does — no dispose, the same bridge instance.
    await bridge.connect();
    // …and what the UI does next: the snapshot handler re-declares the shown
    // set. A second attach names agent-1, so the pane can come back.
    listeners.get("desktop://snapshot")?.({ payload: fleetSnapshot() });
    await vi.waitFor(() => expect(attachedAgentIds()).toEqual(["agent-1", "agent-1"]));

    // The stalled invocation finally answers; its session belongs to a channel
    // the recovered attach has replaced, so it is detached rather than
    // installed. Released here only so the pending promise settles.
    attach.release();
    await Promise.allSettled([showing]);
    await bridge.dispose();
  });

  /**
   * Scenario: drive the bridge with no terminal listener installed — no
   * `subscribe` — so every delivered chunk is buffered in `pendingTerminal`
   * instead. Show an agent, evict it by showing none, show it again, and only
   * then subscribe. The drain must replay the LIVE session's scrollback alone:
   * `evictTerminal` clears every map keyed by agent id, which its own doc
   * comment claims and `pendingTerminal` used to be the exception to, and a
   * surviving entry replays a torn-down pane ahead of the one on screen.
   */
  it("drops the buffered terminal chunks of an evicted agent", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.connect();

    await bridge.setShownTerminals([on("agent-1")]);
    await settle();
    await bridge.setShownTerminals([]);
    await settle();
    await bridge.setShownTerminals([on("agent-1")]);
    await settle();

    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);

    const replays = output.mock.calls
      .map(([event]) => event)
      .filter((event) => event.agentId === "agent-1" && event.operation === "replace");
    expect(replays).toHaveLength(1);
    // The live generation, not the evicted one: agent-1's first attach was
    // generation 1 and its replacement generation 2.
    expect(replays[0].generation).toBe(2);
    await bridge.dispose();
  });
});

describe("webview zoom (PRD 744)", () => {
  beforeEach(() => {
    invoke.mockReset();
    window.localStorage.clear();
  });

  afterEach(() => vi.restoreAllMocks());

  it("applies a level through the app command, not the core webview permission", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (_command: string, args: Record<string, unknown>) => args.level);

    const bridge = new TauriDeckBridge();
    expect(await bridge.setZoom(1.5)).toBe(1.5);
    // `desktop_set_zoom` rather than `plugin:webview|set_webview_zoom`: the
    // core webview default permission set does NOT include
    // `allow-set-webview-zoom`, and widening the app's capability to reach a
    // call Rust can make itself would be more privilege for no gain.
    expect(invoke).toHaveBeenCalledWith("desktop_set_zoom", { level: 1.5 });
    await bridge.dispose();
  });

  it("snaps before it invokes, so an off-ladder level cannot reach the window", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (_command: string, args: Record<string, unknown>) => args.level);

    const bridge = new TauriDeckBridge();
    expect(await bridge.setZoom(1.3)).toBe(1.25);
    expect(await bridge.setZoom(40)).toBe(3);
    expect(await bridge.setZoom(Number.NaN)).toBe(1);
    expect(invoke).toHaveBeenCalledWith("desktop_set_zoom", { level: 1.25 });
    expect(invoke).toHaveBeenCalledWith("desktop_set_zoom", { level: 3 });
    expect(invoke).toHaveBeenCalledWith("desktop_set_zoom", { level: 1 });
    await bridge.dispose();
  });

  it("snaps the reply too, so a hostile or older host cannot report an off-ladder level", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async () => 12.5);

    const bridge = new TauriDeckBridge();
    expect(await bridge.setZoom(1.5)).toBe(3);
    await bridge.dispose();
  });

  // Structural, not a check: `FixtureDeckBridge` never imports
  // `@tauri-apps/api/core`, so a browser preview cannot reach a webview even by
  // mistake. `useZoom` also declines to bind the keys there, because a browser
  // has its own zoom.
  it("is a no-op in fixture mode and touches no Tauri handle", async () => {
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    expect(await bridge.setZoom(2)).toBe(2);
    expect(await bridge.setZoom(1.3)).toBe(1.25);
    expect(invoke).not.toHaveBeenCalled();
    await bridge.dispose();
  });
});

describe("desktop settings (PRD 803)", () => {
  beforeEach(() => {
    invoke.mockReset();
    window.localStorage.clear();
  });

  afterEach(() => vi.restoreAllMocks());

  it("reads and writes the Rust-owned document through the live bridge", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    const stored = { version: 1, appearance: { mode: "dark" as const }, zoom: { level: 1.25 } };
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings") return { settings: DEFAULT_DESKTOP_SETTINGS, path: "/home/dev/.config/dot-agent-deck/desktop.toml" };
      if (command === "desktop_set_settings") return stored;
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    // The read answers with the document AND where it lives, so the settings
    // surface can name the file without a second round trip (PRD #803 M3).
    // No `problem` key, because the document loaded — the Rust side omits it
    // rather than sending an empty string (issue #1072).
    expect(await bridge.getSettings()).toEqual({
      settings: DEFAULT_DESKTOP_SETTINGS,
      path: "/home/dev/.config/dot-agent-deck/desktop.toml",
      problem: undefined,
    });
    expect(invoke).toHaveBeenCalledWith("desktop_get_settings");

    expect(await bridge.saveSettings(stored)).toEqual(stored);
    expect(invoke).toHaveBeenCalledWith("desktop_set_settings", { settings: stored });
    // The document the edit was made against rides beside it, so the Rust side
    // writes only the edit (issue #828).
    const base = { ...stored, appearance: { mode: "light" as const } };
    await bridge.saveSettings(stored, base);
    expect(invoke).toHaveBeenLastCalledWith("desktop_set_settings", { settings: stored, base });
    await bridge.dispose();
  });

  /**
   * Issue #1072: the reason a document could not be read rides on the snapshot,
   * so the settings surface can explain a reset it would otherwise present as a
   * fresh install. Coerced like every other field — the normaliser builds its
   * result rather than copying its input, so a non-string is dropped rather than
   * handed to a render.
   */
  it("carries the unreadable-document reason, and drops one that is not a string", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    const problem = "The desktop settings file cannot be read: line 3, column 9 is not valid settings. This session is using default settings, and nothing will be saved over the file until it is fixed or removed.";
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings") {
        return { settings: DEFAULT_DESKTOP_SETTINGS, path: "/home/dev/.config/dot-agent-deck/desktop.toml", problem };
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    expect((await bridge.getSettings()).problem).toBe(problem);
    await bridge.dispose();

    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings") {
        return { settings: DEFAULT_DESKTOP_SETTINGS, problem: { line: 3 } };
      }
      return { ok: true };
    });
    const coerced = new TauriDeckBridge();
    expect((await coerced.getSettings()).problem).toBeUndefined();
    await coerced.dispose();
  });

  it("surfaces a failed settings read as well as a failed save, rather than fabricating a document", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings" || command === "desktop_set_settings") {
        throw new Error("could not write the desktop settings file: Permission denied");
      }
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    // Issue #845: this used to answer a failed READ with the defaults, which
    // say mode "system" — indistinguishable from a document that really says
    // "follow the OS". The caller could not tell "the user chose System" from
    // "we never found out", and since the stored choice is now applied to the
    // document root before the bundle runs, guessing wrong wipes a palette that
    // was read successfully seconds earlier. `useDesktopSettings` still lands on
    // the same defaults; it now knows they are a fallback.
    await expect(bridge.getSettings()).rejects.toThrow("Permission denied");
    await expect(bridge.saveSettings(DEFAULT_DESKTOP_SETTINGS)).rejects.toThrow("Permission denied");
    await bridge.dispose();
  });

  /**
   * Issue #1350's review: a save whose deck edits landed and whose
   * `desktop.toml` write did not rejects with `{ message, written }`. The
   * bridge turns that into a `PartialSettingsSaveError` carrying the
   * normalised on-disk settings; a plain string rejection passes untouched.
   */
  it("turns a partial settings save into a typed error carrying what is on disk", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    const { PartialSettingsSaveError } = await import("./settingsError");
    const onDisk = { ...DEFAULT_DESKTOP_SETTINGS, appearance: { mode: "light" } };
    let partial = true;
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_set_settings") {
        if (partial) throw { message: "The deck list changes were saved, but the other settings were not", written: onDisk };
        throw "disk full";
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    const rejection = await bridge.saveSettings(DEFAULT_DESKTOP_SETTINGS).catch((cause: unknown) => cause);
    expect(rejection).toBeInstanceOf(PartialSettingsSaveError);
    expect((rejection as InstanceType<typeof PartialSettingsSaveError>).message).toContain("deck list changes were saved");
    expect((rejection as InstanceType<typeof PartialSettingsSaveError>).written.appearance.mode).toBe("light");

    partial = false;
    await expect(bridge.saveSettings(DEFAULT_DESKTOP_SETTINGS)).rejects.toBe("disk full");
    await bridge.dispose();
  });

  /// Scenario: A rename sends the row this window saw, and a stale-row refusal carries the current disk list back to the window.
  it("passes the whole deck to rename and converts a partial refusal", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    const { PartialSettingsSaveError } = await import("./settingsError");
    const deck = { id: "deck0000000000aa", host: "build-box", port: 22, name: "build" };
    const disk = {
      ...DEFAULT_DESKTOP_SETTINGS,
      endpoints: { remote: [{ ...deck, host: "replacement-box" }], selection: deck.id },
    };
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_rename_deck") {
        throw { message: "That daemon changed since this window loaded it.", written: disk };
      }
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();

    const cause = await bridge.renameDeck(deck, "production").catch((error: unknown) => error);
    expect(invoke).toHaveBeenCalledWith("desktop_rename_deck", { deck, name: "production" });
    expect(cause).toBeInstanceOf(PartialSettingsSaveError);
    expect((cause as InstanceType<typeof PartialSettingsSaveError>).message).toBe("That daemon changed since this window loaded it.");
    expect((cause as InstanceType<typeof PartialSettingsSaveError>).written.endpoints?.remote).toEqual(disk.endpoints.remote);
    await bridge.dispose();
  });

  it("keeps fixture settings in unscoped localStorage and never invokes Tauri", async () => {
    const { createDeckBridge, DEFAULT_DESKTOP_SETTINGS, FIXTURE_SETTINGS_KEY, modeScopedKey } = await import("./bridge");
    const bridge = createDeckBridge("fixture");

    // No path: the browser preview has no filesystem, and the surface says so
    // rather than printing one for a file that does not exist.
    expect(await bridge.getSettings()).toEqual({ settings: DEFAULT_DESKTOP_SETTINGS, path: undefined });
    const light = { version: 1, appearance: { mode: "light" as const }, zoom: { level: 1 } };
    expect(await bridge.saveSettings(light)).toEqual(light);

    // A theme choice is global: the key must NOT carry the `.fixture`/`.live`
    // suffix every project-draft key does.
    expect(window.localStorage.getItem(FIXTURE_SETTINGS_KEY)).toBe(JSON.stringify(light));
    expect(FIXTURE_SETTINGS_KEY).not.toBe(modeScopedKey(FIXTURE_SETTINGS_KEY));
    expect(window.localStorage.getItem(modeScopedKey(FIXTURE_SETTINGS_KEY))).toBeNull();

    // The fixture preview can never reach the real desktop.toml: it holds no
    // Tauri handle at all.
    expect(invoke).not.toHaveBeenCalled();

    // A fresh bridge (a page reload) reads the choice back.
    expect(await createDeckBridge("fixture").getSettings()).toEqual({ settings: light, path: undefined });
    await bridge.dispose();
  });

  /// Scenario: The core stamps each settings reply with a revision. The bridge keeps it on the document for the load, a save and the deck-list event, and drops a deck-list event no newer than a save it already handled, so that older event never reaches the window.
  it("desktop/add-deck/006: carries the core's settings revision and drops an older deck-list event", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings") return { settings: DEFAULT_DESKTOP_SETTINGS, path: "/tmp/desktop.toml", revision: 3 };
      if (command === "desktop_set_settings") return { ...DEFAULT_DESKTOP_SETTINGS, appearance: { mode: "dark" }, revision: 5 };
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    expect((await bridge.getSettings()).settings.revision).toBe(3);
    expect((await bridge.saveSettings({ ...DEFAULT_DESKTOP_SETTINGS, appearance: { mode: "dark" } })).revision).toBe(5);

    const heard: unknown[] = [];
    await bridge.subscribeDeckList((settings) => heard.push(settings));
    const fire = listeners.get("desktop://deck-list-changed")!;
    fire({ payload: { ...DEFAULT_DESKTOP_SETTINGS, revision: 4 } });
    fire({ payload: { ...DEFAULT_DESKTOP_SETTINGS, appearance: { mode: "light" }, revision: 6 } });
    await vi.waitFor(() => expect(heard).toHaveLength(1));
    expect(heard[0]).toMatchObject({ appearance: { mode: "light" }, revision: 6 });
    await bridge.dispose();
  });

  /// Scenario: The first settings read is stamped after a deck-list event that has not been delivered yet. The window may not show that read (the user already edited), so the bridge still hands the older event on and leaves ordering it to the window.
  it("desktop/add-deck/006: a load does not make the bridge drop an event read before it", async () => {
    const { TauriDeckBridge, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_get_settings") return { settings: DEFAULT_DESKTOP_SETTINGS, path: "/tmp/desktop.toml", revision: 3 };
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    expect((await bridge.getSettings()).settings.revision).toBe(3);

    const heard: unknown[] = [];
    await bridge.subscribeDeckList((settings) => heard.push(settings));
    listeners.get("desktop://deck-list-changed")!({ payload: { ...DEFAULT_DESKTOP_SETTINGS, revision: 2 } });
    await vi.waitFor(() => expect(heard).toHaveLength(1));
    expect(heard[0]).toMatchObject({ revision: 2 });
    await bridge.dispose();
  });

  it("coerces an unreadable stored document back to defaults", async () => {
    const { createDeckBridge, DEFAULT_DESKTOP_SETTINGS, FIXTURE_SETTINGS_KEY, normalizeDesktopSettings } = await import("./bridge");
    window.localStorage.setItem(FIXTURE_SETTINGS_KEY, "{not json");
    expect((await createDeckBridge("fixture").getSettings()).settings).toEqual(DEFAULT_DESKTOP_SETTINGS);

    window.localStorage.setItem(FIXTURE_SETTINGS_KEY, JSON.stringify({ version: 9, appearance: { mode: "solarized" } }));
    expect((await createDeckBridge("fixture").getSettings()).settings).toEqual({ version: 9, appearance: { mode: "system" }, zoom: { level: 1 } });

    expect(normalizeDesktopSettings(undefined)).toEqual(DEFAULT_DESKTOP_SETTINGS);
    expect(normalizeDesktopSettings({ appearance: { mode: "dark" } })).toEqual({ version: 1, appearance: { mode: "dark" }, zoom: { level: 1 } });

    // PRD #744: an absent, corrupt or off-ladder zoom section all normalise the
    // same way, and none of them takes the appearance choice down with it —
    // which is the whole reason `clampZoom` snaps rather than rejects.
    for (const zoom of [undefined, null, "big", {}, { level: "1.5" }, { level: null }, { level: Number.NaN }]) {
      expect(normalizeDesktopSettings({ appearance: { mode: "dark" }, zoom })).toEqual({
        version: 1,
        appearance: { mode: "dark" },
        zoom: { level: 1 },
      });
    }
    expect(normalizeDesktopSettings({ zoom: { level: 1.3 } }).zoom.level).toBe(1.25);
    expect(normalizeDesktopSettings({ zoom: { level: 99 } }).zoom.level).toBe(3);
  });

  /**
   * PRD #741 M7 — the frontend half of
   * `a_client_that_cannot_render_endpoints_cannot_delete_them`, and the reason
   * it needs a test of its own: getting it wrong is **silent data loss**, not a
   * visible bug.
   *
   * `normalizeDesktopSettings` builds a fresh object with a fixed key set, so a
   * section it does not read is gone before any panel spreads the document, and
   * `desktop_set_settings` then merges the decoded struct over the file. If an
   * absent `[endpoints]` section normalised to `{ remote: [], selection:
   * "local" }`, changing the theme would write that empty table over every
   * remote deck the user had.
   *
   * So absence stays absence, and presence round-trips.
   */
  /// Scenario: A settings round trip keeps deck names, including a null legacy name, while preserving section absence.
  it("round-trips the endpoints section and never fabricates one", async () => {
    const { normalizeDesktopSettings } = await import("./bridge");

    // Absent in, absent out — across every shape a document can arrive in.
    for (const document of [{}, { appearance: { mode: "dark" } }, { endpoints: null }, { endpoints: "nonsense" }]) {
      expect(normalizeDesktopSettings(document).endpoints).toBeUndefined();
    }

    // Present in, present out, field for field.
    const stored = {
      appearance: { mode: "dark" },
      endpoints: {
        remote: [
          { host: "build-box", id: "deck0000000000aa", name: "build", port: 2222, user: "deploy", identity: "~/.ssh/id_ed25519", jump: "bastion", socket: "/run/user/1000/dot-agent-deck-attach.sock" },
          { host: "ci-box", id: "deck0000000000bb", name: null, port: 22 },
        ],
        selection: "deck0000000000aa",
      },
      zoom: { level: 1.25 },
    };
    expect(normalizeDesktopSettings(stored).endpoints).toEqual(stored.endpoints);

    // A save made from ANOTHER panel carries the section through untouched,
    // which is the actual failure mode: the theme row is what a user is most
    // likely to change, and it spreads the document this function produced.
    const loaded = normalizeDesktopSettings(stored);
    const afterAppearanceChange = { ...loaded, appearance: { mode: "light" as const } };
    expect(normalizeDesktopSettings(afterAppearanceChange).endpoints).toEqual(stored.endpoints);

    // A row missing what makes it a row is dropped rather than repaired: Rust
    // refuses the whole document over a row with no host or no id, and a
    // fabricated one would be a daemon the user never configured.
    const partial = normalizeDesktopSettings({
      endpoints: { remote: [{ host: "build-box" }, { id: "deck0000000000cc" }, { host: "ci-box", id: "deck0000000000dd" }], selection: "local" },
    });
    expect(partial.endpoints?.remote.map((row) => row.id)).toEqual(["deck0000000000dd"]);
    // And a row with no port reads as 22, the same default `RemoteEndpoint::DEFAULT_PORT`
    // fills a document with no `port` key from.
    expect(partial.endpoints?.remote[0].port).toBe(22);

    // An unrecognised selection token is written back UNCHANGED, so an older
    // build degrades to the local deck without destroying a newer build's
    // selection.
    expect(normalizeDesktopSettings({ endpoints: { remote: [], selection: "all" } }).endpoints?.selection).toBe("all");
    // And an empty or missing token reads as the reserved local word.
    expect(normalizeDesktopSettings({ endpoints: { remote: [] } }).endpoints?.selection).toBe("local");
  });
});

/**
 * Issue #827: the frontend half of PRD #803's rule that a secret goes in
 * neither `desktop.toml` nor `localStorage`.
 *
 * These are the RUNTIME proofs; the structural ones — that
 * `normalizeDesktopSettings` never spreads its input, that the DTOs carry only
 * the pinned fields, and that the `localStorage` key set cannot grow unnoticed
 * — live in `xtask/linkage-check/src/desktop_settings_secrets.rs`, because
 * `desktop-web` is advisory and a guard that can be merged past is not a
 * boundary. Read the two together: the structural half is what makes these
 * hard to defeat quietly, and these are what prove the behaviour a text scan
 * cannot.
 */
describe("the command stage's answer ceiling (PRD #802)", () => {
  /**
   * The ceiling is the one voice coordinate that is a number, and the only one
   * this side coerces rather than carrying through verbatim. The endpoint and
   * the model are carried as written because silently moving an endpoint sends
   * a user's audio somewhere they did not choose; a ceiling has no third party
   * to point at, and a value Rust would refuse costs the whole `[voice]`
   * section rather than the one field.
   */
  it("defaults to 4096, keeps a value inside the bounds, and folds one outside them", async () => {
    const { normalizeDesktopSettings, DEFAULT_TOKEN_CEILING, MIN_TOKEN_CEILING, MAX_TOKEN_CEILING } =
      await import("./bridge");

    const ceilingOf = (intent: unknown) =>
      normalizeDesktopSettings({ version: 1, voice: { intent } }).voice?.intent.max_tokens;

    // Absent, and the section-was-a-bare-token shape an older document wrote.
    expect(ceilingOf({ backend: "anthropic" })).toBe(DEFAULT_TOKEN_CEILING);
    expect(ceilingOf(undefined)).toBe(DEFAULT_TOKEN_CEILING);
    expect(DEFAULT_TOKEN_CEILING).toBe(4096);

    // Inside the bounds, including both ends of them.
    for (const kept of [MIN_TOKEN_CEILING, 256, 8192, MAX_TOKEN_CEILING]) {
      expect(ceilingOf({ backend: "openai_compatible", max_tokens: kept })).toBe(kept);
    }

    // Outside them, or not an integer at all — the shapes a hand-edited
    // document and a hostile webview payload can both produce. Each falls back
    // to the chosen backend's preset rather than propagating.
    for (const refused of [
      0,
      -1,
      MIN_TOKEN_CEILING - 1,
      MAX_TOKEN_CEILING + 1,
      4096.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      "4096",
      null,
      { valueOf: () => 4096 },
    ]) {
      expect(ceilingOf({ backend: "anthropic", max_tokens: refused })).toBe(DEFAULT_TOKEN_CEILING);
    }
  });

  /**
   * The panel writes a whole preset when the backend changes, so a preset that
   * did not carry a ceiling would write `undefined` into the document. Pinned
   * against Rust by `the_voice_presets_match_the_frontends_copy`.
   */
  it("carries the ceiling on every command preset and on none of the speech ones", async () => {
    const { VOICE_STAGE_PRESETS, VOICE_INTENT_BACKENDS, DEFAULT_TOKEN_CEILING } = await import("./bridge");
    for (const backend of VOICE_INTENT_BACKENDS) {
      expect(VOICE_STAGE_PRESETS.intent[backend].max_tokens).toBe(DEFAULT_TOKEN_CEILING);
    }
    for (const preset of Object.values(VOICE_STAGE_PRESETS.transcription)) {
      // A transcription is as long as the audio was, so a ceiling on it would
      // bound nothing the user chose — and Rust has no field to receive one.
      expect(preset).not.toHaveProperty("max_tokens");
    }
  });

  /**
   * Issue #1458: the speech language is carried when it is one this build
   * offers and folds to English otherwise, as Rust's `SpeechLanguage` folds
   * it — and a document written before the setting reads as English.
   */
  it("keeps an offered speech language and folds anything else to English", async () => {
    const { normalizeDesktopSettings } = await import("./bridge");
    const languageOf = (transcription: unknown) =>
      normalizeDesktopSettings({ version: 1, voice: { transcription } }).voice?.transcription.language;
    expect(languageOf({ backend: "remote", language: "sr" })).toBe("sr");
    expect(languageOf({ backend: "local", language: "auto" })).toBe("auto");
    expect(languageOf({ backend: "local" })).toBe("en");
    expect(languageOf({ backend: "local", language: "serbian" })).toBe("en");
    expect(languageOf({ backend: "local", language: 7 })).toBe("en");
    expect(languageOf("remote")).toBe("en");
  });
});

describe("desktop settings hold no credential (issue 827)", () => {
  /** Credential-shaped and unique, so finding it in any sink is unambiguous. */
  const SENTINEL = "sk-live-827-DO-NOT-STORE-e3b0c44298fc1c149afb";

  /** Every value in `localStorage`, under every key, as one string. */
  function allStoredValues(): string {
    const values: string[] = [];
    for (let i = 0; i < window.localStorage.length; i += 1) {
      const key = window.localStorage.key(i);
      if (key === null) continue;
      values.push(key, window.localStorage.getItem(key) ?? "");
    }
    return values.join("\n");
  }

  beforeEach(() => {
    invoke.mockReset();
    window.localStorage.clear();
  });

  afterEach(() => vi.restoreAllMocks());

  /**
   * The normaliser constructs its result, so a field nobody declared is
   * dropped rather than carried. Every placement below is one a credential
   * could actually arrive in — including under names the Rust naming tripwire
   * is blind to (`endpoint`, `value`), which is the gap #827 was opened about.
   */
  it("drops any field the DTO does not declare, wherever it sits", async () => {
    const { normalizeDesktopSettings, DEFAULT_DESKTOP_SETTINGS } = await import("./bridge");
    const payloads: unknown[] = [
      { apiKey: SENTINEL },
      { endpoint: SENTINEL },
      { value: SENTINEL },
      { authorization: `Bearer ${SENTINEL}` },
      { appearance: { mode: "dark", apiKey: SENTINEL } },
      { voice: { api_key: SENTINEL, endpoint: SENTINEL } },
      // PRD #802's provider work nested the two stages, which is a second
      // depth a credential-shaped key can arrive at and the normaliser has to
      // rebuild rather than spread.
      { voice: { transcription: { backend: "remote", api_key: SENTINEL, authorization: SENTINEL } } },
      { voice: { intent: { backend: "remote", key: SENTINEL, token: SENTINEL } } },
      { voice: { transcription: SENTINEL, intent: SENTINEL } },
      { zoom: { level: 1.25, token: SENTINEL } },
      // Issue #2075: the `[questions]` section is rebuilt field by field too.
      { questions: { notify: 7, token: SENTINEL } },
      // Issue #2663: the core's revision is a number or nothing.
      { revision: SENTINEL },
      { version: SENTINEL },
      { appearance: { mode: SENTINEL } },
      [SENTINEL],
      SENTINEL,
    ];
    for (const payload of payloads) {
      const normalized = normalizeDesktopSettings(payload);
      expect(JSON.stringify(normalized)).not.toContain(SENTINEL);
      // And the result is always a complete, valid document rather than a
      // partial one: dropping the unknown field must not drop the known ones.
      //
      // `endpoints` is in the key set with the value `undefined` (PRD #741 M7).
      // That is the shape "unspecified" has to take on this side — the key
      // cannot be omitted conditionally without a spread, and a spread is
      // exactly what the structural guard forbids here — and it is what Rust's
      // `Option<EndpointSettings>` reads as `None`, because `JSON.stringify`
      // drops an `undefined` value on the way to the bridge. The assertion
      // below pins that it carries no *value*.
      expect(Object.keys(normalized).sort()).toEqual(["appearance", "endpoints", "questions", "revision", "version", "voice", "zoom"]);
      expect(normalized.endpoints).toBeUndefined();
      expect(normalized.revision).toBeUndefined();
      expect(JSON.parse(JSON.stringify(normalized))).not.toHaveProperty("endpoints");
      // PRD #802 M4's `voice` takes the same shape for the same reason, and the
      // `{ voice: { api_key, endpoint } }` payload above is the one that
      // exercises the present case: a section that IS there is rebuilt field by
      // field from the closed token sets, so the credential-shaped keys inside
      // it are gone rather than carried. The sentinel assertion above is what
      // proves the value went; this pins the key set it was rebuilt to.
      if (normalized.voice) {
        expect(Object.keys(normalized.voice).sort()).toEqual(["activation", "intent", "labels", "read_aloud", "reading", "reading_notice", "speech", "transcription"]);
        expect(Object.keys(normalized.voice.read_aloud).sort()).toEqual(["model", "route", "voice"]);
        // Each stage is rebuilt to its own declared keys, so a key smuggled
        // one level down is gone with the rest. `endpoint` and `model` ARE
        // declared and are carried verbatim — deliberately, because coercing
        // an endpoint is how a user's own URL silently becomes somebody else's
        // service, and Rust refuses an invalid one at the document seam with a
        // diagnostic instead. Each stage declares a fourth of its own: the
        // command stage its answer ceiling, the speech stage its language,
        // which folds to a closed set of codes.
        expect(Object.keys(normalized.voice.transcription).sort())
          .toEqual(["backend", "endpoint", "language", "model"]);
        expect(Object.keys(normalized.voice.intent).sort())
          .toEqual(["backend", "endpoint", "max_tokens", "model"]);
      } else {
        expect(JSON.parse(JSON.stringify(normalized))).not.toHaveProperty("voice");
      }
    }
    // A wrongly-typed known field falls back rather than propagating, the same
    // way `AppearanceMode::from_str_lossy` does Rust-side.
    expect(normalizeDesktopSettings({ version: SENTINEL, appearance: { mode: SENTINEL } }))
      .toEqual(DEFAULT_DESKTOP_SETTINGS);
  });

  /**
   * The fixture bridge is the only bridge that writes settings to
   * `localStorage` at all, so it is the one place PRD #803's second clause can
   * be broken. A credential submitted through the settings surface reaches
   * storage nowhere — under the settings key or any other.
   */
  it("writes no credential to localStorage in fixture mode, under any key", async () => {
    const { createDeckBridge } = await import("./bridge");
    const bridge = createDeckBridge("fixture");
    await bridge.getSettings();

    const hostile = {
      version: 1,
      appearance: { mode: "dark" as const },
      zoom: { level: 1.25 },
      // A panel that spread its own state, which is the realistic mistake.
      apiKey: SENTINEL,
      voice: { api_key: SENTINEL, transcription: { backend: "remote", api_key: SENTINEL } },
    };
    const saved = await bridge.saveSettings(hostile as never);
    expect(JSON.stringify(saved)).not.toContain(SENTINEL);
    expect(allStoredValues()).not.toContain(SENTINEL);
    // The choice itself did survive — the drop is of the undeclared field, not
    // of the save.
    expect(saved.appearance.mode).toBe("dark");
    expect(allStoredValues()).toContain("dark");
    await bridge.dispose();
  });

  /**
   * The live bridge keeps settings in `desktop.toml` and touches
   * `localStorage` for them not at all, so the second clause holds there
   * structurally. Both directions are checked, because a normaliser is only a
   * boundary if it runs on the way in as well as the way out: a hostile or
   * newer host answering `desktop_get_settings` with a credential-bearing
   * document cannot get it into the app's state either.
   */
  it("keeps localStorage out of the live settings path in both directions", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
      if (command === "desktop_get_settings") {
        return {
          settings: { version: 1, appearance: { mode: "dark" }, zoom: { level: 1 }, apiKey: SENTINEL },
          path: "/home/dev/.config/dot-agent-deck/desktop.toml",
        };
      }
      if (command === "desktop_set_settings") return args.settings;
      return { ok: true };
    });

    const bridge = new TauriDeckBridge();
    const loaded = await bridge.getSettings();
    expect(JSON.stringify(loaded)).not.toContain(SENTINEL);

    const saved = await bridge.saveSettings({
      version: 1,
      appearance: { mode: "light" },
      zoom: { level: 1 },
      apiKey: SENTINEL,
    } as never);
    expect(JSON.stringify(saved)).not.toContain(SENTINEL);
    // Nothing at all reached storage: the live settings path has no
    // `localStorage` access to leak through.
    expect(window.localStorage.length).toBe(0);
    await bridge.dispose();
  });
});

/**
 * PRD #742 M4 — the bridge folds N decks instead of rendering whichever
 * arrived last.
 *
 * This is the frontend half of the guarantee M3 pinned in Rust. The crate now
 * runs one watcher per observed deck, each coalescing on its own 150 ms window,
 * so what reaches the webview under `Selection::All` is N snapshots per window
 * and NOT one merged one. A single-snapshot listener renders the last of them
 * and drops the rest — a flicker that looks like decks taking turns — and a
 * merge that keyed agents by the bare id would be worse than the flicker: agent
 * ids are per-daemon monotonic integers, so two decks both mint `"1"` and one
 * machine's fleet would silently absorb another's.
 *
 * Everything here is driven through the real `desktop://snapshot` listener, so
 * it exercises the same path a live daemon does rather than a test-only seam.
 */
describe("TauriDeckBridge across a fleet (PRD #742 M4/M5)", () => {
  const localDeck = "/tmp/deck-local.sock";
  const remoteDeck = "dev@build-box";
  /*
    The KEYS, separate from the labels above since PRD 742 M5. In live mode
    these are `EndpointIdentity::wire_id()` — an opaque `deck-<16 hex>` token —
    and the labels beside them are `Endpoint::describe()`, which is not unique.
  */
  const localId = "deck-00000000000010ca";
  const remoteId = "deck-000000000000e0e1";

  /**
   * One deck's snapshot as a watcher emits it. The agent ids are deliberately
   * IDENTICAL across decks, because that is what a daemon mints — per-daemon
   * monotonic integers from 1 — and a fixture that avoided the collision would
   * let a bare-id key pass this file.
   *
   * `fleet` is the observed set the crate stamps on every snapshot (M5),
   * selected deck first. It defaults to both decks; the membership test below
   * passes a shorter one, which is exactly how a departure reaches the webview.
   */
  function deckSnapshot(
    deckId: string,
    socketPath: string,
    deckKind: "local" | "remote",
    displayNames: string[],
    fleet: string[] = [localId, remoteId],
  ): DesktopSnapshotDto {
    return {
      connection: {
        status: "connected",
        deckId,
        socketPath,
        deckKind,
        clientProtocolVersion: 9,
        serverProtocolVersion: 9,
        clientBuildVersion: "0.1.0",
        daemonBuildVersion: "0.1.0",
        runningAgentCount: displayNames.length,
      },
      agents: displayNames.map((displayName, index) => ({
        id: String(index + 1),
        paneId: `pane-${index + 1}`,
        displayName,
        cwd: "/tmp/project",
        rows: 32,
        cols: 120,
        agentType: "codex",
        status: "working",
        toolCount: 0,
        tab: { kind: "dashboard" as const },
      })),
      protocolVersion: 9,
      source: "daemon",
      fleet,
    };
  }

  const local = deckSnapshot(localId, localDeck, "local", ["Local coder", "Local reviewer"]);
  const remote = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder"]);

  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
    invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "desktop_bootstrap") return local;
      if (command === "desktop_set_settings") return args?.settings;
      if (command === "desktop_get_settings") return { settings: { version: 1, appearance: { mode: "system" }, zoom: { level: 1 }, endpoints: { remote: [], selection: "local" } } };
      return { ok: true };
    });
  });

  afterEach(() => vi.restoreAllMocks());

  /*
    -------------------------------------------------------------------------
    PRD #742 M12 — a configured deck with no socket path.

    It gets no watcher, because there is no address to watch, so it emits no
    snapshot and the bridge would never hear of it. The crate states it on
    `unconfigured` instead, and the bridge builds its group from that.
    -------------------------------------------------------------------------
  */

  const halfwayId = "unconfigured-halfway";
  const halfwayReason = "Not configured yet — press Test connection in Settings.";

  /** The same two-deck bootstrap, plus the crate's statement about a third row. */
  function withUnconfigured(dto: DesktopSnapshotDto): DesktopSnapshotDto {
    return {
      ...dto,
      fleet: [...(dto.fleet ?? []), halfwayId],
      unconfigured: [{ deckId: halfwayId, label: "relay.example.com", reason: halfwayReason }],
    };
  }

  /**
   * Scenario: three configured decks, one of which has no socket path yet. The
   * fleet the bridge hands the app has THREE entries — the two that answered
   * and one for the row that cannot answer — and the third is disconnected,
   * agent-free and marked unconfigured, so the overview counts it in the
   * denominator and never in `decksUp`.
   *
   * Before this the third was absent from the fleet entirely: not in the
   * numerator, not in the denominator, and with no group on screen, so three
   * configured decks read as `2/2`.
   */
  it("puts a configured deck with no socket path in the fleet, after the daemons that answered", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withUnconfigured(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: withUnconfigured(remote) });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId, remoteId, halfwayId]);

    const halfway = fleet[2];
    expect(halfway.connection.status).toBe("disconnected");
    expect(halfway.connection.unconfigured).toBe(true);
    expect(halfway.connection.message).toBe(halfwayReason);
    expect(halfway.connection.socketPath).toBe("relay.example.com");
    expect(halfway.agents).toHaveLength(0);
  });

  /**
   * Scenario: the same row, after `Test connection` finds its socket path. The
   * crate stops listing it as unconfigured and starts a watcher for it, so the
   * next snapshot carries both facts — and the placeholder group must not
   * linger beside the real one the watcher now emits.
   *
   * The whole list is restated on every arrival for exactly this reason, so the
   * bridge replaces rather than merges.
   */
  it("drops the placeholder group once that daemon gains an address", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withUnconfigured(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    const seeded = await bridge.connect();
    expect(seeded.map((deck) => deck.connection.deckId)).toEqual([localId, halfwayId]);

    // The row now has an address: a real deck id, a watcher, and an empty
    // unconfigured list.
    const configured = deckSnapshot("deck-0000000000000f1e", "relay.example.com", "remote", ["Relay builder"], [localId, "deck-0000000000000f1e"]);
    listeners.get("desktop://snapshot")?.({ payload: { ...configured, unconfigured: [] } });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId, "deck-0000000000000f1e"]);
    expect(fleet.some((deck) => deck.connection.unconfigured)).toBe(false);
  });

  /*
    -------------------------------------------------------------------------
    PRD #742 M14 — a daemon that has not reported yet.

    It HAS a watcher, unlike M12's unaddressed row, and will emit — but not
    until a tunnel, a handshake and a `ListAgents` have happened, and
    `desktop_bootstrap` answers the resolved deck alone. So the fleet the app
    first rendered had one entry for two configured decks, and its own TOTAL
    climbed a few seconds later. The crate names every observed deck on
    `observed`; the bridge renders the ones it has not heard from.
    -------------------------------------------------------------------------
  */

  /** What the crate states about both decks, whichever of them emitted. */
  const observedBoth: ObservedDeckDto[] = [
    { deckId: localId, label: localDeck, deckKind: "local" },
    { deckId: remoteId, label: remoteDeck, deckKind: "remote" },
  ];

  /** The same snapshot, plus the crate's naming of the whole observed set. */
  function withObserved(dto: DesktopSnapshotDto): DesktopSnapshotDto {
    return { ...dto, observed: observedBoth };
  }

  /**
   * Scenario: two decks configured, and only the local one has answered — which
   * is every first frame, because the bootstrap answers the resolved deck and
   * nothing else. The fleet has TWO entries: the local deck's snapshot, and a
   * pending group for the remote one built from the crate's naming of it.
   *
   * Before this the fleet had one entry, so the header read `1/1` and then
   * `2/2` once the remote deck's watcher emitted — a denominator that changed
   * under the reader, with both readings looking like nothing was wrong.
   */
  it("renders a daemon that has not reported yet, so the fleet's total is right from the first frame", async () => {
    const { TauriDeckBridge, PENDING_DECK_MESSAGE } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withObserved(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    const seeded = await bridge.connect();

    expect(seeded.map((deck) => deck.connection.deckId)).toEqual([localId, remoteId]);
    const waiting = seeded[1];
    expect(waiting.connection.pending).toBe(true);
    // `loading`, never `disconnected`: nothing was asked of this daemon, so there
    // is no measurement to report.
    expect(waiting.connection.status).toBe("loading");
    expect(waiting.connection.socketPath).toBe(remoteDeck);
    expect(waiting.connection.deckKind).toBe("remote");
    expect(waiting.connection.message).toBe(PENDING_DECK_MESSAGE);
    expect(waiting.agents).toHaveLength(0);
    await bridge.dispose();
  });

  /**
   * Scenario: the same fleet, and the remote deck's watcher finally emits. The
   * pending group is replaced by that daemon's own snapshot — connected, with its
   * agents — and no placeholder lingers beside it.
   *
   * This is the whole reason pending is DERIVED per view rather than stored: a
   * deck stops being pending the instant its snapshot lands in the map, with
   * nothing to remember to delete.
   */
  it("replaces the pending group with the daemon's own snapshot when it reports", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withObserved(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    const seeded = await bridge.connect();
    expect(seeded[1].connection.pending, "there must be a pending group to replace").toBe(true);

    listeners.get("desktop://snapshot")?.({ payload: withObserved(remote) });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId, remoteId]);
    expect(fleet[1].connection.status).toBe("connected");
    expect(fleet[1].connection.pending).toBeUndefined();
    expect(fleet[1].agents).toHaveLength(1);
    expect(fleet.some((deck) => deck.connection.pending)).toBe(false);
    await bridge.dispose();
  });

  /**
   * Scenario: the same fleet, and the remote deck's watcher establishes nothing
   * — it emits a DISCONNECTED snapshot instead, which is what every failure
   * path in `snapshot_with` reaches.
   *
   * That is what bounds the pending state, and it is the half worth pinning:
   * pending must not be a terminal state a daemon can be stuck in. The group is
   * still degraded afterwards, but for a measured reason and with the
   * disconnected note's remedy rather than the pending one's silence.
   */
  it("turns a pending deck into a disconnected one when that is what its snapshot says", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withObserved(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    const seeded = await bridge.connect();
    expect(seeded[1].connection.pending).toBe(true);

    const unreachable: DesktopSnapshotDto = {
      ...withObserved(deckSnapshot(remoteId, remoteDeck, "remote", [])),
      connection: {
        status: "disconnected",
        deckId: remoteId,
        socketPath: remoteDeck,
        deckKind: "remote",
        error: "No daemon is listening on the configured socket.",
        clientProtocolVersion: 9,
        clientBuildVersion: "0.1.0",
      },
      agents: [],
    };
    listeners.get("desktop://snapshot")?.({ payload: unreachable });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId, remoteId]);
    expect(fleet[1].connection.status).toBe("disconnected");
    expect(fleet[1].connection.pending).toBeUndefined();
    expect(fleet[1].connection.message).toBe("No daemon is listening on the configured socket.");
    await bridge.dispose();
  });

  /**
   * Scenario: a daemon leaves the observed set. The crate restates both lists, so
   * the departed deck is gone from `observed` as well as from `fleet` — and the
   * bridge must not turn a daemon it has just pruned into a pending group, which
   * would put it straight back on screen under a friendlier name.
   */
  it("does not resurrect a departed deck as a pending one", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? withObserved(local) : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: withObserved(remote) });
    expect((onFleet.mock.calls.at(-1)?.[0] as DeckFleet)).toHaveLength(2);

    // The selection narrowed to the local deck: one member, one name.
    listeners.get("desktop://snapshot")?.({
      payload: { ...deckSnapshot(localId, localDeck, "local", ["Local coder", "Local reviewer"], [localId]), observed: [observedBoth[0]] },
    });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId]);
    expect(fleet.some((deck) => deck.connection.pending)).toBe(false);
    await bridge.dispose();
  });

  /**
   * A payload that says nothing about naming changes nothing, which is the same
   * reading `adoptUnconfigured` makes of an absent `unconfigured` and what keeps
   * every DTO literal in this file — none of which carries `observed` — free to
   * stay as it was.
   */
  it("invents no pending group when the payload names no observed decks", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    const seeded = await bridge.connect();

    expect(seeded.map((deck) => deck.connection.deckId)).toEqual([localId]);
    expect(seeded.some((deck) => deck.connection.pending)).toBe(false);
    await bridge.dispose();
  });

  it("holds both decks when two arrive in one window instead of rendering the last one", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();

    // Both decks emit inside one coalescing window, which is exactly what N
    // independent watchers produce and what the single-snapshot listener could
    // not represent.
    listeners.get("desktop://snapshot")?.({ payload: remote });
    listeners.get("desktop://snapshot")?.({ payload: local });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.socketPath)).toEqual([localDeck, remoteDeck]);
    expect(fleet[0].agents).toHaveLength(2);
    expect(fleet[1].agents).toHaveLength(1);
    await bridge.dispose();
  });

  /**
   * The property worth pinning above all the others: two decks' agents never
   * collapse under one `daemonId`. `daemonId` is derived from
   * `connection.deckId`, so a fold that took the identity from anywhere but the
   * arriving DTO would stamp every agent with the selected deck's key — the
   * #741 mislabel arriving through a different door, and one that looks
   * completely right on screen.
   */
  it("never collapses two decks' agents under one daemonId", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    const stamped = fleet.flatMap((deck) => deck.agents.map((agent) => ({ daemonId: agent.daemonId, id: agent.id })));

    // The ids DO collide — that is the fixture's job — and the composite keys
    // do not.
    expect(stamped.filter((agent) => agent.id === "1")).toHaveLength(2);
    expect(new Set(stamped.map((agent) => agent.daemonId))).toEqual(new Set([localId, remoteId]));
    expect(new Set(stamped.map((agent) => `${agent.daemonId} ${agent.id}`)).size).toBe(stamped.length);
    await bridge.dispose();
  });

  /**
   * The direct regression test for PRD 742 M5's defect, and the sibling of the
   * one above it: two decks that `Endpoint::describe()` renders IDENTICALLY are
   * still two groups with two `daemonId`s.
   *
   * This is not a contrived pair. Two `[[endpoints.remote]]` rows pointing at
   * one `user@host` with different `socket` values are two daemons on one
   * machine, which is precisely what the `socket` field exists for — and
   * `describe()` renders neither the socket path, the identity file nor the
   * jump host. While `daemonId` came from `connection.socketPath` the two
   * folded into ONE map entry, last writer won per emit, and the screen showed
   * one healthy deck. The composite `(daemonId, agentId)` key does not save it:
   * the key component is the collision.
   *
   * The `socketPath` equality is the premise rather than decoration — it is what
   * shows the pair really is indistinguishable to the label.
   */
  it("holds two decks that describe identically as two groups with two daemonIds", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const twinFleet = ["deck-000000000000a001", "deck-000000000000b002"];
    // One host, two daemons: same label, different remote socket path.
    const first = deckSnapshot(twinFleet[0], remoteDeck, "remote", ["Daemon one builder"], twinFleet);
    const second = deckSnapshot(twinFleet[1], remoteDeck, "remote", ["Daemon two builder"], twinFleet);
    expect(first.connection.socketPath).toBe(second.connection.socketPath);

    invoke.mockImplementation(async (command: string) => (command === "desktop_bootstrap" ? first : { ok: true }));
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: second });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet).toHaveLength(2);
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual(twinFleet);
    expect(fleet.map((deck) => deck.connection.socketPath)).toEqual([remoteDeck, remoteDeck]);

    // The agents are separable, which is the point of the whole key.
    const stamped = fleet.flatMap((deck) => deck.agents.map((agent) => ({ daemonId: agent.daemonId, id: agent.id })));
    expect(stamped.filter((agent) => agent.id === "1")).toHaveLength(2);
    expect(new Set(stamped.map((agent) => agent.daemonId))).toEqual(new Set(twinFleet));
    expect(new Set(stamped.map((agent) => `${agent.daemonId} ${agent.id}`)).size).toBe(stamped.length);
    await bridge.dispose();
  });

  /**
   * The other half of M5: a daemon that leaves the observed set leaves the screen
   * on the next snapshot from ANY deck, with no reconnect.
   *
   * That is what `DesktopSnapshotDto.fleet` buys over M4's reset. The crate
   * emits no "this daemon left" event — `apply_selection` ends the departed
   * deck's watcher, and for `All` -> `local` the resolved deck does not move so
   * it emits nothing at all — so M4 could only forget a daemon at `connect()`.
   * Here the departure arrives as a shorter `fleet` on the surviving deck's own
   * snapshot, and the bootstrap count proves no handshake was involved.
   */
  it("drops a daemon that left the observed set without a reconnect", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });
    expect((onFleet.mock.calls.at(-1)?.[0] as DeckFleet).map((deck) => deck.connection.deckId)).toEqual([localId, remoteId]);

    const bootstraps = () => invoke.mock.calls.filter(([command]) => command === "desktop_bootstrap").length;
    const before = bootstraps();

    // The surviving deck's next emit names a fleet of one. Nothing else happens.
    listeners.get("desktop://snapshot")?.({ payload: deckSnapshot(localId, localDeck, "local", ["Local coder", "Local reviewer"], [localId]) });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId]);
    expect(bootstraps()).toBe(before);
    await bridge.dispose();
  });

  /**
   * Issue #1994: one deck's Reconnect names that deck to the crate and folds
   * its answer into the fleet. `connect()` would have cleared the fleet and
   * re-learnt it from the SELECTED deck's bootstrap, so the local deck would
   * have dropped off the screen and the remote deck would not have been asked
   * anything at all.
   */
  /** Scenario: Reconnecting one deck asks the crate for that deck alone and keeps every other deck in the fleet. */
  it("reconnects one deck by id and keeps the rest of the fleet", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });
    const bootstraps = () => invoke.mock.calls.filter(([command]) => command === "desktop_bootstrap").length;
    const before = bootstraps();
    const reconnected = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder", "Remote tester"]);
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_reconnect_deck") return reconnected;
      if (command === "desktop_bootstrap") return local;
      return { ok: true };
    });

    const fleet = await bridge.reconnectDeck(remoteId);

    expect(invoke).toHaveBeenCalledWith("desktop_reconnect_deck", { deckId: remoteId });
    expect(bootstraps()).toBe(before);
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId, remoteId]);
    expect(fleet[0].agents.map((agent) => agent.displayName)).toEqual(["Local coder", "Local reviewer"]);
    expect(fleet[1].agents.map((agent) => agent.displayName)).toEqual(["Remote builder", "Remote tester"]);
    await bridge.dispose();
  });

  /** Scenario: While one deck's reconnect is out, its watcher folds a newer snapshot of it; the reconnect's older answer then arrives and does not roll the deck back (PR #2322 review). */
  it("does not fold a reconnect's answer over a newer snapshot of the deck", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });
    const older = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder"]);
    const newer = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder", "Remote tester", "Remote reviewer"]);
    let answer: ((dto: DesktopSnapshotDto) => void) | undefined;
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_reconnect_deck") return new Promise<DesktopSnapshotDto>((resolve) => { answer = resolve; });
      return { ok: true };
    });

    const reconnecting = bridge.reconnectDeck(remoteId);
    await vi.waitFor(() => expect(answer).toBeDefined());
    listeners.get("desktop://snapshot")?.({ payload: newer });
    answer?.(older);
    const fleet = await reconnecting;

    expect(fleet.find((deck) => deck.connection.deckId === remoteId)?.agents.map((agent) => agent.displayName)).toEqual(["Remote builder", "Remote tester", "Remote reviewer"]);
    await bridge.dispose();
  });

  /** Scenario: A deck's reconnect is refused after its watcher has reported the deck connected: the reconnect answers the fleet, with the deck as its watcher reported it, instead of failing (PR #2322 review). */
  it("answers a refused reconnect with the deck its watcher reported meanwhile", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    let refuse: ((cause: unknown) => void) | undefined;
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_reconnect_deck") return new Promise((_resolve, reject) => { refuse = reject; });
      return { ok: true };
    });

    const reconnecting = bridge.reconnectDeck(remoteId);
    await vi.waitFor(() => expect(refuse).toBeDefined());
    listeners.get("desktop://snapshot")?.({ payload: remote });
    refuse?.(new Error("the fleet changed while this operation was in flight"));
    const fleet = await reconnecting;

    expect(fleet.find((deck) => deck.connection.deckId === remoteId)?.connection.status).toBe("connected");
    await bridge.dispose();
  });

  /** Scenario: A deck's reconnect is refused and nothing arrived for the deck meanwhile: the refusal reaches the caller. */
  it("passes a refused reconnect on when nothing arrived for the deck", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_reconnect_deck") throw new Error("that daemon is not one this app is observing");
      return { ok: true };
    });

    await expect(bridge.reconnectDeck(remoteId)).rejects.toThrow("not one this app is observing");
    await bridge.dispose();
  });

  /**
   * A departing deck's own last emit does not reinstate it.
   *
   * The watcher for a daemon being torn down can still land one snapshot after
   * the crate has dropped it from the observed set, and that snapshot's `fleet`
   * — read fresh from the applied document — no longer names its own deck. A
   * fold that pruned BEFORE upserting would delete the entry and then put it
   * straight back, which is a departure that never takes effect until some
   * other deck happens to emit.
   */
  it("does not reinstate a daemon whose own last snapshot says it has left", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });

    listeners.get("desktop://snapshot")?.({ payload: deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder"], [localId]) });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId]);
    await bridge.dispose();
  });

  it("carries each deck's own transcripts forward and never grafts one deck's onto another's same-id agent", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });
    // A second arrival for each deck: the fold must reuse THAT deck's previous
    // snapshot, which is what carries its transcripts.
    listeners.get("desktop://snapshot")?.({ payload: local });
    listeners.get("desktop://snapshot")?.({ payload: remote });

    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet[0].agents.map((agent) => agent.displayName)).toEqual(["Local coder", "Local reviewer"]);
    expect(fleet[1].agents.map((agent) => agent.displayName)).toEqual(["Remote builder"]);
    await bridge.dispose();
  });

  /**
   * `saveSettings` re-establishes exactly when `[endpoints]` moved, and never
   * for an appearance save that sent the same document.
   *
   * M4 needed this for correctness: nothing on the wire said a daemon had left,
   * so a re-handshake was the only way to learn it. M5 put membership on every
   * snapshot (see the two tests below), which leaves this buying PROMPTNESS —
   * the self-correction is otherwise bounded by the crate's five-second
   * reconcile timer, and five seconds of a daemon the user just removed still
   * sitting on their overview reads as the app ignoring them. The gate is the
   * half that has to keep holding either way: a theme save must cost no
   * handshake.
   */
  it("re-establishes the fleet when a settings save changed the endpoints, and not when it changed the theme", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    await bridge.getSettings();
    await bridge.connect();
    listeners.get("desktop://snapshot")?.({ payload: remote });
    expect(onFleet.mock.calls.at(-1)?.[0] as DeckFleet).toHaveLength(2);

    const bootstraps = () => invoke.mock.calls.filter(([command]) => command === "desktop_bootstrap").length;
    const before = bootstraps();

    // A theme save sends the whole document too, and must cost nothing.
    await bridge.saveSettings({ version: 1, appearance: { mode: "dark" }, zoom: { level: 1 }, endpoints: { remote: [], selection: "local" } });
    expect(bootstraps()).toBe(before);
    expect(onFleet.mock.calls.at(-1)?.[0] as DeckFleet).toHaveLength(2);

    // Selecting a different fleet drops the departed deck from the screen
    // rather than leaving a frozen group behind.
    await bridge.saveSettings({ version: 1, appearance: { mode: "dark" }, zoom: { level: 1 }, endpoints: { remote: [], selection: "all" } });
    expect(bootstraps()).toBe(before + 1);
    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.map((deck) => deck.connection.deckId)).toEqual([localId]);
    await bridge.dispose();
  });

  /**
   * Hook events feed the selected deck's evidence and hand-offs, which are
   * single-deck by DECISION 1. M3 stamped every
   * `desktop://daemon-event` with the daemon it came from precisely so this
   * reader could tell them apart: agent ids collide across decks, so an
   * unfiltered event would resolve to whichever machine's agent happened to
   * share the id.
   *
   * M5 moved the stamp from the label to the KEY, on both sides at once — the
   * crate stamps `deck_wire_id` and this filter compares `connection.deckId`.
   * A stamp left on `describe()` would have gone on answering "yes, this is the
   * deck you are on" for a second daemon on the same host.
   */
  /// Scenario: Inbox broadcasts reach only their selected deck's rail; unstamped local broadcasts remain accepted.
  it("drops a daemon event stamped with a daemon the screen is not on, and keeps an unstamped one", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    onFleet(await bridge.connect());

    const event = (deck?: string) => ({
      ...(deck === undefined ? {} : { deck }),
      kind: "inbox", state: "queued", pane_id: "reviewer",
      message_id: deck === localId ? "m-k3xzq2ab-0000000000000001" : deck === undefined ? "m-k3xzq2ab-0000000000000002" : "m-k3xzq2ab-0000000000000003",
      subject: "Review fixture", from_label: "the orchestrator",
    });

    const calls = () => onFleet.mock.calls.length;
    const beforeForeign = calls();
    listeners.get("desktop://daemon-event")?.({ payload: event(remoteId) });
    expect(calls()).toBe(beforeForeign);

    listeners.get("desktop://daemon-event")?.({ payload: event(localId) });
    listeners.get("desktop://daemon-event")?.({ payload: event() });
    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    // Newest first, and the foreign deck's is absent from both ends of it.
    expect(fleet[0].handoffs.map((edge) => edge.id)).toEqual(["m-k3xzq2ab-0000000000000002", "m-k3xzq2ab-0000000000000001"]);
    await bridge.dispose();
  });

  /** An inbox event as the crate stamps it, PRD 742 M3 / inbox S13. */
  function hookEvent(deck: string, session: string) {
    return {
      deck,
      kind: "inbox", state: "queued", pane_id: "reviewer",
      message_id: session, subject: "Review fixture", from_label: "the orchestrator",
    };
  }

  /**
   * **PRD 742 M8's F4.** Scenario: hook events are recorded while the local deck
   * is selected, and the user then switches to the remote deck. The remote
   * deck's snapshot must arrive with an EMPTY evidence drawer and handoff rail —
   * those entries are the local machine's, carrying its agent ids, roles and
   * pane ids — and the local deck must keep them.
   *
   * The ring was process-global and `foldSnapshot` handed it to whichever deck
   * was currently selected, so `build-box`'s first snapshot was mapped carrying
   * every event the local deck had produced: one machine's hook history under
   * another machine's name. `isSelectedDeckEvent` — the filter M3/M5 added
   * precisely to stop this — stops LIVE events crossing and does nothing about a
   * ring that survives the switch, so a reader who saw the filter would
   * reasonably conclude the drawer was deck-clean.
   *
   * **Pre-existing rather than introduced by the fleet** (`4a7ae532` passed the
   * same global ring, and nothing cleared it on a selection change either) — in
   * scope because the fleet is what makes it easy to meet, and because a partial
   * guarantee that reads as a total one is worse than neither.
   *
   * **What this proves:** the whole fix, at the level the user sees it. The
   * switch is driven the way the app drives it — the remote deck's own snapshot
   * arriving with itself at the head of `fleet` — and every assertion is on the
   * mapped `DeckFleet` the screen renders.
   *
   * **What it does not prove:** that the drawer's React component renders what
   * it is handed; that is `AgentOverview`/`App`'s business and is not what moved.
   */
  /// Scenario: Inbox rail history stays with its deck when the selected deck changes and is restored when the user switches back.
  it("does not carry one deck's hook history onto another deck's screen", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    onFleet(await bridge.connect());
    listeners.get("desktop://snapshot")?.({ payload: remote });

    // Two hook events while the local deck is the one on screen.
    listeners.get("desktop://daemon-event")?.({ payload: hookEvent(localId, "m-k3xzq2ab-0000000000000001") });
    listeners.get("desktop://daemon-event")?.({ payload: hookEvent(localId, "m-k3xzq2ab-0000000000000002") });
    let fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet[0].connection.deckId).toBe(localId);
    expect(fleet[0].handoffs).toHaveLength(2);
    expect(fleet[0].evidence).toHaveLength(2);

    // The user picks the remote deck. Its watcher's next snapshot leads the
    // fleet with itself, which is how the selection reaches this side.
    const remoteSelected = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder"], [remoteId, localId]);
    listeners.get("desktop://snapshot")?.({ payload: remoteSelected });
    fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    const onRemote = fleet.find((deck) => deck.connection.deckId === remoteId);
    expect(onRemote?.handoffs).toEqual([]);
    expect(onRemote?.evidence).toEqual([]);
    // And the local deck's own history is still the local deck's.
    expect(fleet.find((deck) => deck.connection.deckId === localId)?.handoffs).toHaveLength(2);

    // A hook event from the daemon now on screen belongs to it alone.
    listeners.get("desktop://daemon-event")?.({ payload: hookEvent(remoteId, "m-k3xzq2ab-0000000000000003") });
    fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.find((deck) => deck.connection.deckId === remoteId)?.handoffs.map((edge) => edge.id))
      .toEqual(["m-k3xzq2ab-0000000000000003"]);
    expect(fleet.find((deck) => deck.connection.deckId === localId)?.handoffs.map((edge) => edge.id))
      .toEqual(["m-k3xzq2ab-0000000000000002", "m-k3xzq2ab-0000000000000001"]);

    // Switching back restores the local deck's drawer rather than showing the
    // remote deck's, and rather than showing nothing.
    listeners.get("desktop://snapshot")?.({ payload: local });
    fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet[0].connection.deckId).toBe(localId);
    expect(fleet[0].handoffs.map((edge) => edge.id)).toEqual(["m-k3xzq2ab-0000000000000002", "m-k3xzq2ab-0000000000000001"]);
    await bridge.dispose();
  });

  /// Scenario: inbox/status/034 — While the local deck is on screen, the remote deck's daemon reports that it holds the doorbell for its agent, then that it no longer does. The remote agent's hold follows both without a snapshot, so the agent dashboard's attention counts it; the local agent with the same id is untouched, and the local deck's evidence records nothing from the remote deck.
  it("folds another connected deck's wake update into that deck alone", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const withInbox = (dto: DesktopSnapshotDto): DesktopSnapshotDto => ({
      ...dto,
      agents: dto.agents.map((agent) => ({ ...agent, inbox: { queued: 1, fetched: 0, undeliverable: 0, wake: "doorbell" } })),
    });
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return withInbox(local);
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    onFleet(await bridge.connect());
    listeners.get("desktop://snapshot")?.({ payload: withInbox(remote) });
    const wake = (hold?: string) => listeners.get("desktop://daemon-event")?.({ payload: {
      deck: remoteId, kind: "inbox", pane_id: "pane-1", agent_id: "1", message_id: "m-k3xzq2ab-0000000000000009",
      state: "queued", wake_update: true, wake_stalled: true, ...(hold ? { wake_hold: hold } : {}),
    } });
    const agentOn = (deckId: string) =>
      (onFleet.mock.calls.at(-1)?.[0] as DeckFleet).find((deck) => deck.connection.deckId === deckId)?.agents[0];

    wake("possible_draft");
    expect(agentOn(remoteId)?.inbox?.wakeHold).toBe("possible_draft");
    expect(agentOn(remoteId)?.inbox?.wakeStalled).toBe(true);
    expect(agentOn(localId)?.inbox?.wakeHold).toBeUndefined();
    const fleet = onFleet.mock.calls.at(-1)?.[0] as DeckFleet;
    expect(fleet.find((deck) => deck.connection.deckId === localId)?.evidence).toEqual([]);

    wake();
    expect(agentOn(remoteId)?.inbox?.wakeHold).toBeUndefined();
    await bridge.dispose();
  });

  /**
   * The reconnect-shaped half of the same finding. Scenario: hook events are
   * recorded on the local deck, the stored selection then names the remote deck,
   * and the user presses Reconnect. `connect()` clears `fleet` and did NOT clear
   * the ring, so the bootstrap snapshot — a fresh statement of the whole world —
   * came back carrying the previous deck's hook history.
   *
   * **What this proves:** that `connect()` points the ring at the daemon it is
   * bootstrapping before it maps that daemon's snapshot.
   */
  /// Scenario: Reconnecting to another deck starts with that deck's history instead of copying the previous deck's inbox rail.
  it("does not hand a reconnect's deck the previous deck's hook history", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const onFleet = vi.fn();
    await bridge.subscribe(onFleet, vi.fn());
    onFleet(await bridge.connect());
    listeners.get("desktop://daemon-event")?.({ payload: hookEvent(localId, "m-k3xzq2ab-0000000000000001") });
    expect((onFleet.mock.calls.at(-1)?.[0] as DeckFleet)[0].handoffs).toHaveLength(1);

    const remoteSelected = deckSnapshot(remoteId, remoteDeck, "remote", ["Remote builder"], [remoteId]);
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return remoteSelected;
      return { ok: true };
    });

    const reconnected = await bridge.connect();
    expect(reconnected.map((deck) => deck.connection.deckId)).toEqual([remoteId]);
    expect(reconnected[0].handoffs).toEqual([]);
    expect(reconnected[0].evidence).toEqual([]);
    await bridge.dispose();
  });
});

/// Scenario: The daemon's restart lines for an agent taken back after DOT Deck restarted reach the agent as they came, at most two non-empty lines; anything that is not a list of strings, from a daemon that sends none or a malformed one, gives the agent none.
describe("restartLinesFromDto", () => {
  it("substrate/restart: keeps the daemon's restart lines and drops what is not one", async () => {
    const { restartLinesFromDto } = await import("./bridge");
    const lines = ["DOT Deck restarted: earlier output is gone; check your last input arrived.", "May not have arrived, not sent again: m-oj4hazfz-5d1c2e7a90b34f61"];
    expect(restartLinesFromDto(lines)).toEqual({ restartLines: lines });
    expect(restartLinesFromDto([...lines, "a third"])).toEqual({ restartLines: lines });
    expect(restartLinesFromDto([" ", 7, lines[0]])).toEqual({ restartLines: [lines[0]] });
    for (const absent of [undefined, null, "DOT Deck restarted", {}, []]) {
      expect(restartLinesFromDto(absent)).toEqual({});
    }
  });
});
