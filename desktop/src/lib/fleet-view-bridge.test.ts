import { afterEach, describe, expect, it } from "vitest";
import { createDeckBridge, type DeckBridge } from "./bridge";
import type { FleetControlRequest, FleetViewBridge, FleetViews } from "../test/fleetView";
import dispatcherMessages from "../data/fleet-view.dispatcher.json";

/** Browser fixture inspection seam, analogous to __dadFixtureCards. */
interface FixtureFleetViewHook {
  snapshot(): FleetViews;
  push(next: FleetViews): void;
  calls(): { requests: { dispatcherPaneId: string; force: boolean }[]; controls: FleetControlRequest[] };
}
let bridge: DeckBridge | undefined;
afterEach(async () => { await bridge?.dispose(); bridge = undefined; window.history.replaceState({}, "", "/"); });

describe("desktop/fleet-view — fixture bridge", () => {
  /// Scenario: connect the browser's Fleet fixture and list its saved view several times without opening Fleet. The exact round-three message array is returned and the call log contains no requests or controls.
  it("desktop/fleet-view/013: fixture listing has no compose side effects", async () => {
    window.history.replaceState({}, "", "/?fixture=1&state=docs&fleet-view=1&experimental=1");
    bridge = createDeckBridge("fixture");
    await bridge.connect();
    const fleet = bridge as DeckBridge & Partial<FleetViewBridge>;
    expect(fleet.listFleetViews, "FixtureDeckBridge.listFleetViews is implemented").toBeTypeOf("function");
    expect(fleet.requestFleetView, "FixtureDeckBridge.requestFleetView is implemented").toBeTypeOf("function");
    expect(fleet.sendFleetControl, "FixtureDeckBridge.sendFleetControl is implemented").toBeTypeOf("function");
    for (let i = 0; i < 3; i++) {
      const views = await fleet.listFleetViews!();
      expect(views.dispatchers[0].view?.messages).toEqual(dispatcherMessages);
      expect(views.unownedAgents.length).toBeGreaterThan(0);
    }
    const hook = (window as Window & { __dadFixtureFleetView?: FixtureFleetViewHook }).__dadFixtureFleetView;
    expect(hook, "the browser can inspect and push the fixture's fleet listings").toBeDefined();
    expect(hook!.calls()).toEqual({ requests: [], controls: [] });
  });
});
