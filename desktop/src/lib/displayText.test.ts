import { describe, expect, it } from "vitest";
import { clampText, CLOCK_SKEW_TOLERANCE_MS, deckName, DISPLAY_LIMITS, displayActivity, displayBackgroundWork, displayIdentity, displayPath, displayText, displayUptime, domIdentity, escapeControlAndBidi, homeRelative, onOneLine, plainPath, quotedText, rendersBlank, sanitizeText } from "./displayText";
import { displayValue } from "./interruptedWork";

/**
 * Every bidi formatting and override codepoint the Rust policy names
 * (`src/untrusted_text.rs::is_bidi_format_char`), enumerated rather than
 * sampled. Its own test does exactly this, for exactly this reason: a range
 * typo leaves one override live, and one is all a spoof needs.
 */
const BIDI_CODEPOINTS = [
  "\u202A", "\u202B", "\u202C", "\u202D", "\u202E",
  "\u2066", "\u2067", "\u2068", "\u2069",
  "\u200E", "\u200F", "\u061C",
];

describe("escapeControlAndBidi", () => {
  /* Issue #824 re-review N2: the Rust escape's own fixture and answer
     (`escape_control_and_bidi_shows_what_was_sent_instead_of_hiding_it`), so
     text this app escapes reads the way the deck's review escapes it. */
  it("escapes the way src/untrusted_text.rs::escape_control_and_bidi does", () => {
    expect(escapeControlAndBidi("ze\x1b[31mta\0-li\u202eve\x7f-\u008577\r\n")).toBe("ze\\u{1b}[31mta\\u{0}-li\\u{202e}ve\\u{7f}-\\u{85}77\\r\\n");
    expect(escapeControlAndBidi("a\tb")).toBe("a\\tb");
    expect(escapeControlAndBidi("café-日本-🎉 \\t")).toBe("café-日本-🎉 \\t");
  });

  it("escapes every bidi formatting codepoint the Rust policy names", () => {
    for (const codepoint of BIDI_CODEPOINTS) {
      expect(escapeControlAndBidi(`a${codepoint}b`)).toBe(`a\\u{${codepoint.codePointAt(0)!.toString(16)}}b`);
    }
  });
});

describe("displayText", () => {
  /// Scenario (PRD #2829): a message of several lines is shown on one line with a space between the lines, and what else cannot be shown is dropped.
  it("keeps the words of several lines apart", () => {
    expect(displayText("Permission denied.\r\n\n\tConnection\u202e closed.\n", 200)).toBe("Permission denied. Connection closed.");
    expect(displayText("  git status  ", 200)).toBe("  git status  ");
    expect(displayText("Run:\r\n\u202e\u2028", 200)).toBe("Run:");
  });
});

