import { expect, test, type Locator, type Page } from "@playwright/test";
import { openOverview, ROW_EDGE } from "./support/overview";
import { captureTerminals, paneScreen, pressedInPane, typedIntoPane } from "./support/terminal";

interface TerminalLayout {
  paneContentWidth: number;
  viewportWidth: number;
  viewportContentWidth: number;
  hostWidth: number;
  hostHeight: number;
  fitAvailableWidth: number;
  fitAvailableHeight: number;
  cellWidth: number;
  cellHeight: number;
  proposedCols: number;
  proposedRows: number;
}

interface CapturedTerminal {
  element?: HTMLElement;
  options?: { scrollback?: number; overviewRuler?: { width?: number } };
  _core?: {
    _renderService?: {
      dimensions?: { css?: { cell?: { width?: number; height?: number } } };
    };
  };
}

/**
 * Capture xterm's measured cell size without reading its final cols/rows. The
 * final grid may be restored to the daemon-applied size after every fit, while
 * the cell metrics and the browser boxes still describe the proposal exactly.
 */
async function captureTerminalMetrics(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const originalSet = Map.prototype.set;
    const terminals: unknown[] = [];
    Object.defineProperty(window, "__dadE2eTerminals", { value: terminals });
    Object.defineProperty(Map.prototype, "set", {
      configurable: true,
      writable: true,
      value(this: Map<unknown, unknown>, key: unknown, value: unknown) {
        if (value && typeof value === "object") {
          const candidate = value as { element?: unknown; cols?: unknown; rows?: unknown };
          if (candidate.element instanceof HTMLElement && typeof candidate.cols === "number" && typeof candidate.rows === "number") {
            terminals.push(value);
          }
        }
        return Reflect.apply(originalSet, this, [key, value]);
      },
    });
  });
}

/** Replicate FitAddon's proposal from browser layout, never xterm's applied grid. */
async function terminalLayout(viewport: Locator): Promise<TerminalLayout> {
  await expect(viewport.locator(".xterm-screen")).toBeVisible();
  return viewport.evaluate((root) => {
    const terminalList = (window as typeof window & { __dadE2eTerminals?: CapturedTerminal[] }).__dadE2eTerminals ?? [];
    const terminal = terminalList.find((candidate) => candidate.element && root.contains(candidate.element));
    const host = root.querySelector<HTMLElement>(".terminal-host");
    const pane = root.closest<HTMLElement>(".agent-panel");
    const xterm = terminal?.element;
    const cell = terminal?._core?._renderService?.dimensions?.css?.cell;
    if (!terminal || !host || !pane || !xterm || !cell?.width || !cell.height) {
      throw new Error("terminal layout is not ready for measurement");
    }

    const viewportBox = root.getBoundingClientRect();
    const hostBox = host.getBoundingClientRect();
    const paneBox = pane.getBoundingClientRect();
    const viewportStyle = getComputedStyle(root);
    const hostStyle = getComputedStyle(host);
    const xtermStyle = getComputedStyle(xterm);
    const paddingX = parseFloat(viewportStyle.paddingLeft) + parseFloat(viewportStyle.paddingRight);
    const scrollbarWidth = terminal.options?.scrollback === 0 ? 0 : terminal.options?.overviewRuler?.width || 14;
    const fitAvailableWidth = Math.max(0, parseInt(hostStyle.width))
      - parseInt(xtermStyle.paddingLeft)
      - parseInt(xtermStyle.paddingRight)
      - scrollbarWidth;
    const fitAvailableHeight = parseInt(hostStyle.height)
      - parseInt(xtermStyle.paddingTop)
      - parseInt(xtermStyle.paddingBottom);

    return {
      paneContentWidth: paneBox.width,
      viewportWidth: viewportBox.width,
      viewportContentWidth: viewportBox.width - paddingX,
      hostWidth: hostBox.width,
      hostHeight: hostBox.height,
      fitAvailableWidth,
      fitAvailableHeight,
      cellWidth: cell.width,
      cellHeight: cell.height,
      proposedCols: Math.max(2, Math.floor(fitAvailableWidth / cell.width)),
      proposedRows: Math.max(1, Math.floor(fitAvailableHeight / cell.height)),
    };
  });
}

/**
 * The pane's terminal fills the pane in both axes. The reported failure was a
 * pane whose xterm host kept a tile's narrow width inside a full-window pane,
 * so the width and the height are asserted separately against the window: a
 * narrow pane reports columns red and rows green.
 */
