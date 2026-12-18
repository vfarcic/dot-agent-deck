import { expect, test, type Page } from "@playwright/test";
import { selectOverview } from "./support/overview";

/*
 * Issue #1494 — the New agent dialog and the Daemon selector with a crowded
 * fixture (`crowded-new-agent`): six usable daemons and an unusable seventh, a
 * home folder with thirty folders, and a project with twelve orchestrations.
 * Each list stays whole and usable: the daemons fit without scrolling, the
 * directory list scrolls, and the mode chips wrap rather than being cut off.
 */

async function openCrowdedDialog(page: Page) {
  await page.goto("/?fixture=1&state=crowded-new-agent");
  await selectOverview(page);
  await page.getByTestId("overview-new-agent").click();
  const decks = page.getByTestId("new-agent-deck-list").getByRole("option");
  await expect(decks).toHaveCount(6);
  return decks;
}

async function useDocsDirectory(page: Page) {
  await page.getByTestId("new-agent-filter").fill("docs");
  await page.getByTestId("new-agent-directory-list").getByRole("option").filter({ hasText: "docs" }).click();
  await page.getByTestId("new-agent-use-directory").click();
  await expect(page.getByTestId("new-agent-modes")).toBeVisible();
}

test.describe("crowded lists in the New agent dialog and the Daemon selector", () => {
  /** Scenario: with thirty folders in the home directory, the New agent directory list shows all of them in one scrollable list, with no page marker. */
  test("a long directory scrolls in one list without a page marker", async ({ page }) => {
    const decks = await openCrowdedDialog(page);
    await decks.first().click();
    const list = page.getByTestId("new-agent-directory-list");
    await expect(list.getByRole("option")).toHaveCount(31);
    await expect(page.getByTestId("new-agent-dialog").getByText(/Page \d+ of \d+/i)).toHaveCount(0);
    expect(await list.evaluate((element) => getComputedStyle(element).overflowY)).toBe("auto");
    expect(await list.evaluate((element) => element.scrollHeight > element.clientHeight)).toBe(true);
  });

  /** Scenario: all six usable daemons fit inside the New agent dialog and viewport, and neither their list nor an ancestor scrolls. The disconnected seventh daemon is absent from this chooser. */
  test("the New agent daemon options stay fully visible", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const decks = await openCrowdedDialog(page);
    const geometry = await decks.first().evaluate((first) => {
      const list = first.parentElement!;
      const dialog = first.closest<HTMLElement>("[data-testid='new-agent-dialog']")!;
      const dialogBox = dialog.getBoundingClientRect();
      const options = [...list.querySelectorAll<HTMLElement>("[role='option']")];
      let ancestor: HTMLElement | null = list;
      const scrolling: string[] = [];
      while (ancestor && dialog.contains(ancestor)) {
        if (ancestor.scrollHeight > ancestor.clientHeight + 1) scrolling.push(ancestor.className);
        ancestor = ancestor.parentElement;
      }
      return {
        count: options.length,
        clipped: options.some((option) => {
          const box = option.getBoundingClientRect();
          return box.top < dialogBox.top || box.bottom > dialogBox.bottom || box.top < 0 || box.bottom > innerHeight;
        }),
        scrolling,
      };
    });
    expect(geometry.count).toBe(6);
    expect(geometry.clipped).toBe(false);
    expect(geometry.scrolling).toEqual([]);
  });

  /** Scenario: in a narrow window, the crowded project's modes wrap onto several rows of the Mode field, and every chip is whole inside the field and the dialog — none is cut off at the right edge (PRD #168, the TUI form's wrap). */
  test("the modes wrap whole in a narrow window", async ({ page }) => {
    await page.setViewportSize({ width: 420, height: 800 });
    const decks = await openCrowdedDialog(page);
    await decks.first().click();
    await useDocsDirectory(page);
    const modes = page.getByTestId("new-agent-modes");
    const geometry = await modes.evaluate((element) => {
      const dialog = element.closest<HTMLElement>("[data-testid='new-agent-dialog']")!.getBoundingClientRect();
      const field = element.getBoundingClientRect();
      const chips = [...element.querySelectorAll<HTMLElement>("button")];
      return {
        count: chips.length,
        rows: new Set(chips.map((chip) => Math.round(chip.getBoundingClientRect().top))).size,
        cut: chips.filter((chip) => {
          const box = chip.getBoundingClientRect();
          return box.left < field.left - 0.5 || box.right > field.right + 0.5 || box.left < dialog.left || box.right > dialog.right || chip.scrollWidth > chip.clientWidth;
        }).map((chip) => chip.textContent),
        overflows: element.scrollWidth > element.clientWidth,
      };
    });
    expect(geometry.count).toBeGreaterThan(12);
    expect(geometry.rows).toBeGreaterThan(1);
    expect(geometry.cut).toEqual([]);
    expect(geometry.overflows).toBe(false);
  });

  /** Scenario: open the Daemon selector on the four-deck fleet. Every daemon in its menu stays inside the menu and the viewport, and the menu does not scroll. */
  test("the Daemon selector shows every fixture daemon without clipping", async ({ page }) => {
    await page.goto("/?fixture=1&state=fleet");
    await selectOverview(page);
    await page.getByTestId("deck-selector-toggle").click();
    const menu = page.getByTestId("deck-selector-menu");
    await expect(menu).toBeVisible();
    const geometry = await menu.evaluate((element) => {
      const menuBox = element.getBoundingClientRect();
      const options = [...element.querySelectorAll<HTMLElement>("[data-testid^='deck-selector-option-']")];
      return {
        count: options.length,
        clipped: options.some((option) => {
          const box = option.getBoundingClientRect();
          return box.top < menuBox.top || box.bottom > menuBox.bottom || box.top < 0 || box.bottom > innerHeight;
        }),
        scrolls: element.scrollHeight > element.clientHeight,
      };
    });
    expect(geometry.count).toBeGreaterThanOrEqual(2);
    expect(geometry.clipped).toBe(false);
    expect(geometry.scrolls).toBe(false);
  });
});
