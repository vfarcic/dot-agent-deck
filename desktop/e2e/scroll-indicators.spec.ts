import { expect, test, type Page } from "@playwright/test";
import { pressLeavingFocus } from "./support/host";
import { selectOverview, ROW_EDGE } from "./support/overview";

/**
 * Issue #1492 — the dashboard and an agent's output are each one page taller
 * than the window, and the scrollbar is the only thing that says so. Left to
 * the system and to xterm, both scrollbars showed only while the user was
 * scrolling, so a dashboard or a terminal with more above or below looked
 * complete. These check the real geometry: each indicator is drawn at rest
 * when there is more to scroll, and not drawn when there is not.
 */

/** Width the dashboard's vertical scrollbar takes: 0 when none is drawn at rest. */
function dashboardScrollbarWidth(page: Page): Promise<number> {
  return page.locator(".overview-body").evaluate((region) => (region as HTMLElement).offsetWidth - region.clientWidth);
}

/** Whether the dashboard's region has more daemons than it shows. */
function dashboardOverflows(page: Page): Promise<boolean> {
  return page.locator(".overview-body").evaluate((region) => region.scrollHeight > region.clientHeight + 1);
}

/** The open agent pane's terminal scrollbar, read after xterm's fade has had time to run. */
async function terminalScrollbar(page: Page) {
  const overlay = page.getByTestId("agent-pane-overlay");
  await expect(overlay.locator(".xterm-screen")).toBeVisible();
  // Away from the terminal, and past xterm's 800ms fade-out.
  await page.mouse.move(2, 2);
  await page.waitForTimeout(1_200);
  return overlay.evaluate((root) => {
    const bar = root.querySelector<HTMLElement>(".xterm-scrollable-element > .scrollbar.vertical");
    const slider = bar?.querySelector<HTMLElement>(".slider");
    if (!bar || !slider) throw new Error("the terminal has no vertical scrollbar element");
    return { opacity: Number(getComputedStyle(bar).opacity), slider: slider.getBoundingClientRect().height, track: bar.getBoundingClientRect().height };
  });
}

async function openDashboard(page: Page, height: number) {
  await page.setViewportSize({ width: 1280, height });
  await page.goto("/?fixture=1&state=docs-fleet");
  await selectOverview(page);
}

