import { expect, type Locator, type Page } from "@playwright/test";

/**
 * Helpers shared by the browser specs. Everything here waits on STATE — a
 * locator becoming visible, a count reaching a number — and nothing waits on a
 * timer. Issue #807 records a load-sensitive race in the Rust e2e tier on a
 * 4-vCPU runner; a browser suite has the same exposure and the cheapest time to
 * avoid it is before the first `waitForTimeout` is written.
 */

/**
 * The fixture scenarios PRD #745 built for daemon-free inspection, reachable by
 * query string. They need no daemon, no credentials and no real agent, so a
 * browser driver can use them exactly as a human reviewer does.
 */
export type FixtureScenario = "connected" | "crowded" | "empty" | "disconnected" | "error" | "fleet";

/**
 * Every column the overview can show, in the picker's own order.
 *
 * Duplicated from `src/components/AgentOverview.tsx` rather than imported: the
 * import would pull React, `lucide-react` and the whole component graph into
 * the Playwright runner for a list of nine strings. `assertsEveryColumnExists`
 * below is what stops the copy drifting — a renamed id fails the run rather
 * than quietly testing eight columns.
 */
export const ALL_COLUMNS = [
  "status",
  "displayName",
  "lastActivityMs",
  "spawnedAtMs",
  "cli",
  "activeTool",
  "toolCount",
  "cwd",
  "lastUserPrompt",
] as const;

/** One of the nine ids above. */
export type OverviewColumn = (typeof ALL_COLUMNS)[number];

/** The one column the picker refuses to untick, so `check()` must skip it. */
export const PERMANENT_COLUMN = "displayName";

/**
 * The four columns the screen shows before anyone chooses, in grid order.
 *
 * A second deliberate copy, of `DEFAULT_OVERVIEW_COLUMNS`. Reversing it — a
 * spec that read the defaults off the screen it is about to assert — would make
 * "Restore defaults restored the defaults" true by construction, which is the
 * one thing that test must not be.
 */
export const DEFAULT_COLUMNS = ["status", "displayName", "spawnedAtMs", "cwd"] as const satisfies readonly OverviewColumn[];

/**
 * Each column's own legend text, as the visible legend strip prints it.
 *
 * Copied from `OVERVIEW_COLUMNS` for the reason `ALL_COLUMNS` is, and guarded
 * the same way: `showAllColumns` asserts the rendered legend equals
 * `legendFor(ALL_COLUMNS)` exactly and in order, so a renamed or reordered
 * legend fails the run instead of being quietly accepted by a count.
 */
export const COLUMN_LEGEND: Record<OverviewColumn, string> = {
  status: "STATUS",
  displayName: "AGENT",
  lastActivityMs: "LAST ACTIVITY",
  spawnedAtMs: "UPTIME",
  cli: "CLI",
  activeTool: "ACTIVE TOOL",
  toolCount: "TOOLS",
  cwd: "WORKING DIRECTORY",
  lastUserPrompt: "LAST PROMPT",
};

/**
 * The legend a chosen set should produce: grid order, never without the
 * permanent column. It mirrors the app's `orderedColumns` rather than calling
 * it — the selection is a SET and the layout is a property of the screen, so a
 * spec that ticked columns in some order and expected them back in that order
 * would be asserting the wrong contract.
 */
export function legendFor(columns: Iterable<OverviewColumn>): string[] {
  const chosen = new Set<string>([...columns, PERMANENT_COLUMN]);
  return ALL_COLUMNS.filter((column) => chosen.has(column)).map((column) => COLUMN_LEGEND[column]);
}

/**
 * Load the fixture and select the agent overview through its rail control.
 * This also works when the overview is already the landing screen.
 */