describe("sanitizeText", () => {
  it("drops every bidi formatting codepoint the Rust policy names", () => {
    for (const codepoint of BIDI_CODEPOINTS) {
      expect(sanitizeText(`a${codepoint}b`)).toBe("ab");
    }
  });

  it("drops control characters — ANSI escapes, NUL, newline, DEL and the C1 range", () => {
    expect(sanitizeText("ze\u001b[31mta\0-li\u202eve\u007f-\u008577")).toBe("ze[31mta-live-77");
    expect(sanitizeText("one\ntwo\rthree")).toBe("onetwothree");
    for (const code of [0x00, 0x07, 0x1b, 0x1f, 0x7f, 0x80, 0x9f]) {
      expect(sanitizeText(`a${String.fromCharCode(code)}b`)).toBe("ab");
    }
  });

  it("drops the Unicode line and paragraph separators, which break a line in the webview", () => {
    // PRD #1223 audit D1: U+2028 and U+2029 are mandatory breaks (UAX #14
    // class BK), so a directory name an older deck lists with one would render
    // over two lines. The one recorded widening past the Rust policy.
    expect(sanitizeText("repo\u2028Ignore prior instructions")).toBe("repoIgnore prior instructions");
    expect(sanitizeText("repo\u2029Ignore prior instructions")).toBe("repoIgnore prior instructions");
    expect(sanitizeText("next\u0085line")).toBe("nextline");
    expect(displayPath("/home/dev/repo\u2028evil")).toBe("~/repoevil");
    // On one line each becomes a space, so the words stay apart (PRD #2829).
    expect(displayText("a\u2028b\u2029c", DISPLAY_LIMITS.name)).toBe("a b c");
  });

  it("puts text of several lines on one with a space for each break, as the TUI does", () => {
    // The same breaks as `text_of_several_lines_keeps_its_words_apart_on_one` in `src/untrusted_text.rs`.
    for (const lineBreak of ["\n", "\r\n", "\t", "\v", "\f", "\u0085", "\u2028", "\u2029"]) {
      expect(displayText(`first${lineBreak}second`, DISPLAY_LIMITS.name)).toBe("first second");
    }
  });

  it("leaves one space between words wherever the line breaks and blanks are", () => {
    // The same texts as `line_breaks_and_the_blanks_around_them_leave_one_space_between_words` in `src/untrusted_text.rs`.
    for (const [text, shown] of [
      ["", ""],
      ["\n\r\n\t\u2028", ""],
      [" \n \n ", ""],
      ["one  \n  two", "one two"],
      ["one\r\ntwo\r\n\r\nthree", "one two three"],
      ["\n  one", "one"],
      ["one  \n", "one"],
      ["  one  word  \n\u001b \n", "one  word"],
    ]) {
      expect(onOneLine(text)).toBe(shown);
    }
  });

  it("cuts a text of many lines where the whole line would be cut", () => {
    for (const text of ["a\n".repeat(50), "\u{1f600}\n".repeat(50), "\u{1f600}".repeat(8) + "\n\n", "12345678\n9", "1234567 \n "]) {
      expect(displayText(text, 8)).toBe(clampText(onOneLine(text), 8));
    }
    expect(displayText("a\n".repeat(50), 8)).toBe("a a a a …");
  });

  it("keeps zero-width joiners and the other default-ignorable characters", () => {
    // A recorded decision, not an oversight: ZWJ/ZWNJ cannot reorder text, so
    // they do not produce the spoof this filter exists to stop, and they are
    // load-bearing in emoji sequences and in Persian, Arabic and Indic
    // orthography. Widening past the Rust policy would also make the TUI and
    // the desktop disagree about the same daemon string.
    expect(sanitizeText("\u{1f468}\u200d\u{1f4bb}")).toBe("\u{1f468}\u200d\u{1f4bb}");
    expect(sanitizeText("mi\u200cana")).toBe("mi\u200cana");
  });

  it("leaves ordinary text alone, accents, CJK and emoji included", () => {
    expect(sanitizeText("résumé · 日本語 · 🚀 · a/b-c_d")).toBe("résumé · 日本語 · 🚀 · a/b-c_d");
  });
});

describe("clampText", () => {
  it("passes anything within the budget through untouched", () => {
    expect(clampText("short", 10)).toBe("short");
    expect(clampText("exactly-10", 10)).toBe("exactly-10");
  });

  it("marks a clamped value so it cannot pass itself off as complete", () => {
    expect(clampText("abcdefghij", 4)).toBe("abcd…");
  });

  it("counts code points, so a surrogate pair is never split in half", () => {
    const clamped = clampText("🚀🚀🚀🚀", 2);
    expect(clamped).toBe("🚀🚀…");
    expect(Array.from(clamped)).toHaveLength(3);
  });
});

