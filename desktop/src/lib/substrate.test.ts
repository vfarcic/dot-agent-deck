import { describe, expect, it } from "vitest";
import reports from "../../../tests/fixtures/substrate-check-reports.json";
import networkWords from "../../../tests/fixtures/substrate-network-words.json";
import { FIXTURE_CHECK_REPORTS, FIXTURE_NETWORK_WORDS, FIXTURE_NOT_SENT, FIXTURE_UNREADABLE, fixtureSubstrateApi, fixtureUnconfirmed, normalizeSetReply, normalizeSettingsView, substrateDeckChoices } from "./substrate";

const DIGEST = "sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";

describe("substrateDeckChoices (PRD #2662)", () => {
  /** Scenario: with another deck listed before the selected one, the Substrate panel is offered the selected deck first, so it opens on it. */
  it("puts the selected deck first", () => {
    const fleet = ["other", "selected", "third"].map((label) => ({ id: `deck-${label}`, label, clusterDeck: true }));
    expect(substrateDeckChoices(fleet, "deck-selected").map((deck) => deck.id)).toEqual(["deck-selected", "deck-other", "deck-third"]);
  });

  /** Scenario: with no deck selected, or one the fleet does not list, the fleet's order is kept; a deck with no id yet, and a deck outside a cluster, are left out. */
  it("keeps the fleet's order otherwise and leaves out decks with no id or outside a cluster", () => {
    const fleet = [{ id: "a", label: "A", clusterDeck: true }, { label: "connecting", clusterDeck: true }, { id: "laptop", label: "Laptop" }, { id: "b", label: "B", clusterDeck: true }];
    expect(substrateDeckChoices(fleet, undefined)).toEqual([
      { id: "a", label: "A" },
      { id: "b", label: "B" },
    ]);
    expect(substrateDeckChoices(fleet, "gone").map((deck) => deck.id)).toEqual(["a", "b"]);
    expect(substrateDeckChoices(fleet, "a").map((deck) => deck.id)).toEqual(["a", "b"]);
  });
});

describe("the Substrate fixture (PRD #2662)", () => {
  /** Scenario: the check reports the preview answers for the docs screenshots are the ones in tests/fixtures/substrate-check-reports.json, which the TUI capture's daemon answers and substrate/check/005 rebuilds from the daemon's verdict functions. */
  it("answers the same check reports as the TUI's docs capture", () => {
    expect(FIXTURE_CHECK_REPORTS["router-pass"]).toEqual(reports["router-pass"]);
    expect(FIXTURE_CHECK_REPORTS["router-fail"]).toEqual(reports["router-fail"]);
    expect(FIXTURE_CHECK_REPORTS["credentials-granted"]).toEqual(reports["credentials-granted"]);
    expect(FIXTURE_CHECK_REPORTS["credentials-refused"]).toEqual(reports["credentials-refused"]);
    expect(FIXTURE_CHECK_REPORTS["certificates-allowed"]).toEqual(reports["certificates-allowed"]);
  });

  /** Scenario: what the preview answers a refused, unfinished or partly applied allow with, and the note it gives a network it could not update, are the sentences in tests/fixtures/substrate-network-words.json, which the TUI's docs captures wait for from the real daemon (PRD #2662 M5a). */
  it("answers allows in the words the TUI's docs captures read", () => {
    const { _comment, ...words } = networkWords;
    expect(_comment).toContain("docs screenshots");
    expect(FIXTURE_NETWORK_WORDS).toEqual(words);
  });

  /** Scenario: with substrate-check=router-pass the check answers every piece passing, with the daemon's labels, marks and verdict; router-fail fails only the router, with its remedy. */
  it("answers a named check report with the bridge's labels and marks", async () => {
    const pass = await fixtureSubstrateApi({ checkReport: "router-pass" }).test("deck");
    if (pass.state !== "answered") throw new Error("answered");
    expect(pass.answer.ok).toBe(true);
    expect(pass.answer.verdict).toBe("The deck can reach Substrate.");
    expect(pass.answer.pieces.find((p) => p.id === "router")).toMatchObject({ label: "Router", mark: "ok  ", state: "pass" });
    expect(pass.answer.pieces.find((p) => p.id === "router_scope")).toMatchObject({ label: "Router identity's reach", mark: "note" });

    const fail = await fixtureSubstrateApi({ checkReport: "router-fail" }).test("deck");
    if (fail.state !== "answered") throw new Error("answered");
    expect(fail.answer.ok).toBe(false);
    expect(fail.answer.verdict).toBe("The deck cannot use Substrate yet: fix what failed above, then test again.");
    expect(fail.answer.pieces.filter((p) => p.state === "fail").map((p) => p.id)).toEqual(["router"]);
    expect(fail.answer.pieces.find((p) => p.id === "router")?.remedy).toContain("CONNECT-TLS listener");
  });

  /** Scenario: an image given by tag alone is refused, as the daemon refuses it, with how to find its digest; the same image pinned by digest is saved. */
  it("refuses an image that is not pinned by digest", async () => {
    const api = fixtureSubstrateApi();
    await expect(api.set("deck", "image", "registry.example.test/agent:1")).rejects.toThrow(/not pinned by digest.*crane digest/);
    await expect(api.set("deck", "image", "registry.example.test/agent@sha256:abc")).rejects.toThrow("64 lowercase hex digits");
    const saved = await api.set("deck", "image", `registry.example.test/agent@${DIGEST}`);
    if (saved.state !== "answered") throw new Error("answered");
    expect(saved.answer.entries.find((e) => e.key === "image")).toMatchObject({ source: "set", value: `registry.example.test/agent@${DIGEST}` });
  });

  /** Scenario: with substrate-hold=image a save of image is sent and never answered, while a save of another key is answered at once. */
  it("leaves a held key's save unanswered", async () => {
    const api = fixtureSubstrateApi({ heldSaves: new Set(["image"]) });
    let answered = false;
    void api.set("deck", "image", `img@${DIGEST}`).then(() => { answered = true; });
    await expect(api.set("deck", "size.cpu", "2")).resolves.toMatchObject({ state: "answered" });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(answered).toBe(false);
  });

  /** Scenario: with substrate-unanswered=image a save of image is stored and answered as unconfirmed in the bridge's sentence for a lost reply, the settings read back show it, and a save of another key is answered as before. */
  it("stores an unanswered key's save and answers it as unconfirmed", async () => {
    const api = fixtureSubstrateApi({ unansweredSaves: new Set(["image"]) });
    await expect(api.set("deck", "size.cpu", "2")).resolves.toMatchObject({ state: "answered" });
    const reply = await api.set("deck", "image", `img@${DIGEST}`);
    expect(reply).toEqual({ state: "unconfirmed", message: fixtureUnconfirmed("image") });
    expect(fixtureUnconfirmed("image")).toBe(
      "image was not confirmed: no answer was read after the request was sent (malformed daemon response: daemon closed connection before sending RESP); unknown whether the daemon acted on it. It may or may not have been saved; the settings shown are read again from the deck.",
    );
    const stored = await api.settings("deck");
    if (stored.state !== "answered") throw new Error("answered");
    expect(stored.answer.entries.find((e) => e.key === "image")).toMatchObject({ source: "set", value: `img@${DIGEST}` });
  });
});

