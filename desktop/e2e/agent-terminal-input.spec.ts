import { readFileSync } from "node:fs";
import { expect, test, type BrowserContext, type Page } from "@playwright/test";
import { hostPastesWith } from "./support/host";
import { openOverview, ROW_EDGE } from "./support/overview";

interface SharedShortcut {
  key: string;
  modifiers: string[];
  bytes: string;
  action: string;
}

/**
 * The editing shortcuts both clients send the same bytes for, on every
 * platform: the TUI's own tests read this file too (issue #1422).
 */
const sharedShortcuts = JSON.parse(
  readFileSync(new URL("../../tests/fixtures/editing-shortcuts.json", import.meta.url), "utf8"),
) as { translated: SharedShortcut[]; standard: SharedShortcut[]; application_cursor: SharedShortcut[] };

/** A shared-table row as a Playwright chord: `super` is Meta (Cmd, the Windows key). */
function chordFor(row: SharedShortcut): string {
  const names: Record<string, string> = { ctrl: "Control", alt: "Alt", shift: "Shift", super: "Meta" };
  return [...row.modifiers.map((modifier) => names[modifier]), row.key].join("+");
}

interface RecordingWindow {
  __dadE2eTerminals?: {
    element?: HTMLElement;
    onData(listener: (data: string) => void): unknown;
    write(data: string, callback?: () => void): void;
  }[];
  __dadE2eSent?: string[];
}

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

/**
 * Make the page report `platform` before the app loads, the way each shipped
 * webview reports its own: WKWebView says `MacIntel`, WebView2 `Win32`,
 * WebKitGTK `Linux x86_64`. xterm.js reads the same property, so its own
 * macOS handling follows too. Where the engine also has `userAgentData`
 * (Chromium, as WebView2 does), its platform is made to agree: otherwise it
 * would still say what the Desktop Chrome device's Windows user agent implies.
 */
async function reportPlatform(page: Page, platform: "MacIntel" | "Win32" | "Linux x86_64"): Promise<void> {
  await page.addInitScript((reported) => {
    Object.defineProperty(Navigator.prototype, "platform", { configurable: true, get: () => reported });
    if ("userAgentData" in Navigator.prototype) {
      const hint = reported === "MacIntel" ? "macOS" : reported === "Win32" ? "Windows" : "Linux";
      Object.defineProperty(Navigator.prototype, "userAgentData", { configurable: true, get: () => ({ platform: hint }) });
    }
  }, platform);
}

/**
 * Open `displayName`'s pane from its row on the crowded dashboard and resolve
 * once the pane is up. `.first()`, because the crowded fixture runs two
 * agents named "orchestrator" (and two named "reviewer").
 */
async function openPane(page: Page, displayName: string) {
  await page.getByRole("row", { name: `Open ${displayName} agent`, exact: true }).first().click({ position: ROW_EDGE });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  return pane;
}

/** Leave the open pane through its Back to dashboard button. */
async function closePane(page: Page) {
  const pane = page.getByTestId("agent-pane-overlay");
  await pane.getByRole("button", { name: "Back to dashboard" }).click();
  await expect(pane).toHaveCount(0);
}

/**
 * Open the writable agent's pane on the crowded dashboard, focus its terminal, and return a
 * function that presses one chord with the engine's own key events and
 * resolves to exactly what the terminal handed the app for the agent's PTY.
 */
async function openWritableTerminal(page: Page): Promise<(chord: string) => Promise<string[]>> {
  const { press } = await openWritableTerminalAndOutput(page);
  return press;
}

/**
 * `openWritableTerminal`, plus a function that writes to the terminal as the
 * agent's program does, resolving once xterm.js has parsed it.
 */
