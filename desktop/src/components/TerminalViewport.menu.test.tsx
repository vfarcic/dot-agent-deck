import { fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

/*
 * Issue #3115 — the menu of a right click in an agent's terminal on Windows.
 * The REAL xterm.js runs here, as in `TerminalViewport.clipboard.test.tsx`,
 * with the app's own suppression of the webview's menu installed. What the
 * webview does with an event the app leaves alone is not run here.
 */
vi.mock("@xterm/addon-webgl", () => ({
  WebglAddon: class {
    onContextLoss(): void {}
    dispose(): void {}
  } as unknown as typeof import("@xterm/addon-webgl").WebglAddon,
}));
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    activate(): void {}
    fit(): void {}
    dispose(): void {}
  } as unknown as typeof import("@xterm/addon-fit").FitAddon,
}));
const { writeClipboardText, readClipboardText, newMenu, popup, close } = vi.hoisted(() => {
  const popup = vi.fn(async (_at?: unknown) => undefined);
  const close = vi.fn(async () => undefined);
  return {
    writeClipboardText: vi.fn(async (_text: string) => undefined),
    readClipboardText: vi.fn(async (): Promise<string> => "pasted"),
    popup,
    close,
    newMenu: vi.fn(async (_options: { items: { text: string; enabled: boolean; action: () => void }[] }) => ({ popup, close })),
  };
});
vi.mock("../lib/clipboard", () => ({ writeClipboardText, readClipboardText }));
vi.mock("@tauri-apps/api/menu", () => ({ Menu: { new: newMenu } }));

import { blockBrowserDefaults } from "../lib/browserDefaults";
import { getTerminal } from "../lib/terminalRegistry";
import { TerminalViewport } from "./TerminalViewport";

beforeAll(() => {
  window.matchMedia ??= ((media: string) => ({ matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
});

let undo: () => void;
beforeEach(() => {
  window.__TAURI_INTERNALS__ = {} as typeof window.__TAURI_INTERNALS__;
  undo = blockBrowserDefaults();
});
afterEach(() => {
  undo();
  delete window.__TAURI_INTERNALS__;
  vi.clearAllMocks();
  vi.restoreAllMocks();
});

function open(platform: string, readOnly = false) {
  vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
  const sent: string[] = [];
  const view = render(<TerminalViewport agentId="agent-1" deckId="deck-1" label="planner" transcript="hello world" terminalFeed={{ get: () => undefined, subscribe: () => () => undefined }} readOnly={readOnly} onInput={(data) => sent.push(data)} onResize={() => {}} />);
  const terminal = getTerminal("deck-1", "agent-1", undefined)!;
  /** Where the pointer is: the screen the terminal's picture is drawn on. */
  const picture = view.container.querySelector<HTMLElement>(".xterm-screen")!;
  const field = view.container.querySelector<HTMLElement>(".xterm-helper-textarea")!;
  return { sent, terminal, picture, field };
}
/** A right click whose menu is asked for on `target`. Whether the webview was left to open its own. */
function rightClick(picture: HTMLElement, target: HTMLElement): boolean {
  fireEvent.mouseDown(picture, { button: 2 });
  return fireEvent.contextMenu(target, { button: 2 });
}
const items = () => newMenu.mock.calls[0][0].items;

describe("the menu of a right click in a terminal on Windows (issue #3115)", () => {
  /** Scenario: select text, press the right button, and have the menu asked for on the terminal's picture right away, not on its text field. The webview opens no menu, which would be a picture's; the app opens one Copy and Paste menu. Copy puts the selection on the clipboard and Paste sends the clipboard to the agent. */
  it("opens Copy and Paste when the menu is asked for on the picture", async () => {
    const { sent, terminal, picture } = open("Win32");
    await new Promise<void>((resolve) => terminal.write("", resolve));
    terminal.selectAll();
    const selected = terminal.getSelection();
    expect(selected).toContain("hello world");
    expect(rightClick(picture, picture)).toBe(false);
    await waitFor(() => expect(popup).toHaveBeenCalledOnce());
    expect(items().map(({ text, enabled }) => [text, enabled])).toEqual([["Copy", true], ["Paste", true]]);
    items()[0].action();
    await waitFor(() => expect(writeClipboardText).toHaveBeenCalledWith(selected));
    items()[1].action();
    await waitFor(() => expect(sent.join("")).toContain("pasted"));
  });

  /** Scenario: the agent in the terminal takes the mouse, as Claude Code does. The same click opens the same menu there. */
  it("opens the menu where the agent takes the mouse", async () => {
    const { terminal, picture } = open("Win32");
    await new Promise<void>((resolve) => terminal.write("\u001b[?1000h\u001b[?1002h\u001b[?1006h", resolve));
    expect(terminal.modes.mouseTrackingMode).not.toBe("none");
    expect(rightClick(picture, picture)).toBe(false);
    await waitFor(() => expect(popup).toHaveBeenCalledOnce());
    expect(items().map(({ text }) => text)).toEqual(["Copy", "Paste"]);
  });

  /** Scenario: the same click, with the menu asked for on the text field. The webview opens its editing menu and the app opens none, so there is never a second one. */
  it("leaves the webview's editing menu alone", async () => {
    const { picture, field } = open("Win32");
    expect(rightClick(picture, field)).toBe(true);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(newMenu).not.toHaveBeenCalled();
  });

  /** Scenario: a right click on the picture of a read-only terminal with nothing selected: the menu opens with Copy and Paste both off. */
  it("offers nothing that cannot be done", async () => {
    const { picture } = open("Win32", true);
    expect(rightClick(picture, picture)).toBe(false);
    await waitFor(() => expect(popup).toHaveBeenCalledOnce());
    expect(items().map(({ enabled }) => enabled)).toEqual([false, false]);
  });

  /** Scenario: click at a place of the window while the webview reports a pixel ratio of 1.5. The menu is asked for at that place times the ratio, not where the pointer is by the time it opens. The ratio is given here: that WebView2's holds the display's scaling and the app's zoom is not measured. */
  it("opens at the click, converted with the webview's pixel ratio", async () => {
    const ratio = window.devicePixelRatio;
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 1.5 });
    try {
      const { picture } = open("Win32");
      fireEvent.mouseDown(picture, { button: 2, clientX: 301, clientY: 200 });
      fireEvent.contextMenu(picture, { button: 2, clientX: 301, clientY: 200 });
      await waitFor(() => expect(popup).toHaveBeenCalledOnce());
      expect(popup).toHaveBeenCalledWith(expect.objectContaining({ type: "Physical", x: 452, y: 300 }));
    } finally {
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: ratio });
    }
  });

  /** Scenario: on Linux and macOS a right click on the picture is the webview's own, as before. */
  it.each(["Linux x86_64", "MacIntel"])("opens no menu of the app's on %s", async (platform) => {
    const { picture } = open(platform);
    expect(rightClick(picture, picture)).toBe(true);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(newMenu).not.toHaveBeenCalled();
  });
});
