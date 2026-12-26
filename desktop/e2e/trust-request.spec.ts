import { expect, type Page } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * Issue #2330 — a deck refused to start an orchestration that is not approved
 * as its config now reads (an agent's dispatch, a schedule firing) and asks
 * every attached client to show the review, as a user sees it in the app.
 *
 * Driven through the real live bridge over a mocked Tauri IPC, like
 * `deck-reconnect.spec.ts`: the bundle cannot tell this from the desktop
 * crate, so the snapshot mapping and the commands the review sends run as
 * they ship. The mock records each trust command it is sent, and
 * `window.__dadEmit` delivers a deck's next snapshot.
 */

const LOCAL = "deck-0000000000002330";
const REMOTE = "deck-0000000000002331";
const HOST = "deploy@build-box";

type Request = { id: number; project: string; configDir: string; orchestration: string; digest: string; askedBy: string };

const REQUEST: Request = { id: 4, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch" };

/** An agent the local deck runs, for the user to be in. */
const BUILDER = { id: "agent-1", paneId: "pane-1", displayName: "Builder", agentType: "claude", status: "working", toolCount: 0, rows: 32, cols: 120, incarnation: `process-${LOCAL}`, tab: { kind: "dashboard" } };

function snapshot(deckId: string, requests: Request[], agents: unknown[] = []) {
  const local = deckId === LOCAL;
  return {
    connection: {
      status: "connected",
      deckId,
      deckKind: local ? "local" : "remote",
      socketPath: local ? "/var/tmp/trust-request-browser.sock" : HOST,
      clientProtocolVersion: 10,
      serverProtocolVersion: 10,
      clientBuildVersion: "0.50.0",
      daemonBuildVersion: "0.50.0",
      runningAgentCount: 0,
      incarnation: `process-${deckId}`,
      ...(requests.length ? { trustRequests: requests } : {}),
    },
    agents,
    protocolVersion: 10,
    source: "daemon",
    fleet: [LOCAL, REMOTE],
    observed: [
      { deckId: LOCAL, label: "/var/tmp/trust-request-browser.sock", deckKind: "local" },
      { deckId: REMOTE, label: HOST, deckKind: "remote" },
    ],
  };
}

type Call = { command: string; args: Record<string, unknown> };
type MockWindow = Window & { __dadCalls: Call[]; __dadEmit: (payload: unknown) => void; __dadListening: () => boolean };

/** The app on its live bridge, the local deck connected with nothing pending, and the remote deck listing `remote`. */
async function open(page: Page, remote: Request[], before?: () => Promise<void>, localAgents: unknown[] = []): Promise<void> {
  await page.addInitScript(({ local }) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<string, number[]>();
    const calls: { command: string; args: Record<string, unknown> }[] = [];
    let next = 0;
    const emit = (payload: unknown) => {
      for (const id of listeners.get("desktop://snapshot") ?? []) callbacks.get(id)?.({ event: "desktop://snapshot", id, payload });
    };
    const view = (args: Record<string, unknown>, state: string) => ({
      kind: "review",
      project: args.path,
      orchestration: args.orchestration,
      state,
      roles: [{ name: "coder", command: "claude --model haiku", start: true, clear: false, prompt: ["Work the task."] }],
      removedRoles: [],
      digest: "ab12",
    });
    Object.defineProperty(window, "__dadCalls", { value: calls });
    Object.defineProperty(window, "__dadEmit", { value: emit });
    Object.defineProperty(window, "__dadListening", { value: () => (listeners.get("desktop://snapshot") ?? []).length > 0 });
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
        if (command === "desktop_bootstrap") return local;
        if (command === "desktop_project_trust_state") {
          calls.push({ command, args });
          return view(args, "never_approved");
        }
        if (command === "desktop_approve_project_trust") {
          calls.push({ command, args });
          return view(args, "approved");
        }
        if (command === "desktop_deny_trust_request") {
          calls.push({ command, args });
          return null;
        }
        if (command === "desktop_features") return {};
        if (command === "desktop_get_settings") return { settings: { version: 1, appearance: { mode: "light" }, zoom: { level: 1 } } };
        if (command === "desktop_set_zoom") return args.level;
        return { ok: true };
      },
    } });
    Object.defineProperty(window, "__TAURI_EVENT_PLUGIN_INTERNALS__", {
      value: { unregisterListener: (_event: string, id: number) => callbacks.delete(id) },
    });
  }, { local: snapshot(LOCAL, [], localAgents) });
  await page.goto("/?live=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  // The remote deck's watcher reports after the bootstrap, as the crate's do —
  // once the bridge listens, or the snapshot is emitted to nobody (seen on
  // WebKit, whose start is slower).
  await page.waitForFunction(() => (window as unknown as MockWindow).__dadListening());
  await before?.();
  await page.evaluate((payload) => (window as unknown as MockWindow).__dadEmit(payload), snapshot(REMOTE, remote));
}

async function calls(page: Page, command: string): Promise<Record<string, unknown>[]> {
  return page.evaluate((name) => (window as unknown as MockWindow).__dadCalls.filter((call) => call.command === name).map((call) => call.args), command);
}