async function expectPaneTerminalToFill(page: Page, pane: TerminalLayout): Promise<void> {
  const viewport = await page.evaluate(() => ({ width: window.innerWidth, height: window.innerHeight }));
  expect.soft(
    pane.viewportWidth,
    "the pane terminal viewport does not span the pane content",
  ).toBeCloseTo(pane.paneContentWidth, 0);
  expect.soft(
    pane.hostWidth,
    "the pane xterm host does not receive the terminal viewport's content width",
  ).toBeCloseTo(pane.viewportContentWidth, 0);
  expect.soft(
    pane.proposedCols * pane.cellWidth,
    `the pane fit proposal's ${pane.proposedCols} columns cover less than half of a ${viewport.width}px window`,
  ).toBeGreaterThan(viewport.width / 2);
  expect.soft(
    pane.proposedRows * pane.cellHeight,
    `the pane fit proposal's ${pane.proposedRows} rows cover less than half of a ${viewport.height}px window`,
  ).toBeGreaterThan(viewport.height / 2);
}

/** Assert the pane covers the browser viewport rather than merely being larger than a tile. */
async function expectToOccupyWindow(page: Page, overlay: Locator): Promise<void> {
  const box = await overlay.boundingBox();
  const viewport = await page.evaluate(() => ({ width: window.innerWidth, height: window.innerHeight }));
  expect(box, "the agent pane has no browser layout box").not.toBeNull();
  expect(Math.abs(box!.x)).toBeLessThanOrEqual(1);
  expect(Math.abs(box!.y)).toBeLessThanOrEqual(1);
  expect(Math.abs(box!.width - viewport.width)).toBeLessThanOrEqual(1);
  expect(Math.abs(box!.height - viewport.height)).toBeLessThanOrEqual(1);
}

test.describe("agent pane overlay", () => {
  /**
   * Scenario: open Planner from its terminal-free overview row in the built
   * browser bundle. A modal dialog covers the window while the overview remains
   * mounted below it, and the pane's terminal width and fit proposal fill the
   * pane; Escape returns to that overview.
   */
  test("keeps the overview mounted below the pane and returns there on Escape", async ({ page }) => {
    await captureTerminalMetrics(page);
    await openOverview(page, "connected");

    const overview = page.getByTestId("overview-table-region");
    await expect(page.locator(".terminal-viewport")).toHaveCount(0);
    const originalOverview = await overview.elementHandle();
    expect(originalOverview, "the overview has no table-region node to preserve").not.toBeNull();
    await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: ROW_EDGE });

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay).toHaveAttribute("role", "dialog");
    await expect(overlay).toHaveAttribute("aria-label", "Planner agent");
    await expect(overlay).toHaveAttribute("aria-modal", "true");
    await expect(overlay.getByRole("heading", { name: "Plan / architecture" })).toBeVisible();
    await expect(overlay.getByRole("button", { name: "Back to dashboard" })).toBeVisible();
    await expect(overview).toBeAttached();
    expect(await originalOverview!.evaluate((node) => node.isConnected)).toBe(true);
    expect(await page.evaluate((node) => document.querySelector('[data-testid="overview-table-region"]') === node, originalOverview)).toBe(true);
    await expectToOccupyWindow(page, overlay);
    const paneLayout = await terminalLayout(overlay.locator(".terminal-viewport"));
    await expectPaneTerminalToFill(page, paneLayout);

    await page.keyboard.press("Escape");
    await expect(overlay).toHaveCount(0);
    await expect(overview).toBeVisible();
    await expect(page.getByRole("row", { name: "Open Plan / architecture agent" })).toBeVisible();
  });

  /**
   * Scenario: choose All daemons, open build-box's same-id agent while the local
   * deck remains the selected deck, and inspect the built bundle. The remote
   * pane has a real terminal and input element immediately; it never degrades
   * to an explanation or an empty terminal because its deck is not selected.
   */
  test("opens a non-selected deck's overview agent with a live terminal", async ({ page }) => {
    await openOverview(page, "fleet");
    await page.getByTestId("deck-selector-toggle").click();
    await page.getByTestId("deck-selector-option-all").click();
    await expect(page.getByTestId("deck-selector-current")).toHaveText("All daemons");

    await page.getByRole("row", { name: "Open Nightly build watch agent" }).click({ position: ROW_EDGE });

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay.getByRole("heading", { name: "Nightly build watch" })).toBeVisible();
    await expect(overlay.locator(".agent-terminal-stack")).toHaveAttribute("data-terminal-state", "attached");
    await expect(overlay.locator(".terminal-viewport")).toBeVisible();
    await expect(overlay.getByLabel("Nightly build watch terminal input")).toBeAttached();
    await expect(overlay.getByTestId("terminal-absent-planner")).toHaveCount(0);
    await expect(page.getByTestId("deck-selector-current")).toHaveText("All daemons");
    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);
  });
});

