import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { createElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureSnapshot, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID, FIXTURE_UNREACHABLE_DAEMON_ID, restartedFixtureSnapshot } from "../data/fixture";
import { boundAgentKey } from "../lib/agentKey";
import { deckName } from "../lib/displayText";
import { FleetControlUnanswered, type DeckBridge } from "../lib/bridge";
import { FleetDeckBody } from "../components/FleetView";
import { useFleetView } from "./useFleetView";
import { ASKED_AT, CONTROL_TEXT, PANE, fleetViews } from "../test/fleetView";
import { LaunchCleanupError, StopRefusedError } from "../lib/actionError";
import type { DeckFleet, TerminalChunk } from "../types";

/*
 * A bridge stub rather than `FixtureDeckBridge`, because the state under test
 * only exists when an action FAILS and the fixture bridge never rejects. Hoisted
 * so the `vi.mock` factory below — which vitest lifts above the imports — can
 * close over it.
 */
const { bridge } = vi.hoisted(() => ({
  bridge: {
    mode: "fixture",
    connect: vi.fn(),
    reconnectDeck: vi.fn(),
    // Typed with the real two-callback shape rather than as a nullary stub, so
    // a test can capture the terminal channel the hook subscribes with.
    subscribe: vi.fn(async (_onFleet: (fleet: unknown) => void, _onTerminal: (event: TerminalChunk) => void) => () => {}),
    runAction: vi.fn(),
    sendTerminalInput: vi.fn(async () => {}),
    resizeTerminal: vi.fn(async () => {}),
    onTerminalGeometry: vi.fn((_listener: (agentId: string, rows: number, cols: number, deckId?: string, incarnation?: string) => void) => () => {}),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: vi.fn(async () => ({ settings: {} })),
    saveSettings: vi.fn(async (settings: unknown) => settings),
    testEndpoint: vi.fn(),
    setShownTerminals: vi.fn(async () => {}),
    dispose: vi.fn(async () => {}),
  },
}));

vi.mock("../lib/bridge", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/bridge")>()),
  selectRuntimeMode: () => "fixture" as const,
  createDeckBridge: () => bridge as unknown as DeckBridge,
}));

import { useDeckRuntime } from "./useDeckRuntime";

