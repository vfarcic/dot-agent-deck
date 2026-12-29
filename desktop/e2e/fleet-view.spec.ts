import { expect, test, type Page } from "@playwright/test";
import type { FleetControlRequest } from "../src/test/fleetView";
import type { AgentStatus, FleetDelivery, FleetDispatcher } from "../src/types";
import { FLEET_PAGE_ACTION, FLEET_PAGE_BRIDGE, FLEET_PAGE_READY } from "../src/lib/fleetPage";
import { captureTerminals, paneScreen } from "./support/terminal";

interface FleetHook {
  snapshot(): FleetDispatcher;
  push(next: FleetDispatcher): void;
  calls(): { reads: { paneId: string; agentId: string }[]; requests: { paneId: string; agentId: string; force: boolean }[]; controls: FleetControlRequest[]; inputs: { agentId: string; data: string }[] };
  setStatus(status: AgentStatus): void;
}

declare global {
  interface Window {
    __dadFixtureBrief: FleetHook;
    __fleetPolicyMessages: { type?: string }[];
  }
}

async function dashboard(page: Page, _legacyFlag?: boolean, sample = "1") {
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  const response = await page.goto(`/?fixture=1&state=docs&brief=${sample}`);
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByRole("radiogroup", { name: "Dashboard view" })).toHaveCount(0);
  await page.getByRole("row", { name: "Open Plan / architecture agent", exact: true }).locator(".overview-state .status-label").click();
  await expect(page.getByRole("tab", { name: /^Terminal/ })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("tab", { name: "Brief", exact: true })).toBeVisible();
  return response;
}

/** The page drawn has been on the screen long enough for its buttons to send: for half a second the bridge holds back what a page change brought, and these specs publish into a Fleet view already open. */
async function pageRead(page: Page) {
  await expect(page.frameLocator("iframe.fleet-page-frame").locator("html:not([data-deck-fresh]):not([data-fleet-brought])")).toHaveCount(1);
}

async function calls(page: Page) {
  return page.evaluate(() => { const { requests, controls } = window.__dadFixtureBrief.calls(); return { requests, controls }; });
}

/// Scenario: open a dispatcher page with a section beyond the iframe's maximum height and click its fragment link. Chromium and WebKit keep that same srcdoc document, scroll the section into the iframe's viewport, and still deliver its button through the bridge afterwards.
test("desktop/fleet-view/044 — section links scroll inside the page without navigating to the app", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1 });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: '<h1>Section navigation page</h1><a href="#release%20notes">Jump to release notes</a><button data-fleet-prompt="Before scrolling">Before scrolling</button><div style="height:22000px">A long page</div><h2 id="release notes">Release notes target</h2><button data-fleet-prompt="After scrolling">After scrolling</button>' },
      ] } },
    ];
    hook.push(next);
  });
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByRole("heading", { name: "Section navigation page" })).toBeVisible();
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height))).toBe(20000);
  await pageRead(page);
  await frame.getByRole("button", { name: "Before scrolling", exact: true }).click();
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual(["Before scrolling"]);
  const child = await (await iframe.elementHandle())!.contentFrame();
  await frame.getByRole("link", { name: "Jump to release notes" }).click();
  await expect.poll(async () => child!.evaluate(() => {
    const target = document.getElementById("release notes");
    const rect = target?.getBoundingClientRect();
    return { sameDocument: location.href.startsWith("about:srcdoc"), scrolled: scrollY > 0, targetInsideFrame: rect !== undefined && rect.top >= 0 && rect.bottom <= innerHeight };
  }), { message: "the fragment must scroll the existing srcdoc, not load the app URL inside it" }).toEqual({ sameDocument: true, scrolled: true, targetInsideFrame: true });
  await frame.getByRole("button", { name: "After scrolling", exact: true }).click();
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual(["Before scrolling", "After scrolling"]);
});

/// Scenario: open a dispatcher page taller than the window but shorter than the iframe's maximum height, so the Fleet view, not the page, scrolls; scroll to its foot and click its "#top" link, in a page whose only element named "top" is a meta. Chromium and WebKit keep that srcdoc document and bring the page's top back into the window.
test("desktop/fleet-view/044 — #top brings the page's top back into view when the Fleet view scrolls", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1 });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: '<head><meta name="top" content="not a fragment target"></head><body><h1>Top of the page</h1><div style="height:3000px">A long page</div><a href="#top">Back to top</a></body>' },
      ] } },
    ];
    hook.push(next);
  });
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByRole("heading", { name: "Top of the page" })).toBeVisible();
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height))).toBeGreaterThan(3000);
  const link = frame.getByRole("link", { name: "Back to top" });
  await link.scrollIntoViewIfNeeded();
  await expect.poll(() => iframe.evaluate((el) => el.getBoundingClientRect().top), { message: "the Fleet view, not the page, scrolled to the link" }).toBeLessThan(0);
  await link.click();
  const child = await (await iframe.elementHandle())!.contentFrame();
  await expect.poll(() => iframe.evaluate((el) => el.getBoundingClientRect().top >= -1), { message: "#top must bring the page's top back into the window" }).toBe(true);
  expect(await child!.evaluate(() => location.href.startsWith("about:srcdoc"))).toBe(true);
});

/// Scenario: in a short window, open a dispatcher page with a button at its foot, then have the deck report a dozen earlier presses of it not sent or not confirmed, each with a long multiline prompt. In Chromium and WebKit the dock's receipts stay within their bound and scroll on their own, the removed message box is absent, pointing at the page's last button previews it over the dock without the dock rising over it, and a press of it reaches the dispatcher.
test("desktop/fleet-view/046 — many kept page outcomes never cover the page", async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 600 });
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const pane = await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1 });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: '<h1>Receipts page</h1><div style="height:900px">A tall page</div><button data-fleet-prompt="Press at the foot">Press at the foot</button>' },
      ] } },
    ];
    const lines = Array.from({ length: 8 }, (_, line) => `Line ${line + 1} of an instruction that went out.`).join("\n");
    row.deliveries = Array.from({ length: 12 }, (_, n) => ({
      requestId: `kept-${n}`, sourceComponentId: "page", text: `Outcome ${n}\n${lines}`, sentAt: "2026-12-01T10:00:00Z", route: "typed", messageId: `t-kept-${n}`, revision: row.view!.revision,
      ...(n % 2 === 0 ? { state: "not_delivered", typedState: "failed", failReason: "left_in_input" } : { state: "uncertain", typedState: "unconfirmed" }),
    })) as never;
    hook.push(next);
    return row.dispatcherPaneId;
  });
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
  const receipts = dispatcher.getByTestId(`fleet-view-dock-receipts-${pane}`);
  await expect(receipts.getByTestId("fleet-view-delivery-page")).toHaveCount(12);
  const sizes = await receipts.evaluate((el) => ({ height: el.getBoundingClientRect().height, scrollHeight: el.scrollHeight, window: window.innerHeight }));
  expect(sizes.height, "the receipts stay within a share of the window").toBeLessThanOrEqual(sizes.window * 0.2 + 1);
  expect(sizes.scrollHeight, "what does not fit scrolls inside the receipts area").toBeGreaterThan(sizes.height);
  await expect(dispatcher.getByRole("textbox", { name: "Message the dispatcher" })).toHaveCount(0);
  const iframe = page.locator("iframe.fleet-page-frame");
  // The frame takes its page's height once the page reports it: measure after that, or the layout moves under the press.
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height) || 0)).toBeGreaterThan(900);
  // Scroll the Fleet view until this dispatcher's end meets the window's, as a user reaching the page's foot does: the dock must leave the page's last button uncovered.
  const regionTop = await dispatcher.evaluate((el) => {
    const region = (() => { let host = el.parentElement; while (host && !/(auto|scroll)/.test(getComputedStyle(host).overflowY)) host = host.parentElement; if (!host) throw new Error("Brief has no scrolling ancestor"); return host; })();
    region.scrollTop += el.getBoundingClientRect().bottom - region.getBoundingClientRect().bottom;
    return region.getBoundingClientRect().top;
  });
  const button = page.frameLocator("iframe.fleet-page-frame").getByRole("button", { name: "Press at the foot", exact: true });
  await expect(button).toBeVisible();
  await pageRead(page);
  const frameBox = await iframe.evaluate((el) => { const rect = el.getBoundingClientRect(); return { left: rect.left, top: rect.top }; });
  const box = await button.evaluate((el) => { const rect = el.getBoundingClientRect(); return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, bottom: rect.bottom }; });
  const dockTop = await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top);
  expect(frameBox.top + box.bottom, "the page's last button sits above the dock").toBeLessThanOrEqual(dockTop + 1);
  expect(frameBox.top + box.y, "and inside the Fleet view's visible region").toBeGreaterThan(regionTop);
  // Pointing at the button shows what it sends over the dock, without the dock rising over the button.
  await page.mouse.move(frameBox.left + box.x, frameBox.top + box.y);
  await expect(dispatcher.getByTestId("fleet-view-page-hover-page")).toContainText("Press at the foot");
  expect(await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top), "the preview does not grow the dock").toBeCloseTo(dockTop, 0);
  // A pointer press where the user sees the button, so nothing re-scrolls the view first: it reaches the page, not the dock.
  await page.mouse.click(frameBox.left + box.x, frameBox.top + box.y);
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual(["Press at the foot"]);
});

/** A page whose last button sends a prompt of thirty lines, scrolled until that button sits right above the dock in a 600px-tall window. */
async function longPromptPage(page: Page) {
  await page.setViewportSize({ width: 1000, height: 600 });
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const prompt = Array.from({ length: 30 }, (_, line) => `Line ${line + 1} of a long instruction.`).join("\n");
  const pane = await page.evaluate((text) => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1 });
    const attribute = text.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/\n/g, "&#10;");
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: `<h1>Long prompt page</h1><div style="height:900px">A tall page</div><button data-fleet-prompt="${attribute}">Send the long one</button>` },
      ] } },
    ];
    hook.push(next);
    return row.dispatcherPaneId;
  }, prompt);
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
  const iframe = page.locator("iframe.fleet-page-frame");
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height) || 0)).toBeGreaterThan(900);
  await dispatcher.evaluate((el) => {
    const region = (() => { let host = el.parentElement; while (host && !/(auto|scroll)/.test(getComputedStyle(host).overflowY)) host = host.parentElement; if (!host) throw new Error("Brief has no scrolling ancestor"); return host; })();
    region.scrollTop += el.getBoundingClientRect().bottom - region.getBoundingClientRect().bottom;
  });
  const button = page.frameLocator("iframe.fleet-page-frame").getByRole("button", { name: "Send the long one", exact: true });
  await expect(button).toBeVisible();
  await pageRead(page);
  const frameBox = await iframe.evaluate((el) => { const rect = el.getBoundingClientRect(); return { left: rect.left, top: rect.top }; });
  const inner = await button.evaluate((el) => { const rect = el.getBoundingClientRect(); return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }; });
  const box = { left: frameBox.left + inner.left, top: frameBox.top + inner.top, right: frameBox.left + inner.right, bottom: frameBox.top + inner.bottom };
  const dockTop = await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top);
  const preview = dispatcher.getByTestId("fleet-view-page-hover-page");
  return { prompt, dispatcher, button, box, dockTop, preview };
}