function review(page: Page) {
  return page.getByRole("alertdialog", { name: "Review project commands" });
}

test.describe("An in-deck approval request (issue #2330)", () => {
  /** Scenario: the remote deck lists a request after a refused dispatch. The review comes up on its own naming that deck and what asked, with Deny and Approve; Approve sends the approval of the text shown to that deck, the review closes, and the app says the dispatch starts when it is retried. */
  test("Approve sends the approval to the deck that asked", async ({ page }) => {
    await open(page, [REQUEST]);
    const dialog = review(page);
    await expect(dialog).toBeVisible();
    await expect(dialog.getByTestId("project-trust-deck")).toHaveText(HOST);
    await expect(dialog.getByTestId("project-trust-asked-by")).toHaveText("dispatch");
    await expect(dialog).toContainText("The deck refused to start this orchestration because it is not approved as its config now reads.");
    await expect(dialog.getByTestId("project-trust-command")).toHaveText("claude --model haiku");
    await expect(dialog.getByRole("button", { name: "Deny", exact: true })).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByRole("button", { name: "Approve", exact: true })).toBeInViewport({ ratio: 1 });

    await dialog.getByRole("button", { name: "Approve", exact: true }).click();

    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toContainText("Approved orchestration 'team'. It starts when dispatch tries again.");
    expect(await calls(page, "desktop_approve_project_trust")).toEqual([{ deckId: REMOTE, path: "/srv/demo", orchestration: "team", digest: "ab12" }]);
    expect(await calls(page, "desktop_deny_trust_request")).toEqual([]);
  });

  /** Scenario: the user clicks Deny. The deck that asked is told by the request's number, the review closes, and the app says the deck will not ask about this text again until it restarts. */
  test("Deny sends the decline to the deck that asked", async ({ page }) => {
    await open(page, [REQUEST]);
    const dialog = review(page);
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Deny", exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toContainText("Declined orchestration 'team'. The deck will not ask about this text again until it restarts.");
    expect(await calls(page, "desktop_deny_trust_request")).toEqual([{ deckId: REMOTE, id: 4, digest: "ab12" }]);
    expect(await calls(page, "desktop_approve_project_trust")).toEqual([]);
  });

  /** Scenario: the review comes up at 300% zoom in the smallest window the app allows. Its text shows at least one line above Deny and Approve rather than shrinking to nothing, and the dialog scrolls to reach Deny, which still declines it. */
  test("shows a line of the review above its buttons in the shortest window", async ({ page }) => {
    // 1024x680, the window's minimum size, at the largest zoom level, 3.
    await page.setViewportSize({ width: 341, height: 227 });
    await open(page, [REQUEST]);
    const dialog = review(page);
    await expect(dialog).toBeVisible();
    const body = dialog.getByTestId("project-trust-body");
    const shown = await body.evaluate((element) => {
      const style = getComputedStyle(element);
      const text = element.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
      return text / parseFloat(style.lineHeight);
    });
    expect(shown).toBeGreaterThanOrEqual(1);
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await dialog.getByRole("button", { name: "Deny", exact: true }).click();
    await expect(dialog).toBeHidden();
    expect(await calls(page, "desktop_deny_trust_request")).toEqual([{ deckId: REMOTE, id: 4, digest: "ab12" }]);
  });

  /** Scenario: Esc pressed the moment the review comes up does nothing; once it has been up a moment, Esc declines it. */
  test("Esc declines only once the review has been up a moment", async ({ page }) => {
    await open(page, [REQUEST]);
    const dialog = review(page);
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    expect(await calls(page, "desktop_deny_trust_request")).toEqual([{ deckId: REMOTE, id: 4, digest: "ab12" }]);
  });

  /** Scenario: Space, or the mouse button, goes down on Approve or Deny as the review comes up and is let go once the review takes an answer. Nothing is sent and the review stays; the same press made afterwards answers it. */
  for (const how of ["Space", "mouse"] as const) {
    for (const label of ["Approve", "Deny"] as const) {
      test(`a ${how} press held on ${label} while the review arms does not answer it`, async ({ page }) => {
        // The page's clock stands still from before the review comes up, so the
        // press meets it unarmed however slow the machine is.
        await page.clock.install();
        await open(page, [REQUEST], () => page.clock.pauseAt(Date.now() + 60_000));
        const dialog = review(page);
        const button = dialog.getByRole("button", { name: label, exact: true });
        await expect(button).toBeVisible();
        if (how === "Space") await button.focus();
        else await button.hover();
        const down = () => (how === "Space" ? page.keyboard.down("Space") : page.mouse.down());
        const up = () => (how === "Space" ? page.keyboard.up("Space") : page.mouse.up());
        await down();
        await expect(dialog).toHaveAttribute("data-keys-ready", "false");
        await page.clock.runFor(1_000);
        await expect(dialog).toHaveAttribute("data-keys-ready", "true");
        await up();
        await expect(dialog).toBeVisible();
        expect(await calls(page, "desktop_approve_project_trust")).toEqual([]);
        expect(await calls(page, "desktop_deny_trust_request")).toEqual([]);

        await page.clock.resume();
        await down();
        await up();
        await expect(dialog).toBeHidden();
        expect(await calls(page, label === "Approve" ? "desktop_approve_project_trust" : "desktop_deny_trust_request")).toHaveLength(1);
      });
    }
  }

  /** Scenario: the request is answered in the TUI while the review is open, so the deck's next snapshot no longer lists it. The review closes on its own, the app says it was answered elsewhere, and nothing is sent. */
  test("closes when the request is answered elsewhere", async ({ page }) => {
    await open(page, [REQUEST]);
    const dialog = review(page);
    await expect(dialog).toBeVisible();
    await page.evaluate((payload) => (window as unknown as MockWindow).__dadEmit(payload), snapshot(REMOTE, []));
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toContainText("The approval request for orchestration 'team' was answered elsewhere.");
    expect(await calls(page, "desktop_deny_trust_request")).toEqual([]);
    expect(await calls(page, "desktop_approve_project_trust")).toEqual([]);
  });

  /** Scenario: the user is in an agent's pane when a deck asks for an approval. The pane stays on screen and is not covered, and a marker saying "1 approval waiting" is on screen over it; clicking the marker opens the review over the pane, naming the deck that asked. */
  test("says an approval is waiting while an agent's pane is open", async ({ page }) => {
    await open(page, [REQUEST], async () => {
      await page.getByRole("row", { name: "Open Builder agent", exact: true }).locator(".overview-state .status-label").click();
      await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
    }, [BUILDER]);
    const marker = page.getByRole("button", { name: /1 approval waiting/ });
    await expect(marker).toBeInViewport({ ratio: 1 });
    await expect(review(page)).toHaveCount(0);
    await marker.click();
    const dialog = review(page);
    await expect(dialog).toBeVisible();
    await expect(dialog.getByTestId("project-trust-deck")).toHaveText(HOST);
    await expect(dialog.getByRole("button", { name: "Approve", exact: true })).toBeInViewport({ ratio: 1 });
    await expect(page.getByTestId("agent-pane-overlay")).toBeAttached();
    await expect(marker).toHaveCount(0);
  });

  /** Scenario: an approval waits while the user is on the dashboard, in an agent's pane, and in New agent, in a wide window, the smallest one and a narrow one. The marker is on screen each time, and no other button, the pane or the dialog is under it. */
  test("the waiting approval's marker covers nothing", async ({ page }) => {
    const marker = page.getByTestId("trust-waiting-marker");
    const covered = () => marker.evaluate((bar) => {
      const box = bar.getBoundingClientRect();
      return [...document.querySelectorAll("button, input, .rail, .deck-main, .new-agent-dialog, .agent-pane-overlay > *")]
        .filter((node) => !bar.contains(node) && node.checkVisibility())
        .filter((node) => {
          const at = node.getBoundingClientRect();
          // What its own scrolling region cuts off is not on screen there.
          let bottom = at.bottom;
          for (let up = node.parentElement; up; up = up.parentElement) if (getComputedStyle(up).overflowY !== "visible") bottom = Math.min(bottom, up.getBoundingClientRect().bottom);
          return at.width > 0 && at.top < box.bottom && bottom > box.top + 0.5 && at.left < box.right && at.right > box.left;
        })
        .map((node) => `${node.tagName}.${node.className} ${node.textContent?.slice(0, 30)}`);
    });
    for (const [width, height] of [[1600, 1000], [1024, 680], [420, 700]]) {
      await page.setViewportSize({ width, height });
      await page.goto("/?fixture=1&state=docs&substrate=1&repository=waiting");
      await expect(marker.getByRole("button")).toBeInViewport({ ratio: 1 });
      expect(await covered(), `the dashboard at ${width}`).toEqual([]);
      await page.getByTestId("overview-new-agent").click();
      await expect(page.getByTestId("new-agent-repository")).toBeVisible();
      await expect(marker.getByRole("button")).toBeInViewport({ ratio: 1 });
      expect(await covered(), `New agent at ${width}`).toEqual([]);
      await page.getByRole("button", { name: "Discard" }).click();
      await page.getByRole("row", { name: /^Open / }).first().locator(".overview-state .status-label").click();
      await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
      await expect(marker.getByRole("button")).toBeInViewport({ ratio: 1 });
      expect(await covered(), `the agent's pane at ${width}`).toEqual([]);
    }
  });

  /** Scenario: a deck asks for an approval while the user is in an agent's pane, and the user goes back to the dashboard. The review comes up on its own. */
  test("opens a held review once the pane closes", async ({ page }) => {
    await open(page, [REQUEST], async () => {
      await page.getByRole("row", { name: "Open Builder agent", exact: true }).locator(".overview-state .status-label").click();
      await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
    }, [BUILDER]);
    await expect(review(page)).toHaveCount(0);
    await page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Back to dashboard" }).click();
    await expect(review(page)).toBeVisible();
  });
});
