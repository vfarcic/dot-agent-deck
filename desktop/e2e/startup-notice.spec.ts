import { expect } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * PRD #2974 — the startup notice, as a user sees it when the app starts with
 * one due (`?startup-notice=1` plays one).
 */

test.describe("the startup notice", () => {
  /** Scenario: the app starts with a notice and What's new both due, in a small window. The notice is up alone with its buttons whole on screen; Escape closes it and What's new opens. */
  test("opens before What's new, its buttons in view", async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 420 });
    await page.goto("/?fixture=1&startup-notice=1&whats-new=1");
    const dialog = page.getByRole("dialog", { name: "Notice from DOT Deck" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("heading", { name: "A sample notice" })).toBeVisible();
    for (const name of ["Esc Dismiss", "d Don't show again"]) await expect(dialog.getByRole("button", { name })).toBeInViewport({ ratio: 1 });
    const whatsNew = page.getByRole("dialog", { name: "What's new in DOT Deck" });
    await expect(whatsNew).toBeHidden();
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(whatsNew).toBeVisible();
  });
});
