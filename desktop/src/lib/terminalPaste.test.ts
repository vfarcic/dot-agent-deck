import { afterEach, describe, expect, it, vi } from "vitest";
import { createPasteQueue } from "./terminalPaste";

/** A clipboard read the test finishes, or fails, when it chooses. */
function deferredReads() {
  const reads: { resolve: (text: string) => void; reject: (cause: unknown) => void }[] = [];
  const read = vi.fn(
    () =>
      new Promise<string>((resolve, reject) => {
        reads.push({ resolve, reject });
      }),
  );
  return { read, reads };
}

function queueWith(read: () => Promise<string>, timeoutMs = 2_000) {
  const delivered: string[] = [];
  const failures: unknown[] = [];
  const queue = createPasteQueue({
    read,
    paste: (text) => delivered.push(`paste:${text}`),
    forward: (data) => delivered.push(data),
    timeoutMs,
    onReadFailed: (cause) => failures.push(cause),
  });
  return { queue, delivered, failures };
}

const settle = async () => {
  // Enough microtask turns for every step behind a settled read (works under fake timers).
  for (let i = 0; i < 100; i += 1) await Promise.resolve();
};

describe("createPasteQueue (issue 1964)", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("sends input straight through when no paste is pending", () => {
    const { read } = deferredReads();
    const { queue, delivered } = queueWith(read);
    queue.input("a");
    queue.input("\r");
    expect(delivered).toEqual(["a", "\r"]);
    expect(read).not.toHaveBeenCalled();
  });

  it("keeps Enter pressed during a paste's read behind the pasted text", async () => {
    const { read, reads } = deferredReads();
    const { queue, delivered } = queueWith(read);
    queue.paste();
    queue.input("\r");
    await settle();
    expect(delivered).toEqual([]);

    reads[0].resolve("cargo test");
    await settle();
    expect(delivered).toEqual(["paste:cargo test", "\r"]);
    // Nothing pending any more, so typing is direct again.
    queue.input("x");
    expect(delivered).toEqual(["paste:cargo test", "\r", "x"]);
  });

  it("reads each paste's clipboard when the paste happens, and delivers in order", async () => {
    const { read, reads } = deferredReads();
    const { queue, delivered } = queueWith(read);
    queue.paste();
    queue.input(" ");
    queue.paste();
    // Both reads started at once, each at its own paste.
    expect(read).toHaveBeenCalledTimes(2);

    reads[1].resolve("second");
    await settle();
    expect(delivered).toEqual([]);
    reads[0].resolve("first");
    await settle();
    expect(delivered).toEqual(["paste:first", " ", "paste:second"]);
  });

  it("delivers the paste's own output at once while it is being pasted", async () => {
    const delivered: string[] = [];
    let queue: ReturnType<typeof createPasteQueue> | undefined;
    const reads: ((text: string) => void)[] = [];
    queue = createPasteQueue({
      read: () => new Promise<string>((resolve) => reads.push(resolve)),
      // xterm's `terminal.paste` emits through the same input the keys use.
      paste: (text) => queue?.input(`[${text}]`),
      forward: (data) => delivered.push(data),
      timeoutMs: 2_000,
    });
    queue.paste();
    queue.input("\r");
    reads[0]("hello");
    await settle();
    expect(delivered).toEqual(["[hello]", "\r"]);
  });

  it("drops a read that never finishes and lets what waits behind it go", async () => {
    vi.useFakeTimers();
    const { read, reads } = deferredReads();
    const { queue, delivered, failures } = queueWith(read, 2_000);
    queue.paste();
    queue.input("\r");
    queue.paste();
    await settle();
    reads[1].resolve("later");
    await settle();
    expect(delivered).toEqual([]);

    await vi.advanceTimersByTimeAsync(2_000);
    expect(delivered).toEqual(["\r", "paste:later"]);
    expect(failures).toHaveLength(1);

    // The stuck read finishing late pastes nothing.
    reads[0].resolve("too late");
    await settle();
    expect(delivered).toEqual(["\r", "paste:later"]);
  });

  it("pastes nothing for a read that fails or finds no text", async () => {
    const { read, reads } = deferredReads();
    const { queue, delivered, failures } = queueWith(read);
    queue.paste();
    queue.paste();
    queue.input("k");
    reads[0].reject(new Error("no text on the clipboard"));
    reads[1].resolve("");
    await settle();
    expect(delivered).toEqual(["k"]);
    expect(failures).toHaveLength(1);
  });

  it("delivers nothing still waiting once disposed", async () => {
    const { read, reads } = deferredReads();
    const { queue, delivered } = queueWith(read);
    queue.paste();
    queue.input("\r");
    queue.dispose();
    reads[0].resolve("text");
    await settle();
    expect(delivered).toEqual([]);
  });
});