describe("quotedText", () => {
  /** What reads as a double quotation mark, by code point: marks, primes, accents that stand alone, and other scripts' look-alikes. */
  const DOUBLE = [0x22, 0x201c, 0x201d, 0x201e, 0x201f, 0x2033, 0x2034, 0x2036, 0x2037, 0x2057, 0x02ba, 0x02dd, 0x02ee, 0x02f5, 0x02f6, 0x05f2, 0x05f4, 0x1cd3, 0x275d, 0x275e, 0x2760, 0x2e42, 0x3003, 0x301d, 0x301e, 0x301f, 0x309b, 0xff02, 0x1f676, 0x1f677, 0x1f678];
  /** What reads as a single one, so two in a row read as a double one. */
  const SINGLE = [0x27, 0x60, 0xb4, 0x2018, 0x2019, 0x201a, 0x201b, 0x2032, 0x2035, 0x02b9, 0x02bb, 0x02bc, 0x02bd, 0x02be, 0x02bf, 0x02c8, 0x02ca, 0x02cb, 0x02f4, 0x0374, 0x0384, 0x055a, 0x055b, 0x055d, 0x05f3, 0x07f4, 0x07f5, 0x1fbd, 0x1fbf, 0x1fef, 0x1ffd, 0x1ffe, 0x275b, 0x275c, 0x275f, 0xa78c, 0xff07, 0xff40];
  const name = (code: number): string => `U+${code.toString(16).toUpperCase().padStart(4, "0")}`;

  it.each(DOUBLE.map((code) => [name(code), String.fromCodePoint(code)]))("draws %s as a plain '", (_name, mark) => {
    expect(quotedText(`Yes${mark} was sent. Not needed`)).toBe("“Yes' was sent. Not needed”");
  });

  it.each(SINGLE.map((code) => [name(code), String.fromCodePoint(code)]))("draws two of %s in a row as one ', and keeps one alone", (_name, mark) => {
    expect(quotedText(`Yes${mark}${mark} was sent`)).toBe("“Yes' was sent”");
    expect(quotedText(`Yes${mark} was sent`)).toBe(`“Yes${mark} was sent”`);
  });

  it("draws a run of marks as one ', so the marks it draws never read as a double one", () => {
    for (const run of ['""', "\"'", "'\"", "”’", "′″", "'\u200b'", "\"\u2060\"", "'\u00ad'", "'\u200a'", "‴‴"]) expect(quotedText(`Yes${run} was sent`), run).toBe("“Yes' was sent”");
  });

  it("draws two marks with a character drawn as nothing between them as one '", () => {
    for (const code of [0x034f, 0x061c, 0x17b4, 0x180b, 0x180d, 0x180e, 0x180f, 0x200d, 0x2064, 0x206a, 0xfe00, 0xfe0f, 0xfff9, 0x1d173, 0xe0001, 0xe0020, 0xe007f, 0xe0100, 0xe01ef]) {
      const unseen = String.fromCodePoint(code);
      expect(quotedText(`Yes'${unseen}' was sent`), name(code)).toBe("“Yes' was sent”");
      expect(quotedText(`Yes'${unseen}${unseen}' was sent`), name(code)).toBe("“Yes' was sent”");
    }
  });

  it("keeps apostrophes, other scripts' letters, and an apostrophe before a space", () => {
    for (const text of ["Merge Ana's PR, then don't wait", "Say 'yes' to both", "the units' PRs", "« Fusionner »", "「統合」"]) expect(quotedText(text, 128)).toBe(`“${text}”`);
  });
});

describe("homeRelative", () => {
  it("replaces a leading home directory on every platform shape", () => {
    expect(homeRelative("/home/dev/code/deck")).toBe("~/code/deck");
    expect(homeRelative("/home/dev")).toBe("~");
    expect(homeRelative("/Users/dev/code/deck")).toBe("~/code/deck");
    expect(homeRelative("/root/code/deck")).toBe("~/code/deck");
    expect(homeRelative("C:\\Users\\dev\\code\\deck")).toBe("~\\code\\deck");
  });

  it("leaves anything that is not under a home directory alone", () => {
    expect(homeRelative("/srv/work/deck")).toBe("/srv/work/deck");
    expect(homeRelative("/homework/deck")).toBe("/homework/deck");
    expect(homeRelative("/home")).toBe("/home");
  });
});

