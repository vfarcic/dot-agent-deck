import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOverview, ROW_EDGE } from "./support/overview";

interface CapturedTerminal {
  element?: HTMLElement;
  cols: number;
  rows: number;
  resize(cols: number, rows: number): void;
  reset(): void;
  write(data: string | Uint8Array, callback?: () => void): void;
}
interface CapturingWindow {
  __dadE2eTerminals?: CapturedTerminal[];
}

/**
 * What Claude Code 2.1.353 drew in a real Windows pane of 110 columns: it hides
 * the terminal's cursor, which its last draw leaves in the status row's last
 * column, and paints its own, one inverse blank in the input box
 * (`tests/fixtures/claude-inbox/conpty/README.md`).
 */
const windowsClaude = readFileSync(
  new URL("../../tests/fixtures/claude-inbox/conpty/resize/claude-turn.bin", import.meta.url),
).toString("base64");
const COLS = 110;
const ROWS = 40;
/** Where that recording ends with Claude Code's painted cursor. */
const PROMPT = { row: 37, col: 2 };

/**
 * Capture every xterm instance as the app registers it, the same way
 * `agent-pane-overlay.spec.ts` does, so a spec can listen to what a terminal
 * hands the app for the agent's PTY.
 */
async function captureTerminals(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const originalSet = Map.prototype.set;
    const terminals: unknown[] = [];
    Object.defineProperty(window, "__dadE2eTerminals", { value: terminals });
    Object.defineProperty(Map.prototype, "set", {
      configurable: true,
      writable: true,
      value(this: Map<unknown, unknown>, key: unknown, value: unknown) {
        if (value && typeof value === "object") {
          const candidate = value as { element?: unknown; onData?: unknown };
          if (candidate.element instanceof HTMLElement && typeof candidate.onData === "function") terminals.push(value);
        }
        return Reflect.apply(originalSet, this, [key, value]);
      },
    });
  });
}

/** Open the writable agent's pane and focus its terminal, `COLS` by `ROWS` and empty. */
async function openTerminal(page: Page) {
  await captureTerminals(page);
  // A window whose pane holds about COLS columns, so the grid's right edge is the pane's.
  await page.setViewportSize({ width: 936, height: 1200 });
  await openOverview(page, "crowded");
  await page.getByRole("row", { name: "Open coder agent", exact: true }).first().click({ position: ROW_EDGE });
  const viewport = page.getByTestId("terminal-2");
  await expect(viewport).toHaveAttribute("aria-disabled", "false");
  await viewport.locator("textarea.xterm-helper-textarea").focus();
  await expect.poll(async () => {
    await viewport.evaluate((root, [cols, rows]) => {
      const terminal = (window as Window & CapturingWindow).__dadE2eTerminals?.find((t) => t.element && root.contains(t.element));
      if (terminal && (terminal.cols !== cols || terminal.rows !== rows)) terminal.resize(cols, rows);
    }, [COLS, ROWS]);
    await page.evaluate(() => new Promise((settled) => requestAnimationFrame(() => requestAnimationFrame(settled))));
    return (await placement(page)).grid;
  }).toEqual([COLS, ROWS]);
  return async (base64: string) => {
    await viewport.evaluate((root, encoded) => new Promise<void>((parsed) => {
      const terminal = (window as Window & CapturingWindow).__dadE2eTerminals!.find((t) => t.element && root.contains(t.element))!;
      terminal.reset();
      terminal.write(Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0)), parsed);
    }), base64);
  };
}

/** Where the composed text and the input the candidate list follows are, in cells, and how far the content has moved. */
async function placement(page: Page) {
  return page.getByTestId("terminal-2").evaluate((root) => {
    const terminal = (window as Window & CapturingWindow).__dadE2eTerminals!.find((t) => t.element && root.contains(t.element))!;
    const screen = root.querySelector(".xterm-screen")!.getBoundingClientRect();
    const cell = { width: screen.width / terminal.cols, height: screen.height / terminal.rows };
    const at = (selector: string) => {
      const box = root.querySelector(selector)!.getBoundingClientRect();
      return { row: Math.round((box.top - screen.top) / cell.height), col: Math.round((box.left - screen.left) / cell.width), right: box.right };
    };
    const view = at(".composition-view");
    const input = at("textarea.xterm-helper-textarea");
    return {
      grid: [terminal.cols, terminal.rows],
      text: { row: view.row, col: view.col },
      input: { row: input.row, col: input.col },
      pastEdge: Math.max(view.right, input.right) > root.getBoundingClientRect().right,
      moved: root.scrollLeft,
    };
  });
}