export async function openOverview(page: Page, scenario: FixtureScenario = "crowded"): Promise<void> {
  await page.goto(`/?fixture=1&state=${scenario}`);
  await selectOverview(page);
  // `.first()`, because PRD #742 M4 made the deck the outer unit and each deck
  // carries its own table region — `fleet` has three sections and a strict
  // locator would fail on the count rather than on anything a reader would
  // notice. Every single-deck scenario still matches exactly one.
  await expect(tableRegion(page).first()).toBeVisible();
}

/** Select the overview on the current page without discarding its query state. */
export async function selectOverview(page: Page): Promise<void> {
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(tableRegion(page).first()).toBeVisible();
}

/**
 * Enter the experimental deck for browser cases that exercise its tiles or controls.
 *
 * The rail's deck button is clicked with an auto-waiting `click()`, never
 * behind a `count()` check. The app asks the bridge for its experimental flags
 * after the first render (`useDeckRuntime`), so the rail is visible for a
 * moment WITHOUT the deck button. A `count()` taken in that moment read 0, the
 * click was skipped, and the run then waited five seconds for a grid nobody
 * had opened (WebKit, `main`, CI run 36799153180). `?experimental=1` is forced
 * just above, so the button always arrives, and clicking it while the deck is
 * already up just keeps the deck.
 *
 * **What opening the deck waits on (issue #2604).** CPU, and nothing else: the
 * fixture bridge answers from memory, with no request and no timer, so the
 * click's handler switches the screen and React renders the grid and mounts
 * every tile's terminal (xterm, its WebGL addon, a fit) in one task, and
 * `click()` returned only after the page had run it in every measured run.
 * What is left is the work that task queued for later (the terminals' writes
 * and first frames) and the page's turn to answer the visibility check.
 * Measured on the 15-tile `crowded` deck: unloaded, Chromium answered 16 ms
 * after `click()` returned and WebKit about 70 ms after. With WebKit's CPU
 * capped by a cgroup quota (30% of one core, four workers), its click took
 * 21–27 s and the page's first answer after it 0.6–6.8 s, past the old 5 s in
 * one of 24 runs; a check made after the page had already caught up on its
 * queued work still took up to 4.9 s. Under that starvation one answer from
 * the page costs seconds, whatever it is asked.
 * The issue's failure ran out the old 5 s at a load of 34 on 16 cores; none of
 * the five `desktop-browser` failures in `ci.yml`'s 1000 runs from 2026-11-16
 * to 2026-12-06 was this one.
 *
 * So the grid is waited for with `waitFor`, which takes the same bound as the
 * `click()` before it, the action timeout (none is configured, so the test's
 * budget, which `load-budget.ts` widens with the load average for the specs
 * that import its `test`), rather than an assertion's fixed 5 s. Both calls wait
 * on the same synchronous open, and only CPU decides how long either takes. A
 * deck that never opens still fails, at the test's timeout, naming this wait.
 */
export async function enterDeck(page: Page): Promise<void> {
  const url = new URL(page.url());
  if (url.searchParams.get("experimental") !== "1") {
    url.searchParams.set("experimental", "1");
    await page.goto(url.toString());
  }
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-deck").click();
  await page.locator(".agent-grid").waitFor({ state: "visible" });
}

/**
 * Tick every column in the picker, which is how the table is made wide enough
 * to overflow. The overflow is the precondition for the alignment contract:
 * cards can only fall out of step once there is somewhere to scroll to.
 */
export async function showAllColumns(page: Page): Promise<void> {
  await chooseColumns(page, ALL_COLUMNS);
}

/**
 * Leave the picker showing exactly `wanted` — plus the permanent column, which
 * has no route out — then close it and wait for the layout to take the new
 * template.
 *
 * Every tick and untick is a real click on a real checkbox, so the picker's own
 * event handling is exercised rather than bypassed by writing state.
 */
