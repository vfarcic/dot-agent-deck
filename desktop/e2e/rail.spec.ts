import { expect, test, type Page } from "@playwright/test";
import { selectOverview, ROW_EDGE } from "./support/overview";

/** The navigation rail as a user sees it in the built browser app. */
function rail(page: Page) {
  // The background becomes inert while an agent dialog is open, but its rail
  // remains mounted in the DOM and must keep the same entries.
  return page.locator('aside.rail[aria-label="Primary navigation"]');
}

test.describe("desktop navigation rail", () => {
  /**
   * Scenario: open the app with fixture data and no prior navigation. The
   * overview is the landing screen, and its Dashboard entry leads the rail.
   */
  test("lands on the overview with Dashboard first", async ({ page }) => {
    await page.goto("/?fixture=1&state=connected");
    await expect(page.getByTestId("overview-table-region")).toBeVisible();
    await expect(rail(page)).toHaveCount(1);
    await expect(rail(page).locator("nav button")).toHaveText(["Dashboard", "Settings"]);
    await expect(rail(page).locator("[aria-current='page']")).toHaveText("Dashboard");
  });

  /**
   * Scenario: open Planner's pane from the overview, then open Settings over
   * the overview. Each state keeps one rail with the same entries and the
   * correct current entry, including the overview below the pane.
   */
  test("keeps one rail and its active screen through an agent pane and Settings", async ({ page }) => {
    await page.goto("/?fixture=1&state=connected");
    await selectOverview(page);
    await expect(rail(page)).toHaveCount(1);
    const entries = await rail(page).locator("nav button").allTextContents();
    expect(entries).toEqual(["Dashboard", "Settings"]);
    await expect(rail(page).locator("[aria-current='page']")).toHaveText("Dashboard");

    await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: ROW_EDGE });
    await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
    await expect(rail(page)).toHaveCount(1);
    await expect(rail(page).locator("nav button")).toHaveText(entries);
    await expect(rail(page).locator("[aria-current='page']")).toHaveText("Dashboard");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("agent-pane-overlay")).toHaveCount(0);

    await page.getByTestId("open-settings").click();
    await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
    await expect(rail(page)).toHaveCount(1);
    await expect(rail(page).locator("nav button")).toHaveText(entries);
    await expect(rail(page).locator("[aria-current='page']")).toHaveText("Settings");
  });

  /**
   * Scenario: on the overview, click the Settings entry in the rail. The
   * Settings sheet opens directly over the overview.
   */
  test("opens Settings directly from the overview", async ({ page }) => {
    await page.goto("/?fixture=1&state=connected");
    await selectOverview(page);
    const settings = rail(page).getByRole("button", { name: "Settings" });
    await expect(settings).toHaveCount(1);
    await settings.click();
    await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  });

  /**
   * Scenario: on the shipped overview, open Planner's terminal pane and close
   * it with Escape. The overview returns with the same two rail entries.
   */
  test("returns from an agent pane to the overview with experimental off", async ({ page }) => {
    await page.goto("/?fixture=1&state=connected");
    await expect(page.getByTestId("overview-table-region")).toBeVisible();
    await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: ROW_EDGE });
    await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("agent-pane-overlay")).toHaveCount(0);
    await expect(page.getByTestId("overview-table-region")).toBeVisible();
    await expect(rail(page).locator("nav button")).toHaveText(["Dashboard", "Settings"]);
  });
});
