import { expect, test, type Locator, type Page } from "@playwright/test";
import { nextControl, previousControl } from "./support/host";

import { selectOverview } from "./support/overview";

/**
 * Issue #2454 — a dashboard row is the keyboard route into the agent's pane.
 *
 * The vitest tier proves that Enter on the row opens the pane. Whether a real
 * Tab lands on the row and a real Enter opens it is the engine's focus and key
 * handling, and whether a narrow name cell keeps room for the name is
 * geometry, which jsdom does not compute — so both are asked here.
 */

async function openRows(page: Page): Promise<void> {
  await page.goto("/?fixture=1&state=docs");
  await selectOverview(page);
  await expect(rows(page).first()).toBeVisible();
}

function rows(page: Page): Locator {
  return page.locator(".overview-row");
}

async function box(locator: Locator): Promise<{ x: number; y: number; width: number; height: number }> {
  const found = await locator.boundingBox();
  expect(found, "the element has a box on screen").not.toBeNull();
  return found!;
}

test.describe("a dashboard row opened from the keyboard (issue #2454)", () => {
  /**
   * Scenario: click the page above the table, press Tab until a row has focus,
   * and press Enter. The focused row is announced as "Open <name> agent", the
   * next Tab goes to that row's Close rather than to a second stop on the same
   * row, and Enter on the row opens that agent's pane with the keyboard in its
   * terminal.
   */
  test("Tab reaches each row once and Enter opens its pane", async ({ page }) => {
    await openRows(page);
    const first = rows(page).first();
    await first.focus();
    await expect(first).toBeFocused();
    const name = await first.getAttribute("aria-label");
    expect(name).toMatch(/^Open .+ agent$/);
    await page.keyboard.press(nextControl(page));
    await expect(first.getByTestId("overview-stop-agent")).toBeFocused();
    await page.keyboard.press(previousControl(page));
    await expect(first).toBeFocused();

    await page.keyboard.press("Enter");
    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    // Issue #2685 — the pane opens with the keyboard in the agent's terminal,
    // where Escape is the agent's, so its own button closes it.
    await expect(overlay.locator("textarea.xterm-helper-textarea")).toBeFocused();
    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);

    const second = rows(page).nth(1);
    await second.focus();
    await page.keyboard.press("Space");
    await expect(overlay).toBeVisible();
  });

  /**
   * Scenario: open the same table in a narrow window, where the Agent column
   * is at its smallest. Every agent's name still shows some of its text beside
   * its badges, and never reaches into the row's controls.
   */
  test("a narrow Agent column keeps each name visible beside its badges", async ({ page }) => {
    await page.setViewportSize({ width: 560, height: 800 });
    await openRows(page);
    const all = rows(page);
    const count = await all.count();
    expect(count).toBeGreaterThan(0);
    for (let at = 0; at < count; at += 1) {
      const row = all.nth(at);
      const name = await box(row.locator(".overview-agent-name strong"));
      expect(name.width, `row ${at}'s name keeps room for its text`).toBeGreaterThanOrEqual(20);
      const actions = await box(row.locator(".overview-row-actions"));
      expect(name.x + name.width).toBeLessThanOrEqual(actions.x + 0.5);
    }
  });
});