async function openWritableTerminalAndOutput(page: Page): Promise<{
  press: (chord: string) => Promise<string[]>;
  programWrites: (data: string) => Promise<void>;
}> {
  await captureTerminals(page);
  await openOverview(page, "crowded");
  await openPane(page, "coder");

  const viewport = page.getByTestId("terminal-2");
  await expect(viewport).toHaveAttribute("aria-disabled", "false");
  await viewport.locator("textarea.xterm-helper-textarea").focus();
  await viewport.evaluate((root) => {
    const recording = window as Window & RecordingWindow;
    const terminal = recording.__dadE2eTerminals?.find((candidate) => candidate.element && root.contains(candidate.element));
    if (!terminal) throw new Error("the writable tile's xterm was not captured");
    recording.__dadE2eSent = [];
    terminal.onData((data) => recording.__dadE2eSent?.push(data));
  });

  const press = async (chord: string) => {
    await page.evaluate(() => { (window as Window & RecordingWindow).__dadE2eSent = []; });
    await page.keyboard.press(chord);
    return page.evaluate(() => (window as Window & RecordingWindow).__dadE2eSent ?? []);
  };
  const programWrites = (data: string) =>
    viewport.evaluate(
      (root, written) =>
        new Promise<void>((resolve, reject) => {
          const terminal = (window as Window & RecordingWindow).__dadE2eTerminals?.find(
            (candidate) => candidate.element && root.contains(candidate.element),
          );
          if (!terminal) reject(new Error("the writable tile's xterm was not captured"));
          else terminal.write(written, resolve);
        }),
      data,
    );
  return { press, programWrites };
}

/**
 * Put `text` on the clipboard the page's own paste reads, granting Chromium
 * the permission it asks for first.
 */
async function putOnClipboard(page: Page, context: BrowserContext, browserName: string, text: string): Promise<void> {
  if (browserName === "chromium") await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.evaluate((written) => navigator.clipboard.writeText(written), text);
}

/**
 * Record, for every keydown from now on, whether it reached the window
 * cancelled: a listener in the bubble phase on the window, after xterm and its
 * key handler ran. Resolves to the list so far.
 */
async function recordCancelled(page: Page): Promise<() => Promise<boolean[]>> {
  await page.evaluate(() => {
    const recording = window as Window & { __dadE2eCancelled?: boolean[] };
    recording.__dadE2eCancelled = [];
    window.addEventListener("keydown", (event) => recording.__dadE2eCancelled?.push(event.defaultPrevented));
  });
  return () => page.evaluate(() => (window as Window & { __dadE2eCancelled?: boolean[] }).__dadE2eCancelled ?? []);
}

/**
 * The agent pane's terminal-input contract, exercised against the crowded
 * fixture so its agents include coordinator, writable, history-only, and
 * no-live-target panes without a daemon or an agent credential.
 */