/** Whether the preview's last line is drawn inside the preview's own visible box, and the preview never covers the button. */
async function lastLineShown(preview: ReturnType<Page["locator"]>, button: { left: number; top: number; right: number; bottom: number }) {
  return preview.evaluate((el, at) => {
    const own = el.getBoundingClientRect();
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let last: Text | null = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) if ((node.textContent ?? "").includes("Line 30 of")) last = node as Text;
    if (last === null) return { shown: false, covers: false };
    const range = document.createRange();
    const from = (last.textContent ?? "").indexOf("Line 30 of");
    range.setStart(last, from);
    range.setEnd(last, from + "Line 30 of a long instruction.".length);
    const line = range.getBoundingClientRect();
    const covers = own.left < at.right && own.right > at.left && own.top < at.bottom && own.bottom > at.top;
    return { shown: line.height > 0 && line.top >= own.top - 1 && line.bottom <= own.bottom + 1, covers };
  }, button);
}

/**
 * Scrolls the preview a step at a time until its last line is shown, waiting for each step to land before judging it (issue #2768).
 * A Page Down on the frame's button only posts a message, so `keyboard.press` resolves before the preview has moved, and a press made before the deck has told the frame its preview scrolls is not acted on at all; a wheel turn scrolls asynchronously in WebKit too. So each poll first reads the preview, which by then has had the interval to settle, and only steps again when the line is still out of view.
 */
async function stepToLastLine(preview: ReturnType<Page["locator"]>, box: { left: number; top: number; right: number; bottom: number }, step: () => Promise<void>, message: string) {
  await expect.poll(async () => {
    if ((await lastLineShown(preview, box)).shown) return true;
    await step();
    return false;
  }, { message, intervals: [150], timeout: 10_000 }).toBe(true);
}

/// Scenario: in a 600px-tall window, point at a page button that sends a thirty-line prompt, then move the pointer off the page and onto its Sends to preview and scroll it. In Chromium and WebKit the preview holds the whole prompt, stays while the pointer is on it, never covers the button or moves the dock, shows the last line once scrolled, sends nothing on its own, and the button still takes a press.
test("desktop/fleet-view/047 — the whole of a long prompt is read with the pointer before a press", async ({ page }) => {
  const { prompt, dispatcher, button, box, dockTop, preview } = await longPromptPage(page);
  await page.mouse.move((box.left + box.right) / 2, (box.top + box.bottom) / 2);
  await expect(preview.locator(".fleet-delivery-text")).toHaveText(prompt, { useInnerText: false });
  expect(await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top), "the preview does not move the dock").toBeCloseTo(dockTop, 0);
  const first = await lastLineShown(preview, box);
  expect(first.covers, "the preview never covers the button it describes").toBe(false);
  expect(first.shown, "a thirty-line prompt is longer than the preview's room in this window, so reading it takes a scroll").toBe(false);
  // Off the page and onto the preview: it stays past its grace period while the pointer is on it.
  const area = await preview.evaluate((el) => { const rect = el.getBoundingClientRect(); return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }; });
  await page.mouse.move(area.x, area.y, { steps: 8 });
  await page.waitForTimeout(900);
  await expect(preview).toBeVisible();
  await stepToLastLine(preview, box, () => page.mouse.wheel(0, 120), "the prompt's last line is read in the preview");
  expect(await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top)).toBeCloseTo(dockTop, 0);
  expect((await calls(page)).controls, "reading the preview sends nothing").toEqual([]);
  // Leaving the preview lets it go; the button still takes a press.
  await page.mouse.move(5, 5, { steps: 4 });
  await expect(preview).toHaveCount(0);
  await page.mouse.click((box.left + box.right) / 2, (box.top + box.bottom) / 2);
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual([prompt]);
  await expect(button).toBeVisible();
});

/// Scenario: in a 600px-tall window, tab to a page button that sends a thirty-line prompt and press Page Down. In Chromium and WebKit the focused button keeps its Sends to preview, which says it is longer than its box; Page Down scrolls the preview to the prompt's last line without scrolling the view, moving the dock or covering the button, nothing is sent until Enter, and Enter sends the prompt.
test("desktop/fleet-view/047 — the whole of a long prompt is read with the keyboard before a press", async ({ page }) => {
  const { prompt, dispatcher, button, box, dockTop, preview } = await longPromptPage(page);
  const regionTop = () => dispatcher.evaluate((el) => ((() => { let host = el.parentElement; while (host && !/(auto|scroll)/.test(getComputedStyle(host).overflowY)) host = host.parentElement; if (!host) throw new Error("Brief has no scrolling ancestor"); return host; })()).scrollTop);
  const scrolled = await regionTop();
  await button.focus();
  await expect(preview.locator(".fleet-delivery-text")).toHaveText(prompt, { useInnerText: false });
  await expect(dispatcher.getByTestId("fleet-view-page-hover-more-page"), "a preview longer than its box says how to read the rest").toBeVisible();
  expect((await lastLineShown(preview, box)).shown, "before Page Down the last line is out of the preview's view").toBe(false);
  await stepToLastLine(preview, box, () => page.keyboard.press("PageDown"), "Page Down on the focused button reaches the prompt's last line");
  const seen = await lastLineShown(preview, box);
  expect(seen.covers, "the preview never covers the button it describes").toBe(false);
  expect(await regionTop(), "Page Down scrolled the preview, not the view").toBe(scrolled);
  expect(await dispatcher.locator(".fleet-dock").evaluate((el) => el.getBoundingClientRect().top)).toBeCloseTo(dockTop, 0);
  expect((await calls(page)).controls, "reading the preview sends nothing").toEqual([]);
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual([prompt]);
});

/// Scenario: in a 600px-tall window, tab to a page button that sends a thirty-line prompt, then move the pointer over the page's own content beside the button, which clears the Sends to preview. In Chromium and WebKit, Page Down on the still-focused button brings its preview back and scrolls it to the prompt's last line, without scrolling the view or sending anything.
test("desktop/fleet-view/047 — the focused button's Page Down survives the pointer moving over the page", async ({ page }) => {
  const { prompt, dispatcher, button, box, preview } = await longPromptPage(page);
  const regionTop = () => dispatcher.evaluate((el) => ((() => { let host = el.parentElement; while (host && !/(auto|scroll)/.test(getComputedStyle(host).overflowY)) host = host.parentElement; if (!host) throw new Error("Brief has no scrolling ancestor"); return host; })()).scrollTop);
  const scrolled = await regionTop();
  await button.focus();
  await expect(preview.locator(".fleet-delivery-text")).toHaveText(prompt, { useInnerText: false });
  await page.mouse.move(box.right + 150, (box.top + box.bottom) / 2);
  await expect(preview, "the pointer on the page's own content clears the preview, as before").toHaveCount(0);
  await page.keyboard.press("PageDown");
  await expect(preview, "Page Down on the focused button brings its preview back").toBeVisible();
  await stepToLastLine(preview, box, () => page.keyboard.press("PageDown"), "Page Down reaches the prompt's last line");
  expect(await regionTop(), "Page Down scrolled the preview, not the view").toBe(scrolled);
  expect((await calls(page)).controls, "reading the preview sends nothing").toEqual([]);
});

/// Scenario: a page has a button whose prompt is 9000 characters, more than the frame reads from a page, and a link button whose address is as long; both are clicked. In Chromium and WebKit nothing is sent or opened, and the dock says why for each instead of doing nothing.
test("desktop/fleet-view/047 — a press longer than the frame reads from a page is refused with a reason", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const pane = await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1 });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: `<h1>Huge prompt page</h1><button data-fleet-prompt="${"a".repeat(9000)}">Send the huge one</button><button data-fleet-open="https://example.com/${"b".repeat(9000)}">Open the far one</button>` },
      ] } },
    ];
    hook.push(next);
    return row.dispatcherPaneId;
  });
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await pageRead(page);
  await frame.getByRole("button", { name: "Send the huge one", exact: true }).click();
  await expect(dispatcher.getByTestId("fleet-view-page-refused-page"), "the press says why nothing was sent").toContainText("longer than 4000 characters");
  await frame.getByRole("button", { name: "Open the far one", exact: true }).click();
  await expect(dispatcher.getByTestId("fleet-view-page-open-page"), "the press says why nothing was opened").toContainText("Nothing was opened");
  expect((await calls(page)).controls, "nothing of an over-long prompt is sent").toEqual([]);
});

/// Scenario: publish an HTML page containing benign script markers and requests to fixture app-origin resources, under a fixture server with no app CSP. In Chromium and WebKit the page's own policy blocks those scripts and resource loads while the deck's real bridge still sizes the iframe and delivers a button press.
test("desktop/fleet-view/042 — the page policy allows the bridge and blocks agent scripts and app resources", async ({ page }) => {
  const app = await dashboard(page, true);
  expect(app!.headers()["content-security-policy"], "the fixture must not supply a parent CSP that masks a missing page policy").toBeUndefined();
  await expect(page.locator('head meta[http-equiv="Content-Security-Policy" i]')).toHaveCount(0);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const resources: string[] = [];
  await page.route("**/__fleet_page_policy__/**", async (route) => {
    const url = route.request().url();
    resources.push(url);
    if (url.endsWith("script.js")) await route.fulfill({ contentType: "application/javascript", body: 'document.body.dataset.agentScript = "ran"; parent.postMessage({type:"fleet-policy-marker", source:"external"}, "*");' });
    else if (url.endsWith("frame.html")) await route.fulfill({ contentType: "text/html", body: '<script>parent.parent.postMessage({type:"fleet-policy-marker",source:"nested-frame"}, "*");</script>' });
    else if (url.endsWith("style.css")) await route.fulfill({ contentType: "text/css", body: "body { --agent-resource-loaded: yes; }" });
    else await route.fulfill({ contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>' });
  });
  await page.evaluate(() => {
    const messages: { type?: string }[] = [];
    window.__fleetPolicyMessages = messages;
    window.addEventListener("message", (event) => { messages.push(event.data); });
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    const resource = `${location.origin}/__fleet_page_policy__`;
    Object.assign(row.view!, { catalogVersion: 3, viewId: "fleet-policy-page", revision: row.view!.revision + 1 });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: `<!doctype html><html><head><link rel="stylesheet" href="${resource}/style.css"></head><body><h1>Policy regression page</h1><div style="height:432px">A page taller than the frame minimum</div><button id="policy-press" data-fleet-prompt="Hold this policy regression">Hold policy</button><script>document.body.dataset.agentScript = "ran"; parent.postMessage({type:"fleet-policy-marker",source:"inline"}, "*"); fetch("${resource}/fetch").catch(function () {});</script><script src="${resource}/script.js"></script><iframe src="${resource}/frame.html"></iframe><img src="${resource}/image.svg" alt="resource probe"></body></html>` },
      ] } },
    ];
    hook.push(next);
  });
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByRole("heading", { name: "Policy regression page" })).toBeVisible();
  // A non-minimum height proves the bridge's real measurement reached React.
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height))).toBeGreaterThan(432);
  await pageRead(page);
  await frame.getByRole("button", { name: "Hold policy", exact: true }).click();
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual(["Hold this policy regression"]);
  // Load completion and a round trip through the bridge precede the negative
  // assertions; this is not a timer-based absence check before resources start.
  const child = await (await iframe.elementHandle())!.contentFrame();
  await child!.waitForLoadState("load");
  expect.soft(await child!.locator("body").getAttribute("data-agent-script"), "agent scripts must not execute").toBeNull();
  const markers = await page.evaluate(() => window.__fleetPolicyMessages.filter((message) => message?.type === "fleet-policy-marker"));
  expect.soft(markers, "no inline, external or nested-frame script may run").toEqual([]);
  expect(resources, "the page must not fetch app-origin scripts, frames, images, styles or fetch endpoints").toEqual([]);
});

