/**
 * PRD #2829 — the right button in a terminal is the app's, not the agent's.
 *
 * A right click in a terminal opens a menu with Copy and Paste. xterm.js also
 * reports the button to an agent that takes the mouse, and some agents paste
 * the clipboard when they hear of it: Codex on Windows and Linux, Claude Code
 * in full screen (seen on Linux), Pi in full screen on Windows. The click alone
 * then filled the agent's input, and Paste in the menu added the text a second
 * time. They read the clipboard of the machine they run on, which for a deck on
 * another machine is not the user's.
 *
 * So no agent hears of the right button: not its press, its release, nor a
 * movement with it held. Every platform and every agent is treated alike,
 * because the menu opens everywhere.
 */

/**
 * Whether xterm.js would report `event` as the right button's. A movement is
 * reported for one button only, the left before the middle before the right.
 */
function isRightButton(event: MouseEvent): boolean {
  return event.type === "mousemove" ? (event.buttons & 7) === 2 : event.button === 2;
}

const TYPES = ["mousedown", "mousemove", "mouseup"] as const;

/**
 * Keep xterm.js from reporting the right button to its program, in every
 * terminal of `target`. Returns how to undo it.
 *
 * xterm.js 6 takes an event's kind from `overrideType` when that is set, and
 * reports no kind it does not know (`sendEvent` in `CoreBrowserTerminal.ts`).
 * Setting it leaves the rest of the event's handling as it was: the focus, the
 * selection, the menu, and the listeners xterm.js adds at a press and removes
 * at the release. Stopping the event instead would take those away too. This
 * listens on the window, before the document, where xterm.js listens for
 * movements and releases.
 */
export function withholdRightButton(target: Window = window): () => void {
  const mark = (event: MouseEvent) => {
    if (isRightButton(event)) Object.assign(event, { overrideType: "withheld" });
  };
  for (const type of TYPES) target.addEventListener(type, mark, true);
  return () => { for (const type of TYPES) target.removeEventListener(type, mark, true); };
}
