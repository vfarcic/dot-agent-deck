import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureStartedAgent, FIXTURE_DAEMON_ID } from "../data/fixture";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import { DEFAULT_DESKTOP_FEATURES, type AgentCardEntry, type DeckRuntimeState } from "../types";
import { AgentOverview } from "./AgentOverview";

/*
 * Issue #2620 — the card's Cancel on a press the deck has not typed yet is
 * reachable by voice: "cancel my press to <agent>" cancels the one waiting
 * press of that agent's card, and refuses, sending nothing, when there is
 * none or more than one.
 */

const INSTANCE = "daemon-instance-cancel";

type Delivery = NonNullable<AgentCardEntry["recent_deliveries"]>[number];

function delivery(id: string, typed: Record<string, string>): Delivery {
  return { action_id: "go", label: "Go ahead", text: `Run the tests ${id}.`, token: "tok-go", outcome: "sent", message_id: id, state: "queued", detail: null, at: "2026-12-01T10:00:00Z", ...typed } as Delivery;
}

function entry(deliveries: Delivery[]): AgentCardEntry {
  return {
    key: "pane-7/7", instance_id: INSTANCE, pane_id: "pane-7", agent_id: "7", agent_type: "claude_code", name: "coder",
    status: "working", needs_you: false, needs_you_reasons: [], group: { id: "standalone", kind: "standalone", label: null }, relations: {},
    report: null, fields: [], questions: [], actions: [], primary_action_id: null,
    facts: { source: "deck", pull_request: null }, revision: 1, updated_at: "2026-12-01T00:00:00Z", recent_deliveries: deliveries,
  } as unknown as AgentCardEntry;
}

function runtime(deliveries: Delivery[]) {
  const deck = createFixtureFleet("fleet")[0];
  const decks = [{ ...deck, agents: [createFixtureStartedAgent({ id: "7", daemonId: FIXTURE_DAEMON_ID, displayName: "coder", command: "claude", cwd: "/w" })] }];
  const cancelTypedPress = vi.fn(async (_deliveryId: string, _deckId: string) => undefined);
  return {
    cancelTypedPress,
    state: {
      mode: "fixture", snapshot: decks[0], fleet: decks, terminalData: {}, clearError: vi.fn(), runAction: vi.fn(),
      sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined), setShownTerminals: vi.fn(async () => undefined),
      reconnect: vi.fn(async () => undefined), listProjects: vi.fn(async () => ({ projects: [] })), resolveProject: vi.fn(async () => { throw new Error("unresolved"); }),
      getSettings: vi.fn(), saveSettings: vi.fn(), testEndpoint: vi.fn(), secretStatus: vi.fn(), storeSecret: vi.fn(), forgetSecret: vi.fn(),
      setZoom: vi.fn(async (level: number) => level),
      desktopFeatures: { ...DEFAULT_DESKTOP_FEATURES },
      agentCards: { [FIXTURE_DAEMON_ID]: { deckId: FIXTURE_DAEMON_ID, instanceId: INSTANCE, revision: 3, entries: [entry(deliveries)], catalogErrors: [] } },
      invokeCardAction: vi.fn(),
      cancelTypedPress,
    } as unknown as DeckRuntimeState,
  };
}

/** Say "cancel my press to the coder" (or, with no agent, "cancel my press") and answer what voice reported. */
async function sayCancel(deliveries: Delivery[], named = true) {
  const live = runtime(deliveries);
  const channel: { current: Record<string, unknown> | undefined } = { current: undefined };
  render(<AgentOverview runtime={live.state} onNavigate={vi.fn()} voiceChannel={channel as never} />);
  const reported: string[] = [];
  await act(async () => {
    await VOICE_ACTIONS.cancelCardPress.run({ ...(channel.current as Record<string, unknown>), reportRefused: (why: string) => { reported.push(why); } } as never, named ? { deckId: FIXTURE_DAEMON_ID, agentId: "7" } : { deckId: FIXTURE_DAEMON_ID, agentId: "" });
  });
  return { reported, cancelTypedPress: live.cancelTypedPress };
}

beforeEach(() => window.localStorage.clear());
afterEach(() => { cleanup(); window.localStorage.clear(); });

describe("agent cards: cancel a waiting press by voice (issue #2620)", () => {
  /// Scenario: the coder's card lists one press still waiting to be typed and one already delivered. Saying "cancel my press to the coder" cancels the waiting one on its deck, and reports nothing.
  it("cancels the one waiting press of the named agent's card", async () => {
    const { reported, cancelTypedPress } = await sayCancel([
      delivery("t-waiting", { route: "typed", typed_state: "waiting", wait_reason: "agent_busy" }),
      delivery("t-done", { route: "typed", typed_state: "delivered" }),
    ]);
    expect(reported).toEqual([]);
    expect(cancelTypedPress).toHaveBeenCalledWith("t-waiting", FIXTURE_DAEMON_ID);
  });

  /// Scenario: by voice, a card with no waiting press, a card with two, and no agent named: each cancels nothing and says why.
  it("refuses with nothing waiting, with two waiting, and with no agent named", async () => {
    const none = await sayCancel([delivery("t-done", { route: "typed", typed_state: "delivered" })]);
    expect(none.reported).toEqual([expect.stringMatching(/^Nothing was cancelled: no press to coder is waiting/)]);
    expect(none.cancelTypedPress).not.toHaveBeenCalled();
    cleanup();
    const two = await sayCancel([
      delivery("t-1", { route: "typed", typed_state: "waiting", wait_reason: "agent_busy" }),
      delivery("t-2", { route: "typed", typed_state: "waiting", wait_reason: "behind_earlier" }),
    ]);
    expect(two.reported).toEqual([expect.stringMatching(/^Nothing was cancelled: 2 presses to coder are waiting/)]);
    expect(two.cancelTypedPress).not.toHaveBeenCalled();
    cleanup();
    const unnamed = await sayCancel([delivery("t-1", { route: "typed", typed_state: "waiting", wait_reason: "agent_busy" })], false);
    expect(unnamed.reported).toEqual([expect.stringMatching(/Say whose press to cancel/)]);
    expect(unnamed.cancelTypedPress).not.toHaveBeenCalled();
  });
});
