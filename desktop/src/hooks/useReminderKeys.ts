import { useCallback, useEffect, useRef, useState, type RefObject } from "react";

import { pressStarts, type Click } from "../lib/pressStarts";
import { overlayAbove } from "./useInertBackground";

/**
 * PRD #211 — the keyboard of a reminder that opens on its own: the
 * Antigravity notice and the star reminder (PRD #2174). While the dialog is
 * open it owns the keyboard: keys reach neither the page behind it nor the
 * app's window shortcuts (with the exceptions below), and a key makes one of
 * its `keys` choices only once the dialog has been on screen for `armMs` with
 * no key and no click: each one it holds back starts the wait again, so
 * someone still typing or clicking when it opens, however long they go on,
 * answers nothing until they pause (PRD #1886 audit A3, the TUI's rule).
 *
 * **One capture-phase listener on `window`, registered when the dialog
 * mounts.** The app's window shortcuts (`?`, the digits, `Ctrl+K`, `Escape`'s
 * blanket dismissal) listen there in the bubble phase, so a handler on the
 * dialog's own element reached them only when focus was inside the dialog
 * and the key was one of its choices; with focus on `<body>` (a click on the
 * backdrop) none of it applied. Stopping each key at the window's capture
 * phase covers both, and the 400 ms before the keys arm as well. What it does
 * not stop are the window capture listeners registered before it, such as
 * the zoom keys (`useZoom`), which change the app's scale rather than act
 * behind the dialog.
 *
 * Stopping propagation leaves each key's default action alone, so `Tab` still
 * moves focus among the dialog's buttons (the background is inert), and
 * `Enter` or `Space` on a focused button still presses it — once the keys are
 * armed. Before that, and for a held key's repeats, those two are
 * default-prevented, and {@link ReminderKeys.pressed} refuses the click a
 * keyboard activation makes.
 *
 * A pointer waits too ({@link freshPress}): one of these dialogs can be drawn
 * under it, as when the first click of a double click closes the prompt
 * before it, and that click must not choose. The buttons say they are
 * unavailable meanwhile ({@link ReminderKeys.button}). A press that began
 * before the dialog was armed and is let go after it chooses nothing either
 * ({@link pressStarts}).
 *
 * Left alone: every key while another overlay is drawn over the dialog,
 * which owns them then.
 */
export type ReminderKeys = {
  /** Whether the dialog takes an answer yet. */
  ready: boolean;
  /** Whether a button's `click` may choose: {@link freshPress}, once armed, from a press begun since. One made before that starts the wait again. */
  pressed: (event: Click) => boolean;
  /** Props for each of the dialog's buttons: {@link unavailableUntil} it is armed. */
  button: { "aria-disabled"?: true };
  /**
   * Take the keys back to unarmed and start the wait again, as when the
   * dialog opened (PR #2733 audit P2: a dialog whose question was not all in
   * view arms afresh once it is, as the TUI's prompt does after its "enlarge
   * the terminal" notice).
   */
  rearm: () => void;
};

/**
 * Whether a click on a button of a dialog that opened by itself is meant for
 * it: the dialog is `armed` (it has been on screen a moment), and the click is
 * not a later one of a double click. Both, because either alone can miss: a
 * slow double click outlasts the wait, and `detail` depends on the engine
 * going on counting when the element under the pointer is a new one.
 */
export function freshPress(armed: boolean, event: { detail: number }): boolean {
  return armed && event.detail <= 1;
}

/**
 * Props that say a button is unavailable until `armed`. `aria-disabled` rather
 * than `disabled`, so a keyboard user can reach the button meanwhile and keeps
 * focus on it when it becomes available.
 */
export function unavailableUntil(armed: boolean): { "aria-disabled"?: true } {
  return armed ? {} : { "aria-disabled": true };
}

export function useReminderKeys<C>(ref: RefObject<HTMLElement | null>, keys: Readonly<Record<string, C>>, armMs: number, onChoose: (choice: C) => void): ReminderKeys {
  const [ready, setReady] = useState(false);
  const armed = useRef(false);
  /* Which arming this is: a press from before a `rearm` is not one of this one. */
  const arming = useRef(0);
  const [presses] = useState(() => pressStarts(() => (armed.current ? arming.current : undefined)));
  const choose = useRef(onChoose);
  choose.current = onChoose;
  /* Starts, or restarts, the wait before the keys arm. */
  const startWait = useRef<() => void>(() => undefined);

  useEffect(() => {
    let timer: number | undefined;
    startWait.current = () => {
      if (armed.current) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        armed.current = true;
        arming.current += 1;
        setReady(true);
      }, armMs);
    };
    startWait.current();
    return () => {
      window.clearTimeout(timer);
      startWait.current = () => undefined;
    };
  }, [armMs]);

  useEffect(() => {
    /** Whether this dialog owns `event`, and so stops it here. */
    const owns = (): boolean => {
      const node = ref.current;
      return node !== null && !overlayAbove(node);
    };
    const activates = (event: KeyboardEvent) => event.key === "Enter" || event.key === " ";
    const onKeyDown = (event: KeyboardEvent) => {
      presses.keyDown(event);
      if (!owns()) return;
      event.stopImmediatePropagation();
      if (!armed.current || event.repeat) {
        if (activates(event) || Object.hasOwn(keys, event.key)) event.preventDefault();
        startWait.current();
        return;
      }
      if (event.ctrlKey || event.metaKey || event.altKey || !Object.hasOwn(keys, event.key)) return;
      event.preventDefault();
      choose.current(keys[event.key]);
    };
    /* A `Space` presses a button on its release, so the release is held back too. */
    const onKeyUp = (event: KeyboardEvent) => {
      presses.keyUp(event);
      if (!owns()) return;
      event.stopImmediatePropagation();
      if (!armed.current && activates(event)) event.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("pointerdown", presses.pointerDown, true);
    window.addEventListener("pointerup", presses.pointerEnd, true);
    window.addEventListener("pointercancel", presses.pointerEnd, true);
    /* Not in the capture phase, which would see every element's blur too. */
    window.addEventListener("blur", presses.blur);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("pointerdown", presses.pointerDown, true);
      window.removeEventListener("pointerup", presses.pointerEnd, true);
      window.removeEventListener("pointercancel", presses.pointerEnd, true);
      window.removeEventListener("blur", presses.blur);
    };
  }, [keys, presses, ref]);

  const rearm = useCallback(() => {
    armed.current = false;
    setReady(false);
    startWait.current();
  }, []);

  const pressed = (event: Click) => {
    const meant = presses.beganArmed(event);
    startWait.current();
    return meant && freshPress(armed.current, event);
  };

  return { ready, pressed, button: unavailableUntil(ready), rearm };
}