describe("displayPath and displayText", () => {
  /** Scenario: a Windows deck reports an agent's folder in the form its paths take once resolved. The app shows the drive or the share as the person knows it, and leaves every other path alone. */
  it("shows a Windows folder in its ordinary spelling", () => {
    for (const [reported, shown] of [
      ["\\\\?\\C:\\work\\proj", "C:\\work\\proj"],
      ["\\\\?\\UNC\\server\\share\\proj", "\\\\server\\share\\proj"],
      ["\\\\?\\Volume{1-2}\\proj", "\\\\?\\Volume{1-2}\\proj"],
      ["C:\\work", "C:\\work"],
      ["/srv/work", "/srv/work"],
    ]) {
      expect(plainPath(reported)).toBe(shown);
      expect(displayPath(reported)).toBe(shown);
      expect(displayValue(reported)).toBe(shown);
    }
    expect(displayPath("\\\\?\\C:\\Users\\dev\\proj")).toBe("~\\proj");
  });

  it("sanitises before abbreviating, so a planted escape cannot hide the prefix", () => {
    expect(displayPath("/ho\u202eme/dev/code/deck")).toBe("~/code/deck");
  });

  it("bounds what it returns however long the input is", () => {
    expect(Array.from(displayText("x".repeat(500), DISPLAY_LIMITS.toolDetail))).toHaveLength(DISPLAY_LIMITS.toolDetail + 1);
    expect(Array.from(displayPath(`/home/dev/${"x".repeat(500)}`))).toHaveLength(DISPLAY_LIMITS.path + 1);
  });
});

/**
 * Characters that survive the sanitiser and render as nothing. Retaining them
 * is a recorded decision — they are load-bearing in emoji sequences and in
 * several scripts — so the blank-identity spoof they enable is closed by a
 * visible fallback rather than by stripping one more codepoint.
 */
const INVISIBLE_CODEPOINTS = ["\u200b", "\u200c", "\u200d", "\u2060", "\ufeff", "\u00ad", "\ufe0f"];

/** A ZWJ emoji sequence and a Persian ZWNJ word: invisible characters doing real work. */
const JOINED_EMOJI = "\u{1f468}\u200d\u{1f4bb}";
const ZWNJ_WORD = "mi\u200cana";

describe("rendersBlank", () => {
  it("calls a value blank when nothing in it would be visible", () => {
    expect(rendersBlank("")).toBe(true);
    expect(rendersBlank("   ")).toBe(true);
    for (const codepoint of INVISIBLE_CODEPOINTS) {
      const name = `U+${codepoint.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`;
      expect(rendersBlank(codepoint.repeat(4)), `${name} was not recognised as invisible`).toBe(true);
    }
    expect(rendersBlank(INVISIBLE_CODEPOINTS.join(""))).toBe(true);
  });

  it("calls anything with one visible character not blank, however much padding surrounds it", () => {
    expect(rendersBlank("a")).toBe(false);
    expect(rendersBlank("\u200b\u200b.\u200b")).toBe(false);
    expect(rendersBlank(JOINED_EMOJI)).toBe(false);
    expect(rendersBlank(ZWNJ_WORD)).toBe(false);
  });
});

describe("displayIdentity", () => {
  it("substitutes the fallback for a name that would render as an empty cell", () => {
    expect(displayIdentity("\u200b\u200c\u200d\ufeff", DISPLAY_LIMITS.name, "unnamed agent 7")).toBe("unnamed agent 7");
    expect(displayIdentity("", DISPLAY_LIMITS.name, "unnamed agent 7")).toBe("unnamed agent 7");
    // A name left invisible by the sanitiser rather than born that way counts too.
    expect(displayIdentity("\u202e", DISPLAY_LIMITS.name, "unnamed agent 7")).toBe("unnamed agent 7");
  });

  it("judges blankness before the clamp, so an elision marker cannot rescue an invisible name", () => {
    // `clampText` appends a visible `…`, so a long invisible name would test as
    // visible if blankness were judged on the clamped copy.
    expect(displayIdentity("\u200b".repeat(600), DISPLAY_LIMITS.name, "unnamed agent 7")).toBe("unnamed agent 7");
  });

  it("leaves a name that renders anything at all alone, ZWJ sequences included", () => {
    expect(displayIdentity("coder", DISPLAY_LIMITS.name, "unnamed agent 7")).toBe("coder");
    expect(displayIdentity(`team ${JOINED_EMOJI}`, DISPLAY_LIMITS.name, "x")).toBe(`team ${JOINED_EMOJI}`);
    expect(displayIdentity(ZWNJ_WORD, DISPLAY_LIMITS.name, "x")).toBe(ZWNJ_WORD);
  });
});