describe("the Substrate fixture's default size (PRD #2662 M9b)", () => {
  /** Scenario: a fixture deck shows its size as the real deck does after its first start: 2 CPU and 4Gi, set, because the deck saved the installation's size. Clearing either is refused, and the size stays set. */
  it("starts with the installation's size saved, as a deck does after its first start", async () => {
    const api = fixtureSubstrateApi();
    const shown = await api.settings("deck");
    if (shown.state !== "answered") throw new Error("answered");
    expect(shown.answer.entries.find((e) => e.key === "size.cpu")).toMatchObject({ source: "set", value: "2" });
    expect(shown.answer.entries.find((e) => e.key === "size.memory")).toMatchObject({ source: "set", value: "4Gi" });
    await expect(api.set("deck", "size.memory", "")).rejects.toThrow("give it a new value instead of clearing it");
    const after = await api.settings("deck");
    if (after.state !== "answered") throw new Error("answered");
    expect(after.answer.entries.find((e) => e.key === "size.memory")).toMatchObject({ source: "set", value: "4Gi" });
  });
});

describe("the Substrate fixture's not-sent and unreadable outcomes (PR #2732 review)", () => {
  /** Scenario: with substrate-unsent=image a save of image is refused as never sent, in the bridge's words (`substrate::tests::the_screenshot_sentences_are_the_bridge_s` pins the same text), and nothing is stored. */
  it("refuses an unsent key's save as not sent and stores nothing", async () => {
    const api = fixtureSubstrateApi({ unsentSaves: new Set(["image"]) });
    await expect(api.set("deck", "image", `img@${DIGEST}`)).rejects.toThrow(FIXTURE_NOT_SENT);
    expect(FIXTURE_NOT_SENT).toBe("it was not sent to the deck (daemon returned error: the deck is not accepting new connections right now). The edit is still open: save it again.");
    const stored = await api.settings("deck");
    if (stored.state !== "answered") throw new Error("answered");
    expect(stored.answer.entries.find((e) => e.key === "image")).toMatchObject({ source: "unset" });
  });

  /** Scenario: with substrate-unreadable=1 readings succeed until a save is answered as unconfirmed, then fail with the bridge's sentence for a reading closed without an answer. */
  it("fails readings after an unconfirmed save", async () => {
    const api = fixtureSubstrateApi({ unansweredSaves: new Set(["image"]), unreadableAfterUnconfirmed: true });
    await expect(api.settings("deck")).resolves.toMatchObject({ state: "answered" });
    await api.set("deck", "image", `img@${DIGEST}`);
    await expect(api.settings("deck")).rejects.toThrow(FIXTURE_UNREADABLE);
    expect(FIXTURE_UNREADABLE).toBe("no answer was read after the request was sent (malformed daemon response: daemon closed connection before sending RESP); unknown whether the daemon acted on it");
  });
});

describe("normalizeSetReply (PRD #2662)", () => {
  /** Scenario: the bridge answers a change it could not confirm; the panel reads it as unconfirmed with the bridge's sentence, and still reads an answered change as before. */
  it("reads an unconfirmed change and an answered one", () => {
    expect(normalizeSetReply({ state: "unconfirmed", message: "image was not confirmed: x." })).toEqual({ state: "unconfirmed", message: "image was not confirmed: x." });
    const answered = normalizeSetReply({ state: "answered", answer: { file: "f", entries: [], problems: [] } });
    expect(answered).toEqual({ state: "answered", answer: { file: "f", entries: [], problems: [] } });
    expect(() => normalizeSetReply({ state: "other" })).toThrow();
  });
});
