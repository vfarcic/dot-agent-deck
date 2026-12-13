import { expect, type Locator, type Page } from "@playwright/test";
import { test } from "./support/load-budget";

/**
 * PR #2733 audit P2 — the "Let agents stop the deck?" question answers only
 * while what identifies it (the deck, pane and folder lines) and both choices
 * are all in view, none drawn over another, measured in an engine that lays
 * out. The app's smallest window is 1024 by 680 (`tauri.conf.json`) and its
 * largest zoom 3.0 (`lib/zoom.ts`); the webview's zoom divides the window by
 * the level, so the page lays out in 341 by 226 CSS pixels there.
 */

const SMALLEST_AT_LARGEST_ZOOM = { width: Math.floor(1024 / 3), height: Math.floor(680 / 3) };

async function stopQuestion(page: Page, which: "ask" | "long" = "ask"): Promise<Locator> {
  await page.goto(`/?fixture=1&state=empty&stop-question=${which}`);
  const dialog = page.getByRole("alertdialog", { name: "Let agents stop the deck?" });
  await expect(dialog).toBeVisible();
  return dialog;
}

/** Where each identifying line and each choice is drawn, and what the browser finds at the middle of each. */
async function layout(dialog: Locator) {
  return dialog.evaluate((section) => {
    const visible = section.getBoundingClientRect();
    const parts = [
      ...["agent-permission-deck", "agent-permission-pane", "agent-permission-folder"].map((id) => section.querySelector<HTMLElement>(`[data-testid="${id}"]`)!),
      ...section.querySelectorAll<HTMLElement>(".agent-permission-choices button"),
    ];
    return parts.map((part) => {
      const box = part.getBoundingClientRect();
      const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      const name = part.querySelector<HTMLElement>(".agent-permission-name")?.getBoundingClientRect();
      return {
        text: part.textContent ?? "",
        inside: box.top >= visible.top && box.bottom <= visible.bottom && box.left >= visible.left && box.right <= visible.right,
        onTop: hit !== null && part.contains(hit),
        /* A label's first character is drawn before the row's right edge. */
        labelStarts: name === undefined || name.left + 8 <= box.right,
      };
    });
  });
}

test.describe("the stop question in a small window", () => {
  /** Scenario: the app at its smallest window and largest zoom shows the question. Every identifying line and both choices are wholly inside the dialog, nothing covers any of them, each label's start is drawn, no resize notice shows, and `k` answers once the keys arm. */
  test("is whole and answerable in the smallest window at the largest zoom", async ({ page }) => {
    await page.setViewportSize(SMALLEST_AT_LARGEST_ZOOM);
    const dialog = await stopQuestion(page);
    for (const part of await layout(dialog)) expect(part, part.text).toMatchObject({ inside: true, onTop: true, labelStarts: true });
    await expect(dialog.getByTestId("agent-permission-too-small")).toHaveCount(0);
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await page.keyboard.press("k");
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toHaveText("Stopping the deck stays with you. DOT Deck won't ask again.");
  });

  /** Scenario: the same smallest window at the largest zoom, for a deck, pane and folder as long as the dialog shows. Each line is cut on its own row with its label's start still drawn, nothing covers any line or choice, and the question answers by key. */
  test("keeps long labels and the choices apart in the smallest window at the largest zoom", async ({ page }) => {
    await page.setViewportSize(SMALLEST_AT_LARGEST_ZOOM);
    const dialog = await stopQuestion(page, "long");
    for (const part of await layout(dialog)) expect(part, part.text).toMatchObject({ inside: true, onTop: true, labelStarts: true });
    await expect(dialog).toHaveAttribute("data-whole", "true");
  });

  /** Scenario: a page shorter than the smallest window allows at the largest zoom shows the question. The dialog says to enlarge the window or zoom out, and `a`, `k`, `Enter` and a keyboard press of a button answer nothing while `Esc` stays available; once the page is tall enough again the notice goes, the keys arm afresh, and `a` answers. */
  test("refuses keys while the question is not all in view, and arms afresh once it is", async ({ page }) => {
    await page.setViewportSize(SMALLEST_AT_LARGEST_ZOOM);
    const dialog = await stopQuestion(page);
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");

    await page.setViewportSize({ width: SMALLEST_AT_LARGEST_ZOOM.width, height: 150 });
    await expect(dialog.getByTestId("agent-permission-too-small")).toHaveText("Enlarge the window or zoom out to answer.");
    await expect(dialog).toHaveAttribute("data-whole", "false");
    for (const key of ["a", "k", "Enter"]) await page.keyboard.press(key);
    await expect(dialog).toBeVisible();
    await expect(page.getByTestId("trust-request-toast")).toHaveCount(0);

    await page.setViewportSize(SMALLEST_AT_LARGEST_ZOOM);
    await expect(dialog.getByTestId("agent-permission-too-small")).toHaveCount(0);
    await expect(dialog).toHaveAttribute("data-whole", "true");
    /* Back in view, the keys wait out the arm delay again before they answer. */
    await expect(dialog).toHaveAttribute("data-keys-ready", "false");
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await page.keyboard.press("a");
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toHaveText("Agents may now stop the deck. DOT Deck won't ask again.");
  });

  /** Scenario: with the page too short for the question, `Esc` still puts it away unanswered. */
  test("lets Esc decide later while the question is not all in view", async ({ page }) => {
    await page.setViewportSize({ width: SMALLEST_AT_LARGEST_ZOOM.width, height: 150 });
    const dialog = await stopQuestion(page);
    await expect(dialog.getByTestId("agent-permission-too-small")).toBeVisible();
    await expect(dialog).toHaveAttribute("data-keys-ready", "true");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId("trust-request-toast")).toHaveCount(0);
  });
});
