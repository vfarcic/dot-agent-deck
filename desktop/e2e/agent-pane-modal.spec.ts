import { expect } from "@playwright/test";
import { test } from "./support/load-budget";
import { nextControl } from "./support/host";
import { enterDeck, ROW_EDGE } from "./support/overview";

/**
 * `aria-modal="true"` made true, in the only tier that can tell.
 *
 * PRD #1105's security audit found the pane declaring itself modal over a base
 * screen that is deliberately still MOUNTED — so the rail, the tiles and, above
 * all, the `DeckSelector` that retargets the whole app to another deck kept
 * their place in the tab order behind a full-window dialog. Reaching the
 * selector from there and choosing a deck that runs an agent of the same
 * per-daemon monotonic id promoted THAT agent into the open pane, under the
 * same role and display text, with the user's keystrokes following it.
 *
 * The vitest tier can assert that the `inert` attribute is applied — it does,
 * in `src/AgentPaneDeckIdentity.test.tsx` — and can assert nothing about what the
 * attribute DOES, because jsdom implements no focus semantics for it. So the
 * claim that actually matters, that Tab cannot leave the pane, is only
 * observable here, against a real engine's tab order. Both engines, because
 * `inert` is a comparatively recent platform feature and WebKit is the half of
 * this pair that ships in the packaged app.
 *
 * **PRD #802 narrowed that claim by exactly one control, and narrowing it was
 * the point rather than a concession.** The voice surface is a peer dialog, not
 * background, so `useInertBackground` exempts its trigger — and an exempt
 * control is in the tab order as well as clickable, which is the accessible
 * half of "reachable" and not something to take back with a `tabindex`. So the
 * loop below allows the pane OR that one trigger, by identity, and nothing
 * else: the deck selector, the rail and the other tiles all still fail it. The
 * vitest tier states the same narrowing the same way, as an equality against
 * that single element rather than as an allow-list filter. The trigger cannot
 * retarget the app the way the selector can — voice dispatches against the deck
 * already selected — which is why this one is a peer and the selector is not.
 */
test.describe("the agent pane is a real modal", () => {
  /** Scenario: Close agent opens an interactive confirmation above the inert pane; Escape cancels it without leaving the pane, and confirming returns to the dashboard with that agent removed. */
  test("closes the viewed agent through a reachable confirmation, then returns to the dashboard", async ({ page }) => {
    await page.goto("/?fixture=1&state=docs");
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: ROW_EDGE });
    const pane = page.getByTestId("agent-pane-overlay");
    const stop = pane.getByRole("button", { name: "Close agent", exact: true });
    await stop.click();
    const confirmation = page.getByRole("alertdialog");
    await expect(confirmation).toContainText("Close Desktop implementation?");
    expect(await confirmation.evaluate((node) => node.closest("[inert]") !== null)).toBe(false);
    await expect(confirmation).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(confirmation).toHaveCount(0);
    await expect(pane).toBeVisible();
    await stop.click();
    await confirmation.getByRole("button", { name: "Close agent", exact: true }).click();
    await expect(pane).toHaveCount(0);
    await expect(confirmation).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Agent dashboard" })).toBeVisible();
    await expect(page.getByRole("row", { name: "Open Desktop implementation agent" })).toHaveCount(0);
  });

  /** Scenario: open a PR from the full-screen agent pane in a real browser. The frontmost toolbar accepts focus and clicks while the underlying pane is inert. */
  test("keeps the PR toolbar interactive above the agent pane", async ({ page }) => {
    await page.goto("/?fixture=1&state=docs-pr");
    await page.getByTestId("open-overview").click();
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: ROW_EDGE });
    const pane = page.getByTestId("agent-pane-overlay");
    await expect(pane).toBeVisible();
    await pane.getByTestId("pr-badge-2").click();

    const browser = page.getByTestId("pr-browser");
    await expect(browser).toBeVisible();
    // A second turn lets the pane's sibling observer process the PR overlay.
    await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => done())));
    expect(await pane.evaluate((node) => node.closest("[inert]") !== null)).toBe(true);
    expect(await browser.evaluate((node) => node.closest("[inert]") !== null), "The frontmost PR browser is inert").toBe(false);
    for (const name of ["Back", "Open in browser", "Close pull request"]) {
      const button = browser.getByRole("button", { name });
      expect(await button.evaluate((node) => node.closest("[inert]") !== null), `${name} is inert`).toBe(false);
      await button.focus();
      await expect(button).toBeFocused();
    }
    await browser.getByRole("button", { name: "Back" }).click();
    await expect(browser).toBeVisible();
    await browser.getByRole("button", { name: "Close pull request" }).click();
    await expect(browser).toHaveCount(0);
    await expect(pane).toBeVisible();
  });

  /**
   * Scenario: open Planner's pane from the deck, then press Tab twenty times.
   * Focus never lands outside the pane except on the peer Voice trigger — not on
   * the deck selector behind it, not on the rail, not on another tile — and
   * closing gives all of them back.
   */
  test("contains Tab inside the pane and gives the screen back on close", async ({ page }) => {
    await page.goto("/?fixture=1&state=fleet");
    await enterDeck(page);

    const selector = page.getByTestId("deck-selector-toggle");
    await expect(selector).toBeVisible();
    // Reachable before the pane opens, which is what makes it worth fencing.
    await selector.focus();
    expect(await page.evaluate(() => document.activeElement?.getAttribute("data-testid"))).toBe("deck-selector-toggle");

    await page.getByRole("button", { name: "Open Plan / architecture agent" }).click();
    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();

    // Focus was taken off the background control the click left it near, and
    // put inside the dialog.
    expect(await overlay.evaluate((node) => node.contains(document.activeElement))).toBe(true);

    const voiceTrigger = page.getByTestId("voice-trigger");
    await expect(voiceTrigger).toBeVisible();

    for (let press = 0; press < 20; press += 1) {
      await page.keyboard.press(nextControl(page));
      const inside = await overlay.evaluate((node) => {
        const active = document.activeElement;
        // `<body>` is where a browser parks focus when it wraps past the last
        // tab stop, and it is not a control — only a real element outside the
        // pane would be an escape.
        if (active === null || active === document.body || node.contains(active)) return true;
        // The one peer, by identity rather than by a predicate over roles: any
        // OTHER element outside the pane is still an escape.
        return active.getAttribute("data-testid") === "voice-trigger";
      });
      expect(inside, `Tab #${press + 1} left the agent pane and the Voice trigger`).toBe(true);
    }

    // And the exemption really is an exemption rather than a hole: the trigger
    // itself is outside every `inert`, while the selector below is not.
    expect(await voiceTrigger.evaluate((node) => node.closest("[inert]") !== null)).toBe(false);

    // The deck selector is not merely unfocused: it is inert, so a click cannot
    // reach it either.
    expect(await selector.evaluate((node) => node.closest("[inert]") !== null)).toBe(true);

    await page.keyboard.press("Escape");
    await expect(overlay).toHaveCount(0);
    expect(await selector.evaluate((node) => node.closest("[inert]") !== null)).toBe(false);
    await selector.click();
    await expect(page.getByTestId("deck-selector-menu")).toBeVisible();
  });
});

