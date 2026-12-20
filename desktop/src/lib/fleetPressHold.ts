/*
 * PRD #2737 (issue #2876) — which button a press that may still reach its dispatcher holds. A press outlives the view it
 * was made in, and the next view may give the pressed button another id, put it in another component, or draw it as a
 * page's button instead of a structured one: the same text must not go out a second time from there. A button that sends
 * another text is another press, and is never held by this rule.
 */

/** What a kept press must carry to hold a button. */
export interface FleetHoldingPress {
  key: string;
  /** The button it was made on, when `key` is not that button's. */
  button?: string;
  text: string;
  view: string;
}

/** A kept press and the component it was made in: a page, or a structured view's button. */
export interface FleetKeptPress<T extends FleetHoldingPress> {
  componentId: string;
  press: T;
}

/** The button about to be pressed: its component, its key when it is one of a page's, and exactly the text it sends. */
export interface FleetPressedButton {
  componentId: string;
  key?: string;
  text: string;
}

/** The key of a press made on a structured view's button, which has no key in a page: no button of a page ever has it. */
export function fleetStructuredKey(requestId: string): string {
  return `=${requestId}`;
}

/** The button a press was made on, by its key in the page, or `undefined` for a structured view's, which is its whole component. */
export function fleetPressButton(press: Pick<FleetHoldingPress, "key" | "button">): string | undefined {
  return press.button ?? (press.key.startsWith("=") ? undefined : press.key);
}

/** The key a page's button with no id shares with every id-less button sending the same text: its digest, without its place, which a new page can move. */
function textKey(key: string): string | undefined {
  return key.startsWith("~") ? key.slice(0, key.lastIndexOf(".") + 1) : undefined;
}

/** Whether `key` is the key of the button `press` was made on, or of one no listing or page tells from it: another id-less button that sends the same. */
export function fleetPressOnButton(press: Pick<FleetHoldingPress, "key" | "button">, key: string): boolean {
  const button = fleetPressButton(press);
  if (button === undefined) return false;
  return button === key || (textKey(button) !== undefined && textKey(button) === textKey(key));
}

/**
 * The kept press that holds `pressed` in `view` (the one shown, `viewId` NUL
 * revision), if any: one of exactly its text that may still reach the
 * dispatcher (`mayArrive`), made on this very button, or on a button that is
 * gone (`stillSends` says it no longer sends that text), so nothing but the
 * text tells where it went. While the pressed button is still shown, only it
 * is held, and another that sends the same text is a button of its own. A
 * button can be gone in the very view its press names: the user clicked the
 * page before it while the new one was being merged into the frame.
 */
export function fleetPressHolding<T extends FleetHoldingPress, K extends FleetKeptPress<T>>(pressed: FleetPressedButton, view: string, kept: readonly K[], mayArrive: (kept: K) => boolean, stillSends: (componentId: string, press: T) => boolean): K | undefined {
  return kept.find((entry) => {
    const { componentId, press } = entry;
    if (press.text !== pressed.text || !mayArrive(entry)) return false;
    const own = componentId === pressed.componentId;
    /* A control with no button of its own in a page: within one view its own press state and decision hold it (`useFleetView`), so only an earlier view's press on it counts here. */
    if (own && pressed.key === undefined) return press.view !== view;
    return (own && pressed.key !== undefined && fleetPressOnButton(press, pressed.key)) || !stillSends(componentId, press);
  });
}