/// Scenario: open an ordinary agent without any experimental URL parameter. Terminal starts selected, Brief is available, no Fleet mode exists, and merely opening the app or agent asks nobody for a page.
test("desktop/fleet-view/062 — Brief is available without a flag and opening Terminal asks nobody", async ({ page }) => {
  await dashboard(page);
  await expect(page.getByRole("tab", { name: "Brief", exact: true })).toBeVisible();
  await expect(page.getByRole("radio", { name: "Fleet", exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Fleet", exact: true })).toHaveCount(0);
  await expect(page.getByRole("radiogroup", { name: "Dashboard view" })).toHaveCount(0);
  expect(new URL(page.url()).searchParams.has("experimental")).toBe(false);
  expect(await page.evaluate(() => window.__dadFixtureBrief.calls())).toEqual({ reads: [], requests: [], controls: [], inputs: [] });
});

/** What a tab shows: the contrast of each of its texts with the ground it is drawn on, its own ground, and whether its words are cut off. */
const tabLook = (page: Page, name: RegExp) => page.getByRole("tab", { name }).evaluate((tab) => {
  const canvas = Object.assign(document.createElement("canvas"), { width: 1, height: 1 });
  const pen = canvas.getContext("2d", { willReadFrequently: true })!;
  const painted = (colours: string[]) => {
    pen.clearRect(0, 0, 1, 1);
    for (const colour of colours) { pen.fillStyle = colour; pen.fillRect(0, 0, 1, 1); }
    return [...pen.getImageData(0, 0, 1, 1).data].slice(0, 3);
  };
  const grounds = (node: Element | null): string[] => (node === null ? [] : [...grounds(node.parentElement), getComputedStyle(node).backgroundColor]);
  const light = (rgb: number[]) => rgb.map((c) => c / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)).reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
  const contrast = (a: number[], b: number[]) => { const [low, high] = [light(a), light(b)].sort((x, y) => x - y); return (high + 0.05) / (low + 0.05); };
  const texts = [...tab.querySelectorAll("span")].map((span) => {
    const ground = grounds(span);
    return { text: span.textContent!.trim(), shown: span.getBoundingClientRect().width > 0, contrast: contrast(painted([...ground, getComputedStyle(span).color]), painted(ground)) };
  });
  const row = tab.parentElement!.getBoundingClientRect();
  const box = tab.getBoundingClientRect();
  return { texts, ground: painted(grounds(tab)), row: painted(grounds(tab.parentElement)), edge: contrast(painted([...grounds(tab.parentElement), getComputedStyle(tab).borderLeftColor]), painted(grounds(tab.parentElement))), weight: Number(getComputedStyle(tab).fontWeight), inRow: box.left >= row.left && box.right <= row.right && tab.scrollWidth <= tab.clientWidth, joined: Math.abs(box.bottom - row.bottom) < 1 };
});

for (const width of [375, 1280]) {
  /// Scenario: open an agent in a narrow and a wide window, in the light and the dark theme, with Terminal and then Brief selected, idle and needing the user. Both tabs always show their names, uncut and with at least 4.5:1 contrast; the selected one has the ground of the panel it opens, the other a visible outline, and the terminal still fits its box under the row.
  test(`desktop/fleet-view/062 — both tabs are named and readable in both themes at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await dashboard(page, false, "page");
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme });
      for (const status of ["idle", "needs_input"] as const) {
        await page.evaluate((next) => window.__dadFixtureBrief.setStatus(next), status);
        for (const selected of ["Terminal", "Brief"]) {
          const at = `${colorScheme}, ${status}, ${selected} selected`;
          await page.getByRole("tab", { name: new RegExp(`^${selected}`) }).click();
          await page.mouse.move(0, 0);
          const ground = await page.evaluate((brief) => { const pane = document.querySelector(brief ? ".agent-brief" : ".agent-panel")!; return getComputedStyle(pane).backgroundColor.match(/\d+/g)!.slice(0, 3).map(Number); }, selected === "Brief");
          for (const name of ["Terminal", "Brief"]) {
            const look = await tabLook(page, new RegExp(`^${name}`));
            expect(look.texts.map(({ text }) => text), at).toEqual(name === "Terminal" && status === "needs_input" ? ["Terminal", "Needs you"] : [name]);
            for (const { text, shown, contrast } of look.texts) {
              expect(shown, `${at}: ${text} is shown`).toBe(true);
              expect(contrast, `${at}: ${text} on its ground`).toBeGreaterThanOrEqual(4.5);
            }
            expect(look.weight, at).toBeGreaterThanOrEqual(600);
            expect(look.inRow, `${at}: ${name} fits the row`).toBe(true);
            if (name === selected) { expect(look.ground, `${at}: joins its panel`).toEqual(ground); expect(look.joined, at).toBe(true); }
            else expect(look.edge, `${at}: ${name} has a visible outline`).toBeGreaterThanOrEqual(3);
          }
        }
      }
    }
    await page.getByRole("tab", { name: /^Terminal/ }).click();
    await expect.poll(() => page.evaluate(() => {
      const box = document.querySelector(".agent-pane-overlay .agent-panel")!.getBoundingClientRect();
      const screen = document.querySelector(".agent-pane-overlay .xterm-screen")!.getBoundingClientRect();
      const row = document.querySelector(".agent-tabs")!.getBoundingClientRect();
      return screen.height > 200 && screen.top >= row.bottom - 1 && screen.bottom <= box.bottom + 1;
    }), { message: "the terminal's rows fit between the tab row and the footer" }).toBe(true);
  });
}

/// Scenario: open Fleet, make the fixture dispatcher busy and press the round-three Hold prompt. Exactly its displayed text, source id and revision reach the fixture dispatcher once; the receipt says it was typed into its input box and waits because the dispatcher is busy, with that same text, its time and a Cancel, and a pushed acknowledgement changes it to delivered.
test("desktop/fleet-view/016 — a PromptButton sends its label exactly and shows delivery", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const button = page.getByRole("button", { name: "Hold #2523", exact: true });
  await expect(button).toBeVisible();
  const label = await button.textContent();
  // The fixture deck types a press, as a daemon that advertises typed presses
  // does: into an idle dispatcher at once, so make it busy first and the
  // receipt shows the press waiting before a pushed acknowledgement.
  await page.evaluate(() => {
    const hook = (window as Window & { __dadFixtureBrief: FleetHook }).__dadFixtureBrief;
    const next = hook.snapshot();
    next.status = "working";
    hook.push(next);
  });
  const before = await page.evaluate(() => {
    const row = (window as Window & { __dadFixtureBrief: FleetHook }).__dadFixtureBrief.snapshot();
    return { pane: row.dispatcherPaneId, revision: row.view!.revision, viewId: row.view!.viewId };
  });
  await button.click();
  await expect.poll(async () => (await calls(page)).controls.length).toBe(1);
  const request = (await calls(page)).controls[0];
  expect(request).toEqual({ dispatcherPaneId: before.pane, revision: before.revision, viewId: before.viewId, sourceComponentId: "d-ren-2523-hold", text: label, values: {}, requestId: expect.any(String) });
  expect(await page.evaluate((id) => window.__dadFixtureBrief.snapshot().deliveries.find((entry) => entry.requestId === id)?.typedText, request.requestId)).toBe(label);
  expect(request.requestId.length).toBeGreaterThan(0);
  const delivery = page.getByTestId("fleet-view-delivery-d-ren-2523-hold");
  await expect(delivery).toHaveAttribute("data-typed-state", "waiting");
  await expect(delivery).toContainText(/typed into its input box/i);
  await expect(delivery).toContainText(/Waiting: the agent is busy/);
  await expect(delivery).toContainText(label!);
  await expect(delivery).toContainText(/\d\d:\d\d/);
  await expect(page.getByTestId("fleet-view-cancel-d-ren-2523-hold")).toBeVisible();
  await page.evaluate((requestId) => {
    const hook = (window as Window & { __dadFixtureBrief: FleetHook }).__dadFixtureBrief;
    const next = hook.snapshot();
    // The listing as the deck sends it carries the typed ledger, which the test-local contract leaves out.
    const pressed = next.deliveries.find((candidate) => candidate.requestId === requestId)! as FleetDelivery;
    pressed.state = "delivered";
    pressed.typedState = "delivered";
    delete pressed.waitReason;
    hook.push(next);
  }, request.requestId);
  await expect(delivery).toHaveAttribute("data-typed-state", "delivered");
  await expect(delivery).toContainText(/typed into its input box · Delivered/);
  await expect(delivery).not.toContainText(/Waiting/);
  await expect(delivery).toContainText(label!);
  await expect(page.getByTestId("fleet-view-cancel-d-ren-2523-hold")).toHaveCount(0);
  expect((await calls(page)).controls).toHaveLength(1);
});

/// Scenario: open an ordinary agent's empty Brief. It waits for the page the deck asked for, and Refresh requests a whole page for that one agent without showing conversation or unowned-agent UI.
test("desktop/fleet-view/015 — an ordinary empty Brief asks once and Refresh forces its whole page", async ({ page }) => {
  await dashboard(page, false, "empty");
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const panel = page.getByRole("tabpanel", { name: "Brief" });
  await expect(panel).toContainText(/no page yet/i);
  await expect(page.getByTestId("brief-waiting")).toContainText("Waiting for the agent's page…");
  const row = await page.evaluate(() => window.__dadFixtureBrief.snapshot());
  await expect.poll(async () => (await calls(page)).requests).toEqual([{ paneId: row.dispatcherPaneId, agentId: row.agentId, force: false }]);
  await panel.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect.poll(async () => (await calls(page)).requests).toEqual([{ paneId: row.dispatcherPaneId, agentId: row.agentId, force: false }, { paneId: row.dispatcherPaneId, agentId: row.agentId, force: true }]);
  await expect(page.getByRole("textbox", { name: "Message the dispatcher" })).toHaveCount(0);
  await expect(page.getByTestId("fleet-view-unowned")).toHaveCount(0);
});

/** The lines of the waiting picture that move now. */
const movingLines = (page: Page) => page.getByTestId("brief-waiting").evaluate((node) => node.getAnimations({ subtree: true }).filter((one) => one.playState === "running").length);

/// Scenario: open Brief on an agent with no page yet. The picture moves in the middle of the empty area, stops while Terminal is selected, stands still with the same words when the system asks for reduced motion, and gives way to a sentence once the deck reports Not answering or the agent needs the user.
test("desktop/fleet-view/015 — the waiting picture moves only while an answer can come and is seen", async ({ page }) => {
  await dashboard(page, false, "empty");
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const relist = (change: Partial<FleetDispatcher>) => page.evaluate((next) => { const hook = window.__dadFixtureBrief; hook.push({ ...hook.snapshot(), ...next }); }, change);
  // The deck lists the request it sent, whichever tab is selected.
  await relist({ askedAt: "2026-12-26T10:00:00Z" });
  const waiting = page.getByTestId("brief-waiting");
  await expect(waiting).toBeVisible();
  await expect.poll(() => movingLines(page)).toBe(4);
  const at = await page.evaluate(() => {
    const middle = (box: DOMRect) => ({ x: box.x + box.width / 2, y: box.y + box.height / 2 });
    const panel = document.querySelector(".agent-brief")!.getBoundingClientRect();
    const line = document.querySelector(".fleet-deck-line")!.getBoundingClientRect();
    const sheet = document.querySelector(".brief-waiting-page")!.getBoundingClientRect();
    const words = document.querySelector(".brief-waiting p")!.getBoundingClientRect();
    return { sheet: middle(new DOMRect(sheet.x, sheet.y, sheet.width, words.bottom - sheet.y)), area: middle(new DOMRect(panel.x, line.bottom, panel.width, panel.bottom - line.bottom)) };
  });
  expect(Math.abs(at.sheet.x - at.area.x)).toBeLessThan(4);
  expect(Math.abs(at.sheet.y - at.area.y)).toBeLessThan(24);

  await page.getByRole("tab", { name: "Terminal", exact: true }).click();
  await expect.poll(() => movingLines(page), { message: "nothing runs behind the terminal" }).toBe(0);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await expect.poll(() => movingLines(page)).toBe(4);

  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect.poll(() => movingLines(page)).toBe(0);
  await expect(waiting).toBeVisible();
  await expect(waiting).toContainText("Waiting for the agent's page…");
  await page.emulateMedia({ reducedMotion: "no-preference" });

  await relist({ notAnswering: true });
  await expect(page.getByTestId("fleet-view-empty")).toContainText(/more than 5 minutes ago/);
  await expect(waiting).toHaveCount(0);
  await relist({ notAnswering: false });
  await expect(waiting).toBeVisible();
  await page.evaluate(() => window.__dadFixtureBrief.setStatus("needs_input"));
  await expect(waiting).toHaveCount(0);
  await page.getByTestId("brief-terminal-needs-you").getByRole("button", { name: "Open Terminal" }).click();
  await expect(page.getByRole("tab", { name: /^Terminal/ })).toHaveAttribute("aria-selected", "true");
});

/// Scenario: the agent has an older page and has not answered the current request. Brief keeps the page's age and controls and says not answering; a fresh publication arrives through the normal fixture push and replaces that state without navigation.
test("desktop/fleet-view/015 — saved pages remain visible while an agent is not answering", async ({ page }) => {
  await dashboard(page);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Decisions", exact: true })).toBeVisible();
  await page.evaluate(() => { const hook = window.__dadFixtureBrief; const row = hook.snapshot(); row.notAnswering = true; row.askedAt = "2026-12-26T10:00:00Z"; hook.push(row); });
  await expect(page.getByTestId("fleet-view-header")).toContainText(/not answering/i);
  await expect(page.getByTestId("fleet-view-age")).not.toBeEmpty();
  await expect(page.getByRole("button", { name: "Hold #2523", exact: true })).toBeEnabled();
  await page.evaluate(() => { const hook = window.__dadFixtureBrief; const row = hook.snapshot(); row.notAnswering = false; row.askedAt = null; row.view!.revision += 1; row.view!.composedAt = new Date().toISOString(); hook.push(row); });
  await expect(page.getByTestId("fleet-view-header")).not.toContainText(/not answering/i);
  expect((await calls(page)).requests).toHaveLength(1);
});

/// Scenario: press the page's exact previewed instruction, then the daemon reports needs-input or blocked without recomposing the page. Terminal announces Needs you in its accessible name and colour, progress offers Open Terminal, and clearing the status removes the marker.
test("desktop/fleet-view/058 — a page press that needs the user offers the marked Terminal", async ({ page }) => {
  await dashboard(page, false, "page");
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByRole("heading", { name: "Release train" })).toBeVisible();
  await pageRead(page);
  const text = "Hold the release — keep café, $HOME and `main`.\nAsk me before merging.";
  await frame.getByRole("button", { name: "Hold release", exact: true }).hover();
  await expect(page.getByTestId("fleet-view-page-hover-page")).toContainText(text);
  await frame.getByRole("button", { name: "Hold release", exact: true }).click();
  await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual([text]);
  const receipt = page.getByTestId("fleet-view-delivery-page");
  await expect(receipt).toContainText(text);
  for (const status of ["needs_input", "blocked"] as const) {
    await page.evaluate((next) => window.__dadFixtureBrief.setStatus(next), status);
    const marked = page.getByRole("tab", { name: /Terminal.*Needs you/i });
    await expect(marked).toBeVisible();
    const colour = await marked.evaluate((tab) => getComputedStyle(tab).color);
    await expect(page.getByRole("button", { name: "Open Terminal", exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Open Terminal", exact: true }).click();
    await expect(marked).toHaveAttribute("aria-selected", "true");
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await page.evaluate(() => window.__dadFixtureBrief.setStatus("running"));
    await expect(page.getByRole("tab", { name: "Terminal", exact: true })).toBeVisible();
    expect(await page.getByRole("tab", { name: "Terminal", exact: true }).evaluate((tab) => getComputedStyle(tab).color)).not.toBe(colour);
  }
  expect((await calls(page)).controls).toHaveLength(1);
});

/// Scenario: open the real terminal, switch to Brief with tab keys, and type. No terminal bytes arrive while Brief is selected; switching back focuses the same agent's terminal, preserves its visible contents, and typing reaches it again.
test("desktop/fleet-view/059 — Brief isolates keyboard input and returning Terminal preserves its contents", async ({ page }) => {
  await captureTerminals(page);
  await dashboard(page);
  const terminal = page.getByRole("tab", { name: /^Terminal/ });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane.locator(".xterm-screen")).toBeVisible();
  await expect.poll(() => paneScreen(pane)).not.toBe("");
  const held = (await paneScreen(pane)).trim();
  expect(held).not.toBe("");
  await terminal.focus(); await page.keyboard.press("ArrowRight");
  const brief = page.getByRole("tab", { name: "Brief", exact: true });
  await expect(brief).toBeFocused(); await page.keyboard.press("Enter");
  await expect(brief).toHaveAttribute("aria-selected", "true");
  const before = await page.evaluate(() => window.__dadFixtureBrief.calls().inputs);
  await page.keyboard.type("zzzz");
  // A real page round trip ensures the input event queue has drained before checking absence.
  await expect(page.getByRole("heading", { name: "Decisions", exact: true })).toBeVisible();
  expect(await page.evaluate(() => window.__dadFixtureBrief.calls().inputs)).toEqual(before);
  await brief.focus(); await page.keyboard.press("ArrowLeft");
  if (await terminal.getAttribute("aria-selected") !== "true" || await terminal.evaluate((tab) => tab === document.activeElement)) await page.keyboard.press("Enter");
  await expect(terminal).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".agent-pane-overlay .xterm-helper-textarea")).toBeFocused();
  await expect.poll(() => paneScreen(pane)).toContain(held);
  const agentId = await page.evaluate(() => window.__dadFixtureBrief.snapshot().agentId);
  const afterSwitch = await page.evaluate(() => window.__dadFixtureBrief.calls().inputs.length);
  await page.keyboard.type("zzzz");
  await expect.poll(async () => (await page.evaluate(() => window.__dadFixtureBrief.calls().inputs)).slice(afterSwitch).filter((input) => input.agentId === agentId).map((input) => input.data).join("")).toBe("zzzz");
  await expect.poll(() => paneScreen(pane)).toContain("zzzz");
});

/// Scenario: keep a drafted Brief page mounted while selecting Terminal, then try tabbing, focusing its hidden controls and reporting a valid action from its own frame. Chromium and WebKit keep focus and typed keys outside the inert page, send no hidden press, preserve the draft, and let that same button send once after returning to Brief.
test("desktop/fleet-view/059 — a retained hidden Brief takes no focus, keys or press", async ({ page }) => {
  await captureTerminals(page);
  await dashboard(page, false, "page");
  const terminal = page.getByRole("tab", { name: /^Terminal/ });
  const brief = page.getByRole("tab", { name: "Brief", exact: true });
  await brief.click();
  const instruction = "Send only when this Brief is visible";
  await publishPage(page, `<label>Kept draft <input id="kept-draft"></label><button id="hidden-go" data-fleet-prompt="${instruction}">Send visible press</button>`);
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await frame.getByRole("textbox", { name: "Kept draft" }).fill("brief draft stays");
  await pageRead(page);
  const held = await iframe.elementHandle();
  const child = await held!.contentFrame();
  await child!.evaluate(() => document.documentElement.setAttribute("data-test-kept-brief", "same-document"));
  await frame.getByRole("button", { name: "Send visible press" }).focus();
  await expect(frame.getByRole("button", { name: "Send visible press" })).toBeFocused();

  await terminal.click();
  const hidden = page.locator(".agent-brief[role=tabpanel]");
  await expect(hidden).toHaveAttribute("inert", "");
  await expect(hidden).toHaveAttribute("aria-hidden", "true");
  await expect(iframe).toHaveCount(1);
  await expect(iframe).toBeHidden();
  expect(await held!.evaluate((element) => element.isConnected), "Terminal retains the original frame").toBe(true);
  await terminal.focus();
  for (let step = 0; step < 8; step++) {
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => {
      const active = document.activeElement;
      return active !== null && (active.matches("iframe.fleet-page-frame") || active.closest(".agent-brief") !== null);
    }), "keyboard navigation cannot enter the retained Brief").toBe(false);
  }
  await terminal.click();
  const input = page.locator(".agent-pane-overlay .xterm-helper-textarea");
  await expect(input).toBeFocused();
  await child!.evaluate(() => {
    document.getElementById("kept-draft")!.focus();
    document.getElementById("hidden-go")!.focus();
  });
  await expect(input, "hidden iframe controls cannot take focus by script either").toBeFocused();
  const before = await page.evaluate(() => window.__dadFixtureBrief.calls().inputs.length);
  const agentId = await page.evaluate(() => window.__dadFixtureBrief.snapshot().agentId);
  await page.keyboard.type("terminal-only-zz");
  await expect.poll(async () => (await page.evaluate(() => window.__dadFixtureBrief.calls().inputs)).slice(before).filter((entry) => entry.agentId === agentId).map((entry) => entry.data).join("")).toBe("terminal-only-zz");
  await page.keyboard.press("Enter");
  await page.keyboard.press(" ");
  expect(await child!.evaluate(() => (document.getElementById("kept-draft") as HTMLInputElement).value)).toBe("brief draft stays");

  // An action can already be queued when the tab changes. Keep the real frame's source and opaque origin,
  // but use a valid declared button with no early flag, so the unread-button or duplicate guards cannot hide a send.
  await page.evaluate((type) => {
    const own = document.querySelector<HTMLIFrameElement>("iframe.fleet-page-frame")!.contentWindow;
    window.__fleetPolicyMessages = [];
    window.addEventListener("message", (event) => {
      if (event.source === own && event.data?.type === type) window.__fleetPolicyMessages.push(event.data);
    });
  }, FLEET_PAGE_ACTION);
  await child!.evaluate(({ type, text }) => parent.postMessage({ type, componentId: "page", actionId: "hidden-go", key: "#hidden-go", kind: "prompt", text }, "*"), { type: FLEET_PAGE_ACTION, text: instruction });
  await expect.poll(() => page.evaluate(() => window.__fleetPolicyMessages.length), { message: "the app received the hidden frame's action attempt" }).toBe(1);
  expect((await calls(page)).controls, "a hidden page can never send a press").toEqual([]);
  await expect(input).toBeFocused();

  await brief.click();
  await expect(hidden).not.toHaveAttribute("inert");
  await expect(iframe).toBeVisible();
  expect(await held!.evaluate((element) => element === document.querySelector("iframe.fleet-page-frame")), "returning uses the same mounted frame").toBe(true);
  await expect(frame.locator("html")).toHaveAttribute("data-test-kept-brief", "same-document");
  await expect(frame.getByRole("textbox", { name: "Kept draft" })).toHaveValue("brief draft stays");
  await pageRead(page);
  await frame.getByRole("button", { name: "Send visible press" }).click();
  await expect.poll(async () => (await calls(page)).controls.map((entry) => entry.text)).toEqual([instruction]);
});

/// Scenario: load a saved window that remembered Fleet and the older Cards setting. The dashboard opens the ordinary table, removes the obsolete keys and has no Fleet button or view-mode switch.
test("desktop/fleet-view/063 — a remembered Fleet window opens the table without its retired switch", async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem("dot-agent-deck.overview.mode", "fleet"); localStorage.setItem("dot-agent-deck.cards.open", "true"); });
  await page.goto("/?fixture=1&state=docs&brief=1");
  await page.getByTestId("open-overview").click();
  await expect(page.getByTestId("overview-table-region")).toBeVisible();
  await expect(page.getByRole("radiogroup", { name: "Dashboard view" })).toHaveCount(0);
  await expect(page.getByRole("radio", { name: "Fleet", exact: true })).toHaveCount(0);
  expect(await page.evaluate(() => [localStorage.getItem("dot-agent-deck.overview.mode"), localStorage.getItem("dot-agent-deck.cards.open")])).toEqual([null, null]);
});

for (const width of [375, 1440]) {
  /// Scenario: open Fleet in a narrow or wide browser and push a version-two Item through the existing fixture. Its summary and message field are visible, its details expand and collapse without horizontal overflow, and pressing an action keeps its sibling at exactly the same horizontal and vertical position.
  test(`desktop/fleet-view/029 — Item details and action positions at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 });
    await dashboard(page, true);
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    const pane = await page.evaluate(() => {
      const hook = window.__dadFixtureBrief;
      const next = hook.snapshot();
      const row = next;
      Object.assign(row.view!, { catalogVersion: 2 });
      row.view!.messages = [
        { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
        { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
          { id: "root", component: "Column", children: ["item"] },
          { id: "item", component: "Item", reference: "reference", summary: "A browser-visible decision", recommendation: "Hold until review completes", actions: ["hold", "start"], details: ["detail"] },
          { id: "reference", component: "DeckRef", kind: "issue", repo: "o/r", number: 7 },
          { id: "hold", component: "PromptButton", agent: "dispatcher", text: "Hold this browser item" },
          { id: "start", component: "PromptButton", agent: "dispatcher", text: "Start" },
          { id: "detail", component: "Text", text: "BROWSER-ITEM-DETAIL: review evidence stays here." },
        ] } },
      ];
      row.checkedRefs = { reference: { type: "reference", kind: "issue", field: "reference", claim: "o/r#7", repo: "o/r", number: 7, url: "https://github.com/o/r/issues/7", result: { status: "checked", title: "Browser checked decision", state: "open", stale: false } } };
      hook.push(next);
      return row.dispatcherPaneId;
    });
    const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
    await expect(dispatcher.getByText("A browser-visible decision", { exact: true })).toBeVisible();
    await expect(dispatcher.getByRole("textbox", { name: "Message the dispatcher" })).toHaveCount(0);
    const detail = dispatcher.getByText("BROWSER-ITEM-DETAIL: review evidence stays here.", { exact: true });
    await expect(detail).toBeHidden();
    const toggle = dispatcher.getByRole("button", { name: /details/i });
    await toggle.click();
    await expect(detail).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await toggle.click();
    await expect(detail).toBeHidden();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    const hold = dispatcher.getByRole("button", { name: "Hold this browser item", exact: true });
    const sibling = dispatcher.getByRole("button", { name: "Start", exact: true });
    await hold.scrollIntoViewIfNeeded();
    // Compare document coordinates: a receipt may extend the page and change
    // the scroll offset, which is unrelated to movement within the actions row.
    const position = () => sibling.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.x + window.scrollX, y: rect.y + window.scrollY };
    });
    const before = await position();
    await hold.click();
    await expect(hold).toHaveAttribute("aria-pressed", "true");
    // Issue #3065: the check is drawn bolder than the other icons, whose width a shared rule sets.
    await expect(hold.locator(".fleet-prompt-pressed-mark")).toHaveCSS("stroke-width", "3px");
    await expect(sibling).toBeDisabled();
    const after = await position();
    expect(after.x, `the sibling keeps its x after a press at ${width}px`).toBeCloseTo(before.x, 1);
    expect(after.y, `the sibling keeps its y after a press at ${width}px`).toBeCloseTo(before.y, 1);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
}

