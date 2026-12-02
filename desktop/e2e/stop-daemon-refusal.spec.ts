import { expect, type Page } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * PRD #1790 review R10 — a refused Stop daemon in the desktop app, in the
 * words the TUI's Stop dialog uses for the same refusal (CLAUDE.md rule 22):
 * `Stop refused`, the daemon's summary, one line per agent that holds the stop
 * up, and the CLI's way to stop anyway. Tauri's IPC is mocked, and the crate's
 * rejection is the object `DesktopActionError::StopRefused` serialises to.
 */

const DECK = "deck-0000000000001790";
const SUMMARY = "daemon has 2 managed agent(s) running; pass --force to terminate them";
const HELD_BY = [
  "reviewer — starts over without its conversation; its saved task is not sent. The agent cannot be restored with its conversation yet.",
  "scratch-shell — will not come back. The deck has no record of how the agent was started.",
];
const STOP_ANYWAY = "To stop anyway, run: dot-agent-deck daemon stop --force";

function snapshot() {
  const agents = [
    { id: "7", displayName: "reviewer", agentType: "opencode", status: "idle" },
    { id: "8", displayName: "scratch-shell", agentType: "shell", status: "idle" },
  ];
  return {
    connection: {
      status: "connected", deckKind: "remote", deckId: DECK, socketPath: "deploy@build-box",
      clientProtocolVersion: 10, serverProtocolVersion: 10,
      clientBuildVersion: "0.51.0", daemonBuildVersion: "0.51.0",
      daemonDetected: true, runningAgentCount: agents.length,
    },
    agents: agents.map((agent) => ({ ...agent, paneId: `pane-${agent.id}`, toolCount: 0, rows: 32, cols: 120, incarnation: `refusal-${agent.id}`, tab: { kind: "dashboard" } })),
    protocolVersion: 10, source: "daemon", fleet: [DECK],
  };
}

/**
 * Load the dashboard against one live remote deck whose daemon refuses Stop,
 * with Tauri's IPC mocked. Every `stop_daemon` the app sends is counted on
 * `window.__stopDaemonCalls`.
 */
async function openDeck(page: Page): Promise<void> {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.addInitScript(([initial, refusal]) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    let next = 0;
    const calls: unknown[] = [];
    Object.defineProperty(window, "__stopDaemonCalls", { value: calls });
    Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {
      transformCallback: (callback: (event: unknown) => void) => { const id = ++next; callbacks.set(id, callback); return id; },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") return args.handler;
        if (command === "plugin:event|unlisten") return;
        if (command === "desktop_bootstrap" || command === "desktop_get_snapshot") return initial;
        if (command === "desktop_features") return {};
        if (command === "desktop_get_settings") {
          const mode = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
          return { settings: { version: 1, appearance: { mode }, zoom: { level: 1 } } };
        }
        if (command === "desktop_set_zoom") return args.level;
        if (command === "desktop_run_action" && (args.action as { type?: string } | undefined)?.type === "stop_daemon") {
          calls.push(args.action);
          throw refusal;
        }
        return { ok: true };
      },
    } });
    Object.defineProperty(window, "__TAURI_EVENT_PLUGIN_INTERNALS__", {
      value: { unregisterListener: (_event: string, id: number) => callbacks.delete(id) },
    });
  }, [snapshot(), { message: [SUMMARY, ...HELD_BY, STOP_ANYWAY].join("\n"), summary: SUMMARY, stopHeldBy: HELD_BY }] as const);
  await page.goto("/?live=1");
  await expect(page.locator(`[data-testid="daemon-group"][data-daemon-id="${DECK}"]`)).toHaveAttribute("data-deck-connected", "yes");
}

test.describe("a refused Stop daemon (PRD #1790 review R10)", () => {
  /**
   * Scenario: on the dashboard, press Stop daemon on a remote deck whose
   * daemon runs an agent that would start over and one that would not come
   * back, and confirm. The daemon refuses, and the dialog turns into
   * `Stop refused` with the daemon's sentence, one line per agent with what
   * would become of it and why, and `To stop anyway, run: dot-agent-deck
   * daemon stop --force`, with OK as its only button; no toast repeats it,
   * and OK closes it with nothing else sent.
   */
  test("shows the TUI's refusal in the dialog that asked", async ({ page }) => {
    await openDeck(page);
    const card = page.locator(`[data-testid="daemon-group"][data-daemon-id="${DECK}"]`);
    await card.getByTestId("daemon-stop").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Stop the daemon on deploy@build-box?");
    await dialog.getByRole("button", { name: "Stop daemon" }).click();

    const refused = page.getByTestId("confirm-refusal");
    await expect(refused.getByRole("heading")).toHaveText("Stop refused");
    await expect(refused).toContainText(SUMMARY);
    await expect(refused.getByRole("listitem")).toHaveText(HELD_BY);
    await expect(refused).toContainText(STOP_ANYWAY);
    await expect(refused.getByRole("button")).toHaveText(["OK"]);
    // The dialog fits the window: its OK is on screen.
    await expect(refused.getByRole("button", { name: "OK" })).toBeInViewport();
    await expect(page.getByText(SUMMARY)).toHaveCount(1);

    await refused.getByRole("button", { name: "OK" }).click();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    expect(await page.evaluate(() => (window as unknown as { __stopDaemonCalls: unknown[] }).__stopDaemonCalls)).toEqual([{ type: "stop_daemon", deckId: DECK }]);
  });
});
