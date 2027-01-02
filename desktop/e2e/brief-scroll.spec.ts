import { expect, test, type Page } from "@playwright/test";

/** A page taller than the Brief tab, whose every part is its own. */
const TALL = '<body style="margin:0"><h1 style="margin:0">Tall page</h1><div style="height:3000px">A long page</div><p id="foot">The foot</p></body>';

/** Open an agent's Brief with `html` as its page, in the fixture. */
async function brief(page: Page, html: string) {
  await page.addInitScript(() => window.localStorage.setItem("dot-agent-deck.overview.mode", "table"));
  await page.goto("/?fixture=1&state=docs&brief=1");
  await page.getByTestId("open-overview").click();
  await page.getByRole("row", { name: "Open Plan / architecture agent", exact: true }).locator(".overview-state .status-label").click();
  await page.getByRole("tab", { name: "Brief", exact: true }).click();
  await page.evaluate((text) => {
    const hook = window.__dadFixtureBrief;
    const next = hook.snapshot();
    Object.assign(next.view!, { catalogVersion: 3, revision: next.view!.revision + 1 });
    next.view!.messages = [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["page"] },
        { id: "page", component: "HtmlPage", html: text },
      ] } },
    ];
    hook.push(next);
  }, html);
  const iframe = page.locator("iframe.fleet-page-frame");
  await expect(page.frameLocator("iframe.fleet-page-frame").getByRole("heading", { name: "Tall page" })).toBeVisible();
  await expect.poll(() => iframe.evaluate((el) => Number.parseFloat((el as HTMLElement).style.height))).toBeGreaterThan(3000);
  const region = page.locator(".agent-brief");
  return { iframe, region, scrolled: () => region.evaluate((el) => el.scrollTop), inside: async () => (await (await iframe.elementHandle())!.contentFrame())!.evaluate(() => window.scrollY) };
}

/// Scenario: open a Brief whose page is taller than the tab and turn the wheel once with the pointer over the page. In Chromium and WebKit that first turn scrolls the Brief, and the page does not move inside its own frame.
test("desktop/fleet-view/065 — the first scroll over a page scrolls the Brief", async ({ page }) => {
  const { iframe, scrolled, inside } = await brief(page, TALL);
  const box = (await iframe.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + 200);
  await page.mouse.wheel(0, 240);
  await expect.poll(async () => ({ brief: await scrolled() > 100, page: await inside() }), { message: "one turn of the wheel scrolls the Brief and nothing inside the page" }).toEqual({ brief: true, page: 0 });
});

/// Scenario: open the same Brief and turn the wheel once with the pointer over the deck's own line above the page. The Brief scrolls, as it does wherever the pointer is not over a page.
test("desktop/fleet-view/065 — the first scroll above the page scrolls the Brief", async ({ page }) => {
  const { iframe, region, scrolled } = await brief(page, TALL);
  const [tab, box] = [(await region.boundingBox())!, (await iframe.boundingBox())!];
  await page.mouse.move(tab.x + tab.width / 2, (tab.y + box.y) / 2);
  await page.mouse.wheel(0, 240);
  await expect.poll(scrolled).toBeGreaterThan(100);
});