test.use({ timezoneId: "UTC" });

/// Scenario: a dispatcher's page has sections a and b; the user opens the `<details>` in section a, then the dispatcher sends a new page that changes only section b. In Chromium and WebKit the frame keeps the same document (it is not reloaded), the `<details>` in a stays open, and b shows the new content.
test("desktop/fleet-view/048 — a new page that changes only section b leaves section a's open details open", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const publish = (b: string) => page.evaluate((section) => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1, viewId: `${row.view!.viewId.replace(/-r\d+$/, "")}-r${row.view!.revision + 1}` });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: `<h1>Merge page</h1><section id="a"><details id="more"><summary>More about the train</summary><p>Hidden detail</p></details></section><section id="b"><p>${section}</p></section>` },
      ] } },
    ];
    hook.push(next);
  }, b);
  await publish("Build 41 is running");
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByText("Build 41 is running")).toBeVisible();
  await frame.getByText("More about the train").click();
  await expect.poll(() => frame.locator("#more").evaluate((el) => (el as HTMLDetailsElement).open)).toBe(true);
  const child = await (await iframe.elementHandle())!.contentFrame();
  await child!.evaluate(() => { (window as Window & { __fleetKept?: string }).__fleetKept = "the same document"; });
  await publish("Build 41 passed");
  await expect(frame.locator("#b")).toHaveText("Build 41 passed");
  expect(await frame.locator("#more").evaluate((el) => (el as HTMLDetailsElement).open), "the open <details> in the unchanged section stays open").toBe(true);
  const kept = await (await (await iframe.elementHandle())!.contentFrame())!.evaluate(() => (window as Window & { __fleetKept?: string }).__fleetKept);
  expect(kept, "the frame keeps its document: a new page is merged in, not loaded").toBe("the same document");
});

