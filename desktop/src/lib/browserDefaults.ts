/**
 * PRD #2829 — the window is an app, not a browser page.
 *
 * A webview brings a browser's own behaviour with it: on Windows F5 and Ctrl+R
 * reload the page, which drops every open terminal's view, Ctrl+P prints it and
 * Ctrl+F searches it, and on every platform a right click offers Back, Reload
 * or Save as. None of it belongs to DOT Deck, so it is turned off here. The
 * app's own keys and an agent's keys are untouched: this listens last, after
 * every handler of the app and of the terminal, and only cancels what the
 * webview would do next.
 *
 * The page an agent designed for the Brief tab is a document of its own, whose
 * events do not come here. On Windows `browserAcceleratorKeys` in
 * `tauri.conf.json` turns the same keys off for a page in this window, and
 * `agent-page/src/windows.rs` for a page with scripts, which has its own webview.
 */

import { keyPlatform, type KeyPlatform } from "./terminalKeys";

/** What this reads of a `KeyboardEvent`. */
interface BrowserKey {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
}

/** Whether `event` is a webview's own reload, print or find key: F5, F3 and F7 (caret browsing) with any modifier, and R, P, F or G with Ctrl or Cmd. */
export function isBrowserKey(event: BrowserKey): boolean {
  if (/^F(?:3|5|7)$/.test(event.key)) return true;
  // AltGr reports Ctrl and Alt together and types a character.
  return (event.ctrlKey || event.metaKey) && !event.altKey && /^[rpfg]$/i.test(event.key);
}

/** The inputs a person types text into, which have an editing menu. */
const TEXT_INPUT = "input:not([type]), input[type=text], input[type=search], input[type=url], input[type=email], input[type=password], input[type=tel], input[type=number], textarea, [contenteditable]:not([contenteditable=false])";

/**
 * Whether a right click at `target` keeps the webview's menu. A text field
 * does, for Cut, Copy and Paste. So does an agent's terminal: xterm puts its
 * own text field under the pointer on a right click, with the selection in it,
 * so that the menu is the editing one there too. On Windows it is under the
 * pointer before the menu opens (`TerminalViewport`): with anything else there
 * the menu would be the one of a picture, "Save image as", and the terminal
 * opens a menu of the app's instead.
 */
export function keepsMenu(target: EventTarget | null, platform: KeyPlatform = keyPlatform()): boolean {
  return target instanceof Element && target.closest(platform === "windows" ? TEXT_INPUT : `${TEXT_INPUT}, .terminal-host`) !== null;
}

/** Turn the webview's browser behaviour off in `target`. Returns how to undo it. */
export function blockBrowserDefaults(target: Window = window): () => void {
  const onKey = (event: KeyboardEvent) => { if (isBrowserKey(event)) event.preventDefault(); };
  const onMenu = (event: MouseEvent) => { if (!keepsMenu(event.target)) event.preventDefault(); };
  target.addEventListener("keydown", onKey);
  target.addEventListener("contextmenu", onMenu);
  return () => {
    target.removeEventListener("keydown", onKey);
    target.removeEventListener("contextmenu", onMenu);
  };
}
