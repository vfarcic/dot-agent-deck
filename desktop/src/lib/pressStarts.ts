/**
 * When the presses behind the clicks on a dialog's buttons began. A button
 * clicks when `Space` or the pointer is let go, so a press that began before a
 * dialog which opened by itself took answers would otherwise answer it unread.
 *
 * Each key and each pointer has a record of its own, so a second press never
 * vouches for one still held.
 */
export type PressStarts = {
  keyDown: (event: KeyboardEvent) => void;
  keyUp: (event: KeyboardEvent) => void;
  pointerDown: (event: PointerEvent) => void;
  pointerEnd: (event: PointerEvent) => void;
  /**
   * The window lost focus, so the release of a key still down may never
   * arrive: forget the keys. One still held on return usually arrives as a repeat.
   */
  blur: () => void;
  /**
   * Whether the press behind this click began while the dialog took the
   * answers it takes now. Call it once per click: it forgets the press. A
   * click with no press behind it, as assistive technology makes, counts.
   */
  beganArmed: (click: Click) => boolean;
};

/** A click as a React handler gets it. */
export type Click = { detail: number; nativeEvent?: Event };

/** What `answering` was when the press began, and whether it has been let go. */
type Press = { began: unknown; released: boolean };

/**
 * `answering` names what the dialog takes answers for now, a value that
 * differs each time it arms anew, or is `undefined` while it takes none.
 */
export function pressStarts(answering: () => unknown): PressStarts {
  const keys = new Map<string, Press>();
  const pointers = new Map<number, Press>();
  const activates = (event: KeyboardEvent) => event.key === " " || event.key === "Enter";
  const meant = (press: Press) => press.began !== undefined && press.began === answering();

  return {
    keyDown: (event) => {
      if (!activates(event)) return;
      /* A repeat whose first press was never seen began before the dialog. */
      if (!event.repeat) keys.set(event.key, { began: answering(), released: false });
      else if (!keys.has(event.key)) keys.set(event.key, { began: undefined, released: false });
    },
    keyUp: (event) => {
      /* macOS sends no key-up for a key let go while Command is down, so the
         `Enter` of a Cmd+Enter would stay recorded. `Space` is kept: it clicks
         on its release, which can still come. */
      if (event.key === "Meta") keys.delete("Enter");
      const press = keys.get(event.key);
      /* The click `Space` makes follows its release in the same task. */
      if (press) window.setTimeout(() => { if (keys.get(event.key) === press) keys.delete(event.key); }, 0);
    },
    pointerDown: (event) => {
      /* Kept past the release until now: a touch's click can come in a later task. */
      for (const [id, press] of pointers) if (press.released) pointers.delete(id);
      pointers.set(event.pointerId, { began: answering(), released: false });
    },
    pointerEnd: (event) => {
      const press = pointers.get(event.pointerId);
      if (press) press.released = true;
    },
    blur: () => keys.clear(),
    beganArmed: (click) => {
      /* A key's click has no click count and does not say which key made it. */
      if (click.detail === 0) return [...keys.values()].every(meant);
      const id = (click.nativeEvent as PointerEvent | undefined)?.pointerId;
      const own = id === undefined ? undefined : pointers.get(id);
      if (id !== undefined && own) {
        pointers.delete(id);
        return meant(own);
      }
      /* An engine that does not say which pointer clicked: every press must be meant. */
      const all = [...pointers.values()].every(meant);
      for (const [other, press] of pointers) if (press.released) pointers.delete(other);
      return all;
    },
  };
}