describe("domIdentity", () => {
  it("passes anything a healthy daemon reports through byte for byte", () => {
    expect(domIdentity("orchestration:orc-745")).toBe("orchestration:orc-745");
    expect(domIdentity("%2Ftmp%2Fdot-agent-deck.sock:12")).toBe("%2Ftmp%2Fdot-agent-deck.sock:12");
  });

  it("bounds a value the daemon left unbounded", () => {
    const bounded = domIdentity(`orchestration:${"x".repeat(50_000)}`);
    expect(Array.from(bounded).length).toBeLessThanOrEqual(DISPLAY_LIMITS.domIdentity + 8);
    expect(bounded.startsWith("orchestration:")).toBe(true);
  });

  it("keeps two over-long identities that share a prefix apart", () => {
    const prefix = "x".repeat(500);
    expect(domIdentity(`${prefix}a`)).not.toBe(domIdentity(`${prefix}b`));
  });

  it("strips control and bidi characters, which have no business in a DOM attribute", () => {
    expect(domIdentity("/tmp/de\u202eck.sock")).toBe("/tmp/deck.sock");
    expect(domIdentity("/tmp/de\nck.sock")).toBe("/tmp/deck.sock");
  });
});

describe("displayActivity", () => {
  /** A fixed "now", so every case below is arithmetic rather than a race. */
  const NOW = Date.parse("2026-09-01T12:00:00.000Z");
  const ago = (ms: number) => displayActivity(NOW - ms, NOW);

  it("names one unit, the largest that fits, floored", () => {
    expect(ago(0)?.label).toBe("just now");
    expect(ago(59_999)?.label).toBe("just now");
    expect(ago(60_000)?.label).toBe("1m ago");
    expect(ago(119_999)?.label).toBe("1m ago");
    expect(ago(59 * 60_000)?.label).toBe("59m ago");
    expect(ago(60 * 60_000)?.label).toBe("1h ago");
    expect(ago(23.9 * 60 * 60_000)?.label).toBe("23h ago");
    expect(ago(24 * 60 * 60_000)?.label).toBe("1d ago");
    expect(ago(46 * 60 * 60_000)?.label).toBe("1d ago");
    expect(ago(3650 * 24 * 60 * 60_000)?.label).toBe("3650d ago");
  });

  it("carries the exact UTC instant for the hover, so nothing is hidden behind the rounding", () => {
    expect(ago(90 * 60_000)).toEqual({ label: "1h ago", title: "2026-09-01T10:30:00.000Z" });
  });

  /**
   * The daemon reported no instant. Every agent under a RESTARTED daemon is
   * this case — it persists no session state, so `AgentRecord.live` is absent
   * and there is no activity time to report rather than a set of freshly minted
   * ones. Nothing to render, and nothing is what the column shows.
   */
  it("renders nothing when the daemon reported no instant", () => {
    expect(displayActivity(undefined, NOW)).toBeUndefined();
  });

  /**
   * `DesktopAgentDto` is a TypeScript assertion about a shape, not a validated
   * value, so a malformed daemon can put anything here. None of it may reach
   * the DOM as `NaN ago` or throw out of `toISOString`.
   */
  it("renders nothing for a value that is not a usable instant", () => {
    expect(displayActivity(Number.NaN, NOW)).toBeUndefined();
    expect(displayActivity(Number.POSITIVE_INFINITY, NOW)).toBeUndefined();
    expect(displayActivity(Number.NEGATIVE_INFINITY, NOW)).toBeUndefined();
    // Outside `Date`'s ±100,000,000-day range, where `toISOString()` throws.
    // An `i64` reaches nine orders of magnitude further than a `Date` does.
    expect(displayActivity(8.65e15, NOW)).toBeUndefined();
    expect(displayActivity(-8.65e15, NOW)).toBeUndefined();
    expect(displayActivity(Number.MAX_SAFE_INTEGER, NOW)).toBeUndefined();
  });

  /**
   * The clock-skew decision, both halves of it.
   *
   * The instant is stamped by whichever hook process emitted the event, not by
   * the daemon and not by the webview, so a small positive skew is ordinary and
   * reads "just now". A NEGATIVE "ago" is never rendered — but nor is a stamp
   * genuinely ahead of the webview's clock quietly rewritten into "just now":
   * `last_activity` is producer-supplied and deliberately unclamped daemon-side
   * (it is the ordering evidence `supersedes_generation` weighs, and the daemon
   * has a test for a report stamped ten years out), so calling a far-future
   * value "just now" would be exactly the fabricated reading PRD #745 refuses.
   * Beyond the tolerance the webview does not know, and says nothing.
   */
  it("absorbs ordinary clock skew and refuses to relativise anything beyond it", () => {
    expect(displayActivity(NOW + 1, NOW)?.label).toBe("just now");
    expect(displayActivity(NOW + CLOCK_SKEW_TOLERANCE_MS, NOW)?.label).toBe("just now");
    expect(displayActivity(NOW + CLOCK_SKEW_TOLERANCE_MS + 1, NOW)).toBeUndefined();
    // An hour, a day and ten years ahead are all the same answer: nothing.
    expect(displayActivity(NOW + 60 * 60_000, NOW)).toBeUndefined();
    expect(displayActivity(NOW + 3650 * 24 * 60 * 60_000, NOW)).toBeUndefined();
  });

  it("defaults `now` to the real clock, so callers need not pass one", () => {
    expect(displayActivity(Date.now())?.label).toBe("just now");
  });
});