/// Scenario: a dispatcher's page styles every span and svg, the deck's own stage label and icon, the icon's groups and paths, their stroke and colour, and the pressed button's colours, background image, border style and colour transition, in its head and in its body, to hide, repaint or delay them. The user presses a page button: in Chromium and WebKit the deck's icon on the button is still drawn, its paths shown with a visible stroke, and the button's background is the deck's at once, with no page image over it and its edge drawn, under the frame's own policy, which allows no inline styles in markup.
test("desktop/fleet-view/049 — a page's own rules cannot hide the deck's icon on a pressed button", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const forced = "rgb(1, 2, 3)";
  const hide = [
    "span, svg, [data-deck=stage], [data-deck-icon] { display: none !important; visibility: hidden !important; opacity: 0 !important; }",
    "svg { color: transparent !important; }",
    "g, path { display: none !important; visibility: hidden !important; }",
    "path { stroke: transparent !important; stroke-width: 0 !important; }",
    `html body button#ship[data-fleet-stage] { background-color: ${forced} !important; border-color: ${forced} !important; border-style: none !important; }`,
    `button { background-color: ${forced} !important; transition: background-color 1000000s, border-color 1000000s !important; background-image: linear-gradient(${forced}, ${forced}) !important; }`,
  ].join(" ");
  await publishPage(page, `<!doctype html><html><head><style>${hide}</style></head><body><style>${hide}</style><button id="ship" data-fleet-prompt="Ship build 41">Ship</button></body></html>`);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await pageRead(page);
  await frame.locator("#ship").click();
  await expect(frame.locator("#ship"), "the pressed button is marked").toHaveAttribute("data-fleet-stage", /.+/);
  await expect(frame.locator("#ship [data-deck-icon]"), "the deck's icon on the pressed button is shown").toBeVisible();
  const path = frame.locator("#ship [data-deck-icon] path").first();
  await expect(path, "the icon's drawing is shown, not only its box").toBeVisible();
  const drawn = await path.evaluate((el) => {
    const style = getComputedStyle(el);
    const box = (el as SVGGraphicsElement).getBBox();
    return { display: style.display, visibility: style.visibility, stroke: style.stroke, strokeWidth: Number.parseFloat(style.strokeWidth), area: box.width + box.height };
  });
  expect(drawn.display, "a path of the icon is displayed").not.toBe("none");
  expect(drawn.visibility, "a path of the icon is visible").toBe("visible");
  expect(drawn.stroke, "a path of the icon has a stroke a reader can see").not.toMatch(/^(none|transparent|rgba\(\d+, \d+, \d+, 0\))$/);
  expect(drawn.strokeWidth, "a path of the icon is stroked").toBeGreaterThan(0);
  expect(drawn.area, "a path of the icon has a size").toBeGreaterThan(0);
  const paint = () => frame.locator("#ship").evaluate((el) => {
    const style = getComputedStyle(el);
    return { background: style.backgroundColor, image: style.backgroundImage, edge: style.borderTopStyle };
  });
  await expect.poll(async () => (await paint()).background, { message: "the pressed button's colour is the deck's, not the page's, soon after the press: a page transition does not hold it back", timeout: 2_000 }).not.toBe(forced);
  const painted = await paint();
  expect(painted.image, "no page image paints over the deck's colour").toBe("none");
  expect(painted.edge, "the deck's edge is drawn, whatever border style the page sets").not.toBe("none");
});

/** Publishes `html` as the dispatcher's next page, as a new revision of its view. */
async function publishPage(page: Page, html: string) {
  await page.evaluate((markup) => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1, viewId: `${row.view!.viewId.replace(/-r\d+$/, "")}-r${row.view!.revision + 1}` });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: markup },
      ] } },
    ];
    hook.push(next);
  }, html);
}

for (const route of ["Terminal tab", "Open Terminal"] as const) {
  /// Scenario: type a draft into an ordinary agent's HTML page, then visit Terminal directly or follow Open Terminal when the agent needs input. Returning to Brief for that same agent and unchanged page preserves both the input and multiline draft, without resending the press.
  test(`desktop/fleet-view/048 — page drafts survive a Terminal round trip via ${route}`, async ({ page }) => {
    await dashboard(page, false, "page");
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await publishPage(page, '<label>Release name <input id="release-name" value=""></label><label>Release notes <textarea id="release-notes"></textarea></label><button data-fleet-prompt="Check the release draft">Check draft</button>');
    const frame = page.frameLocator("iframe.fleet-page-frame");
    const name = "Café release — keep my draft";
    const notes = "First line stays.\nSecond line: 日本語, $HOME and `main`.";
    await frame.getByRole("textbox", { name: "Release name" }).fill(name);
    await frame.getByRole("textbox", { name: "Release notes" }).fill(notes);
    const before = await page.evaluate(() => { const row = window.__dadFixtureBrief.snapshot(); return { agent: row.agentId, view: row.view!.viewId, revision: row.view!.revision }; });
    if (route === "Open Terminal") {
      await pageRead(page);
      await frame.getByRole("button", { name: "Check draft", exact: true }).click();
      await expect.poll(async () => (await calls(page)).controls.map((request) => request.text)).toEqual(["Check the release draft"]);
      await page.evaluate(() => window.__dadFixtureBrief.setStatus("needs_input"));
      await page.getByRole("button", { name: "Open Terminal", exact: true }).click();
    } else {
      await page.getByRole("tab", { name: /^Terminal/ }).click();
    }
    await expect(page.getByRole("tab", { name: /^Terminal/ })).toHaveAttribute("aria-selected", "true");
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    expect(await page.evaluate(() => { const row = window.__dadFixtureBrief.snapshot(); return { agent: row.agentId, view: row.view!.viewId, revision: row.view!.revision }; })).toEqual(before);
    await expect.soft(frame.getByRole("textbox", { name: "Release name" }), "the same page keeps the single-line draft").toHaveValue(name);
    await expect.soft(frame.getByRole("textbox", { name: "Release notes" }), "the same page keeps the multiline draft").toHaveValue(notes);
    expect((await calls(page)).controls).toHaveLength(route === "Open Terminal" ? 1 : 0);
  });
}

