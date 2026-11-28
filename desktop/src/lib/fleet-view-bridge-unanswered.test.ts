import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";

/*
 * PRD #2557, round 11 of the 2026-11-28 review — the production Tauri bridge
 * of a Fleet control press. A press the deck did not answer in time reaches
 * the webview as its own error type, without the backend's code in its
 * words, so the Fleet view shows it as uncertain; a refusal the deck answered
 * stays an ordinary error.
 */

const invoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => undefined) }));

const DECK = "deck-000000000000cafe";
const REQUEST = { dispatcherPaneId: "pane-1", revision: 3, viewId: "view-3", sourceComponentId: "go", text: "Merge it.", values: {}, requestId: "fleet-0011" };

describe("desktop/fleet-view — the bridge marks an unanswered press", () => {
  beforeEach(() => invoke.mockReset());

  /** Scenario: the desktop's retry window for an unconfirmed press is the daemon's `CONTROL_RETRY_WINDOW`, two minutes inside the ten minutes the deck remembers a request id. */
  it("holds a press's id for the daemon's retry window", async () => {
    const { FLEET_CONTROL_RETRY_WINDOW_MS } = await import("./bridge");
    const daemon = readFileSync(resolve("../src/fleet_view_store.rs"), "utf8");
    expect(daemon).toContain(`pub const CONTROL_RETRY_WINDOW: Duration = Duration::from_secs(${FLEET_CONTROL_RETRY_WINDOW_MS / 1000});`);
    expect(FLEET_CONTROL_RETRY_WINDOW_MS).toBe(10 * 60_000 - 2 * 60_000);
  });

  /** Scenario: the backend answers a press with the unanswered code, then with an ordinary refusal. The first rejects as `FleetControlUnanswered` with the code taken out of its words; the second rejects with the refusal unchanged. The backend's constant is the same word. */
  it("turns the backend's unanswered code into FleetControlUnanswered and leaves a refusal alone", async () => {
    const { TauriDeckBridge, FLEET_CONTROL_UNANSWERED, FleetControlUnanswered, isFleetControlUnanswered } = await import("./bridge");
    const backend = readFileSync(resolve("src-tauri/src/lib.rs"), "utf8");
    expect(backend).toContain(`const FLEET_CONTROL_UNANSWERED: &str = "${FLEET_CONTROL_UNANSWERED}";`);
    const bridge = new TauriDeckBridge();
    const caught = (promise: Promise<unknown>) => promise.then(() => undefined, (error: unknown) => error);

    invoke.mockRejectedValueOnce(`${FLEET_CONTROL_UNANSWERED}: the deck took the press but did not answer FleetControl within 15s`);
    const unanswered = await caught(bridge.sendFleetControl(REQUEST, DECK));
    expect(unanswered).toBeInstanceOf(FleetControlUnanswered);
    expect((unanswered as Error).message).toBe("the deck took the press but did not answer FleetControl within 15s");
    expect(isFleetControlUnanswered(unanswered)).toBe(true);
    expect(invoke).toHaveBeenLastCalledWith("fleet_view_control", { deckId: DECK, ...REQUEST });

    invoke.mockRejectedValueOnce("fleet-control: deck_busy: the deck was too busy to take this within 5s; nothing was changed or sent, try again");
    const refused = await caught(bridge.sendFleetControl(REQUEST, DECK));
    expect(refused).not.toBeInstanceOf(FleetControlUnanswered);
    expect(isFleetControlUnanswered(refused)).toBe(false);
  });
});
