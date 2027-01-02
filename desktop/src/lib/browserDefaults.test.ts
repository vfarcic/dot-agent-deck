import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { blockBrowserDefaults } from "./browserDefaults";

let undo: () => void;
beforeEach(() => {
  document.body.innerHTML = '<main><p id="text">Dashboard</p><input id="name"><input id="box" type="checkbox"><textarea id="prompt"></textarea><div class="terminal-host"><canvas id="screen"></canvas><textarea id="keys"></textarea></div></main>';
  undo = blockBrowserDefaults();
});
afterEach(() => { undo(); document.body.innerHTML = ""; vi.restoreAllMocks(); });

/** Whether the webview would still do its own thing for `event` at `id`. */
function left(id: string, event: Event): boolean {
  return document.getElementById(id)!.dispatchEvent(event);
}
const key = (init: KeyboardEventInit) => new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });

describe("the webview's browser behaviour", () => {
  /** Scenario: F5, Ctrl+R, Ctrl+P, Ctrl+F and their Cmd forms are pressed on the dashboard and in a field: the webview does nothing with them, whatever the caps lock. */
  it("does not reload, print or find", () => {
    for (const id of ["text", "name"]) {
      for (const init of [{ key: "F5" }, { key: "F5", ctrlKey: true }, { key: "F3" }, { key: "r", ctrlKey: true }, { key: "R", ctrlKey: true, shiftKey: true }, { key: "p", ctrlKey: true }, { key: "f", ctrlKey: true }, { key: "r", metaKey: true }, { key: "p", metaKey: true }, { key: "f", metaKey: true }]) {
        expect(left(id, key(init)), JSON.stringify(init)).toBe(false);
      }
    }
  });

  /** Scenario: typing, editing keys and AltGr characters are left alone. */
  it("leaves typing and editing keys alone", () => {
    for (const init of [{ key: "r" }, { key: "P", shiftKey: true }, { key: "c", ctrlKey: true }, { key: "v", ctrlKey: true }, { key: "a", metaKey: true }, { key: "f", ctrlKey: true, altKey: true }, { key: "F2" }]) {
      expect(left("name", key(init)), JSON.stringify(init)).toBe(true);
    }
  });

  /** Scenario: a key the app or the terminal handles reaches it before this does anything. */
  it("lets the app's own handler see the key", () => {
    const seen = vi.fn();
    document.getElementById("text")!.addEventListener("keydown", (event) => seen(event.defaultPrevented));
    left("text", key({ key: "r", ctrlKey: true }));
    expect(seen).toHaveBeenCalledWith(false);
  });

  /** Scenario: a right click on the page or a checkbox opens no menu; a text field and an agent's terminal keep the editing one. */
  it("keeps only the editing menu", () => {
    const menu = () => new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    expect(left("text", menu())).toBe(false);
    expect(left("box", menu())).toBe(false);
    expect(left("name", menu())).toBe(true);
    expect(left("prompt", menu())).toBe(true);
    expect(left("screen", menu())).toBe(true);
  });

  /** Scenario (PRD #2829): on Windows a right click lands on the picture a terminal is drawn on: no menu opens, because it would be a picture's, with "Save image as". On the terminal's text field, which a press puts under the pointer, the editing menu opens. */
  it("offers no picture's menu in a terminal on Windows", () => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    const menu = () => new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    expect(left("screen", menu())).toBe(false);
    expect(left("keys", menu())).toBe(true);
    expect(left("name", menu())).toBe(true);
  });
});
