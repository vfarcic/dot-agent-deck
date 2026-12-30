import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopSnapshotDto } from "./bridge";
import type { AgentTarget } from "../types";
import type { BriefMethods } from "../test/briefView";

/*
 * PRD #1666 part 2 (G-fix6) — the bridge's terminal caches are keyed by the
 * agent AND the incarnation it was listed with. A restarted deck reuses agent
 * ids, so a session attached for one daemon process must never be handed to a
 * target from another: not by the shown declaration, not by input, not by a
 * resize, and not by an attach that settles after the target moved on.
 */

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

const DECK = "deck-000000000000dec1";
const GONE = "that agent is gone (the deck restarted)";

const snapshot: DesktopSnapshotDto = {
  connection: {
    status: "connected",
    deckId: DECK,
    socketPath: "/tmp/deck.sock",
    deckKind: "local",
    clientProtocolVersion: 6,
    serverProtocolVersion: 6,
    clientBuildVersion: "0.1.0",
    daemonBuildVersion: "0.1.0",
    runningAgentCount: 1,
  },
  agents: [{ id: "agent-1", paneId: "pane-1", displayName: "Builder", cwd: "/tmp/project", rows: 32, cols: 120, agentType: "codex", status: "working", toolCount: 0, tab: { kind: "dashboard" }, incarnation: "process-b" }],
  protocolVersion: 6,
  source: "daemon",
};

type Bridge = InstanceType<typeof import("./bridge")["TauriDeckBridge"]>;

const as = (incarnation: string): AgentTarget => ({ deckId: DECK, agentId: "agent-1", incarnation });
const A = as("process-a");
const B = as("process-b");

describe("desktop/fleet-view/061: Brief carries the listed daemon process (F1)", () => {
  beforeEach(() => { invoke.mockReset(); });

  /// Scenario: a card listed process A, while bootstrap now lists the same pane and agent on process B. Reading, opening and forcing that card's Brief all send A's captured incarnation through native IPC, never the freshly observed B.
  it("keeps the expected incarnation last on Brief reads, opening requests and Refresh", async () => {
    invoke.mockImplementation(async (command: string) => command === "desktop_bootstrap" ? snapshot : command === "get_brief" ? {
      dispatcherPaneId: "pane-1", agentId: "agent-1", name: "Builder", status: "idle", incarnation: "process-a", view: null, checkedRefs: {}, askedAt: null, notAnswering: false, deliveries: [],
    } : { asked: true, askedAt: "2026-12-26T10:00:00Z" });
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.connect();
    const brief = bridge as unknown as BriefMethods;
    await brief.getBrief("pane-1", "agent-1", DECK, "process-a");
    await brief.requestBrief("pane-1", "agent-1", false, DECK, "process-a");
    await brief.requestBrief("pane-1", "agent-1", true, DECK, "process-a");
    expect(calls("get_brief")).toEqual([["get_brief", { deckId: DECK, paneId: "pane-1", agentId: "agent-1", incarnation: "process-a" }]]);
    expect(calls("request_brief")).toEqual([false, true].map((force) => ["request_brief", { deckId: DECK, paneId: "pane-1", agentId: "agent-1", force, incarnation: "process-a" }]));
    await bridge.dispose();
  });

  /// Scenario: the selected card has no daemon identity. Its read and compose request carry an explicit unknown incarnation to native admission and surface the same refusal as other agent-directed actions; the backend receives no guessed successor identity.
  it("does not invent an incarnation for an unidentified Brief target", async () => {
    const { TauriDeckBridge, AGENT_IDENTITY_UNKNOWN } = await import("./bridge");
    invoke.mockRejectedValue(new Error(AGENT_IDENTITY_UNKNOWN));
    const bridge = new TauriDeckBridge();
    const brief = bridge as unknown as BriefMethods;
    await expect(brief.getBrief("pane-1", "agent-1", DECK, undefined)).rejects.toThrow(AGENT_IDENTITY_UNKNOWN);
    await expect(brief.requestBrief("pane-1", "agent-1", false, DECK, undefined)).rejects.toThrow(AGENT_IDENTITY_UNKNOWN);
    expect(calls("get_brief")).toEqual([["get_brief", { deckId: DECK, paneId: "pane-1", agentId: "agent-1", incarnation: null }]]);
    expect(calls("request_brief")).toEqual([["request_brief", { deckId: DECK, paneId: "pane-1", agentId: "agent-1", force: false, incarnation: null }]]);
    await bridge.dispose();
  });
});

