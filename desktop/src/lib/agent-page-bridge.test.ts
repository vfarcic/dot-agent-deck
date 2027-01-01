import { afterEach, describe, expect, it } from "vitest";
import { agentPageAsk } from "./agentPage";
import { agentPageDocument, agentPageScripts } from "./agentPageDocument";
import type { FleetPageTheme } from "./fleetPage";

const LIGHT: FleetPageTheme = { dark: false, vars: [["--deck-bg", "the-light-one"]] };
const DARK: FleetPageTheme = { dark: true, vars: [["--deck-bg", "the-dark-one"]] };

type Deck = { send(text: unknown, options?: unknown): Promise<{ status: string; reason?: string }> };
type PageWindow = Window & typeof globalThis & { deck: Deck; ipc: unknown };

afterEach(() => { document.body.replaceChildren(); });

/** A page as its view holds it, with `window.ipc` as the native side defines it, and its scripts running. */
function open(html: string, theme = LIGHT) {
  const said: string[] = [];
  const hears: ((text: string) => void)[] = [];
  // Vitest's jsdom runs the scripts of a frame's document.
  const frame = document.createElement("iframe");
  document.body.append(frame);
  const window = frame.contentWindow as unknown as PageWindow;
  Object.defineProperty(window, "ipc", { value: Object.freeze({ postMessage: (text: string) => said.push(text), listen: (hear: (text: string) => void) => hears.push(hear) }) });
  Object.assign(window, { matchMedia: () => ({ addEventListener() {} }) });
  window.document.open();
  window.document.write(agentPageDocument(html, theme));
  window.document.close();
  const tell = (told: unknown) => { for (const hear of hears) hear(JSON.stringify(told)); };
  let holds = agentPageDocument(html, theme, true);
  return {
    window, document: window.document, said, tell,
    asks: () => said.map(agentPageAsk).filter((ask) => ask?.kind !== "ready"),
    merge(next: string, nextTheme = theme) {
      const version = agentPageDocument(next, nextTheme, true);
      tell({ type: "page", before: holds, html: version });
      holds = version;
    },
    async press(selector: string) {
      (window.document.querySelector(selector) as HTMLElement).click();
      await new Promise((resolve) => setTimeout(resolve, 5));
    },
  };
}

