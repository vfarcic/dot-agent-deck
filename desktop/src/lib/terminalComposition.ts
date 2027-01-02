import type { IDisposable, Terminal } from "@xterm/xterm";

/**
 * Issue #3100 — text an input method is composing is drawn at the agent's
 * prompt, and never moves the terminal's content.
 *
 * xterm draws it at the terminal's own cursor. Claude Code in a Windows pane
 * hides that cursor, which then stays wherever the last draw ended, often the
 * last column, and paints one of its own: one cell in inverse video. So while
 * the terminal's cursor is hidden, the painted one is where the text goes. The
 * TUI applies the same rule (`src/app/painted_cursor.rs`).
 *
 * Text composed near the right edge ran past it, and the browser then scrolled
 * the pane sideways to show the input's caret, whatever the agent. So the text
 * and the input are kept inside the pane.
 */

/** The xterm internals this reads, checked against 6.0.0. Without them composition stays xterm's own. */
interface XtermInternals {
  _core?: {
    coreService?: { isCursorHidden?: boolean };
    _compositionHelper?: { updateCompositionElements?: (dontRecurse?: boolean) => void };
    _renderService?: { dimensions: { css: { cell: { width: number; height: number } } } };
  };
}

interface Cell {
  row: number;
  col: number;
}

/**
 * The cursor an agent painted on the screen: a single character in inverse
 * video with none beside it. The lowest one, because agents keep their prompt
 * under their output.
 */
export function paintedCursor(terminal: Terminal): Cell | undefined {
  const buffer = terminal.buffer.active;
  const reused = buffer.getNullCell();
  for (let row = terminal.rows - 1; row >= 0; row -= 1) {
    const line = buffer.getLine(buffer.baseY + row);
    if (!line) continue;
    let start = 0;
    let characters = 0;
    for (let col = 0; col < terminal.cols; col += 1) {
      const cell = line.getCell(col, reused);
      // The second half of a wide character belongs to the one before it.
      if (cell?.getWidth() === 0) continue;
      if (cell?.isInverse()) {
        if (characters === 0) start = col;
        characters += 1;
      } else {
        if (characters === 1) return { row, col: start };
        characters = 0;
      }
    }
    if (characters === 1) return { row, col: start };
  }
  return undefined;
}

/**
 * Whether a shell has written under the cursor painted at `painted`, as when
 * Claude Code was killed and left its box on the screen: the terminal's cursor
 * is below the box, on an empty row or one whose text starts at the left edge.
 * Claude Code indents its status row by two blanks. The daemon's `shell_row`
 * (`src/doorbell_screen.rs`) has the recordings behind this.
 */
function shellBelow(terminal: Terminal, painted: Cell): boolean {
  const buffer = terminal.buffer.active;
  const { cursorX, cursorY } = buffer;
  // The row under the cursor closes the box, and the next is the status row.
  if (cursorY <= painted.row + 2 || cursorX >= terminal.cols - 1) return false;
  const text = buffer.getLine(buffer.baseY + cursorY)?.translateToString(true) ?? "";
  return text.trim() === "" || text.slice(0, 2).trim() !== "";
}

export function anchorComposition(terminal: Terminal, host: HTMLElement): IDisposable {
  const core = (terminal as unknown as XtermInternals)._core;
  const helper = core?._compositionHelper;
  const xtermUpdate = helper?.updateCompositionElements;
  const textarea = terminal.textarea;
  const view = host.querySelector<HTMLElement>(".composition-view");
  if (!core?._renderService || !helper || !xtermUpdate || !textarea || !view) return { dispose: () => undefined };

  // Kept for one composition on one grid: a frame the agent is halfway through
  // drawing can hold no painted cursor, and the text must not jump away.
  let painted: Cell | undefined;
  const forget = () => {
    painted = undefined;
  };
  const place = () => {
    const buffer = terminal.buffer.active;
    // Scrolled back, the prompt is not on the screen: xterm leaves the text where it was.
    if (buffer.viewportY !== buffer.baseY) return;
    painted = core.coreService?.isCursorHidden ? (paintedCursor(terminal) ?? painted) : undefined;
    if (painted && shellBelow(terminal, painted)) painted = undefined;
    const { width, height } = core._renderService!.dimensions.css.cell;
    const { row, col } = painted ?? { row: buffer.cursorY, col: Math.min(buffer.cursorX, terminal.cols - 1) };
    const room = Math.min(terminal.cols * width, host.clientWidth);
    // Text wider than the pane shows its end, where the typing is.
    view.style.maxWidth = `${room}px`;
    view.style.overflow = "hidden";
    const composed = view.offsetWidth;
    view.scrollLeft = view.scrollWidth;
    const left = `${Math.max(0, Math.min(col * width, room - composed))}px`;
    const top = `${row * height}px`;
    view.style.left = left;
    view.style.top = top;
    textarea.style.left = left;
    textarea.style.top = top;
    // At least a pixel, as xterm keeps it: some input methods break without one.
    textarea.style.width = `${Math.max(composed, 1)}px`;
  };
  // xterm calls this for every change of the text, and for every render while composing.
  const update = (dontRecurse?: boolean) => {
    xtermUpdate.call(helper, dontRecurse);
    if (view.classList.contains("active")) place();
  };
  helper.updateCompositionElements = update;
  textarea.addEventListener("compositionstart", forget);
  const resized = terminal.onResize(forget);
  return {
    dispose: () => {
      textarea.removeEventListener("compositionstart", forget);
      resized.dispose();
      if (helper.updateCompositionElements === update) helper.updateCompositionElements = xtermUpdate;
    },
  };
}