/// Scenario: a page that says nothing about cursors, or whose own reset clears them, has buttons, a link button, a disabled button and one held by a pressed choice. In Chromium and WebKit the pointer shows a hand over those that work and not-allowed over those that do not (issue #3010).
for (const [name, reset] of [["no cursor rules", ""], ["a reset", "<style>button { all: unset; }</style>"]] as const) {
  test(`desktop/fleet-view/057 — a page's buttons show the hand without asking for it (${name})`, async ({ page }) => {
    await dashboard(page, true);
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await publishPage(page, `${reset}<p id="text">Words</p><button id="merge" data-fleet-prompt="Merge #41" data-fleet-decision="pr-41">Merge</button> <button id="hold" data-fleet-prompt="Hold #41" data-fleet-decision="pr-41">Hold</button> <button id="open" data-fleet-open="pr:41">Open</button> <button id="off" data-fleet-prompt="Rerun CI" disabled>Rerun</button> <details><summary id="more">More</summary></details>`);
    const frame = page.frameLocator("iframe.fleet-page-frame");
    await pageRead(page);
    const cursor = (id: string) => frame.locator(`#${id}`).evaluate((el) => getComputedStyle(el).cursor);
    for (const id of ["merge", "hold", "open", "more"]) expect(await cursor(id), id).toBe("pointer");
    expect(await cursor("off"), "a disabled button").toBe("not-allowed");
    expect(await cursor("text"), "text is no control").toBe("auto");
    await frame.locator("#merge").click();
    await expect(frame.locator("#hold")).toHaveAttribute("aria-disabled", "true");
    expect(await cursor("hold"), "a button its decision holds").toBe("not-allowed");
  });
}

/** Lists the last press the page made as the deck would while it waits behind a busy dispatcher. */
async function listLastPressWaiting(page: Page) {
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    const last = hook.calls().controls.at(-1)!;
    row.status = "working";
    row.deliveries = row.deliveries.map((delivery) => delivery.requestId === last.requestId ? { ...delivery, state: "queued", typedState: "waiting", waitReason: "agent_busy" } : delivery) as never;
    hook.push(next);
  });
}

const TWO_BUTTONS = '<button id="ship" data-fleet-prompt="Ship build 41">Ship</button> <button id="other" data-fleet-prompt="Rerun CI on #42">Rerun</button>';

/// Scenario: a page has two plain buttons; the user presses one and the deck queues it behind the busy dispatcher. In the light theme and then the dark one, in Chromium and WebKit, the pressed button shows the hourglass icon and its background or border colour differs from the unpressed button's, so the state never rests on the icon or on colour alone.
test("desktop/fleet-view/049 — a pressed button shows its stage icon and colour in the light and dark themes", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await publishPage(page, TWO_BUTTONS);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await pageRead(page);
  await frame.locator("#ship").click();
  await listLastPressWaiting(page);
  const look = (selector: string) => frame.locator(selector).evaluate((el) => {
    const style = getComputedStyle(el);
    return { background: style.backgroundColor, border: style.borderTopColor };
  });
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(frame.locator("html"), `the page follows the ${colorScheme} theme`).toHaveClass(new RegExp(`deck-${colorScheme}`));
    await expect(frame.locator("#ship"), colorScheme).toHaveAttribute("data-fleet-stage", "waiting");
    await expect(frame.locator("#ship [data-deck-icon=hourglass]"), `${colorScheme}: the waiting button shows the hourglass`).toBeVisible();
    await expect(frame.locator("#other [data-deck-icon]"), `${colorScheme}: the unpressed button has no icon`).toHaveCount(0);
    const pressed = await look("#ship");
    const plain = await look("#other");
    expect(pressed.background !== plain.background || pressed.border !== plain.border, `${colorScheme}: the pressed button's colour (${JSON.stringify(pressed)}) differs from an unpressed one's (${JSON.stringify(plain)})`).toBe(true);
  }
});

/// Scenario: the dispatcher's next page puts Merge where Hold was and leaves Rerun as it was. In Chromium and WebKit, a press of Merge as it appears, and one a moment after it was drawn, send nothing and the dock says that the page just changed, while Rerun sends at once. Once the user had time to read it, Merge sends by pointer, and a later new button by Enter.
test("desktop/fleet-view/056 — a button that has just taken another's place sends only once it could be read", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  // Each on a line of its own, so a longer label moves no other.
  const button = (id: string, text: string) => `<p><button id="${id}" data-fleet-prompt="${text}">${text}</button></p>`;
  await publishPage(page, button("a", "Hold 41") + button("same", "Rerun 42"));
  await pageRead(page);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  const refused = page.getByTestId("fleet-view-page-refused-page");
  const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
  type Watching = Window & { __pressed?: Promise<void> };
  // Pressed from inside the frame, by its own clock: a press sent from here would arrive whenever this machine gets to it. Watching before the page is published, so its button cannot come first.
  const pressAsItComes = (label: string, again: boolean) => child.evaluate(([wanted, later]) => {
    (window as Watching).__pressed = new Promise((done) => {
      const watch = new MutationObserver(() => {
        const button = document.getElementById("a")!;
        if (button.textContent !== wanted) return;
        watch.disconnect();
        button.click();
        if (!later) { done(); return; }
        requestAnimationFrame(() => {
          const drawn = performance.now();
          setTimeout(() => {
            if (performance.now() - drawn < 400) button.click();
            document.getElementById("same")!.click();
            done();
          }, 100);
        });
      });
      watch.observe(document.body, { childList: true, subtree: true });
    });
  }, [label, again] as const);
  const pressed = () => child.evaluate(() => (window as Watching).__pressed);
  await pressAsItComes("Merge 41", true);
  await publishPage(page, button("a", "Merge 41") + button("same", "Rerun 42"));
  await pressed();
  await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text)).toEqual(["Rerun 42"]);
  await pageRead(page);
  await frame.locator("#a").click();
  await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text)).toEqual(["Rerun 42", "Merge 41"]);
  await expect(refused).toHaveCount(0);

  await pressAsItComes("Tag 43", false);
  await publishPage(page, button("a", "Tag 43") + button("same", "Rerun 42"));
  await pressed();
  await expect(refused).toHaveText("Nothing was sent: the page changed just before your press of “Tag 43”. Read the page, then choose again.");
  await pageRead(page);
  await frame.locator("#a").press("Enter");
  await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text)).toEqual(["Rerun 42", "Merge 41", "Tag 43"]);
});

type Pressing = Window & { __pressed?: Promise<void>; __down?: boolean };

for (const [what, css] of [
  ["the page's own dark rule moves", "@media (prefers-color-scheme: dark) { #gap { height: 200px } }"],
  ["the page's own dark rule shows", "@media (prefers-color-scheme: light) { #b { display: none } }"],
  ["the deck's dark class moves", ".deck-dark #gap { height: 60px }"],
] as const) {
  /// Scenario: a page's button B is moved or shown by the app's dark theme, through the page's own `prefers-color-scheme` rule or the deck's `deck-dark` class. The user is on the light theme and has read the page; the theme turns dark, and B is clicked in the frame as the page takes the dark theme. In Chromium and WebKit nothing is sent and the dock says the page changed just before; once the page could be read, B sends.
  test(`desktop/fleet-view/056 — a button that ${what} waits after a theme change`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await dashboard(page, true);
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await publishPage(page, `<style>${css}</style><button id="a" data-fleet-prompt="A">A</button><div id="gap"></div><button id="b" data-fleet-prompt="B">B</button>`);
    await pageRead(page);
    const frame = page.frameLocator("iframe.fleet-page-frame");
    const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
    const sent = async () => (await calls(page)).controls.map(({ text }) => text);
    // Clicked from inside the frame as the deck's dark class arrives, which is when the page has taken the theme.
    await child.evaluate(() => {
      (window as Pressing).__pressed = new Promise((done) => {
        const watch = new MutationObserver(() => {
          if (!document.documentElement.classList.contains("deck-dark")) return;
          watch.disconnect();
          document.getElementById("b")!.click();
          done();
        });
        watch.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
      });
    });
    await page.emulateMedia({ colorScheme: "dark" });
    await child.evaluate(() => (window as Pressing).__pressed);
    await expect(page.getByTestId("fleet-view-page-refused-page")).toHaveText("Nothing was sent: the page changed just before your press of “B”. Read the page, then choose again.");
    expect(await sent()).toEqual([]);
    await pageRead(page);
    await frame.locator("#b").click();
    await expect.poll(sent).toEqual(["B"]);
  });
}

for (const [when, fixed] of [["the moment the frame's colour scheme changes", false], ["a system theme change while the app's theme is set to Light", true]] as const) {
  /// Scenario: a page's own `prefers-color-scheme: dark` rule moves its button B by 200 px. The user is on the light theme and has read the page; the system turns dark, either while the app follows the system, where B is clicked in the frame the moment the frame's colour scheme changes (before the deck's theme reaches the page), or while the app's theme is set to Light, where no new theme comes and B is clicked 200 ms later. In Chromium and WebKit nothing is sent and the dock says the page changed just before; once the page could be read, B sends.
  test(`desktop/fleet-view/056 — a button the page's own dark rule moves waits from ${when}`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await dashboard(page, true);
    if (fixed) await page.evaluate(() => document.documentElement.setAttribute("data-theme", "light"));
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await publishPage(page, `<style>@media (prefers-color-scheme: dark) { #gap { height: 200px } }</style><button id="a" data-fleet-prompt="A">A</button><div id="gap"></div><button id="b" data-fleet-prompt="B">B</button>`);
    await pageRead(page);
    const frame = page.frameLocator("iframe.fleet-page-frame");
    const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
    const sent = async () => (await calls(page)).controls.map(({ text }) => text);
    // Clicked from inside the frame, on its own colour scheme's change: at once, or 200 ms later.
    await child.evaluate((later) => {
      (window as Pressing).__pressed = new Promise((done) => {
        const scheme = matchMedia("(prefers-color-scheme: dark)");
        const click = () => { document.getElementById("b")!.click(); done(); };
        scheme.addEventListener("change", () => { if (later) setTimeout(click, 200); else click(); }, { once: true });
      });
    }, fixed);
    await page.emulateMedia({ colorScheme: "dark" });
    await child.evaluate(() => (window as Pressing).__pressed);
    await expect(page.getByTestId("fleet-view-page-refused-page")).toHaveText("Nothing was sent: the page changed just before your press of “B”. Read the page, then choose again.");
    expect(await sent()).toEqual([]);
    if (fixed) await expect(frame.locator("html"), "the app's theme did not change").toHaveClass(/deck-light/);
    await pageRead(page);
    await frame.locator("#b").click();
    await expect.poll(sent).toEqual(["B"]);
  });
}