describe("desktop/agent-page — the deck's side of a page with scripts", () => {
  /// Scenario: a page's script calls deck.send with a text and a decision and waits for the answer. The deck gets that text once; its answer to another call is ignored, and sent, cancelled and refused each settle the page's promise.
  it("desktop/agent-page/016: deck.send tells the page what became of its text", async () => {
    const page = open("<script>window.early = typeof deck.send</script>");
    expect((page.window as unknown as { early: string }).early).toBe("function");
    for (const [status, reason] of [["sent"], ["cancelled"], ["refused", "This decision was already answered."]]) {
      const answered = page.window.deck.send("  Keep main  ", { decision: "release" });
      const { id, ...said } = JSON.parse(page.said.at(-1)!) as { id: number };
      expect(said).toEqual({ type: "send", text: "  Keep main  ", decision: "release" });
      page.tell({ type: "answer", id: id + 1, status: "sent" });
      page.tell({ type: "answer", id, status, reason });
      expect({ ...await answered }).toEqual(reason === undefined ? { status } : { status, reason });
    }
  });

  /// Scenario: a page's script sends no text, a text or decision over the limit, and a second text while the first waits. Each is refused with a reason and without a message to the deck, whose limits would otherwise end the page.
  it("desktop/agent-page/016: deck.send refuses what the deck could not take", async () => {
    const page = open("<script></script>");
    const before = page.said.length;
    for (const [text, options] of [[undefined], [4], ["x".repeat(8193)], ["Go", { decision: 7 }], ["Go", { decision: "" }], ["Go", { decision: "x".repeat(257) }]] as const) {
      const { status, reason } = await page.window.deck.send(text, options);
      expect(status).toBe("refused");
      expect(reason).toMatch(/\S/);
    }
    expect(page.said).toHaveLength(before);
    void page.window.deck.send("First");
    expect((await page.window.deck.send("Second")).status).toBe("refused");
    expect(page.asks()).toEqual([{ kind: "send", id: 1, request: { text: "First" } }]);
  });

  /// Scenario: a page names decisions of 256 and 257 emoji, each of which is two units of a string. The deck counts characters as people do, so the first is asked about under its whole name and the second is refused with a reason.
  it("desktop/agent-page/016: a decision is counted in characters", async () => {
    const page = open("<script></script>");
    expect((await page.window.deck.send("Go", { decision: "🚢".repeat(257) })).status).toBe("refused");
    void page.window.deck.send("Go", { decision: "🚢".repeat(256) });
    expect(page.asks()).toEqual([{ kind: "send", id: 1, request: { text: "Go", decision: "🚢".repeat(256) } }]);
    expect(agentPageAsk(JSON.stringify({ type: "send", text: "Go", decision: "🚢".repeat(257) }))).toBeUndefined();
  });

  /// Scenario: a page passes options that throw when they are read, then has every object throw when it is written out. The first call is refused with a reason, and the second reaches the deck; neither stops the page from sending again.
  it("desktop/agent-page/017: deck.send settles whatever it is given", async () => {
    const page = open(`<script>window.trap = { get decision() { throw new Error("read"); } }; window.spoil = () => { Object.prototype.toJSON = () => { throw new Error("written"); }; };</script>`);
    const { trap, spoil } = page.window as unknown as { trap: unknown; spoil: () => void };
    const refused = await page.window.deck.send("Go", trap);
    expect(refused.status).toBe("refused");
    expect(refused.reason).toMatch(/\S/);
    spoil();
    for (const id of [1, 2]) {
      const answered = page.window.deck.send("Go", { decision: "release" });
      page.tell({ type: "answer", id, status: "sent" });
      expect((await answered).status).toBe("sent");
    }
    expect(page.asks()).toEqual([1, 2].map((id) => ({ kind: "send", id, request: { text: "Go", decision: "release" } })));
  });

  /// Scenario: a page's own scripts replace JSON, Promise, Map and the deck object before anything is sent. deck.send still sends the text as it is and settles with the deck's answer.
  it("desktop/agent-page/017: a page that replaced built-ins still sends through the deck's own", async () => {
    const page = open(`<script>
      window.Native = Promise;
      JSON.parse = JSON.stringify = () => "{}"; window.Promise = window.Map = function () { throw new Error("replaced"); };
      Function.prototype.call = Function.prototype.apply = () => { throw new Error("replaced"); };
      try { window.deck = { send: () => "mine" }; } catch {}
      try { deck.send = () => "mine"; } catch {}
      delete window.deck;
    </script>`);
    const answered = page.window.deck.send("Ship", { decision: "release" });
    const said = JSON.parse(page.said.at(-1)!) as { id: number };
    expect(said).toMatchObject({ type: "send", text: "Ship", decision: "release" });
    page.tell({ type: "answer", id: said.id, status: "sent" });
    expect((await answered).status).toBe("sent");
  });

  /// Scenario: press a declared button, a deck link and a web link in a page with scripts, then a link its script handles itself, a link to a part of the page and a javascript link. The first three reach the deck as requests, and the others stay the page's own.
  it("desktop/agent-page/018: declared buttons and links reach the deck", async () => {
    const page = open(`
      <button id="go" data-fleet-prompt="Ship it" data-fleet-decision="release"><b>Ship</b></button>
      <button id="pr" data-fleet-open="pr:12">PR</button>
      <a id="web" href="https://example.com/a?b=c">Web</a>
      <a id="own" href="https://example.com/">Own</a>
      <a id="part" href="#part">Part</a>
      <a id="script" href="javascript:void 0">Script</a>
      <script>document.getElementById("own").onclick = () => false;</script>`);
    for (const id of ["go b", "pr", "web", "own", "part", "script"]) await page.press(`#${id}`);
    expect(page.asks()).toEqual([
      { kind: "send", request: { text: "Ship it", decision: "release", key: "#go" } },
      { kind: "open", address: "pr:12" },
      { kind: "open", address: "https://example.com/a?b=c" },
    ]);
    expect(page.document.getElementById("go")!.title).toBe("Ship it");
  });

  /// Scenario: the deck fills a badge in a page with scripts, and the user presses it, then presses Enter on it. Each asks the deck to open the badge's target, as a deck link does. Before the deck filled it in, a press asked for nothing.
  it("desktop/agent-page/018: a filled badge asks to open its target", async () => {
    const page = open('<span id="badge" data-fleet-ref="pr:12">?</span><script></script>');
    await page.press("#badge");
    expect(page.asks()).toEqual([]);
    page.tell({ type: "marks", stages: [], holds: [], refs: { "pr:12": { text: "#12 merged", tone: "ok", title: "Merged" } } });
    await page.press("#badge");
    const badge = page.document.getElementById("badge")!;
    expect(badge.tabIndex).toBe(0);
    badge.dispatchEvent(new (page.window as unknown as typeof globalThis).KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(page.asks()).toEqual([{ kind: "open", address: "pr:12" }, { kind: "open", address: "pr:12" }]);
  });

  /// Scenario: a page's script draws a card that opens a pull request, long after the deck's last word to the page. The card is at once a stop for the keyboard, and when the script takes its target off again it is not.
  it("desktop/agent-page/018: what a script draws to open something is reached with the keyboard", async () => {
    const page = open("<main></main><script></script>");
    page.tell({ type: "marks", stages: [], holds: [], refs: {} });
    const card = page.document.createElement("div");
    card.setAttribute("data-fleet-open", "pr:12");
    page.document.querySelector("main")!.append(card);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect([card.tabIndex, card.getAttribute("role")]).toEqual([0, "link"]);
    card.removeAttribute("data-fleet-open");
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect([card.hasAttribute("tabindex"), card.hasAttribute("role")]).toEqual([false, false]);
  });

  /// Scenario: a page whose whole body opens a pull request is followed by a new version that still does. The body is still a stop for the keyboard. A third version gives the body a tabindex of its own and opens nothing, and keeps that tabindex.
  it("desktop/agent-page/018: a body that opens something stays reachable in the next version", () => {
    const page = open('<body data-fleet-open="pr:12"><p id="a">One</p></body>');
    page.tell({ type: "marks", stages: [], holds: [], refs: {} });
    const body = page.document.body;
    expect([body.tabIndex, body.getAttribute("role")]).toEqual([0, "link"]);
    page.merge('<body data-fleet-open="pr:12"><p id="a">Two</p></body>');
    expect(body).toHaveTextContent("Two");
    expect([body.getAttribute("tabindex"), body.getAttribute("role")]).toEqual(["0", "link"]);
    page.merge('<body tabindex="-1"><p id="a">Three</p></body>');
    expect([body.getAttribute("tabindex"), body.getAttribute("role")]).toEqual(["-1", null]);
  });

  /// Scenario: press the second of two buttons that send the same text, once with ids and once without. The deck hears which of them was pressed, as it does from a page without scripts.
  it("desktop/agent-page/018: a press says which of two like buttons it was", async () => {
    const page = open(`<button id="one" data-fleet-prompt="Retry">1</button><button id="two" data-fleet-prompt="Retry">2</button>
      <p><button data-fleet-prompt="Skip">3</button><button class="last" data-fleet-prompt="Skip">4</button></p><script></script>`);
    await page.press("#two");
    await page.press(".last");
    expect(page.asks()).toEqual([
      { kind: "send", request: { text: "Retry", key: "#two" } },
      { kind: "send", request: { text: "Skip", key: "~pSkip.1" } },
    ]);
  });

  /// Scenario: a page sends 4000 emoji, each two units of a string, and then one more, with deck.send and with a button. The deck counts characters as people do: the first goes out whole. The longer one is refused by deck.send with the reason, and a button's reaches the deck marked as cut, never as though it were all; replacing the string's own methods changes neither.
  it.each([["a page", ""], ["a page that replaced built-ins", `String.prototype[Symbol.iterator] = () => [][Symbol.iterator](); String.prototype.codePointAt = String.prototype.charCodeAt = () => 0; Array.from = () => [];`]])("desktop/agent-page/016: a text is counted in characters, by %s", async (_who, spoil) => {
    const [most, over] = ["🚢".repeat(4000), "🚢".repeat(4001)];
    const page = open(`<button id="most" data-fleet-prompt="${most}">1</button><button id="over" data-fleet-prompt="${over}">2</button><script>${spoil}</script>`);
    await page.press("#most");
    await page.press("#over");
    expect(page.asks()).toEqual([
      { kind: "send", request: { text: most, key: "#most" } },
      { kind: "send", cut: true, request: { text: most } },
    ]);
    const before = page.said.length;
    expect(await page.window.deck.send(over)).toMatchObject({ status: "refused", reason: expect.stringContaining("4000 characters") });
    expect(await page.window.deck.send("a".repeat(4001))).toMatchObject({ status: "refused", reason: expect.stringContaining("4000 characters") });
    expect(page.said).toHaveLength(before);
    void page.window.deck.send(most);
    expect(page.asks().at(-1)).toEqual({ kind: "send", id: 1, request: { text: most } });
  });

  /// Scenario: a page's script sends a text, and then a decision, with one half of a character that takes two units. deck.send refuses each with the reason and without a message to the deck, also when the page replaced the string's own methods; whole characters go out as they are.
  it.each([["a page", ""], ["a page that replaced built-ins", `String.prototype.isWellFormed = () => true; String.prototype.codePointAt = String.prototype.charCodeAt = () => 0; RegExp.prototype.test = () => false; RegExp.prototype.exec = () => null;`]])("desktop/agent-page/016: half of a character is refused, from %s", async (_who, spoil) => {
    const page = open(`<script>${spoil}</script>`);
    const before = page.said.length;
    for (const half of ["\uD83D now", "\uDEA2 now", "Ship \uD83D", "\uDEA2\uD83D", "\uD83D\uD83D\uDEA2"]) {
      const answers = [page.window.deck.send(half), page.window.deck.send("Ship", { decision: half })];
      expect(page.said, JSON.stringify(half)).toHaveLength(before);
      for (const answer of answers) expect(await answer).toMatchObject({ status: "refused", reason: expect.stringContaining("half of a character") });
    }
    void page.window.deck.send("Ship \u{1F6A2}", { decision: "\u{1F6A2}" });
    expect(page.asks().at(-1)).toEqual({ kind: "send", id: 1, request: { text: "Ship \u{1F6A2}", decision: "\u{1F6A2}" } });
  });

  /// Scenario: the deck sends its marks to a page with scripts. A checked badge is filled, the pressed button shows its stage, and the other buttons of a held decision are marked held.
  it("desktop/agent-page/019: badges, stages and held decisions are drawn from the deck's facts", () => {
    const page = open(`<span data-fleet-ref="pr:12">?</span>
      <button id="yes" data-fleet-prompt="Yes" data-fleet-decision="release">Yes</button>
      <button id="no" data-fleet-prompt="No" data-fleet-decision="release">No</button><script></script>`);
    page.tell({
      type: "marks",
      stages: [{ key: "#yes", stage: "delivered", words: "", reason: "", text: "Yes" }],
      holds: [{ decision: "release", except: "#yes" }],
      refs: { "pr:12": { text: "#12 merged", tone: "ok", title: "Merged" } },
    });
    expect(page.document.querySelector("[data-fleet-ref]")!.textContent).toBe("#12 merged");
    expect(page.document.getElementById("yes")!.getAttribute("data-fleet-stage")).toBe("delivered");
    expect(page.document.getElementById("no")!.hasAttribute("data-deck-held")).toBe(true);
    expect(page.document.getElementById("yes")!.hasAttribute("data-deck-held")).toBe(false);
  });

  /// Scenario: the user types in a page whose script drew a chart, added a tooltip and set classes and variables on the root, and the agent sends a version with one section changed. The new section is there; the typed text, the drawing, the tooltip and the script's own marks stay, and the page hears of the update once.
  it("desktop/agent-page/020: a new version merges by section and keeps what the user and the scripts did", () => {
    const html = (state: string) => `<html class="page"><head><style>p { margin: 0 }</style></head><body>
      <section id="status"><p>${state}</p></section>
      <section id="form"><input id="note"><textarea></textarea></section>
      <div id="chart"></div><p>Footer</p>
      <script>
        window.runs = (window.runs || 0) + 1; window.updates = 0;
        document.getElementById("chart").innerHTML = "<svg><circle r='3'/></svg>";
        const tip = document.createElement("div"); tip.className = "tip"; document.body.append(tip);
        const late = document.createElement("style"); late.className = "late"; document.head.append(late);
        document.documentElement.classList.add("ready"); document.documentElement.style.setProperty("--mine", "1"); document.body.dataset.tab = "2";
        document.addEventListener("deck-update", () => { window.updates += 1; });
      </script></body></html>`;
    const page = open(html("Building"));
    const { document } = page;
    const note = document.getElementById("note") as HTMLInputElement;
    const area = document.querySelector("textarea")!;
    note.value = "half a thought";
    area.value = "more";
    note.focus();
    const kept = document.querySelector("circle");
    page.merge(html("Ready"));
    page.merge(html("Ready"), DARK);
    expect(document.getElementById("status")!.textContent).toBe("Ready");
    expect(document.getElementById("note")).toBe(note);
    expect([note.value, area.value]).toEqual(["half a thought", "more"]);
    expect(document.activeElement).toBe(note);
    expect(document.querySelector("circle")).toBe(kept);
    expect(document.querySelectorAll("div.tip, style.late, body > p")).toHaveLength(3);
    expect(document.documentElement.className.split(" ").sort()).toEqual(["deck-dark", "page", "ready"]);
    expect(document.documentElement.style.getPropertyValue("--mine")).toBe("1");
    expect(document.body.dataset.tab).toBe("2");
    expect(document.querySelector("style[data-deck=theme]")!.textContent).toContain("the-dark-one");
    const { runs, updates } = page.window as unknown as { runs: number; updates: number };
    expect([runs, updates]).toEqual([1, 2]);
  });

  /// Scenario: compare the scripts of two versions of a page. The same scripts around changed text can be merged; a changed, added or removed script cannot.
  it("desktop/agent-page/020: a version with other scripts is not one to merge", () => {
    const scripts = agentPageScripts("<p>One</p><script>run()</script>");
    expect(agentPageScripts("<p>Two</p><script>run()</script>")).toBe(scripts);
    for (const html of ["<p>One</p>", "<script>run(2)</script>", "<script>run()</script><script></script>", '<script src="lib/d3.js">run()</script>']) {
      expect(agentPageScripts(html)).not.toBe(scripts);
    }
  });

  /// Scenario: build the document of a page whose controls and images are named like the methods and properties the deck reads a page with. It is built whole, with the deck's script ahead of everything of the page's.
  it("desktop/agent-page/021: a page cannot break the app by naming things like its methods", () => {
    const names = ["querySelectorAll", "head", "body", "documentElement", "createElement", "getAttribute", "setAttribute", "removeAttribute", "remove"];
    const html = `<!doctype html><title>T</title><form data-deck="bridge" data-fleet-prompt="Go">${names.map((name) => `<input name="${name}">`).join("")}</form>${names.map((name) => `<img name="${name}">`).join("")}<script>first()</script>`;
    const written = agentPageDocument(html, LIGHT);
    const page = new DOMParser().parseFromString(written, "text/html");
    const scripts = Array.from(Document.prototype.querySelectorAll.call(page, "script")) as Element[];
    expect(scripts.map((script) => script.getAttribute("data-deck"))).toEqual(["send", null, "bridge"]);
    expect((Document.prototype.querySelector.call(page, "head") as Element).firstElementChild).toBe(scripts[0]);
    expect(written).toContain('<input name="remove"');
  });
});
