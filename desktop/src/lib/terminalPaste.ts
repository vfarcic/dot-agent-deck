/**
 * Issue #1964 — the order of a terminal's pastes and keys when the paste
 * text has to be read asynchronously.
 *
 * On macOS in the app a paste reads the operating system's clipboard through
 * the clipboard plugin (`TerminalViewport` has why), which is an IPC round
 * trip. Without this, a key pressed during that trip, Enter above all, would
 * reach the agent before the text it was meant to follow: the user pastes a
 * prompt, presses Enter, and the agent submits the line without it. So:
 *
 * - each paste starts its read when the paste happens, so it gets the
 *   clipboard of that moment, not of whenever an earlier read finished;
 * - pastes are delivered in the order they were made;
 * - input that arrives while a paste is pending waits behind it, and keeps its
 *   own order relative to every paste around it;
 * - a read is bounded by `timeoutMs`: one that has not finished by then pastes
 *   nothing, even if it finishes later, and lets what waits behind it go;
 * - a read that fails, or finds no text, pastes nothing.
 *
 * With nothing pending, input goes straight through, so typing is never
 * delayed by this outside a paste. Input that `paste` itself produces
 * (xterm's `terminal.paste` emits the bracketed text through the same
 * `onData` the keys use) also goes straight through, since it IS the paste
 * being delivered in its turn.
 */
export interface PasteQueueOptions {
  /** Read the clipboard's text now. */
  read: () => Promise<string>;
  /** Deliver the pasted text (xterm's `terminal.paste`). */
  paste: (text: string) => void;
  /** Deliver input that is not a paste. */
  forward: (data: string) => void;
  /** How long a read may take before its paste is dropped. */
  timeoutMs: number;
  /** Told about a read that failed or ran out of time. */
  onReadFailed?: (cause: unknown) => void;
}

export interface PasteQueue {
  /** A paste happened: read the clipboard now, deliver it in turn. */
  paste: () => void;
  /** Input to deliver: at once with nothing pending, otherwise in turn. */
  input: (data: string) => void;
  /** Stop delivering anything still waiting. */
  dispose: () => void;
}

/** How long a terminal paste waits for the clipboard plugin's read. */
export const PASTE_READ_TIMEOUT_MS = 2_000;

export function createPasteQueue(options: PasteQueueOptions): PasteQueue {
  let tail: Promise<void> = Promise.resolve();
  let waiting = 0;
  let disposed = false;
  let delivering = false;

  const enqueue = (step: () => Promise<void> | void) => {
    waiting += 1;
    tail = tail
      .then(() => (disposed ? undefined : step()))
      // A step that throws must not stop the ones behind it.
      .catch(() => undefined)
      .finally(() => {
        waiting -= 1;
      });
  };

  const bounded = (read: Promise<string>): Promise<string> =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`the clipboard read took over ${options.timeoutMs} ms`)), options.timeoutMs);
      read.then(
        (text) => {
          clearTimeout(timer);
          resolve(text);
        },
        (cause: unknown) => {
          clearTimeout(timer);
          reject(cause);
        },
      );
    });

  return {
    paste() {
      // Started now, not when the step runs: this paste's clipboard is the
      // one of this moment.
      let read: Promise<string>;
      try {
        read = bounded(options.read());
      } catch (cause) {
        read = Promise.reject(cause);
      }
      // Settled here as well, so a read that fails while an earlier step is
      // still waiting is never an unhandled rejection.
      const outcome = read.then(
        (text) => ({ text }),
        (cause: unknown) => ({ cause }),
      );
      enqueue(async () => {
        const result = await outcome;
        if (disposed) return;
        if ("cause" in result) options.onReadFailed?.(result.cause);
        else if (result.text) {
          delivering = true;
          try {
            options.paste(result.text);
          } finally {
            delivering = false;
          }
        }
      });
    },
    input(data) {
      if (waiting === 0 || delivering) options.forward(data);
      else enqueue(() => options.forward(data));
    },
    dispose() {
      disposed = true;
    },
  };
}
