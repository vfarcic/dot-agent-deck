import { beforeEach, describe, expect, it } from "vitest";
import { arrangeDecks, currentDeckOrder, DECK_ORDER_MAX, DECK_ORDER_STORAGE_KEY, moveDeckInOrder, readStoredDeckOrder, setDeckOrder, withNewDecks } from "./deckOrder";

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
    expect(withNewDecks(order, ["b", "a", undefined], true)).toBe(order);
    expect(withNewDecks(order, ["c", "a", "d", "c"], true)).toEqual(["a", "b", "c", "d"]);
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

  /// Scenario: read back a saved order written by hand or by another build: duplicates, non-strings and empty ids are dropped, garbage reads as no order, and a list longer than the cap is read whole, since cutting it on read could drop a deck on screen.
  it("reads back only what is usable, and does not cut a long list", () => {
    expect(readStoredDeckOrder(JSON.stringify({ decks: ["a", 3, "", "a", "b"] }))).toEqual(["a", "b"]);
    expect(readStoredDeckOrder("not json")).toEqual([]);
    expect(readStoredDeckOrder(JSON.stringify(["a"]))).toEqual([]);
    expect(readStoredDeckOrder(null)).toEqual([]);
    const long = Array.from({ length: DECK_ORDER_MAX + 5 }, (_, at) => `d${at}`);
    expect(readStoredDeckOrder(JSON.stringify({ decks: long }))).toEqual(long);
  });

  /// Scenario: a full saved order meets a new deck while every configured deck is shown. It lets go of the oldest decks not shown, never one on screen; and with more decks shown than the cap, recording them twice adds nothing the second time, so the dashboard settles instead of rotating its sections on every render.
  it("past the cap, lets go of decks not shown and settles with more decks shown than the cap", () => {
    const old = Array.from({ length: DECK_ORDER_MAX }, (_, at) => `old${at}`);
    expect(withNewDecks(old, ["old0", "new"], true)).toEqual(["old0", ...old.slice(2), "new"]);

    const shown = Array.from({ length: DECK_ORDER_MAX + 1 }, (_, at) => `d${at}`);
    const recorded = withNewDecks(["gone"], shown, true);
    expect(recorded).toEqual(shown);
    expect(withNewDecks(recorded, shown, true)).toBe(recorded);
    expect(arrangeDecks(shown, (id) => id, recorded)).toEqual(shown);
  });

  /// Scenario: the saved order is full and the user selects one new daemon on its own. The others are not shown but may still be configured, so none is let go of; back on All daemons, the oldest decks no longer configured go and every configured one keeps its place.
  it("lets go of nothing while one daemon is selected, and trims once every deck is shown", () => {
    const configured = ["keep0", "keep1"];
    const removed = Array.from({ length: DECK_ORDER_MAX - configured.length }, (_, at) => `removed${at}`);
    const full = [...configured, ...removed];
    const alone = withNewDecks(full, ["new"], false);
    expect(alone).toEqual([...full, "new"]);
    const back = withNewDecks(alone, [...configured, "new"], true);
    expect(back).toEqual([...configured, ...removed.slice(1), "new"]);
    expect(back).toHaveLength(DECK_ORDER_MAX);
    expect(arrangeDecks(["new", "keep1", "keep0"], (id) => id, back)).toEqual(["keep0", "keep1", "new"]);
  });

  /// Scenario: a saved order over the cap, after daemons were removed, with no new deck to record. Once every deck is shown it is cut back to the cap all the same, and a second pass changes nothing.
  it("trims an over-cap order with nothing new once every deck is shown", () => {
    const order = Array.from({ length: DECK_ORDER_MAX + 3 }, (_, at) => `d${at}`);
    const shown = ["d0", "d1"];
    expect(withNewDecks(order, shown, false)).toBe(order);
    const trimmed = withNewDecks(order, shown, true);
    expect(trimmed).toEqual(["d0", "d1", ...order.slice(5)]);
    expect(withNewDecks(trimmed, shown, true)).toBe(trimmed);
  });

  /// Scenario: save an order and read it back. It is kept in local storage under its own key, so it outlives the window.
  it("saves to local storage", () => {
    setDeckOrder(["b", "a"]);
    expect(window.localStorage.getItem(DECK_ORDER_STORAGE_KEY)).toBe(JSON.stringify({ decks: ["b", "a"] }));
    expect(currentDeckOrder()).toEqual(["b", "a"]);
  });
});
