import type { Locator, Page } from "@playwright/test";

/**
 * Issue #2685 — what the user types right after opening an agent, as the
 * agent's terminal hands it to the app for the agent's PTY.
 *
 * Asserting focus alone would be an adjacent artefact: a focused helper
 * textarea whose xterm has `disableStdin`, or whose `onData` nobody reads,
 * would pass a focus check while the agent receives nothing. So the helpers
 * listen to the pane's own xterm, press the keys with the engine's key events,
 * and return exactly what the terminal handed the app; `paneScreen` then reads
 * the far end. The fixture bridge echoes what `sendTerminalInput` sends back
 * into the target agent's own terminal, so the typed text appearing on the
 * pane's screen proves the app sent it, and sent it to that agent.
 */

interface CapturedTerminal {
  element?: HTMLElement;
  onData(listener: (data: string) => void): { dispose(): void };
  buffer: { active: { length: number; getLine(row: number): { translateToString(trim: boolean): string } | undefined } };
}

type RecordingWindow = Window & { __dadE2eTerminals?: CapturedTerminal[]; __dadE2eTyped?: string[] };

/**
 * Keep every xterm the app builds, before the app loads. Guarded, so a spec
 * that already installs its own copy of this capture (several do, under the
 * same name) keeps working beside it.
 */
export async function captureTerminals(page: Page): Promise<void> {
  await page.addInitScript(() => {
    if ("__dadE2eTerminals" in window) return;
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
 * Run `act` (keys pressed with no click first) and resolve to what the
 * terminal inside `pane` sent the agent meanwhile. Empty when the keyboard was
 * anywhere else.
 */
export async function sentFromPane(page: Page, pane: Locator, act: () => Promise<void>): Promise<string> {
  await pane.evaluate((root) => {
    const recording = window as RecordingWindow;
    const terminal = recording.__dadE2eTerminals?.find((candidate) => candidate.element && root.contains(candidate.element));
    if (!terminal) throw new Error("the pane's xterm was not captured: call captureTerminals before the page loads");
    const typed: string[] = [];
    recording.__dadE2eTyped = typed;
    terminal.onData((data) => typed.push(data));
  });
  await act();
  return page.evaluate(() => ((window as RecordingWindow).__dadE2eTyped ?? []).join(""));
}

/** Type `keys` with no click first: what the terminal inside `pane` sent the agent. */
export function typedIntoPane(page: Page, pane: Locator, keys: string): Promise<string> {
  return sentFromPane(page, pane, () => page.keyboard.type(keys));
}

/** Press one chord with no click first: what the terminal inside `pane` sent the agent. */
export function pressedInPane(page: Page, pane: Locator, chord: string): Promise<string> {
  return sentFromPane(page, pane, () => page.keyboard.press(chord));
}

/**
 * What the terminal inside `pane` shows: every line of its buffer, joined.
 * Poll it (`expect.poll`): the fixture's echo arrives asynchronously.
 */
export function paneScreen(pane: Locator): Promise<string> {
  return pane.evaluate((root) => {
    const terminal = (window as RecordingWindow).__dadE2eTerminals?.find((candidate) => candidate.element && root.contains(candidate.element));
    if (!terminal) throw new Error("the pane's xterm was not captured: call captureTerminals before the page loads");
    const lines: string[] = [];
    for (let row = 0; row < terminal.buffer.active.length; row += 1) lines.push(terminal.buffer.active.getLine(row)?.translateToString(true) ?? "");
    return lines.join("\n");
  });
}
