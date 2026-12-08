/**
 * PR #2733 review, round 4 (reviewer M3, auditor P1 and P3) — the dialogs a
 * spoken answer is bound to, as they come and go: the project commands review
 * (`lib/projectTrust.ts`), the "Let agents stop the deck?" question
 * (`lib/agentPermissions.ts`) and Interrupted work (`lib/interruptedWork.ts`).
 * Each publishes the one it shows through a slot made here, and the voice
 * surface hears every change of identity the moment it is published, rather
 * than piecing the history together from samples. A dialog that came and went,
 * or was replaced, between two of the microphone's status reads is heard all
 * the same.
 *
 * It also says which of those changes the voice surface caused itself
 * ({@link collectOwnWork}): a dialog that changes because the user's own
 * command changed it (answering one deck's question brings up the next deck's,
 * "show details" opens another view) is the result of that command, not a
 * change behind the user's back.
 */

export type ShownDialogKind = "trustReview" | "agentPermission" | "interrupted";

/** Told the identity of a kind of dialog each time it changes: its new token, or `undefined` with none shown. */
export type ShownDialogListener = (kind: ShownDialogKind, token: string | undefined) => void;

const listeners = new Set<ShownDialogListener>();

/** Hear every change of a shown dialog's identity from now on; answers the unsubscribe. */
export function onShownDialogChange(listener: ShownDialogListener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** The one dialog of a kind that is on screen, as its presenter publishes it. */
export interface ShownDialogSlot<T extends { token: string }> {
  /** What is published now, or `undefined` with nothing shown. */
  shown(): T | undefined;
  /** Publish what is on screen; answers the unpublish, which only takes back its own. */
  publish(value: T): () => void;
}

/**
 * A slot for one kind of dialog. Listeners are told each change of TOKEN, not
 * each publish: a presenter that republishes the same dialog (a layout
 * effect's cleanup and re-run, when one of its other inputs changed) changes
 * nothing anyone could have answered, so it is not a change. That is why an
 * unpublish is told a microtask later: a republish in the same commit takes
 * its place first, and then nothing is told; a different dialog published in
 * its place is told at once, as one change from the old to the new.
 */
export function shownDialogSlot<T extends { token: string }>(kind: ShownDialogKind): ShownDialogSlot<T> {
  let shown: T | undefined;
  /* The token listeners were last told. */
  let told: string | undefined;
  const tell = () => {
    const token = shown?.token;
    if (token === told) return;
    told = token;
    for (const listener of [...listeners]) listener(kind, token);
  };
  return {
    shown: () => shown,
    publish(value: T) {
      shown = value;
      tell();
      return () => {
        if (shown !== value) return;
        shown = undefined;
        queueMicrotask(tell);
      };
    },
  };
}

/* The work a voice dispatch running right now has started, or `undefined` outside one. */
let collecting: Promise<void>[] | undefined;

/**
 * Run `run` as the voice surface's own action, and collect the work it starts
 * that changes a dialog later ({@link ownWorkTicket}): an approval on its way
 * to the deck, an answer being saved, a page of reports being fetched.
 * `settled` resolves once all of it has finished. Nested calls add their work
 * to the outer one's as well.
 */
export function collectOwnWork<T>(run: () => T): { value: T; settled: Promise<void> } {
  const outer = collecting;
  const mine: Promise<void>[] = [];
  collecting = mine;
  let value: T;
  try {
    value = run();
  } finally {
    collecting = outer;
  }
  outer?.push(...mine);
  return { value, settled: Promise.all(mine).then(() => undefined) };
}

/**
 * Called, synchronously, by code that starts asynchronous work which will
 * change a dialog when it finishes: inside {@link collectOwnWork}, that work is
 * the voice command's own, and the call answers the function to run once the
 * work has finished and its state updates have been made (call it after
 * them, on every path). Outside one, it answers a function that does nothing:
 * the same work started by a click or a key is not voice's.
 */
export function ownWorkTicket(): () => void {
  if (!collecting) return () => {};
  let finish: () => void = () => {};
  collecting.push(new Promise<void>((resolve) => { finish = resolve; }));
  return finish;
}