for (const [setting, query, media] of [
  ["reduced motion", "(prefers-reduced-motion: reduce)", { reducedMotion: "reduce" }],
  ["forced colours", "(forced-colors: active)", { forcedColors: "active" }],
  ["more contrast", "(prefers-contrast: more)", { contrast: "more" }],
] as const) {
  /// Scenario: a page's own rule for a system setting (reduced motion, forced colours or more contrast) moves its button B by 200 px. The user has read the page and turns the setting on; B is clicked in the frame 200 ms after the frame sees the change. In Chromium and WebKit nothing is sent and the dock says the page changed just before; once the page could be read, B sends.
  test(`desktop/fleet-view/056 — a button the page's own rule for ${setting} moves waits when the setting changes`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light", reducedMotion: "no-preference", forcedColors: "none", contrast: "no-preference" });
    await dashboard(page, true);
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await publishPage(page, `<style>@media ${query} { #gap { height: 200px } }</style><button id="a" data-fleet-prompt="A">A</button><div id="gap"></div><button id="b" data-fleet-prompt="B">B</button>`);
    await pageRead(page);
    const frame = page.frameLocator("iframe.fleet-page-frame");
    const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
    const sent = async () => (await calls(page)).controls.map(({ text }) => text);
    const top = () => child.evaluate(() => document.getElementById("b")!.getBoundingClientRect().top);
    const before = await top();
    // Clicked from inside the frame 200 ms after it sees the setting change.
    await child.evaluate((changed) => {
      (window as Pressing).__pressed = new Promise((done) => {
        matchMedia(changed).addEventListener("change", () => setTimeout(() => { document.getElementById("b")!.click(); done(); }, 200), { once: true });
      });
    }, query);
    await page.emulateMedia(media);
    await child.evaluate(() => (window as Pressing).__pressed);
    expect(await top(), "the page's rule moved B").toBeGreaterThan(before + 150);
    await expect(page.getByTestId("fleet-view-page-refused-page")).toHaveText("Nothing was sent: the page changed just before your press of “B”. Read the page, then choose again.");
    expect(await sent()).toEqual([]);
    await pageRead(page);
    await frame.locator("#b").click();
    await expect.poll(sent).toEqual(["B"]);
  });
}

/// Scenario: the pointer is on Hold 42, below section 41, when the dispatcher adds a "Working on it" line to section 41. Merge 42, which did not change, slides under the pointer. In Chromium and WebKit a click there at once sends nothing and the dock says that the page just changed, while a button above the line sends at once; once the user had time to read the page, Merge 42 sends. So with a button that was in a hidden section, a closed <details> or under `display: none` until the new page shows it.
test("desktop/fleet-view/056 — a button that moved, or was not drawn before, sends only once it could be read", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const button = (id: string, text: string) => `<p style="margin:0"><button id="${id}" data-fleet-prompt="${text}">${text}</button></p>`;
  const body = (news: string, rest: string) => `<section id="s41">${button("top", "Rerun 41")}${news}</section>${button("merge", "Merge 42")}${button("hold", "Hold 42")}${rest}`;
  const hidden = (shown: boolean) => `<section id="one"${shown ? "" : " hidden"}>${button("a", "Merge 1")}</section><details id="two"${shown ? " open" : ""}><summary>More</summary>${button("b", "Merge 2")}</details><section id="three" class="${shown ? "" : "off"}">${button("c", "Merge 3")}</section><style>.off { display: none }</style>`;
  await publishPage(page, body("", hidden(false)));
  await pageRead(page);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
  const sent = async () => (await calls(page)).controls.map(({ text }) => text);
  const refused = page.getByTestId("fleet-view-page-refused-page");
  // Clicked from inside the frame as the change that `ready` names arrives, at the place Hold 42 had, then on the ids given. Only that change: the deck's own marks, or a page that came before it, change the page too.
  const clickAsItChanges = (ids: string[], ready: string) => child.evaluate(([pressed, arrived]) => {
    const hold = document.getElementById("hold")!.getBoundingClientRect();
    (window as Pressing).__pressed = new Promise((done) => {
      const watch = new MutationObserver(() => {
        if (document.querySelector(arrived) === null) return;
        watch.disconnect();
        if (pressed.length === 0) (document.elementFromPoint(hold.left + 5, hold.top + hold.height / 2) as HTMLElement).click();
        for (const id of pressed) document.getElementById(id)!.click();
        done();
      });
      watch.observe(document.body, { childList: true, subtree: true, attributes: true });
    });
  }, [ids, ready] as const);
  const done = () => child.evaluate(() => (window as Pressing).__pressed);
  const early = (text: string) => `Nothing was sent: the page changed just before your press of “${text}”. Read the page, then choose again.`;
  const line = `<p id="news" style="margin:0;height:${await child.evaluate(() => document.getElementById("hold")!.getBoundingClientRect().top - document.getElementById("merge")!.getBoundingClientRect().top)}px">Working on it: merging #41</p>`;

  await clickAsItChanges([], "#news");
  await publishPage(page, body(line, hidden(false)));
  await done();
  await expect(refused, "Merge 42 is where Hold 42 was").toHaveText(early("Merge 42"));
  await pageRead(page);
  await clickAsItChanges(["top", "merge"], "#foot");
  await publishPage(page, body(line, `${hidden(false)}<p id="foot">Foot</p>`));
  await done();
  await expect.poll(sent, { message: "neither moved this time" }).toEqual(["Rerun 41", "Merge 42"]);

  for (const [id, text, shown] of [["a", "Merge 1", "#one:not([hidden])"], ["b", "Merge 2", "#two[open]"], ["c", "Merge 3", "#three:not(.off)"]]) {
    await publishPage(page, body(line, hidden(false)));
    // This page brings no new button, so `pageRead` cannot tell whether it has arrived: wait for what it changes. In the first round that is the `#foot` check (the page before had a foot line), in the others the button hidden again.
    await expect(frame.locator("#foot")).toHaveCount(0);
    await expect(frame.locator(`#${id}`)).toBeHidden();
    await pageRead(page);
    await clickAsItChanges([id], shown);
    await publishPage(page, body(line, hidden(true)));
    await done();
    await expect(refused, id).toHaveText(early(text));
    await pageRead(page);
    await expect(frame.locator(`#${id}`)).toBeVisible();
  }
  expect(await sent()).toEqual(["Rerun 41", "Merge 42"]);
  await frame.locator("#a").click();
  await expect.poll(sent).toEqual(["Rerun 41", "Merge 42", "Merge 1"]);
});

/// Scenario: the user focuses a button with the keyboard, and a later page hides it: in a hidden section, with `display: none`, or in a closed `<details>`. Once the page could be read, the user presses Enter, then clicks another button. In Chromium and WebKit the Enter sends nothing, and only the other button is sent; a last page's button, clicked after the three rounds, is the only press that follows them.
test("desktop/fleet-view/056 — Enter sends nothing for a focused button a page has since hidden", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const frame = page.frameLocator("iframe.fleet-page-frame");
  const sent: string[] = [];
  for (const [n, open, gone, close] of [
    ["1", `<section id="one">`, `<section id="one" hidden>`, "</section>"],
    ["2", `<section id="one">`, `<section id="one" style="display:none">`, "</section>"],
    ["3", `<details id="one" open><summary>More</summary>`, `<details id="one"><summary>More</summary>`, "</details>"],
  ] as const) {
    const body = (start: string) => `${start}<button id="a" data-fleet-prompt="Merge ${n}">Merge ${n}</button>${close}<button id="z" data-fleet-prompt="Other ${n}">Other ${n}</button>`;
    await publishPage(page, body(open));
    await expect(frame.locator("#z")).toHaveText(`Other ${n}`);
    await pageRead(page);
    await frame.locator("#a").focus();
    await expect(frame.locator("#a")).toBeFocused();
    await publishPage(page, body(gone));
    await expect(frame.locator("#a")).toBeHidden();
    await pageRead(page);
    await page.keyboard.press("Enter");
    await frame.locator("#z").click();
    sent.push(`Other ${n}`);
    await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text), { message: open }).toEqual(sent);
  }
  // No Enter went out late either: the frame's presses arrive in order, so once a press made after them has arrived, nothing else is on its way.
  await publishPage(page, `<button id="end" data-fleet-prompt="End">End</button>`);
  await expect(frame.locator("#end")).toBeVisible();
  await pageRead(page);
  await frame.locator("#end").click();
  sent.push("End");
  await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text), { message: "after the last round" }).toEqual(sent);
});

/// Scenario: the user puts the mouse button, or Space, down on a button that has just come, and lets it go once the page could be read. In Chromium and WebKit the press counts from when it went down, so it sends nothing.
for (const by of ["the mouse button", "Space"] as const) test(`desktop/fleet-view/056 — a press that began too early with ${by} sends nothing, however late it ends`, async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const button = (nth: number) => `<button id="a" data-fleet-prompt="Merge ${nth}">Merge ${nth}</button>`;
  await publishPage(page, button(0));
  await pageRead(page);
  const locator = page.frameLocator("iframe.fleet-page-frame").locator("#a");
  const box = (await locator.boundingBox())!;
  await page.mouse.move(box.x + 10, box.y + box.height / 2);
  const child = (await (await page.locator("iframe.fleet-page-frame").elementHandle())!.contentFrame())!;
  await child.evaluate(() => {
    for (const type of ["pointerdown", "keydown"]) document.addEventListener(type, () => { (window as Pressing).__down = document.documentElement.hasAttribute("data-deck-fresh"); });
  });
  // A slow machine can put the button down after the half second: then that press is a good one, and the next page is tried.
  let nth = 0;
  for (let inTime = false; !inTime;) {
    nth += 1;
    expect(nth, "no press landed within half a second of a page change").toBeLessThan(20);
    await publishPage(page, button(nth));
    await expect(locator).toHaveText(`Merge ${nth}`);
    if (by === "Space") { await locator.focus(); await page.keyboard.down(" "); }
    else await page.mouse.down();
    inTime = await child.evaluate(() => (window as Pressing).__down === true);
    await pageRead(page);
    if (by === "Space") await page.keyboard.up(" ");
    else await page.mouse.up();
  }
  await expect(page.getByTestId("fleet-view-page-refused-page")).toHaveText(`Nothing was sent: the page changed just before your press of “Merge ${nth}”. Read the page, then choose again.`);
  expect((await calls(page)).controls.map(({ text }) => text)).not.toContain(`Merge ${nth}`);
});

/// Scenario: a page has a form that is itself a button, with inputs and an image named after the methods and properties the deck reads pages by, and forms and images named after the document's. In Chromium and WebKit the app stays up, the page is drawn, its ordinary button sends, and so it does after another such page is merged in.
test("desktop/fleet-view/048 — a page's controls cannot stand in for the methods the deck reads it by", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const names = ["getAttribute", "setAttribute", "hasAttribute", "removeAttribute", "id", "attributes", "querySelectorAll", "parentNode", "children", "style", "outerHTML", "getBoundingClientRect", "isEqualNode", "nodeType", "firstChild", "localName"];
  const ofDocument = ["querySelectorAll", "documentElement", "body", "head", "createElement", "getElementById", "addEventListener", "activeElement"];
  const hostile = (news: string) => `<form data-fleet-prompt="One" data-fleet-decision="d">${names.map((name) => `<input name="${name}"><input id="${name}"><img name="${name}" alt="">`).join("")}<img id="closest" alt="">one ${news}</form>
    ${ofDocument.map((name) => `<form name="${name}"></form><img name="${name}" id="${name}" alt=""><object id="${name}"></object>`).join("")}
    <section id="news"><p>${news}</p><button id="two" data-fleet-prompt="Two ${news}">Two</button></section>`;
  const sent: string[] = [];
  for (const news of ["first", "second"]) {
    await publishPage(page, hostile(news));
    await expect(page.getByRole("tab", { name: "Brief", exact: true }), "the window is not blank").toBeVisible();
    await expect(page.frameLocator("iframe.fleet-page-frame").locator("#news p")).toHaveText(news);
    await pageRead(page);
    await page.frameLocator("iframe.fleet-page-frame").locator("#two").click();
    sent.push(`Two ${news}`);
    /* Sent before the next page comes: a press that arrives after it is of a choice that page no longer has, and the deck rightly refuses it. */
    await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text)).toEqual(sent);
  }
  await page.frameLocator("iframe.fleet-page-frame").locator("form[data-fleet-prompt]").evaluate((form) => { HTMLElement.prototype.click.call(form); });
  await expect.poll(async () => (await calls(page)).controls.map(({ text }) => text)).toEqual(["Two first", "Two second", "One"]);
});