/**
 * Compose `text` and leave it unconfirmed. Chromium, the engine of the Windows
 * app's WebView2, takes it from its own input-method interface; Playwright has
 * none for WebKit, so there the page gets the events alone, which place the
 * text but cannot make the engine scroll to it.
 */
async function compose(page: Page, browserName: string, text: string) {
  if (browserName === "chromium") {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
  } else {
    await page.getByTestId("terminal-2").locator("textarea.xterm-helper-textarea").evaluate((input, data) => {
      const composing = input.closest(".xterm")!.querySelector(".composition-view.active");
      if (!composing) input.dispatchEvent(new CompositionEvent("compositionstart", { data: "" }));
      input.dispatchEvent(new CompositionEvent("compositionupdate", { data }));
    }, text);
  }
  await expect(page.locator('[data-testid="terminal-2"] .composition-view')).toHaveText(text);
  // xterm places the text again from a zero timeout after each update.
  await page.evaluate(() => new Promise((settled) => setTimeout(() => requestAnimationFrame(settled), 0)));
}

/** Confirm the text being composed, as `compose` made it. */
async function confirm(page: Page, browserName: string, text: string) {
  if (browserName === "chromium") {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.insertText", { text });
  } else {
    await page.getByTestId("terminal-2").locator("textarea.xterm-helper-textarea").evaluate((input, data) => {
      input.dispatchEvent(new CompositionEvent("compositionend", { data }));
    }, text);
  }
  await expect(page.locator('[data-testid="terminal-2"] .composition-view')).not.toHaveClass(/active/);
}

const drawn = (output: string) => Buffer.from(output).toString("base64");

