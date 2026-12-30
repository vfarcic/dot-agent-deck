import { codePointPrefix } from "./displayText";

/*
 * PRD #2557 — the bounds the desktop holds a fleet view to, whatever daemon
 * sent it. The daemon refuses a view past its catalog's bounds
 * (`src/fleet_view.rs`), but the desktop does not rely on a daemon it may not
 * have built (review of 2026-11-28, finding 8): the envelope, the parser, the
 * renderer and the controls on screen all stop at these.
 */

export const FLEET_LIMITS = {
  /** Dispatchers one listing holds. */
  dispatchers: 64,
  /** Deliveries kept per dispatcher, the latest. */
  deliveries: 100,
  /** Messages one view holds (`MAX_MESSAGES`). */
  messages: 64,
  /** Components one view holds (`MAX_COMPONENTS`). */
  components: 500,
  /** Children one container names (`MAX_CHILDREN`). */
  children: 200,
  /** Options one ChoicePicker offers (`MAX_OPTIONS`). */
  options: 50,
  /** One ChoicePicker option's text (`MAX_SHORT_CHARS`): an option the daemon accepts is drawn whole. */
  option: 200,
  /** Points one Chart draws (`MAX_CHART_POINTS`). */
  chartPoints: 50,
  /** Items one Timeline lists (`MAX_TIMELINE_ITEMS`). */
  timelineItems: 200,
  /** How deep below `root` a component is still drawn (`MAX_DEPTH`): the daemon refuses a deeper view. */
  depth: 32,
  /** The `Text` component's text (`MAX_TEXT_CHARS`). */
  text: 2000,
  /** One Timeline entry's text (`MAX_SHORT_CHARS * 2`). */
  timelineText: 400,
  /** What a control may send, and so what may be typed in a TextField (`MAX_SENT_TEXT_CHARS`). */
  sentText: 4000,
} as const;

/**
 * How many code points past its bound a piece of view text is read before a
 * whole-string pass over it (the character policy, the sanitiser): enough for
 * the policy's one-character lookaround at the cut and for what the pass
 * drops, while a malformed multi-megabyte string costs no more than its
 * bound plus this (round 6 of the 2026-11-28 review, item 1).
 */
export const FLEET_PREPROCESS_MARGIN = 64;

/**
 * The code points refused wherever they appear in fleet-view text, the
 * daemon's `REFUSED_RANGES` (`src/fleet_view.rs`) entry for entry: controls
 * other than a tab or line break, every format character (bidi overrides,
 * isolates and marks, zero-width spaces, the word joiner, the byte-order mark,
 * the soft hyphen, the Arabic number signs U+0600–U+0605, Unicode tags), the
 * line and paragraph separators, and every other default-ignorable code
 * point. The joiners U+200C / U+200D and the variation selectors U+FE0E /
 * U+FE0F are left out: they are refused only in context
 * ({@link fleetRefusedAt}). Both copies are checked against
 * `tests/fixtures/fleet_view/text_policy.json` (round 4 of the 2026-11-28
 * review: one policy on both sides).
 */
export const FLEET_REFUSED_RANGES: readonly (readonly [number, number])[] = [
  [0x0000, 0x0008], [0x000b, 0x001f], [0x007f, 0x009f], [0x00ad, 0x00ad], [0x034f, 0x034f], [0x0600, 0x0605], [0x061c, 0x061c],
  [0x06dd, 0x06dd], [0x070f, 0x070f], [0x0890, 0x0891], [0x08e2, 0x08e2], [0x115f, 0x1160], [0x17b4, 0x17b5], [0x180b, 0x180f],
  [0x200b, 0x200b], [0x200e, 0x200f], [0x2028, 0x202e], [0x2060, 0x206f], [0x3164, 0x3164], [0xfe00, 0xfe0d], [0xfeff, 0xfeff],
  [0xffa0, 0xffa0], [0xfff0, 0xfffb], [0x110bd, 0x110bd], [0x110cd, 0x110cd], [0x13430, 0x1343f], [0x1bca0, 0x1bca3], [0x1d173, 0x1d17a],
  [0xe0000, 0xe0fff],
];