export async function chooseColumns(page: Page, wanted: Iterable<OverviewColumn>): Promise<void> {
  const chosen = [...wanted];
  const target = new Set<string>(chosen);
  const menu = await openColumnPicker(page);

  for (const column of ALL_COLUMNS) {
    const checkbox = columnCheckbox(page, column);
    await expect(checkbox, `column "${column}" has no checkbox — the id list here has drifted from ALL_OVERVIEW_COLUMNS`).toBeAttached();
    if (column === PERMANENT_COLUMN) {
      // Permanent means `disabled`, and `check()` on a disabled input waits
      // until it times out. Assert the invariant instead of fighting it.
      await expect(checkbox).toBeChecked();
      continue;
    }
    const ticked = await checkbox.isChecked();
    if (ticked === target.has(column)) continue;
    if (ticked) await checkbox.uncheck();
    else await checkbox.check();
  }

  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  // The layout has actually taken the new template once the legend prints the
  // labels for the chosen set, in grid order. This is the state wait that
  // replaces "give React a moment" — without it the first `boundingBox()` can
  // read the previous grid. Asserting the TEXTS rather than a count is what
  // keeps `COLUMN_LEGEND` honest.
  await expect(legendLabels(page)).toHaveText(legendFor(chosen));
}

/** The picker's checkbox for one column. */
export function columnCheckbox(page: Page, column: OverviewColumn): Locator {
  return page.getByTestId(`overview-column-${column}`);
}

/** The picker's menu, whether or not it is currently mounted. */
export function columnsMenu(page: Page): Locator {
  return page.getByTestId("overview-columns-menu");
}

/** Click the picker's trigger and wait for the menu to be on screen. */
export async function openColumnPicker(page: Page): Promise<Locator> {
  await page.getByTestId("overview-columns-toggle").click();
  const menu = columnsMenu(page);
  await expect(menu).toBeVisible();
  return menu;
}

/** The visible legend strip — one label per column currently on screen. */
export function legendLabels(page: Page): Locator {
  return page.locator(".overview-legend span");
}

/**
 * The scroll region one deck's legend and group cards live inside.
 *
 * One per DECK since PRD #742 M4 — a single-deck scenario has exactly one, and
 * `fleet` has one per answering deck. Callers that mean "the only one" say
 * `.first()`; the alignment specs run against single-deck scenarios and are
 * strict on purpose.
 */
export function tableRegion(page: Page): Locator {
  return page.getByTestId("overview-table-region");
}

/** Every deck section on screen, in document order (PRD #742 M4). */
export function deckSections(page: Page): Locator {
  return page.getByTestId("daemon-group");
}

/** The deck ids the screen is showing, in document order. */
export async function deckIds(page: Page): Promise<string[]> {
  return deckSections(page).evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-daemon-id") ?? ""));
}

/** Every group card currently on screen, in document order. */
export function groupCards(page: Page): Locator {
  return page.locator(".overview-group");
}

/**
 * `getBoundingClientRect()` for each element a locator matches, read in one
 * round trip. Playwright's own `boundingBox()` is per-element and returns
 * `null` for anything invisible; these assertions want the raw numbers for a
 * whole set, measured at one instant, so a scroll cannot land between two
 * reads.
 */
export async function rects(locator: Locator): Promise<DOMRect[]> {
  return locator.evaluateAll((nodes) => nodes.map((node) => node.getBoundingClientRect().toJSON() as DOMRect));
}

/**
 * Sub-pixel layout is legitimate — a fractional container width divided by
 * fractional tracks lands on fractional edges, and the two engines round
 * differently — so equality across cards is asserted to within half a CSS
 * pixel rather than exactly. Anything larger than that is a card at a different
 * horizontal offset, which is the failure this tier exists to catch.
 */
export const ALIGNMENT_TOLERANCE_PX = 0.5;

/**
 * Where to click a Dashboard row to open its agent (issue #2454): a point in
 * the row's own left padding, so the click lands on the row and never on one
 * of its controls. A plain `click()` aims at the row's centre, which in a wide
 * name cell can be its Close button.
 */
export const ROW_EDGE = { x: 4, y: 4 } as const;