/** Issue #3100: text an input method is composing is drawn at the agent's prompt. */
test.describe("terminal composition", () => {
  /**
   * Scenario: the pane shows what Claude Code drew in a Windows pane, its own
   * cursor painted in the input box and the terminal's hidden in the last
   * column of the status row. Japanese text being composed, and the input its
   * candidate list follows, are at the painted cursor, and the terminal's
   * content does not move.
   */
  test("composes at the cursor Claude Code paints in a Windows pane", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(windowsClaude);
    await compose(page, browserName, "にほん");
    expect(await placement(page)).toEqual({ grid: [COLS, ROWS], text: PROMPT, input: PROMPT, pastEdge: false, moved: 0 });
  });

  /**
   * Scenario (PRD #2829): on Windows, the right button is pressed in the
   * terminal, which holds its text field under the pointer for the menu, and
   * the menu never comes. Text composed after that is still at the agent's
   * prompt, and so is the input its candidate list follows.
   */
  test("composes at the prompt after a right press that brought no menu", async ({ page, browserName }) => {
    await page.addInitScript(() => {
      Object.defineProperty(Navigator.prototype, "platform", { configurable: true, get: () => "Win32" });
      if ("userAgentData" in Navigator.prototype) Object.defineProperty(Navigator.prototype, "userAgentData", { configurable: true, get: () => ({ platform: "Windows" }) });
    });
    const show = await openTerminal(page);
    await show(windowsClaude);
    const viewport = page.getByTestId("terminal-2");
    const box = (await viewport.boundingBox())!;
    await viewport.dispatchEvent("mousedown", { button: 2, clientX: box.x + 200, clientY: box.y + 100, bubbles: true });
    await expect(viewport.locator(".terminal-host")).toHaveClass(/holds-menu-field/);
    await compose(page, browserName, "にほん");
    expect(await placement(page)).toEqual({ grid: [COLS, ROWS], text: PROMPT, input: PROMPT, pastEdge: false, moved: 0 });
  });

  /**
   * Scenario: while Japanese text is being composed at Claude Code's painted
   * cursor, Claude Code clears its input box to draw it again, which leaves no
   * painted cursor on the screen for a moment. The text stays where it was.
   */
  test("keeps the text at the prompt while the agent redraws it", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(windowsClaude);
    await compose(page, browserName, "に");
    await page.getByTestId("terminal-2").evaluate((root, row) => new Promise<void>((parsed) => {
      const terminal = (window as Window & CapturingWindow).__dadE2eTerminals!.find((t) => t.element && root.contains(t.element))!;
      terminal.write(`\x1b[${row};1H\x1b[2K\x1b[999;999H`, parsed);
    }), PROMPT.row + 1);
    await compose(page, browserName, "にほん");
    expect(await placement(page)).toEqual({ grid: [COLS, ROWS], text: PROMPT, input: PROMPT, pastEdge: false, moved: 0 });
  });

  /**
   * Scenario: text is composed at a painted cursor and confirmed. The agent
   * then draws a screen with its cursor still hidden and none painted. The
   * next text composed is at the terminal's cursor, not at the old prompt.
   */
  test("forgets the painted cursor once the text is confirmed", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(windowsClaude);
    await compose(page, browserName, "に");
    await confirm(page, browserName, "に");
    await show(drawn("\x1b[?25l\x1b[10;1H> hello"));
    await compose(page, browserName, "にほん");
    const { text, input } = await placement(page);
    expect({ text, input }).toEqual({ text: { row: 9, col: 7 }, input: { row: 9, col: 7 } });
  });

  /**
   * Scenario: Claude Code is killed, which leaves its box and painted cursor on
   * the screen and the terminal's cursor hidden, and a shell prompts below.
   * Text being composed is at the shell's prompt.
   */
  test("composes at a shell's prompt under a box Claude Code left", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(drawn("\x1b[?25l\x1b[10;1H❯ \x1b[7m \x1b[27m\x1b[11;1H─────\x1b[12;3Hmanual mode on\x1b[14;1HPS C:\\> "));
    await compose(page, browserName, "にほん");
    const { text, input } = await placement(page);
    expect({ text, input }).toEqual({ text: { row: 13, col: 8 }, input: { row: 13, col: 8 } });
  });

  /**
   * Scenario: text is being composed at a cursor painted low on the screen
   * when the terminal shrinks and cuts that row off. The text moves to the
   * terminal's cursor instead of below the last row.
   */
  test("keeps the text on the screen when the terminal shrinks", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(drawn("\x1b[?25l\x1b[38;3H\x1b[7m \x1b[27m\x1b[4;6H"));
    await compose(page, browserName, "に");
    expect((await placement(page)).text).toEqual({ row: 37, col: 2 });
    await page.getByTestId("terminal-2").evaluate((root, cols) => {
      (window as Window & CapturingWindow).__dadE2eTerminals!.find((t) => t.element && root.contains(t.element))!.resize(cols, 20);
    }, COLS);
    await compose(page, browserName, "にほん");
    const { grid, text, input } = await placement(page);
    expect({ grid, text, input }).toEqual({ grid: [COLS, 20], text: { row: 3, col: 5 }, input: { row: 3, col: 5 } });
  });

  /**
   * Scenario: the agent shows the terminal's cursor at its prompt, as Codex
   * does, with a single highlighted letter elsewhere on the screen. Text being
   * composed is at the terminal's cursor.
   */
  test("composes at the terminal's cursor while the agent shows it", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(drawn("\x1b[20;1H\x1b[7mx\x1b[27m\x1b[10;1H› hello"));
    await compose(page, browserName, "にほん");
    const prompt = { row: 9, col: 7 };
    expect(await placement(page)).toEqual({ grid: [COLS, ROWS], text: prompt, input: prompt, pastEdge: false, moved: 0 });
  });

  /**
   * Scenario: the agent's cursor is near the end of a full line. A long text
   * is composed there, then one wider than the whole pane. Each stays on that
   * row and inside the pane, and the terminal's content does not move.
   */
  test("keeps a long composition inside the pane at the end of a line", async ({ page, browserName }) => {
    const show = await openTerminal(page);
    await show(drawn(`\x1b[10;1H› ${"a".repeat(COLS - 6)}`));
    for (const composed of ["にほんごをにゅうりょくしています", "にほんご".repeat(20)]) {
      await compose(page, browserName, composed);
      const { text, input, pastEdge, moved } = await placement(page);
      expect({ row: text.row, inputRow: input.row, pastEdge, moved }).toEqual({ row: 9, inputRow: 9, pastEdge: false, moved: 0 });
    }
  });
});
