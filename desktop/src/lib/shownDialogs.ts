/**
 * PR #2733 review, round 4 (reviewer M3, auditor P1) — the "Let agents stop
 * the deck?" question a spoken answer is bound to, as it comes and goes. Its
 * presenter publishes the question it shows through a slot made here
 * (`lib/agentPermissions.ts`), and the voice surface hears every change of
 * identity the moment it is published, rather than piecing the history
 * together from samples: a question that came and went, or was replaced,
 * between two of the microphone's status reads is heard all the same.
 *
 * Nothing here says who caused a change. The voice surface treats every change
 * alike (`VoiceControlPanel.tsx`, `SpokenToken`), including one its own
 * previous answer brought about.
 */

/** The kinds of dialog tracked here: only the stop question. */
export type ShownDialogKind = "agentPermission";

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
  /**
   * How many changes of token listeners have been told so far. Two reads that
   * differ had a change told between them, even when the token on screen at
   * both is the same one, gone away (closed, replaced or put away) and back.
   */
  changes(): number;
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
  let changes = 0;
  const tell = () => {
    const token = shown?.token;
    if (token === told) return;
    told = token;
    changes += 1;
    for (const listener of [...listeners]) listener(kind, token);
  };
  return {
    shown: () => shown,
    changes: () => changes,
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
