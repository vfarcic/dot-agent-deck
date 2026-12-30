import { describe, expect, it } from "vitest";
import policy from "../../../tests/fixtures/fleet_view/text_policy.json";
import { FLEET_REFUSED_RANGES, FLEET_WHITESPACE_RANGES, fleetProse, fleetRefusedChar, fleetTypedProblem } from "./fleetLimits";

/** `"0600-0605"` as `[0x600, 0x605]`, `"00AD"` as `[0xad, 0xad]`. */
const parseRanges = (list: readonly string[]) => list.map((entry) => {
  const [lo, hi = lo] = entry.split("-");
  return [Number.parseInt(lo, 16), Number.parseInt(hi, 16)];
});
const hex = (char: string | undefined) => (char === undefined ? undefined : (char.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0"));

describe("desktop/fleet-view — one character policy with the daemon (round 4 of the 2026-11-28 review, finding 4)", () => {
  /// Scenario: read tests/fixtures/fleet_view/text_policy.json, the file the daemon's unit test also reads. The desktop's tables equal its tables, every text it accepts is accepted, and every text it refuses is refused at the character it names.
  it("the tables and verdicts match the shared fixture", () => {
    expect(FLEET_REFUSED_RANGES).toEqual(parseRanges(policy.refused));
    expect(FLEET_WHITESPACE_RANGES).toEqual(parseRanges(policy.whitespace));
    for (const { name, text } of policy.accept) expect(fleetRefusedChar(text), name).toBeUndefined();
    for (const { name, text, at } of policy.refuse) expect(hex(fleetRefusedChar(text)), name).toBe(at);
  });

  /// Scenario: walk every code point. Each one this runtime's Unicode data calls a control, a format character, a line or paragraph separator or default-ignorable is in the refused table, apart from the tab, the line break, the two joiners and the two emoji selectors, and nothing else is.
  it("the refused table is the runtime's invisible set less the contextual characters", () => {
    const invisible = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u;
    const contextual = new Set([0x09, 0x0a, 0x200c, 0x200d, 0xfe0e, 0xfe0f]);
    const inTable = (cp: number) => FLEET_REFUSED_RANGES.some(([lo, hi]) => cp >= lo && cp <= hi);
    const mismatched: string[] = [];
    for (let cp = 0; cp <= 0x10ffff; cp++) {
      if (cp >= 0xd800 && cp <= 0xdfff) continue;
      const expected = invisible.test(String.fromCodePoint(cp)) && !contextual.has(cp);
      if (expected !== inTable(cp)) mismatched.push(cp.toString(16));
    }
    expect(mismatched).toEqual([]);
  });

  /// Scenario: type a family emoji, a keycap and a Persian word into a Fleet TextField; then a lone joiner at the end and a repeated selector. The first three are sendable; the field names the joiner and the selector and says why.
  it("a TextField takes joined text and names a stray joiner or selector", () => {
    expect(fleetTypedProblem("Ship \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", false)).toBeUndefined();
    expect(fleetTypedProblem("Option 1\u{FE0F}\u{20E3}", false)).toBeUndefined();
    expect(fleetTypedProblem("\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}", false)).toBeUndefined();
    expect(fleetTypedProblem("Ship\u{200D}", false)).toMatch(/a joiner you cannot see \(U\+200D\) that is not between two visible characters, shown as ⟦U\+200D⟧/);
    expect(fleetTypedProblem("\u{2764}\u{FE0F}\u{FE0F}", false)).toMatch(/a variation selector you cannot see \(U\+FE0F\)/);
    expect(fleetTypedProblem("\u{0600}12", false)).toMatch(/U\+0600/);
  });

  /// Scenario: a text to send holds one half of a character that takes two units: the first half, the second, at the end, or the two the wrong way round. Each is refused with the reason; the whole character is sendable.
  it("a text with half of a character is refused, never repaired", () => {
    for (const text of ["Ship \uD83D now", "Ship \uDEA2 now", "Ship \uD83D", "\uDEA2\uD83D", "\uD83D\uD83D\uDEA2"]) {
      expect(fleetTypedProblem(text, true), JSON.stringify(text)).toMatch(/half of a character/);
      expect(fleetTypedProblem(text, false), JSON.stringify(text)).toMatch(/half of a character/);
    }
    expect(fleetTypedProblem("Ship \uD83D\uDEA2 now", true)).toBeUndefined();
  });

  /// Scenario: draw prose holding a tab, a line break, a family emoji and a zero-width space. The tab, the line break and the emoji's joiners are kept; the zero-width space is dropped.
  it("prose keeps tabs, line breaks and joined emoji, and drops what the policy refuses", () => {
    expect(fleetProse("git\tstatus\nthen \u{1F468}\u{200D}\u{1F469}")).toBe("git\tstatus\nthen \u{1F468}\u{200D}\u{1F469}");
    expect(fleetProse("Hold\u{200B} #2523\u{202E}")).toBe("Hold #2523"); // theme-invariant: a PR number in prompt text, not a colour.
  });
});
