import { expect, test, type Locator, type Page } from "@playwright/test";
import { nextControl } from "./support/host";

/**
 * PR #2491 decision 2026-11-25 — the Dashboard kept uncluttered, in a real
 * browser at a phone's width and a desktop's, in Chromium and WebKit:
 *
 * - the top bar's ⋯ ("More") and each daemon's ⋯ are reached with Tab, open
 *   with Enter on their first item and close with Escape back onto ⋯, and
 *   their menus stay inside the window;
 * - Needs you only, from the top bar's ⋯, keeps the rows whose status asks for
 *   the user and shows a chip beside Filter that turns it off in one press.
 *
 * The fixture scene `/?fixture=1&state=docs-fleet` shows two daemons, so each
 * has a ⋯ holding Move up and Move down.
 */

const WIDTHS = [375, 1440] as const;
const TOLERANCE = 0.5;

async function openScene(page: Page): Promise<void> {
  await page.goto("/?fixture=1&state=docs-fleet");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByRole("row", { name: "Open User-path verification agent" })).toBeVisible();
}

/** Press Tab from `start` until `target` has focus, failing after `limit` presses. */
async function tabTo(page: Page, start: Locator, target: Locator, limit = 80): Promise<void> {
  await start.focus();
  for (let at = 0; at < limit; at += 1) {
    if (await target.evaluate((node) => node === document.activeElement)) return;
    await page.keyboard.press(nextControl(page));
  }
  await expect(target).toBeFocused();
}

/** The menu's box is inside the window, and the page does not scroll sideways. */
async function expectInsideWindow(page: Page, menu: Locator, width: number): Promise<void> {
  const box = await menu.boundingBox();
  expect(box).not.toBeNull();
  expect(box!.x).toBeGreaterThanOrEqual(-TOLERANCE);
  expect(box!.x + box!.width).toBeLessThanOrEqual(width + TOLERANCE);
  const sideways = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(sideways).toBeLessThanOrEqual(0);
}

const tableNames = async (page: Page) => (await page.getByRole("row", { name: /^Open .* agent$/ }).evaluateAll((rows) => rows.map((row) => row.getAttribute("aria-label")!.replace(/^Open (.*) agent$/, "$1")))).sort();

for (const width of WIDTHS) {
  test.describe(`at ${width}px`, () => {
    test.use({ viewport: { width, height: 900 } });

    /// Scenario: At this width, Tab from the Filter box to the top bar's ⋯ and press Enter, then Tab to the second daemon's ⋯ and press Enter. Each menu opens with its first enabled item focused and stays inside the window, and Escape closes it back onto its ⋯.
    test(`desktop/more-menu/003 — the ⋯ menus are keyboard reachable and fit the window at ${width}px`, async ({ page }) => {
      await openScene(page);
      const more = page.getByRole("button", { name: "More", exact: true });
      // From the Filter box: Columns and Refresh are hidden on a phone's width, and the ⋯ is not.
      await tabTo(page, page.getByTestId("dashboard-filter-text"), more, 6);
      await expect(more).toHaveAttribute("aria-haspopup", "menu");
      await page.keyboard.press("Enter");
      const menu = page.getByRole("menu", { name: "More", exact: true });
      await expect(menu).toBeVisible();
      await expect(more).toHaveAttribute("aria-expanded", "true");
      const item = menu.getByRole("menuitemcheckbox", { name: "Needs you only" });
      await expect(item).toBeFocused();
      await expect(item).toHaveAttribute("aria-checked", "false");
      await expectInsideWindow(page, menu, width);
      await page.keyboard.press("ArrowDown");
      await expect(item, "one item: ArrowDown wraps to it").toBeFocused();
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
      await expect(more).toBeFocused();

      const daemonMore = page.getByTestId("daemon-more").last();
      await tabTo(page, more, daemonMore);
      const name = await daemonMore.getAttribute("aria-label");
      expect(name).toMatch(/^More for /);
      await page.keyboard.press("Enter");
      const daemonMenu = page.getByRole("menu", { name: name! });
      await expect(daemonMenu).toBeVisible();
      await expect(daemonMenu.getByRole("menuitem", { name: "Move up" })).toBeFocused();
      await expectInsideWindow(page, daemonMenu, width);
      await page.keyboard.press("Escape");
      await expect(daemonMenu).toHaveCount(0);
      await expect(daemonMore).toBeFocused();
    });

    /// Scenario: At this width, turn Needs you only on from the top bar's ⋯. The Table lists only the agent that needs input, the count on the ⋯ matches, and a chip appears beside Filter; pressing the chip brings every row back.
    test(`desktop/dashboard-view/006 — Needs you only keeps the rows that need you, and its chip turns it off at ${width}px`, async ({ page }) => {
      await openScene(page);
      const every = await tableNames(page);
      await expect(page.getByTestId("needs-you-chip")).toHaveCount(0);
      await page.getByRole("button", { name: "More", exact: true }).click();
      await page.getByRole("menuitemcheckbox", { name: "Needs you only" }).click();
      const chip = page.getByTestId("needs-you-chip");
      await expect(chip).toHaveText("Needs you only");
      await expectInsideWindow(page, chip, width);
      await expect.poll(async () => (await tableNames(page)).length).toBeLessThan(every.length);
      const kept = await tableNames(page);
      expect(kept).toContain("User-path verification");
      await expect(page.getByTestId("overview-needs-you-count"), "the count is drawn at every width").toBeVisible();
      await expect(page.getByTestId("overview-needs-you-count")).toHaveText(String(kept.length));
      await chip.click();
      await expect(chip).toHaveCount(0);
      await expect.poll(() => tableNames(page)).toEqual(every);
    });
  });
}

/// Scenario: With the system set to reduce motion, open a table row's ⋯. The menu is drawn beside its button in the same frame, not first at the top of the window.
test("a ⋯ menu opens in place when motion is reduced", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await openScene(page, "table");
  const gaps = await page.getByRole("row", { name: "Open issue-queue agent" }).locator(".overview-card-menu-button").evaluate(async (button: HTMLElement) => {
    // Pressed as a script and measured before a frame passes.
    const drawn = () => new Promise<void>((done) => { const port = new MessageChannel(); port.port1.onmessage = () => done(); port.port2.postMessage(0); });
    const measured: number[] = [];
    for (let press = 0; press < 3; press += 1) {
      button.click();
      await drawn();
      const menu = button.parentElement!.querySelector("[role=menu]")!;
      measured.push(Math.round(menu.getBoundingClientRect().top - button.getBoundingClientRect().bottom));
      button.click();
      await drawn();
    }
    return measured;
  });
  for (const gap of gaps) {
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(12);
  }
});
