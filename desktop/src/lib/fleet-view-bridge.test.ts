import { afterEach, describe, expect, it } from "vitest";
import { createDeckBridge, type DeckBridge } from "./bridge";
import type { BriefMethods } from "../test/briefView";
import type { FleetDispatcher } from "../types";
import dispatcherMessages from "../data/fleet-view.dispatcher.json";

/** One ordinary agent's saved page; the production fixture owns all bridge behaviour. */
interface FixtureBriefHook {
  snapshot(): FleetDispatcher;
  calls(): { reads: { paneId: string; agentId: string }[]; requests: unknown[]; controls: unknown[]; inputs: unknown[] };
}
let bridge: DeckBridge | undefined;
afterEach(async () => { await bridge?.dispose(); bridge = undefined; window.history.replaceState({}, "", "/"); });

describe("desktop/fleet-view — per-agent fixture bridge", () => {
  /// Scenario: connect the ordinary-agent browser fixture with no experimental parameter and read its Brief three times. The exact round-three page is returned, every read names this agent, and no compose request or press occurs.
  it("desktop/fleet-view/013: fixture reads have no compose side effects", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=docs&brief=1");
    bridge = createDeckBridge("fixture");
    const [snapshot] = await bridge.connect();
    const backend = bridge as DeckBridge & Partial<BriefMethods>;
    expect(backend.getBrief, "FixtureDeckBridge.getBrief is implemented").toBeTypeOf("function");
    expect(backend.requestBrief, "FixtureDeckBridge.requestBrief is implemented").toBeTypeOf("function");
    const hook = (window as Window & { __dadFixtureBrief?: FixtureBriefHook }).__dadFixtureBrief;
    expect(hook, "the browser can inspect one ordinary agent's Brief").toBeDefined();
    const row = hook!.snapshot();
    expect(snapshot.agents.find((agent) => agent.id === row.agentId)?.displayName).toBe("Plan / architecture");
    for (let at = 0; at < 3; at += 1) expect((await backend.getBrief!(row.dispatcherPaneId, row.agentId, snapshot.connection.deckId, snapshot.agents.find((agent) => agent.id === row.agentId)?.incarnation)).view?.messages).toEqual(dispatcherMessages);
    expect(hook!.calls()).toEqual({ reads: Array(3).fill({ paneId: row.dispatcherPaneId, agentId: row.agentId }), requests: [], controls: [], inputs: [] });
  });
});
