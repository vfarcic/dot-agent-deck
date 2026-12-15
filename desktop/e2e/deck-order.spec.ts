import { expect, type Page } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * Issue #2801 — the decks on the dashboard keep the order the user gave them.
 *
 * Driven through the real live bridge over a mocked Tauri IPC, like
 * `deck-reconnect.spec.ts`: the bundle cannot tell this from the desktop crate,
 * so the bridge's own arrival-ordered fleet runs as it ships. Here rather than
 * only in vitest because a drag is something only a real engine performs:
 * jsdom has no drag-and-drop of its own, so the jsdom tests can only fire the
 * events a drag would.
 */

const LOCAL = "deck-0000000000002801";
const ALPHA = "deck-000000000000a1fa";
const BETA = "deck-000000000000be7a";
const ALL = [LOCAL, ALPHA, BETA];

const OBSERVED = [
  { deckId: LOCAL, label: "/var/tmp/deck-order-browser.sock", deckKind: "local" },
  { deckId: ALPHA, label: "deploy@alpha:2222", deckKind: "remote", name: "alpha" },
  { deckId: BETA, label: "deploy@beta:2222", deckKind: "remote", name: "beta" },
];

function snapshot(deckId: string) {
  const observed = OBSERVED.find((deck) => deck.deckId === deckId)!;
  return {
    connection: {
      status: "connected",
      deckId,
      deckKind: observed.deckKind,
      socketPath: observed.label,
      clientProtocolVersion: 10,
      clientBuildVersion: "0.45.0",
      serverProtocolVersion: 10,
      daemonBuildVersion: "0.45.0",
    },
    agents: [],
    protocolVersion: 10,
    source: "daemon",
    allDecks: true,
    fleet: ALL,
    observed: OBSERVED,
  };
}

type Snapshot = ReturnType<typeof snapshot>;
type MockWindow = Window & { __dadEmit: (payload: Snapshot) => void };

/** The app over three decks, the two remote ones answering in `answering` order. */
async function threeDecks(page: Page, answering: string[]) {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.addInitScript(({ local }) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<string, number[]>();
    let next = 0;
    const emit = (payload: unknown) => {
      for (const id of listeners.get("desktop://snapshot") ?? []) callbacks.get(id)?.({ event: "desktop://snapshot", id, payload });
    };
    Object.defineProperty(window, "__dadEmit", { value: emit });
    Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {
      transformCallback: (callback: (event: unknown) => void) => {
        const id = ++next;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") {
          const event = String(args.event);
          listeners.set(event, [...(listeners.get(event) ?? []), Number(args.handler)]);
          return args.handler;
        }
        if (command === "plugin:event|unlisten") {
          const event = String(args.event);
          listeners.set(event, (listeners.get(event) ?? []).filter((id) => id !== args.eventId));
          return;
        }
        // The crate's `desktop_bootstrap` answers the selected deck alone.
        if (command === "desktop_bootstrap") return local;
        if (command === "desktop_features") return {};
        if (command === "desktop_get_settings") return { settings: { version: 1, appearance: { mode: "light" }, zoom: { level: 1 } } };
        if (command === "desktop_set_zoom") return args.level;
        return { ok: true };
      },
    } });
    Object.defineProperty(window, "__TAURI_EVENT_PLUGIN_INTERNALS__", {
      value: { unregisterListener: (_event: string, id: number) => callbacks.delete(id) },
    });
  }, { local: snapshot(LOCAL) });
  await page.goto("/?live=1");
  await expect(section(page, LOCAL)).toHaveAttribute("data-deck-connected", "yes");
  await answer(page, answering);
}

/** The remote decks' watchers report, in this order. */
async function answer(page: Page, deckIds: string[]) {
  for (const deckId of deckIds) {
    await page.evaluate((payload) => (window as unknown as MockWindow).__dadEmit(payload), snapshot(deckId));
    await expect(section(page, deckId)).toHaveAttribute("data-deck-connected", "yes");
  }
}

function section(page: Page, deckId: string) {
  return page.locator(`[data-testid="daemon-group"][data-daemon-id="${deckId}"]`);
}

/** The decks' sections, top to bottom. */
async function shownOrder(page: Page): Promise<(string | null)[]> {
  return page.getByTestId("daemon-group").evaluateAll((sections) => sections.map((node) => node.getAttribute("data-daemon-id")));
}

test.describe("the decks keep the order the user gave them (issue #2801)", () => {
  /// Scenario: Three decks show in the configured order. The user drags the last deck's handle onto the top half of the middle deck, and it moves above it.
  /// After a restart of the app, with the decks' daemons answering in the configured order again, the decks are still in the order the user dragged them into.
  test("desktop/deck-order/008: a dragged deck stays where it was dropped, across a restart", async ({ page }) => {
    await threeDecks(page, [ALPHA, BETA]);
    await expect.poll(() => shownOrder(page)).toEqual(ALL);

    const handle = section(page, BETA).getByTestId("daemon-drag-handle");
    await expect(handle).toHaveAccessibleName("Move beta");
    await handle.dragTo(section(page, ALPHA), { targetPosition: { x: 200, y: 6 } });
    await expect.poll(() => shownOrder(page)).toEqual([LOCAL, BETA, ALPHA]);

    await page.reload();
    await expect(section(page, LOCAL)).toHaveAttribute("data-deck-connected", "yes");
    await answer(page, [ALPHA, BETA]);
    await expect.poll(() => shownOrder(page)).toEqual([LOCAL, BETA, ALPHA]);
  });

  /// Scenario: Three decks show in the configured order. The user presses Refresh, and the last deck's daemon answers before the middle one's; the decks stay in the order they were in.
  test("desktop/deck-order/009: a Refresh does not reorder the decks by which daemon answers first", async ({ page }) => {
    await threeDecks(page, [ALPHA, BETA]);
    await expect.poll(() => shownOrder(page)).toEqual(ALL);

    await page.getByTestId("overview-refresh").click();
    await answer(page, [BETA, ALPHA]);
    await expect.poll(() => shownOrder(page)).toEqual(ALL);
  });
});
