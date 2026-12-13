import { beforeEach, describe, expect, it } from "vitest";
import { arrangeDecks, currentDeckOrder, DECK_ORDER_STORAGE_KEY, moveDeckInOrder, readStoredDeckOrder, setDeckOrder, withNewDecks } from "./deckOrder";

const id = (deck: { id?: string }) => deck.id;

beforeEach(() => window.localStorage.clear());

describe("the saved deck order (issue #2801)", () => {
  /// Scenario: arrange decks by a saved order that names some of them. The named ones come first in the saved order, then the others in the order they came in, a deck with no id among them.
  it("arranges named decks by the order and keeps the rest in arrival order after them", () => {
    const decks = [{ id: "c" }, {}, { id: "a" }, { id: "new" }, { id: "b" }];
    expect(arrangeDecks(decks, id, ["a", "gone", "b", "c"])).toEqual([{ id: "a" }, { id: "b" }, { id: "c" }, {}, { id: "new" }]);
  });

  /// Scenario: record the decks a fleet shows into a saved order. A new deck is added last, each once; an order that already holds every one comes back as the same array.
  it("adds only decks it has not seen, last, and keeps the same array when there are none", () => {
    const order = ["a", "b"];
    expect(withNewDecks(order, ["b", "a", undefined])).toBe(order);
    expect(withNewDecks(order, ["c", "a", "d", "c"])).toEqual(["a", "b", "c", "d"]);
  });

  /// Scenario: move a deck up, down and to a position among the decks shown, while another deck in the saved order is not shown. The shown decks change places; the hidden one keeps its slot; a move past either end, or of a deck not shown, changes nothing.
  it("moves a deck among the shown ones and leaves a hidden deck in its slot", () => {
    const order = ["a", "hidden", "b", "c"];
    const shown = ["a", "b", "c"];
    expect(moveDeckInOrder(order, shown, "c", "up")).toEqual(["a", "hidden", "c", "b"]);
    expect(moveDeckInOrder(order, shown, "a", "down")).toEqual(["b", "hidden", "a", "c"]);
    expect(moveDeckInOrder(order, shown, "c", { to: 0 })).toEqual(["c", "hidden", "a", "b"]);
    expect(moveDeckInOrder(order, shown, "a", { to: 99 })).toEqual(["b", "hidden", "c", "a"]);
    expect(moveDeckInOrder(order, shown, "a", "up")).toBeUndefined();
    expect(moveDeckInOrder(order, shown, "c", "down")).toBeUndefined();
    expect(moveDeckInOrder(order, shown, "b", { to: 1 })).toBeUndefined();
    expect(moveDeckInOrder(order, shown, "hidden", "up")).toBeUndefined();
  });

  /// Scenario: move a deck the saved order has not recorded yet. It is recorded with the move, so the result names every shown deck.
  it("records a shown deck the order did not hold yet", () => {
    expect(moveDeckInOrder(["a"], ["a", "b"], "b", "up")).toEqual(["b", "a"]);
  });

  /// Scenario: read back a saved order written by hand or by another build: duplicates, non-strings and empty ids are dropped, garbage reads as no order, and a long list is read whole.
  it("reads back only what is usable, and does not cut a long list", () => {
    expect(readStoredDeckOrder(JSON.stringify({ decks: ["a", 3, "", "a", "b"] }))).toEqual(["a", "b"]);
    expect(readStoredDeckOrder("not json")).toEqual([]);
    expect(readStoredDeckOrder(JSON.stringify(["a"]))).toEqual([]);
    expect(readStoredDeckOrder(null)).toEqual([]);
    const long = Array.from({ length: 500 }, (_, at) => `d${at}`);
    expect(readStoredDeckOrder(JSON.stringify({ decks: long }))).toEqual(long);
  });

  /// Scenario: hundreds of decks recorded, most of them no longer shown, and one more appears. Every id is kept, so a deck hidden by a one-daemon selection, or not yet back in the fleet, never loses its place; and recording the same decks again changes nothing, so the dashboard settles.
  it("keeps every recorded deck however many, and settles", () => {
    const old = Array.from({ length: 500 }, (_, at) => `old${at}`);
    const recorded = withNewDecks(old, ["old7", "new"]);
    expect(recorded).toEqual([...old, "new"]);
    expect(withNewDecks(recorded, ["old7", "new"])).toBe(recorded);
    const shown = Array.from({ length: 300 }, (_, at) => `d${at}`);
    const many = withNewDecks([], shown);
    expect(withNewDecks(many, shown)).toBe(many);
    expect(arrangeDecks(shown, (id) => id, many)).toEqual(shown);
  });

  /// Scenario: save an order and read it back. It is kept in local storage under its own key, so it outlives the window.
  it("saves to local storage", () => {
    setDeckOrder(["b", "a"]);
    expect(window.localStorage.getItem(DECK_ORDER_STORAGE_KEY)).toBe(JSON.stringify({ decks: ["b", "a"] }));
    expect(currentDeckOrder()).toEqual(["b", "a"]);
  });
});