/** What counts as not visible beside a joiner or a variation selector: Unicode's White_Space, the daemon's `WHITESPACE_RANGES`. */
export const FLEET_WHITESPACE_RANGES: readonly (readonly [number, number])[] = [
  [0x0009, 0x000d], [0x0020, 0x0020], [0x0085, 0x0085], [0x00a0, 0x00a0], [0x1680, 0x1680], [0x2000, 0x200a], [0x2028, 0x2029],
  [0x202f, 0x202f], [0x205f, 0x205f], [0x3000, 0x3000],
];

const inRanges = (cp: number, ranges: readonly (readonly [number, number])[]): boolean => ranges.some(([lo, hi]) => cp >= lo && cp <= hi);
const isJoiner = (cp: number): boolean => cp === 0x200c || cp === 0x200d;
const isSelector = (cp: number): boolean => cp === 0xfe0e || cp === 0xfe0f;
/** A character that shows something of its own: not whitespace, not refused, neither a joiner nor a selector. */
const visible = (cp: number): boolean => !inRanges(cp, FLEET_WHITESPACE_RANGES) && !inRanges(cp, FLEET_REFUSED_RANGES) && !isJoiner(cp) && !isSelector(cp);
const KEYCAP_BASE = /^[0-9#*]$/;

/**
 * Whether the character at `at` of `cps` (a text's code points) is refused,
 * the daemon's `first_forbidden_char` predicate exactly. Everything in
 * {@link FLEET_REFUSED_RANGES} is refused wherever it is. A joiner (ZWNJ
 * U+200C, ZWJ U+200D) is accepted only between two visible characters — an
 * emoji sequence (`👨‍👩‍👧‍👦`, `🏳️‍🌈`), Persian or Indic spelling — and refused at
 * either end, beside a space or beside another joiner. A variation selector
 * (U+FE0E / U+FE0F) is accepted only straight after a visible character that
 * is not ASCII (`❤️`), or after `0`–`9`, `#` or `*` when U+20E3 follows (the
 * keycap `1️⃣`); never twice in a row, on its own, or after plain text. A tab
 * and a line break are accepted; whether a field takes a line break is its
 * own rule.
 */
function fleetRefusedAt(cps: readonly number[], at: number): boolean {
  const cp = cps[at];
  const previous = at > 0 ? cps[at - 1] : undefined;
  const next = at + 1 < cps.length ? cps[at + 1] : undefined;
  if (isJoiner(cp)) {
    /* The character before may be an accepted selector (`🏳️‍🌈`). */
    return !(previous !== undefined && (visible(previous) || isSelector(previous)) && next !== undefined && visible(next));
  }
  if (isSelector(cp)) {
    return !(previous !== undefined && visible(previous) && (previous > 0x7f || (KEYCAP_BASE.test(String.fromCodePoint(previous)) && next === 0x20e3)));
  }
  return cp !== 0x09 && cp !== 0x0a && inRanges(cp, FLEET_REFUSED_RANGES);
}

/** The first character of `text` the fleet view's character policy refuses ({@link fleetRefusedAt}), or `undefined`. */
export function fleetRefusedChar(text: string): string | undefined {
  const cps = Array.from(text, (char) => char.codePointAt(0) ?? 0);
  const at = cps.findIndex((_, index) => fleetRefusedAt(cps, index));
  return at < 0 ? undefined : String.fromCodePoint(cps[at]);
}

/**
 * The dispatcher's prose (a Text, a Timeline entry) as the Brief tab draws it: every
 * character the policy refuses dropped, everything else kept — tabs and line
 * breaks (drawn with `white-space: pre-wrap`; round 4 of the 2026-11-28
 * review, finding 6: a tab is not deleted from `git\tstatus`), and the joiners
 * and selectors of an emoji or a word, which draw as themselves. Prose is
 * never sent, so nothing in it is a marker.
 */
export function fleetProse(text: string): string {
  const cps = Array.from(text, (char) => char.codePointAt(0) ?? 0);
  return cps.filter((_, at) => !fleetRefusedAt(cps, at)).map((cp) => String.fromCodePoint(cp)).join("");
}

function codePoint(char: string): string {
  return `U+${(char.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0")}`;
}

/** Why a text longer than a control may send cannot be sent: typed into a TextField, or a PromptButton filled from one. */
export const FLEET_TOO_LONG = `This is longer than ${FLEET_LIMITS.sentText} characters, so it cannot be sent. Shorten it.`;

/**
 * Why a text with one half of a surrogate pair cannot be sent: UTF-8 has no
 * such character, so it could only arrive as another one than the user saw.
 */
export const FLEET_HALF_CHARACTER = "This has half of a character, such as part of an emoji, so it cannot be sent as it is. Remove it.";

/** Whether `cp`, read from a string by code point, is half of a surrogate pair without the other. */
const isHalf = (cp: number): boolean => cp >= 0xd800 && cp <= 0xdfff;

/** Whether `text` has half of a character ({@link FLEET_HALF_CHARACTER}). */
export function fleetHalfCharacter(text: string): boolean {
  for (const char of text) if (isHalf(char.codePointAt(0) ?? 0)) return true;
  return false;
}

/**
 * Why a PromptButton whose text would start with `/`, `!` or `#` (after any
 * leading spaces) cannot be sent, or `undefined` when it can (issue #2620,
 * decision 4; PR #2639 review). A view cannot start a button's own text so,
 * but a TextField's value that begins the button can: the press is typed into
 * the dispatcher's input box, where that character runs a command instead of
 * sending a message, so the deck refuses it and the button says why first.
 * Applied only against a daemon that types its presses (`typed-presses`):
 * an older one posts the press to the dispatcher's inbox, framed as a
 * message, where no leader runs anything.
 */
export function fleetLeadingCommandProblem(text: string): string | undefined {
  const leader = text.trimStart().charAt(0);
  if (leader !== "/" && leader !== "!" && leader !== "#") return undefined;
  return `This would start with ${leader}, which the agent's input box runs as a command instead of a message, so it cannot be sent. Start it with a word.`;
}

/**
 * Why text typed into a Fleet TextField cannot be sent, or `undefined` when
 * it can (review of 2026-11-28, blocker 1): it is longer than a control may
 * send, it has a line break in a one-line field, it has half of a character,
 * or it has a character that shows nothing or reorders the text around it —
 * which would make the button read differently from what it sends. Nothing is
 * stripped: the user sees why and edits the text.
 */
export function fleetTypedProblem(value: string, multiline: boolean): string | undefined {
  /* The length first, reading no further than the bound: a multi-megabyte value is never split into characters. */
  const { head, cut } = codePointPrefix(value, FLEET_LIMITS.sentText);
  const chars = Array.from(head);
  if (cut) return FLEET_TOO_LONG;
  const cps = chars.map((char) => char.codePointAt(0) ?? 0);
  for (let at = 0; at < chars.length; at++) {
    const char = chars[at];
    if (isHalf(cps[at])) return FLEET_HALF_CHARACTER;
    if (char === "\n") {
      if (!multiline) return "This field takes one line, so a line break cannot be sent. Remove it.";
    } else if (fleetRefusedAt(cps, at)) {
      const what = isJoiner(cps[at])
        ? `a joiner you cannot see (${codePoint(char)}) that is not between two visible characters`
        : isSelector(cps[at])
          ? `a variation selector you cannot see (${codePoint(char)}) that is not straight after the emoji or symbol it styles`
          : `a character you cannot see (${codePoint(char)})`;
      return `This has ${what}, shown as ${exactMarker(char)} on the button, so it cannot be sent. Remove it.`;
    }
  }
  return undefined;
}

function exactMarker(char: string): string {
  return char === "\t" ? "⟦tab⟧" : `⟦${codePoint(char)}⟧`;
}
