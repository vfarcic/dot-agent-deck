/**
 * PR #2733 review, round 4 (reviewer M3, auditor P1), widened by issue #2740 —
 * the dialogs a spoken answer is bound to, as they come and go: the "Let
 * agents stop the deck?" question (`lib/agentPermissions.ts`), the project
 * commands review (`lib/projectTrust.ts`) and the Interrupted work dialog
 * (`lib/interruptedWork.ts`). Each presenter publishes the dialog it shows
 * through a slot made here, and the voice surface hears every change of
 * identity the moment it is published, rather than piecing the history
 * together from samples: a dialog that came and went, or was replaced, between
 * two of the microphone's status reads is heard all the same.
 *
 * Nothing here says who caused a change. The voice surface decides that from
 * its own record of the operations it dispatched (`VoiceControlPanel.tsx`,
 * `OwnDialogChange`).
 */

/** The kinds of dialog tracked here. */
export type ShownDialogKind = "agentPermission" | "trustReview" | "interrupted";

/** One change of a kind of dialog's identity, as listeners are told it. */
export interface ShownDialogChange {
  kind: ShownDialogKind;
  /** The token shown now, or `undefined` with none. */
  token: string | undefined;
  /** The token listeners were told before this change, or `undefined` with none. */
  previous: string | undefined;
  /**
   * Whether the token before and after belong to one dialog (`dialog` below):
   * the same opening of it, with what it shows moved on (a view, a selection
   * or a re-listed set of items). False when either side is none.
   */
  sameDialog: boolean;
}

/** Told each change of a kind of dialog's identity. */
export type ShownDialogListener = (change: ShownDialogChange) => void;

const listeners = new Set<ShownDialogListener>();

/** Hear every change of a shown dialog's identity from now on; answers the unsubscribe. */
export function onShownDialogChange(listener: ShownDialogListener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** The one dialog of a kind that is on screen, as its presenter publishes it. */
export interface ShownDialogSlot<T extends { token: string; dialog?: string }> {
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
 *
 * A published value's `dialog` names the opening it belongs to; without one,
 * each token is a dialog of its own.
 */
export function shownDialogSlot<T extends { token: string; dialog?: string }>(kind: ShownDialogKind): ShownDialogSlot<T> {
  let shown: T | undefined;
  /* The token and dialog listeners were last told. */
  let told: string | undefined;
  let toldDialog: string | undefined;
  let changes = 0;
  const tell = () => {
    const token = shown?.token;
    if (token === told) return;
    const dialog = shown === undefined ? undefined : shown.dialog ?? shown.token;
    const change: ShownDialogChange = { kind, token, previous: told, sameDialog: dialog !== undefined && toldDialog !== undefined && dialog === toldDialog };
    told = token;
    toldDialog = dialog;
    changes += 1;
    for (const listener of [...listeners]) listener(change);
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