describe("useDeckRuntime", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // A FLEET, not one snapshot: PRD #742 M4 made `connect()` return every
    // observed deck, and `useDeckRuntime` ignores an empty one — so a bare
    // snapshot here leaves the hook on its loading seed and the test reads as
    // a connection failure rather than as the contract drift it is.
    bridge.connect.mockResolvedValue([createFixtureSnapshot("connected")]);
    bridge.subscribe.mockResolvedValue(() => {});
    bridge.onTerminalGeometry.mockReturnValue(() => {});
  });

  /** Scenario: a Stop daemon the daemon refuses rejects to its caller, whose dialog shows the refusal in full, and the runtime files no error toast that would say it a second time (PRD #1790 R10). */
  it("leaves a refused stop to the dialog that asked", async () => {
    bridge.runAction.mockRejectedValue(new StopRefusedError("daemon has 1 managed agent(s) running", "daemon has 1 managed agent(s) running", []));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.status).toBe("connected"));

    await act(async () => {
      await expect(result.current.runAction({ type: "stop_daemon", deckId: FIXTURE_DAEMON_ID })).rejects.toBeInstanceOf(StopRefusedError);
    });
    expect(result.current.error).toBeUndefined();
  });

  /**
   * Issue #1046: the runtime held the last action's error and exposed no way to
   * drop it, which is why the daemon's toast had a dismiss button that could not
   * dismiss an error. Clearing must not disturb what the CONNECTION reports —
   * the banner reads `snapshot.connection`, and that is a different question
   * from whether the user has waved away the last failure.
   */
  it("clears the last action's error without touching the connection", async () => {
    bridge.runAction.mockRejectedValue(new Error("daemon returned error: publish-failed"));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.status).toBe("connected"));

    await act(async () => {
      await expect(result.current.runAction({ type: "start_daemon" })).rejects.toThrow("publish-failed");
    });
    expect(result.current.error).toBe("daemon returned error: publish-failed");

    act(() => result.current.clearError());

    expect(result.current.error).toBeUndefined();
    expect(result.current.snapshot.connection.status).toBe("connected");
  });

  /**
   * Scenario: two actions are in flight at once. The first rejects with a
   * `LaunchCleanupError` naming roles that may still be running; the second
   * then rejects ordinarily, in the same batch. The runtime must report the
   * second failure's sentence AND still hold the first one's roles, as a
   * warning of their own — issue #1234.
   *
   * PRD #1223 audit W1 fixed half of this seam: the roles must never read as
   * belonging to the later sentence. The other half is that they must not be
   * lost either — while they lived in the single failure slot, the ordinary
   * rejection replaced the whole value and no frame ever named them.
   */
  it("keeps an earlier failure's cleanup roles as their own warning when a later failure replaces its message", async () => {
    let rejectFirst: ((cause: unknown) => void) | undefined;
    let rejectSecond: ((cause: unknown) => void) | undefined;
    bridge.runAction
      .mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectFirst = reject; }))
      .mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectSecond = reject; }));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.status).toBe("connected"));

    await act(async () => {
      // Both start before either answers, so the second one's clear runs first
      // and neither rejection can be read as "the only one in flight".
      const first = result.current.runAction({ type: "start_daemon" }).catch(() => {});
      const second = result.current.runAction({ type: "start_daemon" }).catch(() => {});
      rejectFirst?.(new LaunchCleanupError("launch failed; cleanup could not confirm stop for 2 role(s)", ["planner", "coder"]));
      rejectSecond?.(new Error("daemon returned error: publish-failed"));
      await Promise.all([first, second]);
    });

    expect(result.current.error).toBe("daemon returned error: publish-failed");
    expect(result.current.cleanupWarnings?.map((warning) => warning.stops)).toEqual([["planner", "coder"]]);
  });

  /**
   * The same seam with `reconnect()` interleaved (PRD #1223 audit follow-up
   * W1, issue #1234): a launch is in flight, Refresh starts and clears the
   * failure, the launch then rejects with its roles, and the reconnect fails
   * afterwards. The reconnect's sentence replaces the error; the launch's
   * roles stay queued as their own warning.
   */
  /** Scenario: Keeps a launch's cleanup roles through a failed reconnect. */
  it("keeps a launch's cleanup roles through a failed reconnect", async () => {
    let rejectLaunch: ((cause: unknown) => void) | undefined;
    let rejectConnect: ((cause: unknown) => void) | undefined;
    bridge.runAction.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectLaunch = reject; }));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.status).toBe("connected"));

    await act(async () => {
      const launch = result.current.runAction({ type: "start_daemon" }).catch(() => {});
      // Refresh, which clears the failure before either answer lands.
      bridge.connect.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectConnect = reject; }));
      const refresh = result.current.reconnect();
      rejectLaunch?.(new LaunchCleanupError("launch failed; cleanup could not confirm stop for 1 role(s)", ["planner"]));
      rejectConnect?.(new Error("the daemon is not answering"));
      await Promise.all([launch, refresh]);
    });

    expect(result.current.error).toBe("the daemon is not answering");
    expect(result.current.cleanupWarnings?.map((warning) => warning.stops)).toEqual([["planner"]]);
  });

  /**
   * Issue #1994: a deck's own Reconnect names its deck. Only that deck is
   * marked "Reconnecting…", the bridge is asked to reconnect it by id and not
   * to re-establish the fleet, and the selected deck — the one the unnamed
   * reconnect would have marked — is never touched.
   */
  /** Scenario: Reconnects the named deck and leaves the selected deck alone. */
  it("reconnects the named deck and leaves the selected deck alone", async () => {
    const fleet = createFixtureFleet("fleet");
    bridge.connect.mockResolvedValue(fleet);
    let answer: ((fleet: DeckFleet) => void) | undefined;
    bridge.reconnectDeck.mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(1));
    const statusOf = (deckId: string) => result.current.fleet.find((deck) => deck.connection.deckId === deckId)?.connection;
    expect(result.current.fleet[0].connection.deckId).toBe(FIXTURE_DAEMON_ID);
    const before = statusOf(FIXTURE_DAEMON_ID);

    let pending: Promise<void> | undefined;
    act(() => { pending = result.current.reconnect(FIXTURE_UNREACHABLE_DAEMON_ID); });

    expect(statusOf(FIXTURE_UNREACHABLE_DAEMON_ID)).toMatchObject({ status: "loading", message: "Reconnecting…" });
    expect(statusOf(FIXTURE_DAEMON_ID)).toBe(before);
    expect(bridge.reconnectDeck).toHaveBeenCalledWith(FIXTURE_UNREACHABLE_DAEMON_ID);
    expect(bridge.connect).toHaveBeenCalledTimes(1);

    await act(async () => {
      answer?.(fleet);
      await pending;
    });
    expect(statusOf(FIXTURE_DAEMON_ID)?.status).toBe("connected");
  });

  /** Scenario: A named deck's failed reconnect marks that deck failed, keeps naming it, and leaves the selected deck connected. */
  it("puts a named deck's failed reconnect on that deck alone", async () => {
    bridge.connect.mockResolvedValue(createFixtureFleet("fleet"));
    bridge.reconnectDeck.mockRejectedValueOnce(new Error("the host is not answering"));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(1));
    const deckOf = (deckId: string) => result.current.fleet.find((deck) => deck.connection.deckId === deckId);

    await act(async () => {
      await result.current.reconnect(FIXTURE_UNREACHABLE_DAEMON_ID);
    });

    expect(result.current.error).toBe("the host is not answering");
    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.connection).toMatchObject({ status: "error", message: "the host is not answering", deckId: FIXTURE_UNREACHABLE_DAEMON_ID });
    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.health).toBe("failed");
    expect(result.current.fleet[0].connection).toMatchObject({ status: "connected", deckId: FIXTURE_DAEMON_ID });
  });

  /** Scenario: Reconnect is pressed on two decks at once; the first succeeds and its fleet replaces the second's "Reconnecting…", then the second fails: the second deck shows its failure (PR #2322 review). */
  it("puts a deck's failure on it even after another deck's reconnect answered first", async () => {
    const fleet = createFixtureFleet("fleet");
    bridge.connect.mockResolvedValue(fleet);
    let answerRemote: ((fleet: DeckFleet) => void) | undefined;
    let rejectUnreachable: ((cause: unknown) => void) | undefined;
    bridge.reconnectDeck.mockImplementation((deckId: string) => new Promise((resolve, reject) => {
      if (deckId === FIXTURE_REMOTE_DAEMON_ID) answerRemote = resolve;
      else rejectUnreachable = reject;
    }));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(2));
    const deckOf = (deckId: string) => result.current.fleet.find((deck) => deck.connection.deckId === deckId);

    let remote: Promise<void> | undefined;
    let unreachable: Promise<void> | undefined;
    act(() => { remote = result.current.reconnect(FIXTURE_REMOTE_DAEMON_ID); });
    act(() => { unreachable = result.current.reconnect(FIXTURE_UNREACHABLE_DAEMON_ID); });
    await act(async () => {
      answerRemote?.(fleet);
      await remote;
    });
    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.connection.status).not.toBe("loading");
    await act(async () => {
      rejectUnreachable?.(new Error("the host is not answering"));
      await unreachable;
    });

    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.connection).toMatchObject({ status: "error", message: "the host is not answering" });
    expect(result.current.error).toBe("the host is not answering");
  });

  /** Scenario: Two Reconnects on one deck, the first failing after the second started: only the second decides what the deck shows (PR #2322 review). */
  it("applies only the latest reconnect of a deck", async () => {
    const fleet = createFixtureFleet("fleet");
    bridge.connect.mockResolvedValue(fleet);
    let rejectFirst: ((cause: unknown) => void) | undefined;
    let answerSecond: ((fleet: DeckFleet) => void) | undefined;
    bridge.reconnectDeck
      .mockImplementationOnce(() => new Promise((_resolve, fail) => { rejectFirst = fail; }))
      .mockImplementationOnce(() => new Promise((resolve) => { answerSecond = resolve; }));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(1));
    const deckOf = (deckId: string) => result.current.fleet.find((deck) => deck.connection.deckId === deckId);

    let first: Promise<void> | undefined;
    let second: Promise<void> | undefined;
    act(() => { first = result.current.reconnect(FIXTURE_UNREACHABLE_DAEMON_ID); });
    act(() => { second = result.current.reconnect(FIXTURE_UNREACHABLE_DAEMON_ID); });
    await act(async () => {
      rejectFirst?.(new Error("the first attempt timed out"));
      await first;
    });
    expect(result.current.error).toBeUndefined();
    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.connection.status).toBe("loading");

    const recovered = fleet.map((deck) => deck.connection.deckId === FIXTURE_UNREACHABLE_DAEMON_ID ? { ...deck, connection: { ...deck.connection, status: "connected" as const } } : deck);
    await act(async () => {
      answerSecond?.(recovered);
      await second;
    });
    expect(deckOf(FIXTURE_UNREACHABLE_DAEMON_ID)?.connection.status).toBe("connected");
  });

  /** Scenario: Reconnect with no deck named still re-establishes the whole fleet, as the dashboard's Refresh does. */
  it("re-establishes the whole fleet when no deck is named", async () => {
    bridge.connect.mockResolvedValue(createFixtureFleet("fleet"));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(1));

    await act(async () => {
      await result.current.reconnect();
    });

    expect(bridge.connect).toHaveBeenCalledTimes(2);
    expect(bridge.reconnectDeck).not.toHaveBeenCalled();
  });

  /**
   * Issue #1234: every other writer of the failure slot clears it — a new
   * action, `reconnect()`, and the toast's own dismissal through
   * `clearError`. None of them may take a cleanup warning with it; only
   * dismissing THAT warning does, and a dismissal names one warning, so a
   * second one naming the very same roles survives it.
   */
  it("ends a cleanup warning only when that warning is dismissed", async () => {
    bridge.runAction.mockRejectedValue(new LaunchCleanupError("launch failed; cleanup could not confirm stop for 1 role(s)", ["planner"]));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.status).toBe("connected"));

    await act(async () => {
      await result.current.runAction({ type: "start_daemon" }).catch(() => {});
    });
    expect(result.current.cleanupWarnings).toHaveLength(1);

    bridge.runAction.mockResolvedValue({ ok: true });
    await act(async () => {
      await result.current.runAction({ type: "start_daemon" });
      await result.current.reconnect();
    });
    act(() => result.current.clearError());
    expect(result.current.error).toBeUndefined();
    expect(result.current.cleanupWarnings?.map((warning) => warning.stops)).toEqual([["planner"]]);

    // A second rejection naming the same role is a second warning.
    bridge.runAction.mockRejectedValue(new LaunchCleanupError("launch failed; cleanup could not confirm stop for 1 role(s)", ["planner"]));
    await act(async () => {
      await result.current.runAction({ type: "start_daemon" }).catch(() => {});
    });
    const [first, second] = result.current.cleanupWarnings ?? [];
    expect(second).toBeDefined();
    expect(first.id).not.toBe(second.id);

    act(() => result.current.dismissCleanupWarning?.(first.id));
    expect(result.current.cleanupWarnings).toEqual([second]);
    act(() => result.current.dismissCleanupWarning?.(second.id));
    expect(result.current.cleanupWarnings).toEqual([]);
  });

  /**
   * Issue #1234 review: a warning outlives the selection it was raised under,
   * so it must name the deck its action was SENT to. A deck-scoped close of an
   * orchestration on the remote deck, from a fleet whose selected deck is the
   * local one, is labelled with the remote deck; an action that names no deck
   * is labelled with the deck that was selected when it was sent.
   */
  it("labels a cleanup warning with the deck its action was sent to", async () => {
    bridge.connect.mockResolvedValue(createFixtureFleet("fleet"));
    bridge.runAction.mockRejectedValue(new LaunchCleanupError("close failed; cleanup could not confirm stop for 1 role(s)", ["planner"]));
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.length).toBeGreaterThan(1));
    const remote = result.current.fleet.find((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID)!;

    await act(async () => {
      await result.current.runAction({ type: "stop_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, roles: [{ agentId: "agent-1", name: "planner" }] }).catch(() => {});
      await result.current.runAction({ type: "start_daemon" }).catch(() => {});
    });

    expect(result.current.snapshot.connection.deckId).not.toBe(FIXTURE_REMOTE_DAEMON_ID);
    expect(result.current.cleanupWarnings?.map((warning) => warning.deck)).toEqual([deckName(remote.connection), "Local daemon"]);
  });

  /**
   * Scenario: a deck lists two agents, both stream output and report a grid,
   * and an agent on another deck streams too. Then the deck lists one of them
   * (the other was closed), drops its link, and comes back as a restarted
   * process listing nobody. Each closed or restarted-away agent's retained
   * output and grid are gone once its deck's listing stops naming it; a
   * disconnected deck and another deck keep theirs (issue #1845, finding 1).
   */
  it("forgets a closed or restarted agent's terminal buffer and grid once its deck's listing stops naming it", async () => {
    let onFleet: ((fleet: DeckFleet) => void) | undefined;
    let onTerminal: ((event: TerminalChunk) => void) | undefined;
    let onGeometry: ((agentId: string, rows: number, cols: number, deckId?: string, incarnation?: string) => void) | undefined;
    bridge.subscribe.mockImplementation(async (fleetListener, terminalListener) => {
      onFleet = fleetListener as (fleet: DeckFleet) => void;
      onTerminal = terminalListener;
      return () => {};
    });
    bridge.onTerminalGeometry.mockImplementation((listener) => {
      onGeometry = listener;
      return () => {};
    });
    const before = createFixtureSnapshot("docs-restart");
    bridge.connect.mockResolvedValue([before]);
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.connection.incarnation).toBe("docs-before"));

    const OTHER_DECK = "/tmp/other-deck.sock";
    const output = (deckId: string, agentId: string, incarnation: string) =>
      onTerminal!({ deckId, agentId, incarnation, data: new TextEncoder().encode(`out of ${agentId}`), stream: "output", operation: "append" });
    act(() => {
      output(FIXTURE_DAEMON_ID, "1", "docs-before");
      output(FIXTURE_DAEMON_ID, "2", "docs-before");
      output(OTHER_DECK, "1", "elsewhere");
      onGeometry!("1", 24, 80, FIXTURE_DAEMON_ID, "docs-before");
      onGeometry!("2", 24, 80, FIXTURE_DAEMON_ID, "docs-before");
    });
    const buffer = (deckId: string, agentId: string, incarnation: string) => result.current.terminalFeed?.get(deckId, agentId, incarnation);
    const grid = (agentId: string) => result.current.appliedGeometry?.[boundAgentKey({ deckId: FIXTURE_DAEMON_ID, agentId, incarnation: "docs-before" })];
    expect(buffer(FIXTURE_DAEMON_ID, "1", "docs-before")).toBeDefined();
    expect(buffer(FIXTURE_DAEMON_ID, "2", "docs-before")).toBeDefined();
    expect(grid("2")).toEqual({ rows: 24, cols: 80 });

    // Agent 2 closed: the same process lists agent 1 alone.
    act(() => onFleet!([{ ...before, agents: before.agents.filter((agent) => agent.id === "1") }]));
    expect(buffer(FIXTURE_DAEMON_ID, "2", "docs-before")).toBeUndefined();
    expect(grid("2")).toBeUndefined();
    expect(buffer(FIXTURE_DAEMON_ID, "1", "docs-before")).toBeDefined();
    expect(grid("1")).toEqual({ rows: 24, cols: 80 });

    // A deck that is not answering lists nobody and vouches for nothing: keep.
    act(() => onFleet!([{ ...before, connection: { status: "disconnected", deckId: FIXTURE_DAEMON_ID, socketPath: FIXTURE_DAEMON_ID, message: "Daemon not responding" }, agents: [] }]));
    expect(buffer(FIXTURE_DAEMON_ID, "1", "docs-before")).toBeDefined();
    expect(grid("1")).toEqual({ rows: 24, cols: 80 });

    // The deck restarted: another process, listing nobody.
    act(() => onFleet!([restartedFixtureSnapshot()]));
    expect(buffer(FIXTURE_DAEMON_ID, "1", "docs-before")).toBeUndefined();
    expect(grid("1")).toBeUndefined();
    // Another deck's agent is not this deck's to forget.
    expect(buffer(OTHER_DECK, "1", "elsewhere")).toBeDefined();
  });
});

