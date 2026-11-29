import { expect, test, type Page } from "@playwright/test";
import type { FleetControlRequest, FleetViews } from "../src/test/fleetView";

interface FleetHook {
  snapshot(): FleetViews;
  push(next: FleetViews): void;
  calls(): { requests: { dispatcherPaneId: string; force: boolean }[]; controls: FleetControlRequest[] };
}

declare global {
  interface Window { __dadFixtureFleetView: FleetHook }
}

async function dashboard(page: Page, experimental: boolean) {
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await page.goto(`/?fixture=1&state=docs&fleet-view=1${experimental ? "&experimental=1" : ""}`);
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByRole("radiogroup", { name: "Dashboard view" })).toBeVisible();
}

async function calls(page: Page) {
  return page.evaluate(() => (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView.calls());
}

/// Scenario: load the Fleet-capable fixture without experimental enabled and switch between Table and Cards. Fleet is absent and no agent is asked to compose a view.
test("desktop/fleet-view/014 — Fleet is hidden without the flag and Table/Cards ask no agent", async ({ page }) => {
  await dashboard(page, false);
  await expect(page.getByRole("radio", { name: "Fleet", exact: true })).toHaveCount(0);
  await expect(page.getByRole("radiogroup", { name: "Dashboard view" }).getByRole("radio")).toHaveText(["Table", "Cards"]);
  await page.getByRole("radio", { name: "Cards", exact: true }).click();
  await page.getByRole("radio", { name: "Table", exact: true }).click();
  // Polling/listing can happen while Table is shown; neither may compose.
  expect(await page.evaluate(() => typeof (window as Window & { __dadFixtureFleetView?: FleetHook }).__dadFixtureFleetView?.calls)).toBe("function");
  expect(await calls(page)).toEqual({ requests: [], controls: [] });
});

/// Scenario: enable experimental and open Fleet. The saved round-three decisions and composition time appear, exactly one non-forced request is logged, and Refresh adds a forced request. The unowned agent is drawn in a Table row below the composition, and a pushed not-answering listing preserves the view and usable buttons.
test("desktop/fleet-view/015 — open, refresh, unowned rows and not-answering are visible", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("radio", { name: "Fleet", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Decisions", exact: true })).toBeVisible();
  const fixture = await page.evaluate(() => {
    const hook = (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView;
    const row = hook.snapshot().dispatchers[0];
    return { pane: row.dispatcherPaneId, composed: row.view!.composedAt };
  });
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${fixture.pane}`);
  const time = new Date(fixture.composed).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit", timeZone: "UTC" });
  // Browser contexts below use UTC, so the deck's local HH:MM is deterministic.
  await expect(dispatcher.getByTestId("fleet-view-header")).toContainText(new RegExp(`composed ${time}`, "i"));
  await expect.poll(() => calls(page)).toEqual({ requests: [{ dispatcherPaneId: fixture.pane, force: false }], controls: [] });
  await dispatcher.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect.poll(() => calls(page)).toEqual({ requests: [{ dispatcherPaneId: fixture.pane, force: false }, { dispatcherPaneId: fixture.pane, force: true }], controls: [] });
  await expect(page.getByTestId("fleet-view-unowned").locator(".overview-row")).not.toHaveCount(0);
  await page.evaluate(() => {
    const hook = (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView;
    const next = hook.snapshot();
    next.dispatchers[0].notAnswering = true;
    next.dispatchers[0].askedAt = "2026-11-28T13:19:00Z";
    hook.push(next);
  });
  await expect(dispatcher.getByTestId("fleet-view-header")).toContainText(/not answering/i);
  await expect(dispatcher.getByTestId("fleet-view-header")).toContainText(/asked 13:19/i);
  await expect(dispatcher.getByRole("heading", { name: "Decisions", exact: true })).toBeVisible();
  await expect(dispatcher.getByRole("button", { name: "Hold #2523", exact: true })).toBeEnabled();
});

/// Scenario: open Fleet and press the round-three Hold prompt. Exactly its displayed text, source id and revision reach the fixture dispatcher once; the queued delivery shows that same text and its time, and a pushed acknowledgement changes it to delivered.
test("desktop/fleet-view/016 — a PromptButton sends its label exactly and shows delivery", async ({ page }) => {
  await dashboard(page, true);
  await page.getByRole("radio", { name: "Fleet", exact: true }).click();
  const button = page.getByRole("button", { name: "Hold #2523", exact: true });
  await expect(button).toBeVisible();
  const label = await button.textContent();
  const before = await page.evaluate(() => {
    const row = (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView.snapshot().dispatchers[0];
    return { pane: row.dispatcherPaneId, revision: row.view!.revision, viewId: row.view!.viewId };
  });
  await button.click();
  await expect.poll(async () => (await calls(page)).controls.length).toBe(1);
  const request = (await calls(page)).controls[0];
  expect(request).toEqual({ dispatcherPaneId: before.pane, revision: before.revision, viewId: before.viewId, sourceComponentId: "d-ren-2523-hold", text: label, values: {}, requestId: expect.any(String) });
  expect(request.requestId.length).toBeGreaterThan(0);
  const delivery = page.getByTestId("fleet-view-delivery-d-ren-2523-hold");
  await expect(delivery).toContainText(/queued/i);
  await expect(delivery).toContainText(label!);
  await expect(delivery).toContainText(/\d\d:\d\d/);
  await page.evaluate(() => {
    const hook = (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView;
    const next = hook.snapshot();
    next.dispatchers[0].deliveries[0].state = "delivered";
    hook.push(next);
  });
  await expect(delivery).toContainText(/delivered/i);
  await expect(delivery).toContainText(label!);
  expect((await calls(page)).controls).toHaveLength(1);
});

test.use({ timezoneId: "UTC" });