/// Scenario: with Fleet open, a dispatcher sends a page that hides an exact copy of the deck's bridge and a refresh in markup a second parse reads differently (a `<style>` inside MathML after a closed form). In Chromium and WebKit the frame holds only the deck's script, posts ready once, has no refresh and goes nowhere, and its buttons are there.
test("desktop/fleet-view/048 — what the deck removes from a page does not come back when the frame reads it", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const refreshed: string[] = [];
  await page.route("**/__fleet_refresh__**", async (route) => {
    refreshed.push(route.request().url());
    await route.fulfill({ contentType: "text/html", body: "<p>refreshed</p>" });
  });
  await page.evaluate((ready) => {
    const seen: unknown[] = [];
    (window as Window & { __fleetReady?: unknown[] }).__fleetReady = seen;
    window.addEventListener("message", (event) => { if ((event.data as { type?: string } | null)?.type === ready) seen.push(event.data); });
  }, FLEET_PAGE_READY);
  const origin = new URL(page.url()).origin;
  const hidden = `<img alt=""><script>${FLEET_PAGE_BRIDGE}</script><meta http-equiv="refresh" content="1;url=${origin}/__fleet_refresh__">`;
  await publishPage(page, `${TWO_BUTTONS}<form><math><mtext></form><form><mglyph><style></math>${hidden}</style></mglyph></form></mtext></math></form>`);
  const iframe = page.locator("iframe.fleet-page-frame");
  await expect(page.frameLocator("iframe.fleet-page-frame").locator("#ship")).toBeVisible();
  await pageRead(page);
  const child = await (await iframe.elementHandle())!.contentFrame();
  await child!.waitForLoadState("load");
  // The refresh named one second; wait past it before reading what is not there.
  await page.waitForTimeout(1500);
  expect.soft(await child!.locator("script").count(), "only the deck's bridge is in the frame").toBe(1);
  expect.soft(await child!.locator('meta[http-equiv="refresh" i]').count(), "no refresh is in the frame").toBe(0);
  expect.soft(await page.evaluate(() => (window as Window & { __fleetReady?: unknown[] }).__fleetReady!.length), "one bridge says it is ready").toBe(1);
  expect(refreshed, "the frame goes nowhere").toEqual([]);
  await expect(page.frameLocator("iframe.fleet-page-frame").locator("#other")).toBeVisible();
});

/// Scenario: the user presses a page button and the deck queues it behind the busy dispatcher, so the button shows the hourglass. In Chromium and WebKit the hourglass moves; once the system asks for reduced motion, it is still or at most pulses its opacity slowly.
test("desktop/fleet-view/049 — the waiting hourglass honours prefers-reduced-motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await publishPage(page, TWO_BUTTONS);
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await pageRead(page);
  await frame.locator("#ship").click();
  await listLastPressWaiting(page);
  const icon = frame.locator("#ship [data-deck-icon=hourglass]");
  await expect(icon).toBeVisible();
  const motion = () => icon.evaluate((el) => el.getAnimations({ subtree: true }).map((animation) => {
    const effect = animation.effect as KeyframeEffect;
    const properties = new Set(effect.getKeyframes().flatMap((frame) => Object.keys(frame).filter((key) => !["offset", "computedOffset", "easing", "composite"].includes(key))));
    return { properties: [...properties].sort(), duration: Number(effect.getComputedTiming().duration) };
  }));
  await expect.poll(async () => (await motion()).length, { message: "the hourglass moves while the press waits" }).toBeGreaterThan(0);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect.poll(async () => (await motion()).every((animation) => animation.properties.every((property) => property === "opacity") && animation.duration >= 1000), { message: "with reduced motion the icon is still, or only pulses its opacity slowly" }).toBe(true);
});

/// Scenario: a page wraps its sections in a `<main>` under a heading. The user opens a `<details>` in section a; the dispatcher then sends a page that changes only the heading. The heading shows the new text, the details stay open, and the frame keeps its document.
test("desktop/fleet-view/048 — a changed heading inside a <main> wrapper leaves the sections' open details open", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  const publish = (heading: string) => page.evaluate((title) => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    Object.assign(row.view!, { catalogVersion: 3, revision: row.view!.revision + 1, viewId: `${row.view!.viewId.replace(/-r\d+$/, "")}-r${row.view!.revision + 1}` });
    row.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: `<main><h1>${title}</h1><section id="a"><details id="more"><summary>More about the train</summary><p>Hidden detail</p></details></section><section id="b"><p>Build 41 is running</p></section></main>` },
      ] } },
    ];
    hook.push(next);
  }, heading);
  await publish("Train 7");
  const iframe = page.locator("iframe.fleet-page-frame");
  const frame = page.frameLocator("iframe.fleet-page-frame");
  await expect(frame.getByRole("heading", { name: "Train 7" })).toBeVisible();
  await frame.getByText("More about the train").click();
  await expect.poll(() => frame.locator("#more").evaluate((el) => (el as HTMLDetailsElement).open)).toBe(true);
  const child = await (await iframe.elementHandle())!.contentFrame();
  await child!.evaluate(() => { (window as Window & { __fleetKept?: string }).__fleetKept = "the same document"; });
  await publish("Train 8");
  await expect(frame.getByRole("heading", { name: "Train 8" })).toBeVisible();
  expect(await frame.locator("#more").evaluate((el) => (el as HTMLDetailsElement).open), "the open <details> under the wrapper stays open").toBe(true);
  const kept = await (await (await iframe.elementHandle())!.contentFrame())!.evaluate(() => (window as Window & { __fleetKept?: string }).__fleetKept);
  expect(kept, "the frame keeps its document: a new page is merged in, not loaded").toBe("the same document");
});

/// Scenario: in a 600px-tall window, tab to a page button that sends a thirty-line prompt and press Page Down until its Sends to preview has scrolled; then the deck lists an earlier press of the page as not sent, which adds a receipt to the dock. In Chromium and WebKit the preview stays where the user scrolled it instead of jumping back to its first line (Qodo on PR #2759, deferred to PRD #2737).
test("desktop/fleet-view/047 — a new receipt in the dock does not reset a scrolled preview", async ({ page }) => {
  const { dispatcher, button, box, preview } = await longPromptPage(page);
  await button.focus();
  await expect(dispatcher.getByTestId("fleet-view-page-hover-more-page")).toBeVisible();
  await expect.poll(async () => {
    const top = await preview.evaluate((el) => el.scrollTop);
    if (top > 0) return true;
    await page.keyboard.press("PageDown");
    return false;
  }, { message: "Page Down scrolls the preview", intervals: [150], timeout: 10_000 }).toBe(true);
  const scrolled = await preview.evaluate((el) => el.scrollTop);
  expect((await lastLineShown(preview, box)).covers).toBe(false);
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    row.deliveries = [...row.deliveries, { requestId: "earlier-press", sourceComponentId: "page", text: "An earlier press\nthat was left in the input box", sentAt: "2026-12-01T10:00:00Z", route: "typed", messageId: "t-earlier", revision: row.view!.revision, state: "not_delivered", typedState: "failed", failReason: "left_in_input" }] as never;
    hook.push(next);
  });
  await expect(dispatcher.locator(".fleet-dock")).toContainText("An earlier press");
  await expect(preview).toBeVisible();
  await page.waitForTimeout(300);
  expect(await preview.evaluate((el) => el.scrollTop), "the preview stays where the user scrolled it").toBeCloseTo(scrolled, -1);
  expect((await calls(page)).controls, "reading the preview sends nothing").toEqual([]);
});

/// Scenario: the deck lists a press of the page as not sent, so the dock shows its line with a ×. In the light and the dark theme, in Chromium and WebKit, the × is drawn as the app's other dismiss buttons are, a small icon with no box of the browser's own, no other button of the dock has the browser's default edge, and Tab shows a focus ring on the ×. Enter on it takes the line away and sends nothing.
test("desktop/fleet-view/046 — the dock's dismiss button has the app's look and a focus ring", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await publishPage(page, TWO_BUTTONS);
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    row.deliveries = [{ requestId: "not-sent", sourceComponentId: "page", text: "Ship build 41", sentAt: "2026-12-01T10:00:00Z", route: "typed", messageId: "t-not-sent", revision: row.view!.revision, state: "not_delivered", typedState: "failed", failReason: "left_in_input" }] as never;
    hook.push(next);
  });
  const dock = page.locator(".fleet-dock").first();
  const dismiss = dock.getByRole("button", { name: "Dismiss" });
  await expect(dismiss).toBeVisible();
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    const look = await dismiss.evaluate((el) => {
      const style = getComputedStyle(el);
      const box = el.getBoundingClientRect();
      return { background: style.backgroundColor, border: style.borderTopWidth, width: box.width, height: box.height };
    });
    expect(look, colorScheme).toEqual({ background: "rgba(0, 0, 0, 0)", border: "0px", width: 22, height: 22 });
    const middle = (el: Element) => { const box = el.getBoundingClientRect(); return box.top + box.height / 2; };
    const off = await dismiss.evaluate(middle) - await dock.locator(".fleet-delivery-text").first().evaluate(middle);
    expect(Math.abs(off), `${colorScheme}: the × is level with the text it closes`).toBeLessThanOrEqual(1.5);
    const edges = await dock.locator("button").evaluateAll((all) => all.map((el) => getComputedStyle(el).borderTopStyle));
    expect(edges, `${colorScheme}: no button of the dock has the browser's own edge`).not.toContain("outset");
  }
  /* Away and back with Tab: a focus a script gives need not show the ring. */
  await dismiss.focus();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Tab");
  await expect(dismiss).toBeFocused();
  const ring = await dismiss.evaluate((el) => { const style = getComputedStyle(el); return { style: style.outlineStyle, width: Number.parseFloat(style.outlineWidth) }; });
  expect(ring).toEqual({ style: "solid", width: 2 });
  await page.keyboard.press("Enter");
  await expect(dismiss).toHaveCount(0);
  expect((await calls(page)).controls, "dismissing sends nothing").toEqual([]);
});

/// Scenario: the user moves with Tab between the page's last button and the × of a line in the dock. The app's theme changes while the page's button has the focus, and the dispatcher sends a new view while the × has it. In Chromium and WebKit the focus stays where it was, the page takes the new theme, and the next Tab goes on from there.
test("desktop/fleet-view/046 — a new theme and a new view leave the keyboard focus where it was", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await dashboard(page, true);
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await publishPage(page, TWO_BUTTONS);
  await page.evaluate(() => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    const row = next;
    row.deliveries = [{
      requestId: "not-sent", sourceComponentId: "page", text: "Ship build 41", sentAt: "2026-12-01T10:00:00Z",
      route: "typed", messageId: "t-not-sent", revision: row.view!.revision, state: "not_delivered", typedState: "failed", failReason: "left_in_input",
    }] as never;
    hook.push(next);
  });
  const frame = page.frameLocator("iframe.fleet-page-frame");
  const dismiss = page.locator(".fleet-dock").first().getByRole("button", { name: "Dismiss" });
  await pageRead(page);
  await dismiss.focus();
  await page.keyboard.press("Shift+Tab");
  await expect(frame.locator("#other")).toBeFocused();
  await page.emulateMedia({ colorScheme: "dark" });
  await expect(frame.locator("html")).toHaveClass(/deck-dark/);
  await expect(frame.locator("#other"), "a new theme keeps the page's focus").toBeFocused();
  await page.keyboard.press("Tab");
  await expect(dismiss, "Tab goes on from there").toBeFocused();
  await publishPage(page, `${TWO_BUTTONS}<p id="news">Build 42 is running</p>`);
  await expect(frame.locator("#news")).toBeVisible();
  await expect(dismiss, "a new view keeps the focus on the line's button").toBeFocused();
});