/** A connected deck that runs `agents` and offers Brief. */
function briefDeck(deckId = FIXTURE_DAEMON_ID, agents = ["agent-a", "agent-b"], allDecks = false) {
  const snapshot = createFixtureSnapshot("connected");
  snapshot.connection = { ...snapshot.connection, deckId, brief: true };
  snapshot.agents = agents.map((id) => ({ ...snapshot.agents[0], id, daemonId: deckId, paneId: `pane-of-${id}` }));
  return { ...snapshot, allDecks };
}
/** One agent's Brief as a deck answers it, told apart by `name`. */
const briefRow = (agentId: string, name: string, incarnation?: string) => ({
  dispatcherPaneId: `pane-of-${agentId}`, agentId, name, status: "working", ...(incarnation !== undefined ? { incarnation } : {}),
  view: { revision: 3, viewId: `view-${agentId}`, composedAt: "2026-11-28T13:17:00Z", messages: [] },
  checkedRefs: {}, askedAt: null, notAnswering: false, refused: null,
  deliveries: [{ requestId: `r-${agentId}`, sourceComponentId: "go", text: "Merge it.", sentAt: "2026-11-28T13:20:00Z", state: "delivered" }],
});

describe("useDeckRuntime — one agent's Brief", () => {
  const stub = bridge as unknown as Record<string, unknown>;
  type Ring = (bell: { deckId: string; panes?: string[] }) => void;
  let ring: Ring | undefined;
  let onFleet: ((fleet: unknown) => void) | undefined;
  afterEach(() => {
    delete stub.getBrief;
    delete stub.requestBrief;
    delete stub.subscribeBriefs;
    bridge.subscribe.mockImplementation(async () => () => {});
  });
  beforeEach(() => {
    vi.clearAllMocks();
    ring = undefined;
    onFleet = undefined;
    stub.requestBrief = vi.fn();
    stub.subscribeBriefs = vi.fn(async (listener: Ring) => { ring = listener; return () => {}; });
    bridge.connect.mockResolvedValue([briefDeck()]);
    bridge.subscribe.mockImplementation(async (listener: (fleet: unknown) => void) => { onFleet = listener; return () => {}; });
    bridge.onTerminalGeometry.mockReturnValue(() => {});
  });

  async function mounted() {
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.snapshot.agents.map(({ id }) => id)).toEqual(["agent-a", "agent-b"]));
    await waitFor(() => expect(ring).toBeDefined());
    const held = () => Object.values(result.current.briefViews ?? {}).map(({ agentId, name, stale }) => [agentId, name, stale]);
    const read = (agentId: string) => result.current.getBrief!(`pane-of-${agentId}`, agentId, FIXTURE_DAEMON_ID);
    return { result, held, read };
  }

  /** Each read waits until the test answers it, in the order they were made. */
  function heldReads() {
    const answers: Array<(row: unknown) => void> = [];
    stub.getBrief = vi.fn(() => new Promise((resolve) => { answers.push(resolve); }));
    return answers;
  }

  /** Scenario: one agent's Brief is read twice, and the later read answers first. The later answer stays; the earlier one, arriving after it, is dropped rather than putting an older page back. */
  it("drops a reading answered after a later one", async () => {
    const answers = heldReads();
    const { held, read } = await mounted();
    act(() => { void read("agent-a"); });
    act(() => { void read("agent-a"); });
    await waitFor(() => expect(answers).toHaveLength(2));
    await act(async () => { answers[1](briefRow("agent-a", "newer")); });
    expect(held()).toEqual([["agent-a", "newer", undefined]]);
    await act(async () => { answers[0](briefRow("agent-a", "older")); });
    expect(held()).toEqual([["agent-a", "newer", undefined]]);
  });

  /** Scenario: a Brief is being read when the deck says that agent's Brief changed, so it is read again. The second answer stays, and the first, arriving later, is dropped. */
  it("a change the deck announces while a reading is in flight wins over that reading", async () => {
    const answers = heldReads();
    const { held, read } = await mounted();
    act(() => { void read("agent-a"); });
    await waitFor(() => expect(answers).toHaveLength(1));
    act(() => ring!({ deckId: FIXTURE_DAEMON_ID, panes: ["pane-of-agent-a"] }));
    await waitFor(() => expect(answers).toHaveLength(2));
    await act(async () => { answers[1](briefRow("agent-a", "changed")); });
    await act(async () => { answers[0](briefRow("agent-a", "stale")); });
    expect(held()).toEqual([["agent-a", "changed", undefined]]);
    act(() => { void read("agent-a"); });
    await waitFor(() => expect(answers).toHaveLength(3));
    await act(async () => { answers[2](briefRow("agent-a", "later")); });
    expect(held()).toEqual([["agent-a", "later", undefined]]);
  });

  /** Scenario: nothing is read when the app starts, nor when a deck says a Brief changed that was never opened. Once one agent's Brief was read, only that agent's changes, or a deck's "any of them", read it again; another deck's and another agent's do not, and no agent is asked for anything. */
  it("reads again only the Briefs already opened, and asks no agent", async () => {
    const getBrief = vi.fn(async (_pane: string, agentId: string) => briefRow(agentId, "page"));
    stub.getBrief = getBrief;
    const { read } = await mounted();
    await act(async () => { ring!({ deckId: FIXTURE_DAEMON_ID }); });
    expect(getBrief).not.toHaveBeenCalled();
    await act(async () => { await read("agent-a"); });
    await act(async () => { ring!({ deckId: FIXTURE_DAEMON_ID, panes: ["pane-of-agent-b"] }); ring!({ deckId: FIXTURE_REMOTE_DAEMON_ID }); });
    expect(getBrief).toHaveBeenCalledTimes(1);
    await act(async () => { ring!({ deckId: FIXTURE_DAEMON_ID, panes: ["pane-of-agent-a"] }); });
    await act(async () => { ring!({ deckId: FIXTURE_DAEMON_ID }); });
    expect(getBrief.mock.calls).toEqual([1, 2, 3].map(() => ["pane-of-agent-a", "agent-a", FIXTURE_DAEMON_ID]));
    expect(stub.requestBrief).not.toHaveBeenCalled();
  });

  /** Scenario: two agents' Briefs are held, then the deck refuses one agent's next reading because it is busy. Both pages and their deliveries stay, the refused one marked stale with the deck's reason; the next reading the deck answers clears the mark. */
  it.each(["busy refusal", "timeout"])("a refused reading keeps the page and its deliveries, marked with why (%s)", async (kind) => {
    const busy = "get-brief: deck_busy: the deck was too busy to take this within 5s; nothing was changed or sent, try again";
    const getBrief = vi.fn(async (_pane: string, agentId: string): Promise<unknown> => briefRow(agentId, "page"));
    stub.getBrief = getBrief;
    const { result, held, read } = await mounted();
    await act(async () => { await read("agent-a"); await read("agent-b"); });
    const failure = kind === "busy refusal" ? busy : new Error("GetBrief did not answer within 15s");
    getBrief.mockRejectedValueOnce(failure);
    await act(async () => { await expect(read("agent-a")).rejects.toBe(failure); });
    expect(held()).toEqual([["agent-a", "page", typeof failure === "string" ? failure : failure.message], ["agent-b", "page", undefined]]);
    expect(Object.values(result.current.briefViews!)[0].deliveries.map(({ text }) => text)).toEqual(["Merge it."]);
    await act(async () => { await read("agent-a"); });
    expect(held().find(([agentId]) => agentId === "agent-a")).toEqual(["agent-a", "page", undefined]);
  });

  /** Scenario: a held Brief's agent leaves its deck's list. Its page goes, the other agent's stays; and when the deck stops answering, listing nobody, the page still held stays for when it answers again. */
  it("a Brief goes with its agent and stays while its deck is silent", async () => {
    stub.getBrief = vi.fn(async (_pane: string, agentId: string) => briefRow(agentId, "page"));
    const { held, read } = await mounted();
    await act(async () => { await read("agent-a"); await read("agent-b"); });
    act(() => onFleet!([briefDeck(FIXTURE_DAEMON_ID, ["agent-b"])]));
    await waitFor(() => expect(held()).toEqual([["agent-b", "page", undefined]]));
    const silent = briefDeck(FIXTURE_DAEMON_ID, []);
    silent.connection = { ...silent.connection, status: "error", message: "the daemon stopped answering" };
    act(() => onFleet!([silent]));
    expect(held()).toEqual([["agent-b", "page", undefined]]);
  });
});

