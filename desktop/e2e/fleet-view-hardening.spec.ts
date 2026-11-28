import { expect, test, type Page } from "@playwright/test";
import type { FleetControlRequest, FleetViews } from "../src/test/fleetView";

interface FleetHook {
  snapshot(): FleetViews;
  push(next: FleetViews): void;
  calls(): { requests: { dispatcherPaneId: string; force: boolean }[]; controls: FleetControlRequest[] };
}

async function fleet(page: Page) {
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await page.goto("/?fixture=1&state=docs&fleet-view=1&experimental=1");
  await page.getByTestId("open-overview").click();
  await page.getByRole("radio", { name: "Fleet", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Decisions", exact: true })).toBeVisible();
}

const calls = (page: Page) => page.evaluate(() => (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView.calls());

test.use({ timezoneId: "UTC" });

/// Scenario: open Fleet, pick a placement, and paste an answer holding a right-to-left override into the round-three text box. The box says the text cannot be sent and names the character, the button that uses it shows the character as a marker and stays disabled, and nothing reaches the dispatcher; replacing the answer with plain text enables the button.
test("desktop/fleet-view — a pasted bidi answer is marked and refused before sending", async ({ page }) => {
  await fleet(page);
  await page.getByRole("button", { name: "a third segment beside Table and Cards", exact: true }).click();
  const box = page.getByLabel(/While the dispatcher has stopped answering/);
  await box.fill("disable them ‮after 10 minutes‬");
  await expect(page.getByTestId("fleet-view-field-problem-d-2557-stale")).toContainText("U+202E");
  const button = page.getByRole("button", { name: /^Record on #2557: .*⟦U\+202E⟧/ });
  await expect(button).toBeDisabled();
  await expect(button.locator(".exact-text-escape").first()).toHaveText("⟦U+202E⟧");
  expect((await calls(page)).controls).toEqual([]);
  await box.fill("disable them after 10 minutes");
  await expect(page.getByTestId("fleet-view-field-problem-d-2557-stale")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Record on #2557: Fleet goes as a third segment beside Table and Cards; a dispatcher that stopped answering: disable them after 10 minutes", exact: true })).toBeEnabled();
});

/// Scenario: open Fleet while the deck lists no dispatcher, then a dispatcher starts and the next listing names it. Its view is drawn without leaving Fleet, it is asked once without force, and another listing does not ask it again.
test("desktop/fleet-view — a dispatcher started while the no-dispatcher Fleet is open is listed and asked once", async ({ page }) => {
  await fleet(page);
  const saved = await page.evaluate(() => {
    const hook = (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView;
    const full = hook.snapshot();
    hook.push({ ...full, dispatchers: [] });
    /* A newly started dispatcher: a new agent, in the pane. */
    full.dispatchers[0].agentId = "fleet-dispatcher-started-later";
    return full;
  });
  await expect(page.getByTestId("fleet-view-no-dispatcher")).toBeVisible();
  const before = (await calls(page)).requests.length;
  await page.evaluate((full) => (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView.push(full), saved);
  const pane = saved.dispatchers[0].dispatcherPaneId;
  await expect(page.getByTestId(`fleet-view-dispatcher-${pane}`)).toBeVisible();
  await expect(page.getByTestId("fleet-view-no-dispatcher")).toHaveCount(0);
  await expect.poll(async () => (await calls(page)).requests.slice(before)).toEqual([{ dispatcherPaneId: pane, force: false }]);
  await page.evaluate((full) => (window as Window & { __dadFixtureFleetView: FleetHook }).__dadFixtureFleetView.push(full), saved);
  await page.waitForTimeout(300);
  expect((await calls(page)).requests.slice(before)).toEqual([{ dispatcherPaneId: pane, force: false }]);
});