describe("desktop/config-gen/001: the config-generation bridge", () => {
  beforeEach(() => { invoke.mockReset(); });
  /** Scenario: Generate config for an agent on a named deck. The bridge invokes the dedicated command with that deck, pane, agent and captured incarnation and returns each daemon outcome verbatim. */
  it.each(["sent", "unsupported", "failed"])("keeps the agent binding and the %s outcome", async (outcome) => {
    const { TauriDeckBridge } = await import("./bridge");
    const reply = { outcome, message: "the backend's shared sentence", ...(outcome === "sent" ? { messageId: "m-config" } : {}) };
    invoke.mockResolvedValue(reply);
    const bridge = new TauriDeckBridge();
    const answer = await bridge.generateConfig(DECK, "agent-1", "pane-1", "process-a");
    expect(invoke).toHaveBeenCalledExactlyOnceWith("desktop_generate_config", {
      deckId: DECK, agentId: "agent-1", paneId: "pane-1", incarnation: "process-a",
    });
    expect(answer).toEqual(reply);
  });
});

/** The backend's half: an attach bound to the old process is refused with the gone sentence; the successor's is accepted. */
function backend(attachA?: () => Promise<unknown>) {
  invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === "desktop_bootstrap" || command === "desktop_reconnect_deck") return snapshot;
    if (command === "desktop_terminal_attach") {
      if (args?.incarnation === "process-a") {
        if (attachA) return attachA();
        throw new Error(GONE);
      }
      return { sessionId: "session-b", agentId: "agent-1", generation: 2, reused: false };
    }
    return { ok: true };
  });
}

const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command);