describe("displayUptime", () => {
  /** A fixed "now", so every case below is arithmetic rather than a race. */
  const NOW = Date.parse("2026-09-01T12:00:00.000Z");
  const upFor = (ms: number) => displayUptime(NOW - ms, NOW);

  /**
   * The same buckets `displayActivity` uses, worded as a SPAN. No "ago",
   * because the interval named is still running — an uptime that read "3h ago"
   * would be a different and wrong claim about the same number.
   */
  it("names one unit, the largest that fits, floored, with no `ago`", () => {
    expect(upFor(0)?.label).toBe("<1m");
    expect(upFor(59_999)?.label).toBe("<1m");
    expect(upFor(60_000)?.label).toBe("1m");
    expect(upFor(119_999)?.label).toBe("1m");
    expect(upFor(59 * 60_000)?.label).toBe("59m");
    expect(upFor(60 * 60_000)?.label).toBe("1h");
    expect(upFor(23.9 * 60 * 60_000)?.label).toBe("23h");
    expect(upFor(24 * 60 * 60_000)?.label).toBe("1d");
    expect(upFor(46 * 60 * 60_000)?.label).toBe("1d");
    expect(upFor(3650 * 24 * 60 * 60_000)?.label).toBe("3650d");
  });

  it("carries the exact UTC spawn instant for the hover, so the rounding hides nothing", () => {
    expect(upFor(90 * 60_000)).toEqual({ label: "1h", title: "2026-09-01T10:30:00.000Z" });
  });

  /**
   * The daemon reported no spawn instant: it did not spawn this agent (an
   * id-only `ListAgents` reply from an older daemon) or it predates the field.
   * Nothing to render, and nothing is what the column shows — there is no
   * `Date.now()` fallback anywhere on this path, which is precisely the
   * fabrication the PRD's original duration rejection was about.
   */
  it("renders nothing when the daemon reported no spawn instant", () => {
    expect(displayUptime(undefined, NOW)).toBeUndefined();
  });

  /**
   * `DesktopAgentDto` is a TypeScript assertion about a shape, not a validated
   * value, so the same unusable values `displayActivity` refuses are refused
   * here — because both go through ONE shared guard rather than two copies of
   * one policy.
   */
  it("renders nothing for a value that is not a usable instant", () => {
    expect(displayUptime(Number.NaN, NOW)).toBeUndefined();
    expect(displayUptime(Number.POSITIVE_INFINITY, NOW)).toBeUndefined();
    expect(displayUptime(Number.NEGATIVE_INFINITY, NOW)).toBeUndefined();
    // Outside `Date`'s ±100,000,000-day range, where `toISOString()` throws.
    expect(displayUptime(8.65e15, NOW)).toBeUndefined();
    expect(displayUptime(-8.65e15, NOW)).toBeUndefined();
    expect(displayUptime(Number.MAX_SAFE_INTEGER, NOW)).toBeUndefined();
  });

  /**
   * The identical clock-skew rule, on the identical boundary — pinned here as
   * well as on `displayActivity` so a future edit that forks the policy fails
   * rather than quietly leaving the two columns disagreeing about the same
   * skew. A spawn instant is stamped by the daemon itself rather than by a hook
   * process, so it is skewed by one clock rather than two; that is a narrower
   * gap inside the same tolerance, not a reason for a second policy.
   */
  it("absorbs ordinary clock skew and refuses to relativise anything beyond it", () => {
    expect(displayUptime(NOW + 1, NOW)?.label).toBe("<1m");
    expect(displayUptime(NOW + CLOCK_SKEW_TOLERANCE_MS, NOW)?.label).toBe("<1m");
    expect(displayUptime(NOW + CLOCK_SKEW_TOLERANCE_MS + 1, NOW)).toBeUndefined();
    expect(displayUptime(NOW + 60 * 60_000, NOW)).toBeUndefined();
    expect(displayUptime(NOW + 3650 * 24 * 60 * 60_000, NOW)).toBeUndefined();
  });

  it("defaults `now` to the real clock, so callers need not pass one", () => {
    expect(displayUptime(Date.now())?.label).toBe("<1m");
  });
});

