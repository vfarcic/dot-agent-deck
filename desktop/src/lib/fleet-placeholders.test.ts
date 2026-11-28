import { describe, expect, it } from "vitest";
import fixture from "../../../tests/fixtures/fleet_view/placeholders.json";
import { fleetPlaceholders, fleetPromptText, fleetPromptValues } from "../components/FleetView";

describe("desktop/fleet-view — one placeholder grammar with the daemon (round 10 of the 2026-11-28 review)", () => {
  /// Scenario: read tests/fixtures/fleet_view/placeholders.json, the file the daemon's unit test also reads. For every case the desktop lists the same placeholders, fills the same text (or none while one is empty), and checks values only at real placeholders — a brace run the daemon keeps as literal text is literal here too.
  it("lists and fills placeholders exactly as the shared fixture says", () => {
    expect(fixture.cases.length).toBeGreaterThan(0);
    for (const { name, text, placeholders, values, filled } of fixture.cases) {
      const held = new Map<string, unknown>(Object.entries(values));
      expect(fleetPlaceholders(text), name).toEqual(placeholders);
      expect(fleetPromptText(text, held) ?? null, name).toBe(filled);
      expect(Object.keys(fleetPromptValues(text, held)).sort(), name).toEqual([...new Set(placeholders)].filter((path) => held.has(path)).sort());
    }
  });
});
