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

  /// Scenario: the backend answers a control press with a refusal that carries the deck's refusal code. The bridge rejects with an Error whose code is that code and whose words are the deck's sentence alone, and it is not an unanswered press; a refusal with no code has none. The backend's marker is the same word.
  it("desktop/fleet-view/049: a refusal's code reaches the webview beside the deck's sentence, never in it", async () => {
    const { TauriDeckBridge, isFleetControlUnanswered } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const caught = (promise: Promise<unknown>) => promise.then(() => undefined, (error: unknown) => error as { message?: string; code?: string });
    const sentence = "daemon returned error: the view this control was pressed in (revision 3) is no longer shown; nothing was sent";
    invoke.mockRejectedValueOnce(`fleet_control_refused: (stale_view) ${sentence}`);
    const stale = await caught(bridge.sendFleetControl(REQUEST, DECK));
    expect(stale).toBeInstanceOf(Error);
    expect({ code: stale?.code, message: stale?.message }).toEqual({ code: "stale_view", message: sentence });
    expect(isFleetControlUnanswered(stale)).toBe(false);

    invoke.mockRejectedValueOnce(sentence);
    const plain: unknown = await caught(bridge.sendFleetControl(REQUEST, DECK));
    expect(plain instanceof Error ? plain.message : plain, "a refusal with no code keeps its words").toBe(sentence);
    expect((plain as { code?: string }).code).toBeUndefined();

    const backend = readFileSync(resolve("src-tauri/src/lib.rs"), "utf8");
    expect(backend).toContain('const FLEET_CONTROL_REFUSED: &str = "fleet_control_refused";');
  });

  /// Scenario: Check again asks the backend about a press, and the deck answers that it refused it, with its refusal code beside the sentence. The bridge's answer carries that code; one with no code, or with something that is not a string, has none.
  it("desktop/fleet-view/049: a refusal found by Check again carries the deck's code", async () => {
    const { TauriDeckBridge } = await import("./bridge");
    const bridge = new TauriDeckBridge();
    const message = "the view this control was pressed in (revision 3) is no longer shown; nothing was sent";
    invoke.mockResolvedValueOnce({ outcome: "refused", message, code: "stale_view" });
    expect(await bridge.typedPressStatus("fleet-0011", DECK)).toEqual({ outcome: "refused", message, code: "stale_view" });
    expect(invoke).toHaveBeenLastCalledWith("typed_press_status", { deckId: DECK, requestId: "fleet-0011" });
    for (const code of [undefined, null, 7]) {
      invoke.mockResolvedValueOnce({ outcome: "refused", message, code });
      expect(await bridge.typedPressStatus("fleet-0011", DECK), `code ${String(code)}`).toEqual({ outcome: "refused", message });
    }
  });
});

/// Scenario: the shell reads and requests one ordinary agent's Brief, passing its pane, expected agent, deck and captured process to the native bridge. Refresh carries force=true; the read returns the same saved row and requesting returns its freshness answer.
it.each(["getBrief", "requestBrief"] as const)("desktop/fleet-view/003: native %s names the ordinary agent", async (method) => {
  const { TauriDeckBridge } = await import("./bridge");
  const bridge = new TauriDeckBridge() as TauriDeckBridgeContract;
  expect(typeof bridge[method], `${method} must be implemented on the real Tauri bridge`).toBe("function");
  if (method === "getBrief") {
    const row = { dispatcherPaneId: "pane-ordinary", agentId: "ordinary", name: "Ordinary agent", status: "working", view: null, checkedRefs: {}, askedAt: null, notAnswering: false, deliveries: [] };
    invoke.mockResolvedValueOnce(row);
    expect(await bridge.getBrief("pane-ordinary", "ordinary", DECK, "listed-process")).toEqual(row);
    expect(invoke).toHaveBeenLastCalledWith("get_brief", { deckId: DECK, paneId: "pane-ordinary", agentId: "ordinary", incarnation: "listed-process" });
  } else {
    const asked = { asked: true, askedAt: "2026-12-26T10:00:00Z" };
    for (const force of [false, true]) {
      invoke.mockResolvedValueOnce(asked);
      expect(await bridge.requestBrief("pane-ordinary", "ordinary", force, DECK, "listed-process")).toEqual(asked);
      expect(invoke).toHaveBeenLastCalledWith("request_brief", { deckId: DECK, paneId: "pane-ordinary", agentId: "ordinary", force, incarnation: "listed-process" });
    }
  }
});

type TauriDeckBridgeContract = import("./bridge").TauriDeckBridge & import("../test/briefView").BriefMethods;