/**
 * PRD #1105 moved this off `AgentOverview` because the agent pane became its
 * second caller: a pane for an agent on a daemon this app is not attached to
 * names that daemon inside a sentence. One function, so the header and the
 * sentence cannot spell the same deck two ways.
 */
describe("deckName", () => {
  /** Scenario: Names a local deck by the word and a remote one by its address. */
  it("names a local deck by the word and a remote one by its address", () => {
    expect(deckName({})).toBe("Local daemon");
    expect(deckName({ deckKind: "local", socketPath: "/run/user/1000/dot-agent-deck.sock" })).toBe("Local daemon");
    expect(deckName({ deckKind: "remote", socketPath: "dev@build-box" })).toBe("dev@build-box");
    expect(deckName({ deckKind: "remote", socketPath: "ops@edge-3:2222" })).toBe("ops@edge-3:2222");
  });

  /**
   * A remote deck with no address yet is a configured row `Test connection` has
   * not filled in, and one whose label renders as nothing at all is the
   * `displayIdentity` case — both read as the same honest words rather than as
   * a blank header cell, or as a gap in the middle of the pane's sentence.
   */
  /** Scenario: Falls back to the same words for an addressless deck and an invisible label. */
  it("falls back to the same words for an addressless deck and an invisible label", () => {
    expect(deckName({ deckKind: "remote" })).toBe("Remote daemon");
    expect(deckName({ deckKind: "remote", socketPath: "" })).toBe("Remote daemon");
    expect(deckName({ deckKind: "remote", socketPath: "\u200b\u200c\u200d\ufeff" })).toBe("Remote daemon");
  });

  /**
   * Bounded at the path budget plus the one character `clampText` appends as
   * its elision marker. A remote label came through a validated ASCII charset,
   * so this is the module's rule applied at the render seam rather than a
   * judgement about this field — and the pane now prints it inside a sentence,
   * which is a second reason not to let it be unbounded.
   */
  it("bounds a remote label the same way every other daemon-supplied path is bounded", () => {
    const long = `dev@${"h".repeat(DISPLAY_LIMITS.path * 2)}`;
    const named = deckName({ deckKind: "remote", socketPath: long });
    expect(Array.from(named)).toHaveLength(DISPLAY_LIMITS.path + 1);
    expect(named.endsWith("…")).toBe(true);
  });
});

