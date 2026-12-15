/*
 * PRD #2662 (e2efix round 3): every combination of what the New agent form
 * starts, what the person asked for and what the deck's newest options read
 * says. The TUI's `decide_placement_never_sends_local_unless_the_form_shows_it`
 * (`src/ui.rs`) checks the same table.
 */
import { describe, expect, it } from "vitest";
import { decidePlacement, type PlacementAvailability, type PlacementFormKind, type RequestedPlacement, type RunIn } from "./newAgentPlacement";

const KINDS: PlacementFormKind[] = ["plain", "mode", "orchestration"];
const REQUESTS: RequestedPlacement[] = ["default", "local", "substrate"];
const READS: PlacementAvailability["read"][] = ["pending", "answered", "failed"];
const OFFERS: { offer: PlacementAvailability["offer"]; defaultRunsIn?: RunIn }[] = [
  { offer: "offered" },
  { offer: "offered", defaultRunsIn: "local" },
  { offer: "offered", defaultRunsIn: "substrate" },
  { offer: "setup" },
  { offer: "none" },
];

describe("decidePlacement", () => {
  it("never sends Local, or no placement, unless the form shows Local or no Substrate is in play", () => {
    let cases = 0;
    for (const kind of KINDS) for (const requested of REQUESTS) for (const read of READS) for (const hasOptions of [true, false]) for (const { offer, defaultRunsIn } of OFFERS) {
      cases += 1;
      const availability: PlacementAvailability = { read, hasOptions, offer, defaultRunsIn };
      const view = decidePlacement(kind, requested, availability);
      const at = JSON.stringify({ kind, requested, availability, view });
      const inPlay = offer !== "none" || requested === "substrate";
      if (!hasOptions) {
        expect(view.start.ok, at).toBe(false);
        continue;
      }
      if (!view.start.ok) {
        expect(kind, at).toBe("plain");
        expect(requested, at).not.toBe("local");
        expect(read !== "answered" || (requested === "substrate" && offer !== "offered"), at).toBe(true);
      } else if (view.start.runsIn === undefined) {
        expect(kind, at).toBe("orchestration");
      } else if (view.start.runsIn === "substrate") {
        expect(kind, at).toBe("plain");
        expect(view.row, at).toBe("choice");
        expect(view.shown, at).toBe("substrate");
        expect(read === "answered" && offer === "offered", at).toBe(true);
      } else {
        if (kind === "plain") {
          expect(requested, at).not.toBe("substrate");
          const showsLocal = ((view.row === "choice" || view.row === "setup") && view.shown === "local") || (view.row === "hidden" && !inPlay);
          expect(showsLocal, at).toBe(true);
        } else {
          expect(kind, at).toBe("mode");
          expect(view.modeRunsLocally || !inPlay, at).toBe(true);
        }
      }
      if (kind === "plain" && requested === "substrate") {
        expect(view.row === "choice" || view.row === "asked", at).toBe(true);
        expect(view.shown, at).toBe("substrate");
      }
    }
    expect(cases).toBe(3 * 3 * 3 * 2 * 5);
  });
});
