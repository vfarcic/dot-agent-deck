import type { Locator, Page } from "@playwright/test";

/**
 * What the machine running the browsers changes about a key or a click
 * (issue #2277).
 *
 * The specs drive Playwright's own Chromium and WebKit on whichever host runs
 * `pnpm test:browser`. CI's host is Linux; a developer's may be a Mac. Three
 * things the specs touch are decided by the host's engine rather than by the
 * page, so `reportPlatform` in a spec cannot change them:
 *
 * - **A click does not focus a button in WebKit off Linux.** WebKit makes a
 *   form control focusable by the mouse only in its GTK and WPE ports, which is
 *   what Playwright's WebKit is on Linux. On macOS it is not, as in Safari and
 *   in WKWebView, the packaged macOS app's webview. Chromium focuses the button
 *   on every host.
 * - **Tab skips buttons, checkboxes and links in WebKit on macOS** unless the
 *   Mac's "Keyboard navigation" setting is on. Option+Tab reaches every control
 *   whichever way that setting is, so a spec that walks focus presses it there.
 * - **The paste key is the host's.** On macOS, Playwright hands each key to the
 *   engine with the editing command the Mac's own key bindings attach to it:
 *   Cmd+V is `paste:`, and Ctrl+V is `pageDown:`. On Linux, Ctrl+V and
 *   Ctrl+Shift+V paste and Cmd+V does not.
 *
 * Measured: the Linux side on every CI run; the macOS side by the 13 failures
 * #2277 reports on Apple Silicon. Windows hosts were not measured; the paste
 * keys below assume Linux's there.
 */

const MAC_HOST = process.platform === "darwin";

/** Whether `page` runs in WebKit. */
function webkit(page: Page): boolean {
  return page.context().browser()?.browserType().name() === "webkit";
}

/** Whether a real click on a `<button>` leaves focus on it, in this page's engine on this host. */
export function clickFocusesButtons(page: Page): boolean {
  return !webkit(page) || process.platform === "linux";
}

/** The key that moves focus to the next control of any kind. */
export function nextControl(page: Page): string {
  return webkit(page) && MAC_HOST ? "Alt+Tab" : "Tab";
}

/** The key that moves focus to the previous control of any kind. */
export function previousControl(page: Page): string {
  return webkit(page) && MAC_HOST ? "Shift+Alt+Tab" : "Shift+Tab";
}

/** Whether `chord`, as Playwright names it, makes this host's engines paste the clipboard. */
export function hostPastesWith(chord: string): boolean {
  return MAC_HOST ? chord === "Meta+v" : chord === "Control+v" || chord === "Control+Shift+V";
}

/**
 * Press `button` so that it is left focused: a click where a click focuses a
 * button, and otherwise Enter on the button, focused first. For a spec that
 * asserts focus going back to the button, which a click in WebKit on macOS
 * never gave it.
 */
export async function pressLeavingFocus(page: Page, button: Locator): Promise<void> {
  if (clickFocusesButtons(page)) {
    await button.click();
    return;
  }
  await button.focus();
  await page.keyboard.press("Enter");
}