/**
 * Issue #2555 — a notice in the corner is drawn over the agent pane (the toast
 * stack paints above `.agent-pane-overlay`), so it has to be usable there: its
 * X dismisses it with the pane open, as it does with none. Only a real engine
 * can tell, since jsdom delivers a click to an `inert` button anyway.
 */
test.describe("a notice over the agent pane", () => {
  /** Thanks the user for starring, so the star notice is in the corner. */
  async function starNotice(page: import("@playwright/test").Page) {
    await page.goto("/?fixture=1&state=docs&star=1");
    await page.getByRole("alertdialog", { name: "Enjoying dot-agent-deck?" }).getByRole("button", { name: "s Star" }).click();
    const toast = page.getByTestId("star-toast");
    await expect(toast).toContainText("Thanks for starring!");
    return toast;
  }

  /** Scenario: with no agent pane open, the star notice's X dismisses it — the control for the next test. */
  test("dismisses a notice with no pane open", async ({ page }) => {
    const toast = await starNotice(page);
    await toast.getByRole("button", { name: "Dismiss star message" }).click({ timeout: 5_000 });
    await expect(toast).toHaveCount(0);
  });

  /** Scenario: open an agent's pane while the star notice is in the corner, then click the notice's X. The notice goes away and the pane stays open; the deck selector behind the pane is still out of reach. */
  test("dismisses a notice drawn over an open pane", async ({ page }) => {
    const toast = await starNotice(page);
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: ROW_EDGE });
    const pane = page.getByTestId("agent-pane-overlay");
    await expect(pane).toBeVisible();
    await expect(toast).toBeVisible();
    await toast.getByRole("button", { name: "Dismiss star message" }).click({ timeout: 5_000 });
    await expect(toast).toHaveCount(0);
    await expect(pane).toBeVisible();
    expect(await page.getByTestId("deck-selector-toggle").evaluate((node) => node.closest("[inert]") !== null)).toBe(true);
  });

  /** Scenario: on the deck screen, open an agent's pane and from it a pull request, with the star notice in the corner. The notice is drawn over the pull request page, and its X dismisses it while the page stays open. */
  test("dismisses a notice drawn over a page opened from the deck's pane", async ({ page }) => {
    await page.goto("/?fixture=1&state=docs-pr&star=1&experimental=1");
    await page.getByRole("alertdialog", { name: "Enjoying dot-agent-deck?" }).getByRole("button", { name: "s Star" }).click();
    const toast = page.getByTestId("star-toast");
    await expect(toast).toContainText("Thanks for starring!");
    await enterDeck(page);
    await page.getByRole("button", { name: "Open Desktop implementation agent" }).click();
    const pane = page.getByTestId("agent-pane-overlay");
    await expect(pane).toBeVisible();
    await pane.getByTestId("pr-badge-2").click();
    const browser = page.getByTestId("pr-browser");
    await expect(browser).toBeVisible();
    await toast.getByRole("button", { name: "Dismiss star message" }).click({ timeout: 5_000 });
    await expect(toast).toHaveCount(0);
    await expect(browser).toBeVisible();
  });
});