test.describe("a terminal taller than its box (issue #3136)", () => {
  test.use({ viewport: { width: 1024, height: 680 } });

  /**
   * Scenario: open Planner from the overview in the app's smallest window, and
   * let its terminal have more rows than fit, as it has after the window was
   * made smaller until the daemon applies the new size, or while a larger
   * client has the focus. The rows above and below the terminal keep their
   * heights and places: the terminal is cut, and nothing else moves.
   */
  test("leaves the pane's other rows as they are", async ({ page }) => {
    await openOverview(page, "connected");
    await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: ROW_EDGE });
    const overlay = page.getByTestId("agent-pane-overlay");
    const screen = overlay.locator(".xterm-screen");
    await expect(screen).toBeVisible();
    // The terminal's height is read with the rows, so that it is known to be in force where they are measured.
    const measured = () => overlay.evaluate((pane) => ({
      terminal: pane.querySelector(".xterm-screen")!.getBoundingClientRect().height,
      rows: [".agent-header", ".agent-assignment", ".agent-instruments", ".agent-tabs", ".agent-panels", ".agent-footer"].map((name) => {
        const { top, height } = pane.querySelector(name)!.getBoundingClientRect();
        return { name, top: Math.round(top), height: Math.round(height) };
      }),
    }));
    // The grid fits the box first, and the rows hold still.
    await expect.poll(async () => (await screen.boundingBox())!.height < (await overlay.locator(".agent-panels").boundingBox())!.height).toBe(true);
    const { rows } = await measured();
    // A rule and not the element's own style, which xterm writes at each fit.
    await page.addStyleTag({ content: ".agent-pane-overlay .xterm-screen { height: 900px !important; }" });
    expect(await measured()).toEqual({ terminal: 900, rows });
  });
});

test.describe("opening an agent puts the keyboard in its terminal (issue #2685)", () => {
  /**
   * Scenario: on the Dashboard, click the running Changelog sweep agent's row
   * and, without clicking anything else, type a prompt: the keys reach that
   * agent's terminal. Escape then goes to the agent too, as it does after a
   * click into the terminal, and the pane stays open; after a click on the
   * pane's header, Escape closes it.
   */
  test("from a Dashboard row, typing reaches the agent with no extra click", async ({ page }) => {
    await captureTerminals(page);
    await openOverview(page, "crowded");
    await page.getByRole("row", { name: "Open Changelog sweep agent", exact: true }).click({ position: ROW_EDGE });

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay.getByTestId("terminal-14")).toHaveAttribute("aria-disabled", "false");
    expect(await typedIntoPane(page, overlay, "hello sweep")).toBe("hello sweep");
    await expect.poll(() => paneScreen(overlay)).toContain("hello sweep");

    expect(await pressedInPane(page, overlay, "Escape")).toBe("\x1b");
    await expect(overlay).toBeVisible();
    await overlay.getByRole("heading", { name: "Changelog sweep" }).click();
    expect(await pressedInPane(page, overlay, "Escape")).toBe("");
    await expect(overlay).toHaveCount(0);
  });

  /**
   * Scenario: open the Changelog sweep agent from its Dashboard row and type,
   * then press Ctrl+D: it reaches nothing. Ctrl+D again puts the keyboard
   * back in the terminal, where typing reaches the agent; one more Ctrl+D and
   * Escape, now the pane's, closes it. This is the TUI's Ctrl+D. (`[` `]` `n`
   * after Ctrl+D: desktop/dashboard-view/005.)
   */
  test("Ctrl+D leaves the pane's terminal for the pane's keys, and again goes back", async ({ page }) => {
    await captureTerminals(page);
    await openOverview(page, "crowded");
    await page.getByRole("row", { name: "Open Changelog sweep agent", exact: true }).click({ position: ROW_EDGE });

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay.getByTestId("terminal-14")).toHaveAttribute("aria-disabled", "false");
    expect(await typedIntoPane(page, overlay, "first")).toBe("first");
    expect(await pressedInPane(page, overlay, "Control+d")).toBe("");
    await expect(overlay).toBeFocused();
    expect(await pressedInPane(page, overlay, "Control+d")).toBe("");
    expect(await typedIntoPane(page, overlay, "back again")).toBe("back again");
    await expect.poll(() => paneScreen(overlay)).toContain("back again");

    await page.keyboard.press("Control+d");
    await page.keyboard.press("Escape");
    await expect(overlay).toHaveCount(0);
  });

  /**
   * Scenario (the control): open Planner, whose terminal is read-only because
   * its work is finished, from the Dashboard. Its terminal cannot take the
   * keyboard, so typing reaches nothing and Escape still leaves the pane.
   */
  test("a read-only pane keeps Escape for leaving it", async ({ page }) => {
    await captureTerminals(page);
    await openOverview(page, "connected");
    await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: ROW_EDGE });

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay.getByTestId("terminal-planner")).toHaveAttribute("aria-disabled", "true");
    expect(await typedIntoPane(page, overlay, "nothing")).toBe("");
    await page.keyboard.press("Escape");
    await expect(overlay).toHaveCount(0);
  });
});
