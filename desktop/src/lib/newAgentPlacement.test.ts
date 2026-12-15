/*
 * PRD #2662 (e2efix round 3): every combination of what the New agent form
 * starts, what the person asked for and what the deck's newest options read
 * says. The TUI's `decide_placement_never_sends_local_unless_the_form_shows_it`
 * (`src/ui.rs`) checks the same table.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { decidePlacement, type PlacementAvailability, type PlacementDecision, type PlacementFormKind, type RequestedPlacement, type RunIn } from "./newAgentPlacement";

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
        // Nothing is known about the deck: a mode's agent starts here and the
        // form says so; nothing else starts (e2efix round 4, R3-1).
        if (kind === "mode") {
          expect(view.start, at).toEqual({ ok: true, runsIn: "local" });
          expect(view.modeRunsLocally, at).toBe(true);
        } else {
          expect(view.start.ok, at).toBe(false);
        }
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

/*
 * PRD #2662 (e2efix round 4), CLAUDE.md rule 22: both clients' tables over the
 * same rows. `newAgentPlacement.table.json` holds every input this test
 * enumerates and the decision for it; the TUI's
 * `decide_placement_agrees_with_the_desktop_table` (`src/ui.rs`) runs its own
 * `decide_placement` over the same file. A change to one table fails here or
 * there until the other changes with it. `UPDATE_PLACEMENT_TABLE=1 npx vitest
 * run src/lib/newAgentPlacement.test.ts` rewrites the file from this client's
 * table.
 */
const TABLE = resolve("src/lib/newAgentPlacement.table.json");

type TableRow = {
  kind: PlacementFormKind;
  requested: RequestedPlacement;
  read: PlacementAvailability["read"];
  hasOptions: boolean;
  offer: PlacementAvailability["offer"];
  defaultRunsIn: RunIn | null;
  row: PlacementDecision["row"];
  shown: RunIn;
  modeRunsLocally: boolean;
  start: string;
};

function tableRows(): TableRow[] {
  const rows: TableRow[] = [];
  for (const kind of KINDS) for (const requested of REQUESTS) for (const read of READS) for (const hasOptions of [true, false]) for (const { offer, defaultRunsIn } of OFFERS) {
    const view = decidePlacement(kind, requested, { read, hasOptions, offer, defaultRunsIn });
    const start = view.start.ok ? view.start.runsIn ?? "none" : `refused:${view.start.why}`;
    rows.push({ kind, requested, read, hasOptions, offer, defaultRunsIn: defaultRunsIn ?? null, row: view.row, shown: view.shown, modeRunsLocally: view.modeRunsLocally, start });
  }
  return rows;
}

describe("the placement table both clients share", () => {
  it("is this client's decidePlacement, row for row, over every input", () => {
    const rows = tableRows();
    if (process.env.UPDATE_PLACEMENT_TABLE === "1") {
      writeFileSync(TABLE, `[\n${rows.map((row) => `  ${JSON.stringify(row)}`).join(",\n")}\n]\n`);
    }
    const shared = JSON.parse(readFileSync(TABLE, "utf8")) as TableRow[];
    expect(shared).toHaveLength(3 * 3 * 3 * 2 * 5);
    expect(shared).toEqual(rows);
  });
});
