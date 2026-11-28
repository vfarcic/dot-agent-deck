/*
 * PRD #2557 — the bounds the desktop holds a fleet view to, whatever daemon
 * sent it. The daemon refuses a view past its catalog's bounds
 * (`src/fleet_view.rs`), but the desktop does not rely on a daemon it may not
 * have built (review of 2026-11-28, finding 8): the envelope, the parser, the
 * renderer and voice's control enumeration all stop at these.
 */

export const FLEET_LIMITS = {
  /** Dispatchers one listing holds. */
  dispatchers: 64,
  /** Deliveries kept per dispatcher, the latest. */
  deliveries: 100,
  /** Agents with no dispatcher one listing names. */
  unownedAgents: 1000,
  /** Messages one view holds (`MAX_MESSAGES`). */
  messages: 64,
  /** Components one view holds (`MAX_COMPONENTS`). */
  components: 500,
  /** Children one container names (`MAX_CHILDREN`). */
  children: 200,
  /** Options one ChoicePicker offers (`MAX_OPTIONS`). */
  options: 50,
  /** Points one Chart draws (`MAX_CHART_POINTS`). */
  chartPoints: 50,
  /** Items one Timeline lists (`MAX_TIMELINE_ITEMS`). */
  timelineItems: 200,
  /** How deep below `root` a component is still drawn. */
  depth: 32,
  /** The `Text` component's text (`MAX_TEXT_CHARS`). */
  text: 2000,
  /** One Timeline entry's text (`MAX_SHORT_CHARS * 2`). */
  timelineText: 400,
  /** What a control may send, and so what may be typed in a TextField (`MAX_SENT_TEXT_CHARS`). */
  sentText: 4000,
} as const;

/**
 * The characters a control never sends, matching the daemon's
 * `first_forbidden_char`: control characters other than a tab (and a line
 * break, where the field takes several lines), format characters (bidi
 * overrides and isolates, zero-width characters, the byte-order mark, Unicode
 * tags), the line and paragraph separators, and every other default-ignorable
 * code point. A variation selector U+FE0E / U+FE0F is the exception where it
 * selects how the character before it is drawn (`❤️`).
 */
const NEVER_SENT = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u;

function codePoint(char: string): string {
  return `U+${(char.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0")}`;
}

/**
 * Why text typed into a Fleet TextField cannot be sent, or `undefined` when
 * it can (review of 2026-11-28, blocker 1): it is longer than a control may
 * send, it has a line break in a one-line field, or it has a character that
 * shows nothing or reorders the text around it — which would make the button
 * read differently from what it sends. Nothing is stripped: the user sees why
 * and edits the text.
 */
export function fleetTypedProblem(value: string, multiline: boolean): string | undefined {
  let count = 0;
  let previous: string | undefined;
  for (const char of value) {
    count += 1;
    if (count > FLEET_LIMITS.sentText) return `This is longer than ${FLEET_LIMITS.sentText} characters, so it cannot be sent. Shorten it.`;
    if (char === "\n") {
      if (!multiline) return "This field takes one line, so a line break cannot be sent. Remove it.";
    } else if (char !== "\t") {
      const selector = char === "︎" || char === "️";
      const selects = selector && previous !== undefined && previous.codePointAt(0)! > 0x7f && !NEVER_SENT.test(previous) && !/\s/u.test(previous);
      if (NEVER_SENT.test(char) && !selects) {
        return `This has a character you cannot see (${codePoint(char)}), shown as ${exactMarker(char)} on the button, so it cannot be sent. Remove it.`;
      }
    }
    previous = char;
  }
  return undefined;
}

function exactMarker(char: string): string {
  return char === "\t" ? "⟦tab⟧" : `⟦${codePoint(char)}⟧`;
}
