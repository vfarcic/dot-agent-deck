import { describe, expect, it } from "vitest";
import { substrateDeckChoices } from "./substrate";

describe("substrateDeckChoices (PRD #2662)", () => {
  /** Scenario: with another deck listed before the selected one, the Substrate panel is offered the selected deck first, so it opens on it. */
  it("puts the selected deck first", () => {
    const fleet = [
      { id: "deck-other", label: "other" },
      { id: "deck-selected", label: "selected" },
      { id: "deck-third", label: "third" },
    ];
    expect(substrateDeckChoices(fleet, "deck-selected").map((deck) => deck.id)).toEqual(["deck-selected", "deck-other", "deck-third"]);
  });

  /** Scenario: with no deck selected, or one the fleet does not list, the fleet's order is kept; a deck with no id yet is left out. */
  it("keeps the fleet's order otherwise and leaves out decks with no id", () => {
    const fleet = [{ id: "a", label: "A" }, { label: "connecting" }, { id: "b", label: "B" }];
    expect(substrateDeckChoices(fleet, undefined)).toEqual([
      { id: "a", label: "A" },
      { id: "b", label: "B" },
    ]);
    expect(substrateDeckChoices(fleet, "gone").map((deck) => deck.id)).toEqual(["a", "b"]);
    expect(substrateDeckChoices(fleet, "a").map((deck) => deck.id)).toEqual(["a", "b"]);
  });
});