describe("TauriDeckBridge terminal caches carry the incarnation (G-fix6)", () => {
  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
    backend();
  });

  afterEach(() => vi.restoreAllMocks());

  /** Scenario: the successor's session is installed for agent-1, then a stale card of the old process declares the same agent. The bridge attaches for the old process (which the backend refuses) instead of handing it the successor's session, and its input rejects without writing; the successor's own input, the control, reaches its session. */
  it("never hands a stale target the successor's installed session", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const output = vi.fn();
    await bridge.subscribe(vi.fn(), output);
    await bridge.connect();
    await bridge.setShownTerminals([B]);
    // Control: the same incarnation reuses the installed session — no second attach.
    await bridge.setShownTerminals([B]);
    expect(calls("desktop_terminal_attach")).toHaveLength(1);
    await bridge.sendTerminalInput(B, "successor-input");
    expect(calls("desktop_terminal_write")).toEqual([["desktop_terminal_write", { sessionId: "session-b", data: Array.from(new TextEncoder().encode("successor-input")) }]]);
    // A stale card's keystrokes, with the successor's session installed under the same pair, select no session.
    await expect(bridge.sendTerminalInput(A, "stale-before-declare")).rejects.toThrow("Terminal for agent-1 is not attached.");
    expect(calls("desktop_terminal_write"), "a stale card's input must not select the successor's session").toHaveLength(1);

    await bridge.setShownTerminals([A]);
    expect(calls("desktop_terminal_attach").map(([, args]) => (args as { incarnation: unknown }).incarnation), "the stale target must be attached for its own process, not given the successor's session").toEqual(["process-b", "process-a"]);
    await expect(bridge.sendTerminalInput(A, "stale-input")).rejects.toThrow("Terminal for agent-1 is not attached.");
    expect(calls("desktop_terminal_write"), "nothing typed into the stale card may reach the successor").toHaveLength(1);
    expect(JSON.stringify(output.mock.calls)).toContain(GONE);
    await bridge.dispose();
  });

  /** Scenario: a pane is typed into while its attach is still in flight, as on a deck where each attach is an ssh login. The keys wait for the session and reach it in the order typed, ahead of keys typed afterwards. */
  it("holds input typed during an attach and writes it in order once the session is installed", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    let settle!: (value: unknown) => void;
    backend(() => new Promise((resolve) => { settle = resolve; }));
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const shown = bridge.setShownTerminals([A]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(1));
    const typed = ["l", "s"].map((data) => bridge.sendTerminalInput(A, data));
    expect(calls("desktop_terminal_write")).toHaveLength(0);
    settle({ sessionId: "session-a", agentId: "agent-1", generation: 1, reused: false });
    await shown;
    typed.push(bridge.sendTerminalInput(A, "\r"));
    await Promise.all(typed);
    const written = calls("desktop_terminal_write").map(([, args]) => args as { sessionId: string; data: number[] });
    expect(written.map(({ data }) => String.fromCharCode(...data)).join("")).toBe("ls\r");
    expect(new Set(written.map(({ sessionId }) => sessionId))).toEqual(new Set(["session-a"]));
    await bridge.dispose();
  });

  /** Scenario: a pane is typed into while its attach is in flight, and the attach then fails. The keys are refused as not attached and nothing is written. */
  it("refuses input typed during an attach that fails", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    let fail!: (cause: unknown) => void;
    backend(() => new Promise((_, reject) => { fail = reject; }));
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const shown = bridge.setShownTerminals([A]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(1));
    const typed = expect(bridge.sendTerminalInput(A, "x")).rejects.toThrow("Terminal for agent-1 is not attached.");
    fail("the connection ended");
    await shown;
    await typed;
    expect(calls("desktop_terminal_write")).toHaveLength(0);
    await bridge.dispose();
  });

  /** Scenario: keys are typed into a pane whose attach never answers, and then the pane is closed, the deck is reconnected, the whole app is reconnected, the deck's daemon is stopped, or the app shuts down. Each time the keys are refused instead of waiting for ever, and nothing is written. */
  it.each([
    ["closing the pane", (bridge: Bridge) => bridge.setShownTerminals([])],
    ["reconnecting the deck", (bridge: Bridge) => bridge.reconnectDeck(DECK)],
    ["reconnecting", (bridge: Bridge) => bridge.connect()],
    ["stopping the daemon", (bridge: Bridge) => bridge.runAction({ type: "stop_daemon", deckId: DECK, force: false })],
    ["disposing", (bridge: Bridge) => bridge.dispose()],
  ])("refuses input that waits for an attach that never answers: %s", async (_, end) => {
    const { TauriDeckBridge } = await import("./bridge");
    backend(() => new Promise(() => {}));
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    void bridge.setShownTerminals([A]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(1));
    const typed = ["l", "s"].map((data) => bridge.sendTerminalInput(A, data).then(() => "written", String));
    void end(bridge);
    const outcome = await Promise.race([Promise.all(typed), new Promise((resolve) => setTimeout(() => resolve("still waiting"), 500))]);
    expect(outcome).toEqual(Array(2).fill("Error: Terminal for agent-1 is not attached."));
    expect(calls("desktop_terminal_write")).toHaveLength(0);
    await bridge.dispose();
  });

  /** Scenario (PRD #2829): a terminal that has been open for a while loses its connection, and the user keeps typing. It is attached again at once, without a snapshot, what was typed is written in order once it is back, and the app is told that it was cut off and that it is back. */
  it("reopens a terminal whose connection ended, and holds what is typed meanwhile", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const cuts: unknown[] = [];
    let settle!: (value: unknown) => void;
    let attaches = 0;
    backend(() => (attaches += 1) === 1 ? Promise.resolve({ sessionId: "session-1", agentId: "agent-1", generation: 1, reused: false }) : new Promise((resolve) => { settle = resolve; }));
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    bridge.onTerminalConnection((target, state) => cuts.push([target.agentId, state]));
    await bridge.setShownTerminals([A]);
    const now = vi.spyOn(Date, "now").mockReturnValue(Date.now() + 60_000);
    listeners.get("desktop://terminal-state")?.({ payload: { agentId: "agent-1", sessionId: "session-1", generation: 1, state: "end" } });
    now.mockRestore();
    const typed = ["l", "s"].map((data) => bridge.sendTerminalInput(A, data));
    expect(cuts).toEqual([["agent-1", "reopening"]]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(2));
    typed.push(bridge.sendTerminalInput(A, "\r"));
    settle({ sessionId: "session-2", agentId: "agent-1", generation: 2, reused: false });
    await Promise.all(typed);
    expect(calls("desktop_terminal_write").map(([, args]) => args)).toEqual(["l", "s", "\r"].map((data) => ({ sessionId: "session-2", data: [data.charCodeAt(0)] })));
    expect(cuts).toEqual([["agent-1", "reopening"], ["agent-1", undefined]]);
    await bridge.dispose();
  });

  /** Scenario (PRD #2829): the same terminal cannot be attached again. What was typed is refused, the terminal is reported as lost, and nothing asks again until a snapshot arrives. A terminal that ended right after it was attached is reported as lost without being asked for again at once. */
  it("says that a terminal is lost when it cannot be reopened", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    for (const later of [60_000, 0]) {
      invoke.mockClear();
      const bridge = new TauriDeckBridge();
      const cuts: unknown[] = [];
      let attaches = 0;
      backend(() => (attaches += 1) === 1 ? Promise.resolve({ sessionId: "session-1", agentId: "agent-1", generation: 1, reused: false }) : Promise.reject("ssh could not reach the host"));
      await bridge.subscribe(vi.fn(), vi.fn());
      await bridge.connect();
      bridge.onTerminalConnection((_, state) => cuts.push(state));
      await bridge.setShownTerminals([A]);
      const now = vi.spyOn(Date, "now").mockReturnValue(Date.now() + later);
      listeners.get("desktop://terminal-state")?.({ payload: { agentId: "agent-1", sessionId: "session-1", generation: 1, state: "error" } });
      now.mockRestore();
      await expect(bridge.sendTerminalInput(A, "x")).rejects.toThrow("not attached");
      await vi.waitFor(() => expect(cuts.at(-1)).toBe("lost"));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(calls("desktop_terminal_attach")).toHaveLength(later ? 2 : 1);
      expect(calls("desktop_terminal_write")).toHaveLength(0);
      await bridge.dispose();
    }
  });

  /** Scenario: a very large paste goes into a pane whose attach has not answered. What fits waits and is written once the session is there; the chunk that does not fit is refused at once and says so. */
  it("bounds the input that waits for an attach", async () => {
    const { TauriDeckBridge, MAX_WAITING_INPUT } = await import("./bridge");
    let settle!: (value: unknown) => void;
    backend(() => new Promise((resolve) => { settle = resolve; }));
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const shown = bridge.setShownTerminals([A]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(1));
    const fits = bridge.sendTerminalInput(A, "x".repeat(MAX_WAITING_INPUT));
    await expect(Promise.race([bridge.sendTerminalInput(A, "y"), new Promise((resolve) => setTimeout(resolve, 500))])).rejects.toThrow("still attaching");
    settle({ sessionId: "session-a", agentId: "agent-1", generation: 1, reused: false });
    await shown;
    await fits;
    await bridge.sendTerminalInput(A, "z");
    expect(calls("desktop_terminal_write").map(([, args]) => (args as { data: number[] }).data.length)).toEqual([MAX_WAITING_INPUT, 1]);
    await bridge.dispose();
  });

  /** Scenario: an attach for the old process is still in flight when the next declaration names the successor under the same id. The late attach detaches instead of installing, the stale target stays unattached, and the successor's attach installs its own session. */
  it("does not install an attach whose target's incarnation was superseded while it was pending", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    let settle!: (value: unknown) => void;
    backend(() => new Promise((resolve) => { settle = resolve; }));
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const first = bridge.setShownTerminals([A]);
    await vi.waitFor(() => expect(calls("desktop_terminal_attach")).toHaveLength(1));
    await bridge.setShownTerminals([B]);
    settle({ sessionId: "session-a", agentId: "agent-1", generation: 1, reused: false });
    await first;
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("desktop_terminal_detach", { sessionId: "session-a" }));
    await expect(bridge.sendTerminalInput(A, "late")).rejects.toThrow("Terminal for agent-1 is not attached.");
    await bridge.sendTerminalInput(B, "now");
    expect(calls("desktop_terminal_write").map(([, args]) => (args as { sessionId: string }).sessionId)).toEqual(["session-b"]);
    await bridge.dispose();
  });

  /** Scenario: with the successor's session installed, a stale card of the old process reports a terminal size. Nothing is resized; the successor's own resize, the control, reaches its session. */
  it("sends a stale target's resize to no session", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    await bridge.setShownTerminals([B]);
    await bridge.resizeTerminal(A, 90, 30);
    await new Promise((resolve) => window.requestAnimationFrame(() => resolve(undefined)));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(calls("desktop_terminal_resize"), "a stale card's size must not reflow the successor's PTY").toEqual([]);
    await bridge.resizeTerminal(B, 100, 40);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("desktop_terminal_resize", { sessionId: "session-b", cols: 100, rows: 40 }));
    await bridge.dispose();
  });

  /** Scenario: the successor's attach answers with an applied geometry, and only afterwards does a tile subscribe to geometry. The replay of the cached geometry names the process the session was attached on, as a live push does; the subscription made before the attach (control) received the same five values live. */
  it("replays a cached geometry with the process its session was attached on", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    invoke.mockImplementation(async (command: string) => {
      if (command === "desktop_bootstrap") return snapshot;
      if (command === "desktop_terminal_attach") return { sessionId: "session-b", agentId: "agent-1", generation: 2, reused: false, appliedRows: 48, appliedCols: 160 };
      return { ok: true };
    });
    const bridge = new TauriDeckBridge();
    await bridge.subscribe(vi.fn(), vi.fn());
    await bridge.connect();
    const live = vi.fn();
    bridge.onTerminalGeometry(live);
    await bridge.setShownTerminals([B]);
    await vi.waitFor(() => expect(live).toHaveBeenCalledWith("agent-1", 48, 160, DECK, "process-b"));

    const late = vi.fn();
    bridge.onTerminalGeometry(late);
    expect(late.mock.calls).toEqual([["agent-1", 48, 160, DECK, "process-b"]]);
    await bridge.dispose();
  });

  /** Scenario: terminal attaches fail three ways. A restart refusal and an unidentified-deck refusal each keep their own sentence, in the TUI's words; any other failure says only that the attach failed and asserts nothing about whether the agent is running. */
  it("words an attach failure without claiming the agent is running", async () => {
    const { terminalAttachFailure, AGENT_GONE_AFTER_RESTART, AGENT_IDENTITY_UNKNOWN } = await import("./bridge");
    expect(terminalAttachFailure(new Error(AGENT_GONE_AFTER_RESTART))).toBe("that agent is gone (the deck restarted)");
    expect(terminalAttachFailure(new Error(AGENT_IDENTITY_UNKNOWN))).toBe("the deck did not identify itself, so the action on that agent was not sent");
    const generic = terminalAttachFailure(new Error("connection reset"));
    expect(generic).toBe("Terminal attach failed; reconnect to retry its terminal.");
    expect(generic).not.toMatch(/still running/);
  });
});
