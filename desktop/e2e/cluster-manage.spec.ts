import { expect, type Page } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * PRD #2662 M9e — Remove deck, Upgrade and Change credentials of a deck in a
 * cluster, as a user drives them: the ⋯ menu on the deck's section, the
 * settings' Change credentials, and the confirming button in a window too
 * short for the whole warning. The fixture's cluster plays the deck; jsdom
 * lays nothing out, so the last one is only real here.
 */

async function openClusterDeck(page: Page): Promise<void> {
  await page.goto("/?fixture=1&state=docs&substrate=running");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByTestId("daemon-more")).toBeVisible();
}

test.describe("a deck in a cluster", () => {
  /** Scenario: open the ⋯ menu of a deck in a cluster. Each item shows its whole name, with none cut off. */
  test("the deck's menu shows each item whole", async ({ page }) => {
    await openClusterDeck(page);
    await page.getByTestId("daemon-more").click();
    await expect(page.getByTestId("daemon-cluster-upgrade-all")).toContainText("Upgrade decks in a cluster");
    const cut = await page.getByRole("menu").locator(".more-menu-label").evaluateAll((labels) => labels.filter((label) => label.scrollWidth > label.clientWidth).map((label) => label.textContent));
    expect(cut).toEqual([]);
  });

  /** Scenario: open the deck's ⋯ menu, choose Remove deck, read the question, confirm it, and read each step and the result. */
  test("Remove deck asks once and shows each step", async ({ page }) => {
    await openClusterDeck(page);
    await page.getByTestId("daemon-more").click();
    await page.getByTestId("daemon-cluster-remove").click();
    await expect(page.getByTestId("cluster-manage-warning")).toContainText("This deletes team-deck and its 2 agents.");
    await page.getByTestId("cluster-manage-confirm").click();
    await expect(page.getByTestId("cluster-manage-log")).toContainText("✓ Uninstall the deck");
    await page.getByTestId("cluster-manage-close").click();
    await expect(page.getByTestId("cluster-manage-dialog")).toHaveCount(0);
  });

  /** Scenario: open Upgrade in a short window. The warning does not fit, so Upgrade is off and the dialog says why; in a taller window Upgrade works. */
  test("a warning the window cuts off cannot be confirmed", async ({ page }) => {
    await openClusterDeck(page);
    await page.getByTestId("daemon-more").click();
    await page.getByTestId("daemon-cluster-upgrade").click();
    await expect(page.getByTestId("cluster-manage-confirm")).toBeEnabled();
    const size = page.viewportSize()!;
    await page.setViewportSize({ width: size.width, height: 180 });
    await expect(page.getByTestId("cluster-manage-confirm")).toBeDisabled();
    await expect(page.getByTestId("cluster-manage-too-small")).toBeInViewport();
    await page.setViewportSize(size);
    await expect(page.getByTestId("cluster-manage-too-small")).toHaveCount(0);
    await page.getByTestId("cluster-manage-confirm").click();
    await expect(page.getByTestId("cluster-manage-result")).toContainText("team-deck runs");
  });

  /** Scenario: open Settings → Substrate → Change install settings, press Change credentials, apply the list and confirm it over the open settings; Escape then closes the dialog alone. */
  test("Change credentials opens over the settings", async ({ page }) => {
    await openClusterDeck(page);
    await page.getByTestId("open-settings").click();
    await page.getByRole("tab", { name: "Substrate" }).or(page.getByRole("button", { name: "Substrate", exact: true })).first().click();
    await page.getByTestId("substrate-change-install-agent_image").click();
    await page.getByTestId("substrate-change-credentials").click();
    await page.getByTestId("cluster-manage-apply").click();
    await expect(page.getByTestId("cluster-manage-detail")).toContainText("anthropic from agent-secrets/anthropic/api-key");
    await page.getByTestId("cluster-manage-confirm").click();
    await expect(page.getByTestId("cluster-manage-result")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("cluster-manage-dialog")).toHaveCount(0);
    await expect(page.getByTestId("substrate-settings").or(page.getByTestId("substrate-install-settings"))).toBeVisible();
  });
});