test.describe("scroll indicators", () => {
  /** Scenario: a dashboard taller than a short window shows its scrollbar without the user scrolling, and the window itself does not scroll; in a window tall enough for the whole dashboard, no scrollbar is drawn. */
  test("the dashboard's scrollbar is shown at rest only when there is more to scroll", async ({ page, browserName }) => {
    // Playwright launches headless Chromium with `--hide-scrollbars`, so it
    // draws no scrollbar whatever the CSS says. Lifting the switch would
    // change the layout every other Chromium spec measures; WebKit, the engine
    // the macOS and Linux app runs on, checks this one.
    test.skip(browserName === "chromium", "headless Chromium runs with --hide-scrollbars");
    await openDashboard(page, 420);
    expect(await dashboardOverflows(page)).toBe(true);
    expect(await dashboardScrollbarWidth(page)).toBeGreaterThan(0);
    expect(await page.evaluate(() => document.documentElement.scrollHeight <= innerHeight)).toBe(true);

    await page.setViewportSize({ width: 1280, height: 1200 });
    expect(await dashboardOverflows(page)).toBe(false);
    expect(await dashboardScrollbarWidth(page)).toBe(0);
  });

  /** Scenario: an agent pane whose output is taller than its terminal shows the terminal's scrollbar while the pointer is elsewhere; a pane whose output fits shows none. */
  test("an agent terminal's scrollbar is shown at rest only when it has output to scroll", async ({ page }) => {
    await openDashboard(page, 420);
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: ROW_EDGE });
    const short = await terminalScrollbar(page);
    expect(short.slider).toBeLessThan(short.track);
    expect(short.opacity).toBe(1);

    await page.getByRole("button", { name: "Back to dashboard" }).click();
    await page.setViewportSize({ width: 1280, height: 1200 });
    await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: ROW_EDGE });
    const tall = await terminalScrollbar(page);
    expect(tall.opacity).toBe(0);
  });

  /** Scenario: the dashboard scrolls from the keyboard as the window did: Page Down, End and Page Up with nothing focused or with a top-bar button focused, and the arrow keys once the dashboard itself has focus. Keys pressed inside the Settings sheet or typed into the New agent dialog's Filter field leave it where it is. */
  test("the dashboard scrolls from the keyboard", async ({ page }) => {
    await openDashboard(page, 420);
    const region = page.locator(".overview-body");
    const top = () => region.evaluate((element) => element.scrollTop);
    // Page and Home/End scroll smoothly: the next key is pressed once the last one has finished moving it.
    const settled = async () => {
      let last = -1;
      await expect.poll(async () => { const now = await top(); const still = now === last; last = now; return still; }, { intervals: [150] }).toBe(true);
    };
    const room = await region.evaluate((element) => element.scrollHeight - element.clientHeight);
    expect(room).toBeGreaterThan(0);

    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await page.keyboard.press("PageDown");
    await expect.poll(top).toBeGreaterThan(0);
    await settled();
    await page.keyboard.press("End");
    await expect.poll(top).toBeGreaterThanOrEqual(room - 1);
    await settled();
    await page.keyboard.press("Home");
    await expect.poll(top).toBe(0);

    await settled();
    await page.getByTestId("overview-refresh").focus();
    await page.keyboard.press("PageDown");
    await expect.poll(top).toBeGreaterThan(0);
    await settled();
    await page.keyboard.press("PageUp");
    await expect.poll(top).toBe(0);

    await region.focus();
    // Held until the dashboard moves, as a person's key press is held, rather
    // than Playwright's tap of about a millisecond. In WebKit on a macOS host
    // the focused region scrolls while an arrow key is down, and a tap pressed
    // just after focus moved scrolled it in 4 of 10 runs (issue #2277).
    await page.keyboard.down("ArrowDown");
    await expect.poll(top, { intervals: [20] }).toBeGreaterThan(0);
    await page.keyboard.up("ArrowDown");
    // Held, it can reach the bottom before the key is let go (twice in three
    // full runs on GitHub's macOS runner), where End below has nowhere to
    // move it, so the dashboard goes back to the top first.
    await settled();
    await region.evaluate((element) => element.scrollTo({ top: 0, behavior: "instant" }));
    await expect.poll(top).toBe(0);

    // Settings leaves the dashboard's rows mounted, so this is the stand-down
    // for an open dialog rather than the handler being absent. First with
    // focus left on the rail button that opened it, outside the sheet: where
    // the click leaves it in Chromium and in WebKit on Linux; WebKit on macOS
    // does not focus a button on click, so there it is pressed from the
    // keyboard instead (`e2e/support/host.ts`, issue #2277).
    await pressLeavingFocus(page, page.getByTestId("open-settings"));
    await expect(page.getByTestId("open-settings")).toBeFocused();
    await page.waitForTimeout(500);
    const fromRail = await top();
    // Otherwise End below could not move it, stood down or not.
    expect(fromRail).toBeLessThan(room - 1);
    await page.keyboard.press("End");
    await page.keyboard.press("PageDown");
    await page.waitForTimeout(500);
    expect(await top()).toBe(fromRail);
    await page.getByRole("button", { name: "Close settings" }).focus();
    await page.waitForTimeout(500);
    const behindSettings = await top();
    await page.keyboard.press("End");
    await page.keyboard.press("PageDown");
    await page.waitForTimeout(500);
    expect(await top()).toBe(behindSettings);
    await page.getByRole("button", { name: "Close settings" }).click();

    await page.getByTestId("overview-new-agent").click();
    await page.getByTestId("new-agent-deck-list").getByRole("option").first().click();
    await page.getByTestId("new-agent-filter").focus();
    // Measured once Chromium's animated arrow-key scroll above has settled.
    await page.waitForTimeout(500);
    const before = await top();
    await page.keyboard.press("End");
    await page.keyboard.press("PageDown");
    await page.waitForTimeout(500);
    expect(await top()).toBe(before);
  });

  /** Scenario: two scroll keys pressed together, before the first has moved the dashboard: End then Page Up leaves it a screen above the bottom, and Page Down twice leaves it two screens down. Each key counts from where the last one's smooth scroll is heading. */
  test("a scroll key pressed before the last one has moved the dashboard still counts", async ({ page }) => {
    // Issue #2306: the dashboard read its position from `scrollTop`, which a
    // smooth scroll leaves unchanged until its first frame. A Page Up pressed
    // in that window answered "already at the top" and was dropped, and in
    // CI's WebKit, whose first frame often reads 1, the spec above pressed it
    // there. Both keys are dispatched in one task here, so neither engine can
    // have drawn a frame between them, and the result is read once the
    // dashboard's own `scrollend` says the scroll is over.
    const fromTheTop = async (keys: string[]) => {
      await openDashboard(page, 300);
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      return page.locator(".overview-body").evaluate((region, keys) => new Promise<{ top: number; room: number; height: number }>((done) => {
        if (region.scrollTop !== 0) throw new Error(`the dashboard opened at ${region.scrollTop}, not at the top`);
        region.addEventListener("scrollend", () => done({ top: region.scrollTop, room: region.scrollHeight - region.clientHeight, height: region.clientHeight }), { once: true });
        for (const key of keys) window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
      }), keys);
    };

    // Dropped, the Page Up left it at the bottom.
    const up = await fromTheTop(["End", "PageUp"]);
    // More room than one region's height, so both cases below can tell a
    // dropped or miscounted key from a counted one.
    expect(up.room).toBeGreaterThan(up.height);
    expect(up.top).toBeGreaterThan(0);
    expect(up.top).toBeLessThan(up.room - 1);

    // Counted from the top, the second Page Down left it one screen down,
    // and a screen is less than the region's height.
    const down = await fromTheTop(["PageDown", "PageDown"]);
    expect(down.top).toBeGreaterThan(down.height);

    // Where a finished scroll was heading is forgotten: End, then the wheel
    // halfway back up, and Page Down still moves it down rather than reading
    // "already at the bottom" from End's destination.
    // From the top, so the wheel's position is inside the span End covered.
    const end = await fromTheTop(["End"]);
    expect(end.top).toBeGreaterThanOrEqual(end.room - 1);
    const region = page.locator(".overview-body");
    const top = () => region.evaluate((element) => element.scrollTop);
    await region.hover();
    await page.mouse.wheel(0, -Math.round(end.room / 2));
    await expect.poll(top).toBeLessThan(end.room - 1);
    await expect.poll(top).toBeGreaterThan(1);
    await expect.poll(async () => { const before = await top(); await page.waitForTimeout(150); return before === (await top()); }).toBe(true);
    const halfway = await top();
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await page.keyboard.press("PageDown");
    await expect.poll(top).toBeGreaterThan(halfway);
  });
});
