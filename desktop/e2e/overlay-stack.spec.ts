import { expect, type Locator, type Page } from "@playwright/test";
import { test } from "./support/load-budget";
import { selectOverview } from "./support/overview";

/**
 * PR #1680 review (Qodo, findings 14 and 15) — what is drawn on top is what
 * takes input, and what voice's "close" closes, asked of the real stylesheet.
 *
 * The overlay stack in `useInertBackground` orders the app's overlays for the
 * fence, for voice's "close" and for the pull request browser's "covered".
 * jsdom paints nothing, so the vitest tier could not see that the stack and the
 * screen disagreed: two dialogs on one CSS layer, ordered by when they opened
 * while the browser paints them in document order. Every assertion
 * here is about what the browser draws at a point (`elementFromPoint`) and what
 * a real click or key does there, never about a class name or a layer number.
 */

const SETTINGS_KEY = "dot-agent-deck.desktop-settings";

/** Load the fixture with speech on, saying `script` in order (see `voice-commands.spec.ts`). */
async function load(page: Page, state: string, script: string[] = []) {
  await page.addInitScript((key) => {
    window.localStorage.setItem(key, JSON.stringify({
      version: 1,
      appearance: { mode: "light" },
      voice: { activation: "toggle", intent: "claude", transcription: "remote" },
      zoom: { level: 1 },
    }));
  }, SETTINGS_KEY);
  const spoken = script.map((phrase) => `&voice=${encodeURIComponent(phrase)}`).join("");
  await page.goto(`/?fixture=1&experimental=1&state=${state}${spoken}`);
}

/** Whether `locator` is inside an `inert` subtree: out of hit testing and the tab order. */
function inert(locator: Locator): Promise<boolean> {
  return locator.evaluate((node) => node.closest("[inert]") !== null);
}

/**
 * Whether what the browser PAINTS at the centre of `locator` is `locator` or
 * inside it.
 *
 * `elementFromPoint` hit-tests, and an inert element is not hit-testable, so on
 * its own it answers "what would a click reach" — which is what the fence
 * decides, and so cannot check the fence. Measured in Chromium: a dialog drawn
 * in front but inert is skipped, and the dialog behind it is returned. So the
 * attribute is lifted for one synchronous probe and put back before anything
 * can render, leaving the answer to the stylesheet alone; whether the element
 * then takes input is asked separately, with {@link inert} and a real click.
 */
function drawnOnTop(locator: Locator): Promise<boolean> {
  return locator.evaluate((node) => {
    const box = node.getBoundingClientRect();
    const marked = Array.from(document.querySelectorAll("[inert]"));
    for (const element of marked) element.removeAttribute("inert");
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    for (const element of marked) element.setAttribute("inert", "");
    return hit !== null && node.contains(hit);
  });
}

/**
 * Turn voice on from the keyboard, so the scripted microphone says its next
 * line. A dialog's scrim covers the voice row, so a pointer cannot reach the
 * trigger while one is up; the trigger is the one control outside a modal that
 * stays in the tab order, which is how a keyboard user reaches it.
 */
async function pressVoice(page: Page) {
  await page.getByTestId("voice-trigger").press("Enter");
}

const settings = (page: Page) => page.getByRole("dialog", { name: "Settings" });
const pane = (page: Page) => page.getByTestId("agent-pane-overlay");
test.describe("a confirmation on the dashboard (issue #1709)", () => {
  /**
   * Scenario: on the dashboard press the Plan / architecture agent's Close
   * button. The confirmation is drawn on top and the dashboard behind it is
   * inert; "close this" closes the confirmation, stops nothing, and leaves the
   * dashboard live with the agent still listed.
   */
  test("close dismisses the confirmation and stops nothing", async ({ page }) => {
    await load(page, "connected", ["close this"]);
    await selectOverview(page);
    const openPlanner = page.getByRole("row", { name: "Open Plan / architecture agent" });
    await page.getByRole("button", { name: "Close Plan / architecture agent" }).click();
    const confirm = page.getByRole("alertdialog");
    await expect(confirm).toBeVisible();
    expect(await drawnOnTop(confirm.getByRole("button", { name: "Cancel" })), "the confirmation is drawn on top").toBe(true);
    expect(await inert(openPlanner), "the dashboard behind the confirmation is fenced").toBe(true);

    await pressVoice(page);
    await expect(page.getByText("Closed.")).toBeVisible();
    await expect(confirm).toHaveCount(0);
    await expect(openPlanner).toBeVisible();
    // The fence comes off in the render after the dialog leaves, which WebKit
    // can draw a frame later than the dialog's removal, so wait for it.
    await expect.poll(() => inert(openPlanner)).toBe(false);
  });
});

test.describe("sheets, the agent pane and the pull request page", () => {
  /**
   * Scenario: Qodo's earlier case. On the dashboard open Settings, then the
   * agent's pane from the keyboard, then its pull request from the pane's
   * badge. The page is drawn on top; "close this" closes the page, then the
   * pane, then Settings, one each time it is said.
   */
  test("close closes the page, then the pane, then Settings", async ({ page }) => {
    await load(page, "docs-pr", ["close this", "voice off", "close this", "voice off", "close this", "voice off"]);
    await selectOverview(page);
    await page.getByRole("complementary", { name: "Primary navigation" }).getByRole("button", { name: "Settings" }).click();
    await expect(settings(page)).toBeVisible();
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).press("Enter");
    await expect(pane(page)).toBeVisible();
    await pane(page).getByTestId("pr-badge-2").click();
    const browser = page.getByTestId("pr-browser");
    await expect(browser).toBeVisible();
    expect(await drawnOnTop(browser.getByRole("button", { name: "Close pull request" })), "the page is drawn on top").toBe(true);

    const trigger = page.getByTestId("voice-trigger");
    await pressVoice(page);
    await expect(trigger).toHaveAttribute("aria-pressed", "false");
    await expect(browser).toHaveCount(0);
    await expect(pane(page)).toBeVisible();
    await expect(settings(page)).toBeVisible();
    expect(await drawnOnTop(pane(page).getByRole("button", { name: "Back to dashboard" })), "the pane is drawn over Settings").toBe(true);

    await pressVoice(page);
    await expect(trigger).toHaveAttribute("aria-pressed", "false");
    await expect(pane(page)).toHaveCount(0);
    await expect(settings(page)).toBeVisible();

    await pressVoice(page);
    await expect(trigger).toHaveAttribute("aria-pressed", "false");
    await expect(settings(page)).toHaveCount(0);
  });
});