describe("useDeckRuntime — a removed deck's Brief presses go, a disconnected deck's stay (round 16 of the 2026-11-28 review)", () => {
  const control = (deckId: string, sourceComponentId: string) => ({ deckId, pane: "pane-d", agentId: "agent-d", viewId: "view-d", revision: 1, sourceComponentId });
  const deck = (deckId: string) => {
    const snapshot = createFixtureSnapshot("connected");
    snapshot.connection = { ...snapshot.connection, deckId, brief: true };
    /* All daemons is selected, so the fleet is the user's daemons (round 17). */
    return { ...snapshot, allDecks: true };
  };
  const stub = bridge as unknown as Record<string, unknown>;
  afterEach(() => {
    delete stub.sendFleetControl;
    bridge.subscribe.mockImplementation(async () => () => {});
  });
  beforeEach(() => {
    vi.clearAllMocks();
    stub.sendFleetControl = vi.fn(async () => ({ messageId: "m" }));
    bridge.connect.mockResolvedValue([deck("deck-kept"), deck("deck-removed")]);
    bridge.onTerminalGeometry.mockReturnValue(() => {});
  });

  /** Scenario: two decks each hold an unconfirmed press and a Not sent line, and neither has a Brief read. The user removes one deck while the other only disconnects: the removed deck's press and line go, the disconnected deck's stay. */
  it("a removed deck's presses and lines are dropped while a disconnected deck's are kept", async () => {
    let onFleet: ((fleet: unknown) => void) | undefined;
    bridge.subscribe.mockImplementation(async (listener: (fleet: unknown) => void) => { onFleet = listener; return () => {}; });
    const { result } = renderHook(() => useDeckRuntime());
    await waitFor(() => expect(result.current.fleet.map((item) => item.connection.deckId)).toEqual(["deck-kept", "deck-removed"]));
    const store = result.current.fleetPresses!;
    act(() => {
      for (const deckId of ["deck-kept", "deck-removed"]) {
        store.unanswered(store.start(control(deckId, "go"), `r-${deckId}`, "Go.", {}));
        const turn = store.lineStarted(control(deckId, "hold"), "Hold.");
        store.lineAnswered(control(deckId, "hold"), turn, "Not sent: deck_busy");
      }
    });
    expect(store.all().map((press) => press.deckId)).toEqual(["deck-kept", "deck-removed"]);

    const disconnected = deck("deck-kept");
    disconnected.connection = { ...disconnected.connection, status: "error", message: "the daemon stopped answering", brief: false };
    act(() => onFleet!([disconnected]));
    await waitFor(() => expect(store.all().map((press) => press.deckId)).toEqual(["deck-kept"]));
    expect(store.lineOf(control("deck-kept", "hold"))).toBe("Not sent: deck_busy");
    expect(store.lineOf(control("deck-removed", "hold"))).toBeUndefined();
  });
});

