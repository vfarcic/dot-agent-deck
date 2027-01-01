import { expect, test } from "@playwright/test";
import { FLEET_PAGE_ACTION } from "../src/lib/fleetPage";

const PAGE = '<body style="margin:16px;color:var(--deck-text);background:var(--deck-bg);font-family:var(--deck-font)"><h1>Release 0.53</h1><p>Waiting on <span id="badge" data-fleet-ref="pr:41"></span> before the tag.</p><p><button id="merge" data-fleet-prompt="Merge PR #41">Merge <span id="inside" data-fleet-ref="pr:41"></span></button></p></body>';

/// Scenario: in the light and the dark theme, open a Brief whose page shows the deck's badge for a pull request in a sentence, and again inside a button. The badge in the sentence is underlined, shows the hand and lights up under the pointer; Tab reaches it and draws a ring around it, and both a click and Enter open the pull request. The one inside the button looks like the plain state it is and is no stop for Tab.
for (const theme of ["light", "dark"] as const) {
  test(`desktop/fleet-view/066 — a badge looks and behaves like something to press (${theme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    await page.addInitScript((action) => {
      window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
      const opened: string[] = [];
      Object.assign(window, { __opened: opened });
      window.addEventListener("message", ({ data }) => { if (data?.type === action) opened.push(data.url ?? data.text); });
    }, FLEET_PAGE_ACTION);
    await page.goto("/?fixture=1&state=docs&brief=1");
    await page.getByTestId("open-overview").click();
    await page.getByRole("row", { name: "Open Plan / architecture agent", exact: true }).locator(".overview-state .status-label").click();
    await page.getByRole("tab", { name: "Brief", exact: true }).click();
    await page.evaluate((html) => {
      const hook = window.__dadFixtureBrief;
      const next = hook.snapshot();
      Object.assign(next.view!, { catalogVersion: 3, revision: next.view!.revision + 1 });
      next.checkedRefs = { "pr:41": { type: "reference", kind: "pull_request", field: "pr:41", claim: "o/r#41", repo: "o/r", number: 41, url: "https://github.com/o/r/pull/41", result: { status: "checked", title: "Faster restore", state: "open", verdict: "ready_to_merge", stale: false } } };
      next.view!.messages = [
        { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
        { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
          { id: "root", component: "Column", children: ["page"] },
          { id: "page", component: "HtmlPage", html },
        ] } },
      ];
      hook.push(next);
    }, PAGE);
    const frame = page.frameLocator("iframe.fleet-page-frame");
    const badge = frame.getByRole("link", { name: /#41/ });
    await expect(badge).toBeVisible();
    const look = (id: string) => frame.locator(id).evaluate((el) => { const { cursor, textDecorationLine, backgroundColor, outlineStyle } = getComputedStyle(el); return { cursor, line: textDecorationLine, ground: backgroundColor, ring: outlineStyle }; });
    const rest = await look("#badge");
    expect(rest).toMatchObject({ cursor: "pointer", line: "underline", ring: "none" });
    expect(await look("#inside")).toMatchObject({ line: "none" });

    await badge.hover();
    await expect.poll(async () => (await look("#badge")).ground, { message: "the badge lights up under the pointer" }).not.toBe(rest.ground);
    await expect(page.getByTestId("fleet-view-page-hover-page")).toHaveText("Opens pull request #41 in your browser");
    await badge.click();
    const opened = () => page.evaluate(() => (window as unknown as { __opened: string[] }).__opened);
    await expect.poll(opened).toEqual(["pr:41"]);

    // From the heading, so the first stop after it is the badge, and the next the button.
    await frame.getByRole("heading", { name: "Release 0.53" }).click();
    await page.keyboard.press("Tab");
    await expect(badge).toBeFocused();
    expect((await look("#badge")).ring).toBe("solid");
    await page.keyboard.press("Enter");
    await expect.poll(opened).toEqual(["pr:41", "pr:41"]);
    await page.keyboard.press("Tab");
    await expect(frame.locator("#merge")).toBeFocused();
  });
}