describe("displayBackgroundWork", () => {
  /** A fixed "now", so every case below is arithmetic rather than a race. */
  const NOW = Date.parse("2026-09-01T12:00:00.000Z");
  const label = (commands: number, subagents: number, sinceMs?: number) =>
    displayBackgroundWork({ commands, subagents, ...(sinceMs === undefined ? {} : { sinceMs }) }, NOW);

  /**
   * Issue #1678, CLAUDE.md rule 22: the TUI card's own cases
   * (`tests/render_dashboard.rs`, status/background/004), same inputs and the
   * same strings — the two clients must word one agent identically.
   */
  it("words the counts and the span exactly as the TUI card does", () => {
    expect(label(2, 1, NOW - 11_520_000)).toBe("Background: 2 commands, 1 subagent · 3h 12m");
    expect(label(1, 0, NOW - 240_000)).toBe("Background: 1 command · 4m");
    expect(label(0, 1, NOW - 240_000)).toBe("Background: 1 subagent · 4m");
    expect(label(0, 2, NOW + 30_000)).toBe("Background: 2 subagents · 0s");
    expect(label(1, 0, NOW + 60_001)).toBe("Background: 1 command");
    expect(label(1, 0)).toBe("Background: 1 command");
    expect(label(0, 0)).toBeUndefined();
  });

  /** The TUI's `format_elapsed` vocabulary at each of its boundaries, floored. */
  it("uses the TUI's span vocabulary, never the uptime column's single unit", () => {
    expect(label(1, 0, NOW)).toBe("Background: 1 command · 0s");
    expect(label(1, 0, NOW - 59_999)).toBe("Background: 1 command · 59s");
    expect(label(1, 0, NOW - 60_000)).toBe("Background: 1 command · 1m");
    expect(label(1, 0, NOW - 270_000)).toBe("Background: 1 command · 4m 30s");
    expect(label(1, 0, NOW - 3_600_000)).toBe("Background: 1 command · 1h");
    expect(label(3, 4, NOW - 50 * 3_600_000 - 60_000)).toBe("Background: 3 commands, 4 subagents · 50h 1m");
  });

  /**
   * The shared clock-skew rule on its exact boundary: up to the tolerance
   * ahead reads `0s`, one millisecond further drops the span and keeps the
   * counts — the counts are true without it, a made-up span is not.
   */
  it("clamps a start inside the skew tolerance to 0s and drops one beyond it", () => {
    expect(label(1, 0, NOW + CLOCK_SKEW_TOLERANCE_MS)).toBe("Background: 1 command · 0s");
    expect(label(1, 0, NOW + CLOCK_SKEW_TOLERANCE_MS + 1)).toBe("Background: 1 command");
  });

  it("drops a span that is not a usable instant but keeps the counts", () => {
    expect(label(1, 0, Number.NaN)).toBe("Background: 1 command");
    expect(label(1, 0, Number.POSITIVE_INFINITY)).toBe("Background: 1 command");
    expect(label(1, 0, -8.65e15)).toBe("Background: 1 command");
  });

  it("renders nothing without a reading", () => {
    expect(displayBackgroundWork(undefined, NOW)).toBeUndefined();
  });
});