test.describe("agent terminal input", () => {
  /**
   * Scenario: on the crowded dashboard open the coder's pane, then the
   * orchestrator's. Each pane has exactly one text input, its xterm, including
   * the orchestrator's; no role-labelled composer or Send control is rendered
   * beside it.
   */
  test("renders xterm as each pane's only text input", async ({ page }) => {
    await openOverview(page, "crowded");

    for (const name of ["coder", "orchestrator"]) {
      const pane = await openPane(page, name);
      await expect(pane.locator("textarea.xterm-helper-textarea")).toHaveCount(1);
      await expect(pane.locator('[data-testid^="composer-"]')).toHaveCount(0);
      await expect(pane.locator("textarea:not(.xterm-helper-textarea)")).toHaveCount(0);
      await expect(pane.getByText("Message orchestrator", { exact: true })).toHaveCount(0);
      await expect(pane.getByRole("button", { name: "Send", exact: true })).toHaveCount(0);
      await closePane(page);
    }
  });

  /**
   * Scenario: on the crowded dashboard open, in turn, the history-only
   * agent's pane, the pane with no live target, and the live writer's pane.
   * The writer stays enabled while both non-live terminal surfaces are
   * disabled, marked with their exact verdict, and accompanied by a
   * human-readable status.
   */
  test("marks non-live fixture panes instead of accepting terminal input", async ({ page }) => {
    await openOverview(page, "crowded");

    await openPane(page, "Second opinion");
    const historyOnly = page.getByTestId("terminal-11");
    await expect(historyOnly).toHaveAttribute("data-input-state", "history-only");
    await expect(historyOnly).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByTestId("terminal-input-status-11")).toHaveAttribute("role", "status");
    await expect(page.getByTestId("terminal-input-status-11")).toHaveText(
      "Terminal input unavailable: this agent has no live terminal, only its history",
    );
    await closePane(page);

    await openPane(page, "pi-extension spike");
    const noLiveTarget = page.getByTestId("terminal-15");
    await expect(noLiveTarget).toHaveAttribute("data-input-state", "no-live-target");
    await expect(noLiveTarget).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByTestId("terminal-input-status-15")).toHaveAttribute("role", "status");
    await expect(page.getByTestId("terminal-input-status-15")).toHaveText(
      "Terminal input unavailable: this agent has no live terminal",
    );
    await closePane(page);

    await openPane(page, "coder");
    const applied = page.getByTestId("terminal-2");
    await expect(applied).toHaveAttribute("data-input-state", "applied");
    await expect(applied).toHaveAttribute("aria-disabled", "false");
    await expect(page.getByTestId("terminal-input-status-2")).toHaveCount(0);
  });

  /**
   * Scenario (PRD #2829): in the light theme, open a pane with a notice under
   * its terminal. Its words can be read on their ground (at least 4.5:1), in
   * the colour of a notice about a cut connection and in that of one that
   * says the terminal takes no input.
   */
  test("shows the notice under a terminal readably in the light theme", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openOverview(page, "crowded");
    await openPane(page, "Second opinion");
    const contrast = await page.getByTestId("terminal-input-status-11").evaluate((notice) => {
      const pen = Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true })!;
      const light = (colour: string) => {
        pen.fillStyle = colour;
        pen.fillRect(0, 0, 1, 1);
        return [...pen.getImageData(0, 0, 1, 1).data].slice(0, 3).map((c) => c / 255)
          .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
          .reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
      };
      const read = () => {
        const { color, backgroundColor } = getComputedStyle(notice);
        const [low, high] = [light(color), light(backgroundColor)].sort((a, b) => a - b);
        return (high + 0.05) / (low + 0.05);
      };
      const blocked = read();
      notice.classList.remove("is-blocked");
      return { blocked, cut: read() };
    });
    expect(contrast.cut).toBeGreaterThanOrEqual(4.5);
    expect(contrast.blocked).toBeGreaterThanOrEqual(4.5);
  });

  /**
   * Scenario (PRD #2829): on Windows, press the right button in the middle of
   * the writable agent's terminal, and let its program write while the button
   * is down. What is under the pointer, and so what the menu that opens at the
   * release is about, is the terminal's text field and not the picture it is
   * drawn on. Once the menu was asked for, the picture is there again.
   */
  test("keeps the terminal's text field under a right click on Windows", async ({ page }) => {
    await reportPlatform(page, "Win32");
    const { programWrites } = await openWritableTerminalAndOutput(page);
    const viewport = page.getByTestId("terminal-2");
    const box = (await viewport.boundingBox())!;
    const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    const under = () => page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.matches(".xterm-helper-textarea"), at);
    // The engines here open the menu at the press; Windows does at the release.
    await viewport.dispatchEvent("mousedown", { button: 2, clientX: at.x, clientY: at.y, bubbles: true });
    await programWrites("\x1b[2;2Hstill writing");
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    expect(await under()).toBe(true);
    await viewport.locator("textarea.xterm-helper-textarea").dispatchEvent("contextmenu", { button: 2, clientX: at.x, clientY: at.y, bubbles: true });
    await expect.poll(under).toBe(false);
  });

  /**
   * Scenario (PRD #2829): an agent that takes the mouse, as Codex does, runs in
   * the writable terminal. Click and drag with the right button, alone and
   * while another button is down: the agent hears nothing of the right one,
   * because the app opens its menu for it. The left and the middle button, a
   * drag with the left one and the wheel reach the agent as before.
   */
  for (const platform of ["Linux x86_64", "MacIntel", "Win32"] as const) {
    test(`keeps the right button from an agent that takes the mouse on ${platform}`, async ({ page }) => {
      await reportPlatform(page, platform);
      const { programWrites } = await openWritableTerminalAndOutput(page);
      await programWrites("\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
      const box = (await page.getByTestId("terminal-2").boundingBox())!;
      const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
      const { mouse } = page;
      await mouse.move(x, y);
      /** The reports of buttons and the wheel while `act` ran: what, and press (M) or release (m). Moves with no button down are left out. */
      const heard = async (act: () => Promise<void>) => {
        await page.evaluate(() => { (window as Window & RecordingWindow).__dadE2eSent = []; });
        await act();
        const sent = await page.evaluate(() => ((window as Window & RecordingWindow).__dadE2eSent ?? []).join(""));
        return [...sent.matchAll(/\x1b\[<(\d+);\d+;\d+([Mm])/g)].map(([, button, end]) => button + end).filter((report) => report !== "35M");
      };
      const drag = async () => { await mouse.move(x + 60, y + 40, { steps: 2 }); await mouse.move(x, y, { steps: 2 }); };

      expect(await heard(async () => { await mouse.down({ button: "right" }); await drag(); await mouse.up({ button: "right" }); })).toEqual([]);
      // The right button goes down first and comes up last.
      const around = await heard(async () => {
        await mouse.down({ button: "right" });
        await mouse.down();
        await mouse.up();
        await drag();
        await mouse.up({ button: "right" });
      });
      expect(around).toEqual(["0M", "0m"]);
      // It goes down after the left button and is still held, and moved, once that is up.
      const after = await heard(async () => {
        await mouse.down();
        await mouse.down({ button: "right" });
        await mouse.up();
        await drag();
        await mouse.up({ button: "right" });
      });
      expect(after).toEqual(["0M", "0m"]);
      // It goes down and comes up during a drag with the left button.
      const within = await heard(async () => {
        await mouse.down();
        await mouse.down({ button: "right" });
        await mouse.up({ button: "right" });
        await drag();
        await mouse.up();
      });
      expect(within[0]).toBe("0M");
      expect(within.at(-1)).toBe("0m");
      expect(within.length).toBeGreaterThan(2);
      expect(new Set(within.slice(1, -1))).toEqual(new Set(["32M"]));
      expect(await heard(() => mouse.click(x, y, { button: "middle" }))).toEqual(["1M", "1m"]);
      await expect.poll(() => heard(async () => { await mouse.wheel(0, 240); await page.waitForTimeout(50); })).toContain("65M");
    });
  }

  /**
   * Scenario: open the coder's pane on the crowded dashboard, click into its terminal
   * and press Enter, Shift+Enter, Ctrl+Enter and Ctrl+/ with the browser's own
   * key events. Each reaches the agent as the TUI sends it: Enter as the
   * carriage return that submits, Shift+Enter and Ctrl+Enter as sequences the
   * agent can tell apart from it rather than that same carriage return, and
   * Escape to the agent (issue #1422).
   */
  test("forwards modified Enter as the TUI does, not as Enter", async ({ page }) => {
    const sentFor = await openWritableTerminal(page);

    expect(await sentFor("Enter")).toEqual(["\r"]);
    expect(await sentFor("Shift+Enter")).toEqual(["\x1b[13;2u"]);
    expect(await sentFor("Control+Enter")).toEqual(["\x1b[13;5u"]);
    expect(await sentFor("Control+Shift+Enter")).toEqual(["\x1b[13;6u"]);
    expect(await sentFor("Alt+Enter")).toEqual(["\x1b\r"]);
    expect(await sentFor("Control+/")).toEqual(["\x1f"]);
    expect(await sentFor("Escape")).toEqual(["\x1b"]);
  });

  /**
   * Scenario: with the webview reporting macOS, click into the writable
   * agent's terminal and press macOS's line-editing shortcuts with the
   * browser's own key events: Cmd+Left/Right, Option+Left/Right,
   * Cmd+Backspace, Option+Backspace and Option+Delete. Each reaches the agent
   * as bytes every supported agent's input box acts on (issue #1422).
   */
  test("sends macOS's editing shortcuts as the agents' line editors expect", async ({ page }) => {
    await reportPlatform(page, "MacIntel");
    const sentFor = await openWritableTerminal(page);

    expect(await sentFor("Meta+ArrowLeft")).toEqual(["\x01"]);
    expect(await sentFor("Meta+ArrowRight")).toEqual(["\x05"]);
    expect(await sentFor("Alt+ArrowLeft")).toEqual(["\x1b[1;3D"]);
    expect(await sentFor("Alt+ArrowRight")).toEqual(["\x1b[1;3C"]);
    expect(await sentFor("Meta+Backspace")).toEqual(["\x15"]);
    expect(await sentFor("Alt+Backspace")).toEqual(["\x1b\x7f"]);
    expect(await sentFor("Alt+Delete")).toEqual(["\x1bd"]);
    expect(await sentFor("Backspace")).toEqual(["\x7f"]);
  });

  /**
   * Scenario: with the webview reporting Windows, and then Linux, press that
   * platform's line-editing shortcuts in the writable agent's terminal: Home,
   * End, Ctrl+Left/Right, Ctrl+Backspace and Ctrl+Delete. Each reaches the
   * agent as bytes every supported agent's input box acts on (issue #1422).
   */
  for (const platform of ["Win32", "Linux x86_64"] as const) {
    test(`sends ${platform}'s editing shortcuts as the agents' line editors expect`, async ({ page }) => {
      await reportPlatform(page, platform);
      const sentFor = await openWritableTerminal(page);

      expect(await sentFor("Home")).toEqual(["\x1b[H"]);
      expect(await sentFor("End")).toEqual(["\x1b[F"]);
      expect(await sentFor("Control+ArrowLeft")).toEqual(["\x1b[1;5D"]);
      expect(await sentFor("Control+ArrowRight")).toEqual(["\x1b[1;5C"]);
      expect(await sentFor("Control+Backspace")).toEqual(["\x17"]);
      expect(await sentFor("Control+Delete")).toEqual(["\x1bd"]);
      expect(await sentFor("Backspace")).toEqual(["\x7f"]);
    });
  }

  /**
   * Scenario: with the webview reporting macOS, then Windows, then Linux,
   * press every editing shortcut in the table the TUI uses in the writable
   * agent's terminal — another platform's included, such as Ctrl+Backspace
   * on a Mac or Alt+Delete on Linux. Each reaches the agent as exactly the
   * bytes the TUI sends for it (issue #1422).
   */
  for (const platform of ["MacIntel", "Win32", "Linux x86_64"] as const) {
    test(`sends the TUI's editing shortcuts unchanged on ${platform}`, async ({ page }) => {
      await reportPlatform(page, platform);
      const sentFor = await openWritableTerminal(page);
      for (const row of [...sharedShortcuts.translated, ...sharedShortcuts.standard]) {
        expect(await sentFor(chordFor(row)), `${chordFor(row)} (${row.action})`).toEqual([row.bytes]);
      }
    });
  }

  // The application cursor mode keys are split over two tests of about 30
  // keys each. As one test of about 60 keys it took 3.5 s alone on GitHub's
  // 3-CPU macOS runner, but 16-23 s of its 30 s with the 4 workers `CI` starts
  // there, and twice ran out of them in one run; the halves took 12-20 s each
  // (issue #2277).
  const ordinary = [...sharedShortcuts.translated, ...sharedShortcuts.standard];
  const overridden = (row: SharedShortcut) =>
    sharedShortcuts.application_cursor.some((other) => chordFor(other) === chordFor(row));

  /**
   * Scenario: with the webview reporting macOS, then Windows, then Linux, have
   * the writable agent's program turn on application cursor mode (`ESC[?1h`,
   * as a full-screen editor or pager does) and press every key of the table
   * the TUI uses. The arrows, Home and End reach the agent in that mode's
   * form, every other key unchanged, which is what the TUI sends in the same
   * mode (issue #1477).
   */
  for (const platform of ["MacIntel", "Win32", "Linux x86_64"] as const) {
    test(`follows the program's application cursor mode on ${platform}`, async ({ page }) => {
      await reportPlatform(page, platform);
      const { press, programWrites } = await openWritableTerminalAndOutput(page);
      await programWrites("\x1b[?1h");
      for (const row of [...sharedShortcuts.application_cursor, ...ordinary.filter((row) => !overridden(row))]) {
        expect(await press(chordFor(row)), `${chordFor(row)} in application cursor mode`).toEqual([row.bytes]);
      }
    });
  }

  /**
   * Scenario: with the webview reporting macOS, then Windows, then Linux, have
   * the writable agent's program turn application cursor mode on (`ESC[?1h`)
   * and off again (`ESC[?1l`), then press every key of the table the TUI
   * uses. Each reaches the agent in its ordinary form again (issue #1477).
   */
  for (const platform of ["MacIntel", "Win32", "Linux x86_64"] as const) {
    test(`returns to the ordinary keys after application cursor mode on ${platform}`, async ({ page }) => {
      await reportPlatform(page, platform);
      const { press, programWrites } = await openWritableTerminalAndOutput(page);
      await programWrites("\x1b[?1h");
      expect(await press("ArrowUp"), "ArrowUp in application cursor mode").toEqual(["\x1bOA"]);
      await programWrites("\x1b[?1l");
      for (const row of ordinary) {
        expect(await press(chordFor(row)), `${chordFor(row)} after application cursor mode`).toEqual([row.bytes]);
      }
    });
  }

  /**
   * Scenario: put text on the clipboard, then press the paste shortcut of
   * Windows (Ctrl+V, Ctrl+Shift+V) or Linux (Ctrl+Shift+V) in the writable
   * agent's terminal. Nothing is sent for the key itself and the key is not
   * cancelled, so the webview's own paste goes ahead: on a Linux host, where
   * these keys paste, the clipboard's text reaches the agent, and in
   * particular Windows' Ctrl+V is not sent as ^V (issue #1422). A macOS host
   * does not paste on these keys whatever the page reports, so there nothing
   * reaches the agent (issue #2277).
   */
  for (const [platform, chord] of [
    ["Win32", "Control+v"],
    ["Win32", "Control+Shift+V"],
    ["Linux x86_64", "Control+Shift+V"],
  ] as const) {
    test(`pastes the clipboard with ${chord} on ${platform}`, async ({ page, context, browserName }) => {
      await reportPlatform(page, platform);
      const sentFor = await openWritableTerminal(page);
      await putOnClipboard(page, context, browserName, "dad-paste-1422");
      const cancelled = await recordCancelled(page);
      expect(await sentFor(chord)).toEqual(hostPastesWith(chord) ? ["dad-paste-1422"] : []);
      expect((await cancelled()).at(-1), `${chord}'s own key is not cancelled`).toBe(false);
    });
  }

  /**
   * Scenario: with the webview reporting macOS, put text on the clipboard and
   * press Cmd+V in the writable agent's terminal. Nothing is sent to the agent
   * for the key itself and the key is not cancelled, so the webview's own
   * paste can go ahead. On a macOS host, which pastes on Cmd+V, that paste is
   * the clipboard's text reaching the agent; a Linux host does not paste on
   * Cmd+V, so there nothing reaches it (issue #2277).
   */
  test("leaves macOS's Cmd+V to the webview", async ({ page, context, browserName }) => {
    await reportPlatform(page, "MacIntel");
    const sentFor = await openWritableTerminal(page);
    await putOnClipboard(page, context, browserName, "dad-paste-2277");
    const cancelled = await recordCancelled(page);
    expect(await sentFor("Meta+v")).toEqual(hostPastesWith("Meta+v") ? ["dad-paste-2277"] : []);
    expect(await cancelled()).toEqual([false, false]);
  });

  /**
   * Scenario: press Ctrl+V in the writable agent's terminal with the webview
   * reporting macOS, and then Linux. There Ctrl+V is not the paste shortcut
   * but the agent's own (Claude Code, for one, pastes an image with it), so it
   * reaches the agent as ^V (issue #1422).
   */
  for (const platform of ["MacIntel", "Linux x86_64"] as const) {
    test(`keeps Ctrl+V for the agent on ${platform}`, async ({ page }) => {
      await reportPlatform(page, platform);
      const sentFor = await openWritableTerminal(page);
      expect(await sentFor("Control+v")).toEqual(["\x16"]);
    });
  }
});
