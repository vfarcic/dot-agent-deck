import { useEffect, useRef, useState } from "react";

import { REQUEST_KEYS_ARM_MS } from "../lib/projectTrust";
import { pressStarts, type Click } from "../lib/pressStarts";

/**
 * When a review takes an answer. One that `waits` takes none until its text,
 * named by `token`, has been on screen {@link REQUEST_KEYS_ARM_MS} with no key
 * and no click, so typing or clicking already under way elsewhere cannot
 * answer it; `ignore` counts one, and starts the wait again, as in the TUI.
 * `beganArmed` says whether a click's press began while answers were taken.
 */
export function useArmedAnswers(token: string, waits: boolean) {
  const [armedFor, setArmedFor] = useState<string>();
  const keysReady = !waits || armedFor === token;
  const [ignored, setIgnored] = useState(0);
  const ignore = () => setIgnored((count) => count + 1);
  useEffect(() => {
    if (!waits) return;
    const timer = window.setTimeout(() => setArmedFor(token), REQUEST_KEYS_ARM_MS);
    return () => window.clearTimeout(timer);
  }, [ignored, token, waits]);
  const beganArmed = usePressStart(keysReady ? token : undefined);
  return { keysReady, ignore, beganArmed };
}

/**
 * `PressStarts.beganArmed` for a dialog's clicks, fed by the window's
 * presses. `answering` is the token of the review that takes an answer now,
 * `undefined` while none does.
 */
function usePressStart(answering: string | undefined): (click: Click) => boolean {
  /* Which arming this is: text that goes back to what it was has the same token. */
  const now = useRef({ answering, arming: 0 });
  if (now.current.answering !== answering) now.current = { answering, arming: now.current.arming + 1 };
  const [presses] = useState(() => pressStarts(() => (now.current.answering === undefined ? undefined : now.current.arming)));

  useEffect(() => {
    window.addEventListener("keydown", presses.keyDown, true);
    window.addEventListener("keyup", presses.keyUp, true);
    window.addEventListener("pointerdown", presses.pointerDown, true);
    window.addEventListener("pointerup", presses.pointerEnd, true);
    window.addEventListener("pointercancel", presses.pointerEnd, true);
    /* Not in the capture phase, which would see every element's blur too. */
    window.addEventListener("blur", presses.blur);
    return () => {
      window.removeEventListener("keydown", presses.keyDown, true);
      window.removeEventListener("keyup", presses.keyUp, true);
      window.removeEventListener("pointerdown", presses.pointerDown, true);
      window.removeEventListener("pointerup", presses.pointerEnd, true);
      window.removeEventListener("pointercancel", presses.pointerEnd, true);
      window.removeEventListener("blur", presses.blur);
    };
  }, [presses]);

  return presses.beganArmed;
}