describe("useDeckRuntime — a deck only deselected keeps its Brief presses (round 17 of the 2026-11-28 review)", () => {
  const stub = bridge as unknown as Record<string, unknown>;
  const [remoteRow] = fleetViews().dispatchers;
  const deck = (deckId: string, allDecks: boolean) => briefDeck(deckId, [remoteRow.agentId], allDecks);
  const readRemote = () => shown.runtime!.getBrief!(PANE, remoteRow.agentId, FIXTURE_REMOTE_DAEMON_ID);
  const allDaemons = () => [deck(FIXTURE_DAEMON_ID, true), deck(FIXTURE_REMOTE_DAEMON_ID, true)];
  let onFleet: ((fleet: unknown) => void) | undefined;
  const shown: { runtime?: ReturnType<typeof useDeckRuntime> } = {};
  /* The real runtime, the real Fleet controls and the real renderer, drawing the remote deck's Brief. */
  function RemoteFleet() {
    const runtime = useDeckRuntime();
    shown.runtime = runtime;
    const fleet = useFleetView({ runtime });
    const views = fleet.viewsOf(FIXTURE_REMOTE_DAEMON_ID);
    if (!views) return null;
    return createElement(FleetDeckBody, { views, controls: fleet.controlsFor(FIXTURE_REMOTE_DAEMON_ID), values: fleet.valuesFor(FIXTURE_REMOTE_DAEMON_ID), setValue: fleet.setValueFor(FIXTURE_REMOTE_DAEMON_ID) });
  }
  const button = () => within(screen.getByTestId(`fleet-view-dispatcher-${PANE}`)).getByRole<HTMLButtonElement>("button", { name: CONTROL_TEXT });
  const uncertainLine = () => screen.queryByTestId("fleet-view-uncertain-send-control");
  const remotePresses = () => shown.runtime!.fleetPresses!.all().filter((press) => press.deckId === FIXTURE_REMOTE_DAEMON_ID);

  afterEach(() => {
    cleanup();
    for (const name of ["getBrief", "requestBrief", "sendFleetControl"]) delete stub[name];
    bridge.subscribe.mockImplementation(async () => () => {});
  });
  beforeEach(() => {
    vi.clearAllMocks();
    onFleet = undefined;
    stub.getBrief = vi.fn(async () => structuredClone(remoteRow));
    stub.requestBrief = vi.fn(async () => ({ asked: false, askedAt: ASKED_AT }));
    stub.sendFleetControl = vi.fn(async () => { throw new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)"); });
    bridge.connect.mockResolvedValue(allDaemons());
    bridge.subscribe.mockImplementation(async (listener: (fleet: unknown) => void) => { onFleet = listener; return () => {}; });
    bridge.onTerminalGeometry.mockReturnValue(() => {});
  });

  /** Opens All daemons, presses the remote dispatcher's button and loses the answer, so the button is disabled beside an unconfirmed item. */
  const pressUnanswered = async () => {
    render(createElement(RemoteFleet));
    await waitFor(() => expect(shown.runtime?.fleet.map((item) => item.connection.deckId)).toEqual([FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID]));
    await act(async () => { await readRemote(); });
    await waitFor(() => expect(button()).toBeTruthy());
    await act(async () => { fireEvent.click(button()); });
    await waitFor(() => expect(uncertainLine()).not.toBeNull());
    expect(button().disabled).toBe(true);
    expect(remotePresses()).toHaveLength(1);
  };

  /** Scenario: with All daemons selected, a remote dispatcher's button is pressed and the answer is lost, so the button is disabled beside an unconfirmed item. The user selects the local daemon and then All daemons again: the remote deck's unconfirmed press and its disabled button are still there, and the remote deck was sent the text once. */
  it("selecting one daemon and then All daemons again keeps a remote deck's unconfirmed press", async () => {
    await pressUnanswered();

    act(() => onFleet!([deck(FIXTURE_DAEMON_ID, false)]));
    await waitFor(() => expect(shown.runtime!.fleet.map((item) => item.connection.deckId)).toEqual([FIXTURE_DAEMON_ID]));
    expect(remotePresses(), "selecting the local daemon removes no configured daemon").toHaveLength(1);

    act(() => onFleet!(allDaemons()));
    await act(async () => { await readRemote(); });
    await waitFor(() => expect(button()).toBeTruthy());
    expect(remotePresses()).toHaveLength(1);
    expect(uncertainLine()).not.toBeNull();
    expect(button().disabled, "an ordinary press cannot send the text again without Send again").toBe(true);
    expect(stub.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /** Scenario: with All daemons selected, a remote dispatcher's button is pressed and the answer is lost. The user removes the remote daemon from their daemons, so All daemons now lists the local daemon alone: the remote deck's unconfirmed press goes. */
  it("removing a daemon from the user's daemons drops its unconfirmed press", async () => {
    await pressUnanswered();

    act(() => onFleet!([deck(FIXTURE_DAEMON_ID, true)]));
    await waitFor(() => expect(remotePresses()).toEqual([]));
  });
});
