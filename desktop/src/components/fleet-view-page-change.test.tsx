import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { BriefOverview as AgentOverview } from "../test/briefView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_PAGE_MAX_BYTES, FLEET_PAGE_MAX_DECISION } from "../lib/fleetPage";
import { DECK, PANE, VIEW_ID, fleetRuntime, fleetViews, livePage, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

/*
 * PRD #2737 — a dispatcher's page that changes under the user (reviews of PR #2918): a press of a button the user had no
 * time to read is not sent, a press or a confirm step the change undid says so, and those words stay where the user can
 * read them. What a click on the page being replaced sends is in `fleet-view-resend.test.tsx`.
 */

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

const page = (html: string) => [{ id: "page", component: "HtmlPage", html }];
const one = (id: string, text: string, rest = "", label = "B") => `<button id="${id}" data-fleet-prompt="${text}"${rest}>${label}</button>`;
const TOO_LARGE = `<p>${"x".repeat(FLEET_PAGE_MAX_BYTES)}</p>`;
const STRUCTURED = [{ id: "note", component: "Text", text: "Nothing needs you" }];

/** One dispatcher's listing of `components` at `revision`; with none, it has sent no view yet. */
function listing(components: Record<string, unknown>[] | undefined, revision = 7): FleetViews {
  const views = fleetViews(messagesWith(components ?? []));
  const [row] = views.dispatchers;
  if (components === undefined) row.view = null;
  else Object.assign(row.view!, { revision, viewId: `${VIEW_ID}-r${revision}`, catalogVersion: 3 });
  return views;
}

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const iframe = () => dispatcher().querySelector<HTMLIFrameElement>("iframe.fleet-page-frame")!;
const refusals = () => screen.queryAllByTestId("fleet-view-page-refused-page").map((line) => line.textContent);
const step = () => screen.queryByTestId("fleet-view-page-review-page");
const held = () => livePage(iframe(), { clock: "held" });
type Live = ReturnType<typeof livePage>;

function draw(views: FleetViews) {
  const runtime = fleetRuntime(views);
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  return {
    runtime, tree,
    sent: () => runtime.sendFleetControl.mock.calls.map(([request]) => request.text),
    update: async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); },
  };
}
const press = async (live: Live, ...how: Parameters<Live["press"]>) => { await act(async () => { live.press(...how); }); };

/** The app's theme changes: the page shown takes its colours in place. */
function darken() {
  document.documentElement.dataset.theme = "dark";
  onTestFinished(() => { delete document.documentElement.dataset.theme; });
}
const CHANGES = ["merged in", "merged in, in a new theme", "loaded anew"] as const;
/** The dispatcher's next page, merged into the document shown, with the app's theme changing too or not, or, after one too large to draw, loaded as a new one; `live` is the page's document then. */
async function change(fleet: ReturnType<typeof draw>, live: Live, how: (typeof CHANGES)[number], html: string, revision = 8): Promise<Live> {
  const before = iframe();
  const srcdoc = before.getAttribute("srcdoc");
  if (how === "loaded anew") await fleet.update(listing(page(TOO_LARGE), revision));
  if (how === "merged in, in a new theme") darken();
  await fleet.update(listing(page(html), how === "loaded anew" ? revision + 1 : revision));
  if (how !== "loaded anew") {
    expect(iframe()).toBe(before);
    expect(iframe().getAttribute("srcdoc")).toBe(srcdoc);
    return live;
  }
  expect(iframe(), "the page is drawn in a new document").not.toBe(before);
  let next: Live;
  await act(async () => { next = held(); });
  return next!;
}

/** Lays the page's document out as a browser would, which jsdom does not: each paragraph and button drawn is a line of its own, 20 pixels tall or `data-height`; what is in a hidden section or a closed <details> is not drawn, and a badge the deck filled makes its line 20 pixels taller. A page with more than `room` pixels of lines has a scrollbar, unless its <html> hides it, and everything is 15 pixels narrower. Without `visibility`, elements have no `checkVisibility`, as in a WebKit older than 17.4. */
function laidOut(live: Live, room = Infinity, visibility = true): Live {
  const drawn = (el: Element) => el.closest("[hidden], details:not([open])") === null;
  const proto = live.win.Element.prototype as Omit<Element, "checkVisibility"> & { checkVisibility?: () => boolean };
  const was = { rect: proto.getBoundingClientRect, visible: proto.checkVisibility };
  proto.getBoundingClientRect = function (this: Element) {
    const lines = Array.from(live.doc.querySelectorAll("p, button")).filter(drawn);
    const height = (line: Element) => Number(line.getAttribute("data-height") ?? 20) + (line.querySelector("[data-deck-badge]") ? 20 : 0);
    const total = (some: Element[]) => some.reduce((sum, line) => sum + height(line), 0);
    if (lines.includes(this)) {
      const top = total(lines.slice(0, lines.indexOf(this)));
      const right = total(lines) > room && live.doc.documentElement.style.overflow !== "hidden" ? 85 : 100;
      return { left: 0, right, width: right, top, bottom: top + height(this), height: height(this) } as DOMRect;
    }
    return { left: 0, right: 0, width: 0, top: 0, bottom: 0, height: 0 } as DOMRect;
  };
  proto.checkVisibility = visibility ? function (this: Element) { return drawn(this); } : undefined;
  onTestFinished(() => { proto.getBoundingClientRect = was.rect; proto.checkVisibility = was.visible!; });
  return live;
}

const early = (text: string) => `Nothing was sent: the page changed just before your press of “${text}”. Read the page, then choose again.`;
const closed = (text: string) => `Nothing was sent: the dispatcher updated its view while you were checking “${text}”. Read the page, then choose again.`;

describe("desktop/fleet-view — a press of a button the user had no time to read (PRD #2737)", () => {
  /// Scenario: the user aims at Hold as the dispatcher's next page comes in, with Merge in its place. A press of Merge before that page is on the screen, or up to half a second after, sends nothing, holds nothing, and the dock says that the page just changed. Half a second after it was on the screen, Merge sends.
  it.each(CHANGES)("desktop/fleet-view/056: a button that took another's place (page %s) sends only once the user could read it", async (how) => {
    const fleet = draw(listing(page(one("a", "Hold") + one("same", "Wait"))));
    const live = await change(fleet, held(), how, one("a", "Merge") + one("same", "Wait"));
    live.stall(800);
    await press(live, "#a");
    expect(refusals(), "not on the screen yet").toEqual([early("Merge")]);
    live.paint();
    for (const ms of [0, 200, 299]) {
      live.wait(ms);
      await press(live, "#a");
      expect(refusals()).toEqual([early("Merge")]);
    }
    expect(fleet.sent()).toEqual([]);
    expect(live.element("#a").hasAttribute("data-fleet-stage"), "the press is no press").toBe(false);
    live.wait(1);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
    expect(refusals()).toEqual([]);
  });

  /// Scenario: the same change, with a button that stays exactly as it was. Merged in, it sends at once, before the new page is even on the screen. In a document loaded anew nothing says where it was before, so it waits like the others.
  it.each([["merged in", ["Wait"]], ["loaded anew", []]] as const)("desktop/fleet-view/056: a button that did not change (page %s)", async (how, sent) => {
    const fleet = draw(listing(page(one("a", "Hold") + one("same", "Wait"))));
    const first = held();
    first.paint(); first.wait(500);
    const live = await change(fleet, first, how, `<p>News</p>${one("a", "Merge")}${one("same", "Wait")}`);
    await press(live, "#same");
    expect(fleet.sent()).toEqual(sent);
    live.paint(); live.wait(500);
    if (sent.length === 0) await press(live, "#same");
    expect(fleet.sent()).toEqual(["Wait"]);
    expect(refusals()).toEqual([]);
  });

  /// Scenario: as our own guidance asks, the dispatcher adds a line to the section above, so Merge 42 slides to where Hold 42 was. Neither button changed, but both moved: a press of either sends nothing until half a second after the page was drawn. The button above the new line sends at once.
  it("desktop/fleet-view/056: a button that a page change moved sends only once the user could read it", async () => {
    const below = one("merge", "Merge 42") + one("hold", "Hold 42");
    const fleet = draw(listing(page(one("top", "Rerun 41") + below)));
    const live = laidOut(held());
    await change(fleet, live, "merged in", `${one("top", "Rerun 41")}<p>Working on it: merging #41</p>${below}`);
    await press(live, "#merge");
    expect(refusals(), "not on the screen yet").toEqual([early("Merge 42")]);
    live.paint(); live.wait(499);
    await press(live, "#merge");
    await press(live, "#hold");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Hold 42")]);
    await press(live, "#top");
    expect(fleet.sent()).toEqual(["Rerun 41"]);
    live.wait(1);
    await press(live, "#merge");
    expect(fleet.sent()).toEqual(["Rerun 41", "Merge 42"]);
  });

  /// Scenario: the line above a button grows by 4 pixels, then by 5. Four leave the button where the user aimed; five count as a move. Two pages in a row that move it by 3 each count as one move of 6.
  it.each([["4 pixels", [4], ["Hold"]], ["5 pixels", [5], []], ["3 and 3 pixels", [3, 6], []]] as const)("desktop/fleet-view/056: a button moved by %s", async (_name, steps, sent) => {
    const at = (more: number) => `<p data-height="${20 + more}">News</p>${one("hold", "Hold")}`;
    const fleet = draw(listing(page(at(0))));
    const live = laidOut(held());
    for (const [nth, more] of steps.entries()) { await change(fleet, live, "merged in", at(more), 8 + nth); live.paint(); live.wait(100); }
    await press(live, "#hold");
    expect(fleet.sent()).toEqual(sent);
  });

  /// Scenario: the dispatcher sends a section every fifth of a second. The first moves Hold; the others change only what is below it. Hold sends half a second after it moved, however many pages follow, and one that never moved sends all along.
  it("desktop/fleet-view/056: pages that keep coming without moving a button do not hold it", async () => {
    const at = (news: string, step: number) => `${one("top", "Rerun")}${news}${one("hold", "Hold")}<p>Step ${step}</p>`;
    const fleet = draw(listing(page(at("", 0))));
    const live = laidOut(held());
    for (let step = 1; step <= 3; step += 1) {
      await change(fleet, live, "merged in", at("<p>News</p>", step), 7 + step);
      live.paint(); live.wait(200);
      await press(live, "#hold");
      expect(fleet.sent()).toEqual(step < 3 ? [] : ["Hold"]);
    }
    await change(fleet, live, "merged in", at("<p>News</p>", 4), 11);
    await press(live, "#top");
    expect(fleet.sent()).toEqual(["Hold", "Rerun"]);
  });

  /// Scenario: the page's layout settles a little after the change: the app makes the frame taller. A button that moves with it starts then. The same resize once the user had time to read the page is the user's own (the window), and so is one after a click: neither holds anything.
  it("desktop/fleet-view/056: a button that moves as the frame takes the page's height waits; one the user moves does not", async () => {
    const fleet = draw(listing(page(`<p id="tall">A</p>${one("hold", "Hold")}${one("merge", "Merge")}`)));
    const live = laidOut(held());
    await change(fleet, live, "merged in", `<p id="tall">A</p>${one("hold", "Hold")}${one("merge", "Merge")}<p>Foot</p>`);
    live.paint(); live.wait(300);
    const resized = (height: number) => { live.element("#tall").setAttribute("data-height", String(height)); live.win.dispatchEvent(new live.win.Event("resize")); };
    resized(60);
    live.paint(); live.wait(499);
    await press(live, "#hold");
    expect(fleet.sent()).toEqual([]);
    live.wait(1);
    resized(200);
    await press(live, "#hold");
    expect(fleet.sent(), "the user's own window").toEqual(["Hold"]);
    await change(fleet, live, "merged in", `<p id="tall">A</p>${one("hold", "Hold")}${one("merge", "Merge")}<p>Foot 2</p>`, 9);
    await act(async () => { live.click("#tall"); });
    resized(300);
    await press(live, "#merge");
    expect(fleet.sent(), "after the user's own click").toEqual(["Hold", "Merge"]);
  });

  /// Scenario: what the new page draws above a button takes its size just after the page, as an image does, before the page is on the screen. The button waits from then. Half a second after that, what moves it is no page change, and it sends at once.
  it("desktop/fleet-view/056: a button moved while the new page settles waits; one moved after it was read does not", async () => {
    const at = (foot: string) => `<p id="tall">A</p>${one("hold", "Hold")}${foot}`;
    const fleet = draw(listing(page(at(""))));
    const live = laidOut(held());
    await change(fleet, live, "merged in", at("<p>Foot</p>"));
    live.element("#tall").setAttribute("data-height", "60");
    live.paint(); live.paint(); live.wait(499);
    await press(live, "#hold");
    expect(fleet.sent()).toEqual([]);
    await change(fleet, live, "merged in", at("<p>Foot 2</p>"), 9);
    live.paint(); live.wait(500);
    live.element("#tall").setAttribute("data-height", "90");
    live.win.dispatchEvent(new live.win.Event("resize"));
    await press(live, "#hold");
    expect(fleet.sent()).toEqual(["Hold"]);
  });

  /// Scenario: the new page names a pull request above a button it did not change, and the deck's badge, which comes just after the page, makes that line taller. The button moved with the page's change, so it waits.
  it("desktop/fleet-view/056: a button that the new page's badge moved waits", async () => {
    const fleet = draw(listing(page(`<p id="pr">A</p>${one("hold", "Hold")}`)));
    const live = laidOut(held());
    const next = listing(page(`<p id="pr"><span data-fleet-ref="pr:41"></span></p>${one("hold", "Hold")}`), 8);
    next.dispatchers[0].checkedRefs = { "pr:41": { type: "reference", field: "reference", kind: "pull_request", claim: "o/r#41", repo: "o/r", number: 41, url: "https://github.com/o/r/pull/41", result: { status: "checked", title: "Release 7 train", state: "open", verdict: "needs_review", checked_at: "2026-11-28T10:00:00Z", stale: false } } };
    await fleet.update(next);
    expect(live.element("#pr").querySelector("[data-deck-badge]"), "the deck filled it").not.toBeNull();
    live.paint();
    await press(live, "#hold");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Hold")]);
  });

  /// Scenario: a new line at the foot makes the page taller than its frame, so it has a scrollbar until the app makes the frame taller. The button above did not move, and sends at once.
  it("desktop/fleet-view/056: the scrollbar of a page that has just grown moves no button", async () => {
    const fleet = draw(listing(page(one("hold", "Hold"))));
    const live = laidOut(held(), 30);
    const look = live.doc.documentElement.getAttribute("style");
    await change(fleet, live, "merged in", `${one("hold", "Hold")}<p>Foot</p>`);
    expect(live.doc.documentElement.getAttribute("style")).toBe(look);
    await press(live, "#hold");
    expect(fleet.sent()).toEqual(["Hold"]);
  });

  /// Scenario: the next page shows a button that was in the page before but not drawn: in a hidden section, or in a closed <details>. It is new to the user, and waits.
  it.each([
    ["a hidden section", (shown: boolean) => `<section${shown ? "" : " hidden"}>${one("a", "Merge")}</section>`],
    ["a closed <details>", (shown: boolean) => `<details${shown ? " open" : ""}><summary>More</summary>${one("a", "Merge")}</details>`],
  ] as const)("desktop/fleet-view/056: a button that was in %s waits once a page shows it", async (_name, html) => {
    const fleet = draw(listing(page(html(false))));
    const live = laidOut(held());
    await change(fleet, live, "merged in", html(true));
    live.paint(); live.wait(499);
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
    live.wait(1);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: in a frame whose elements have no `checkVisibility` (a WebKit older than 17.4), the next page shows a button that was in the page before, in its place, but invisible (`visibility: hidden`, or inside an element of opacity 0). It is new to the user, and waits.
  it.each([
    ["visibility: hidden", (shown: boolean) => `<section${shown ? "" : ' style="visibility: hidden"'}>${one("a", "Merge")}</section>`],
    ["opacity 0", (shown: boolean) => `<section${shown ? "" : ' style="opacity: 0"'}><div>${one("a", "Merge")}</div></section>`],
  ] as const)("desktop/fleet-view/056: without checkVisibility, a button shown from %s waits", async (_name, html) => {
    const fleet = draw(listing(page(html(false))));
    const live = laidOut(held(), Infinity, false);
    await change(fleet, live, "merged in", html(true));
    live.paint(); live.wait(499);
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
    live.wait(1);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: a page has just changed when the user opens a <details> in it. That is no page change: the button in it, and the one it pushed down, send at once.
  it("desktop/fleet-view/056: a <details> the user opens holds nothing", async () => {
    const html = `<details><summary>More</summary>${one("a", "Merge")}</details>${one("b", "Hold")}`;
    const fleet = draw(listing(page(html)));
    const live = laidOut(held());
    await change(fleet, live, "merged in", `${html}<p>News</p>`);
    live.paint();
    await act(async () => { live.click("summary"); });
    live.element("details").setAttribute("open", "");
    live.win.dispatchEvent(new live.win.Event("resize"));
    await press(live, "#a");
    await press(live, "#b");
    expect(fleet.sent()).toEqual(["Merge", "Hold"]);
  });

  /// Scenario: the next page's button keeps its id and its text, but not its label, its decision, or its review mark; or it has a new id, or no id. A press at once sends nothing and opens no confirm step.
  it.each(CHANGES.flatMap((how) => ([
    ["another label", one("a", "Yes", "", "Merge it")],
    ["another decision", one("a", "Yes", ' data-fleet-decision="merge-pr-42"')],
    ["a review mark", one("a", "Yes", " data-fleet-review")],
    ["a new id", one("b", "Yes")],
    ["no id", '<button data-fleet-prompt="Yes">B</button>'],
  ] as const).map(([what, html]) => [how, what, html] as const)))("desktop/fleet-view/056: (page %s) a button with %s is a changed one", async (how, _what, html) => {
    const fleet = draw(listing(page(one("a", "Yes"))));
    const live = await change(fleet, held(), how, html);
    live.paint();
    await press(live, "button");
    expect(fleet.sent()).toEqual([]);
    expect(step()).toBeNull();
    expect(refusals()).toEqual([early("Yes")]);
  });

  /// Scenario: the user presses the new button with Enter, or holds Space (whose click comes as the key goes up) or the mouse button down on it from before it could be read. The time counts from the key or the mouse button going down, whatever the click itself says.
  it.each([["Enter", "keydown"], ["Space", "Space"], ["the mouse button", "pointerdown"]] as const)("desktop/fleet-view/056: a press that begins too early with %s sends nothing", async (_name, by) => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge"));
    live.paint(); live.wait(600);
    await press(live, "#a", { by, before: 200 });
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Merge")]);
    await press(live, "#a", { by, before: 50 });
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: before the page changes the user presses Shift or Tab, or Enter in another place, or puts the mouse button down and lets it go elsewhere. Once the new button could be read, an assistive tool clicks it, with no key or pointer of its own. The older press says nothing about this click, so it sends.
  it.each([["Shift", "keydown", "Shift", "#a"], ["Tab", "keydown", "Tab", "#a"], ["Enter elsewhere", "keydown", "Enter", "#other"], ["a mouse press that was no click", "pointerdown", "", "#a"]] as const)("desktop/fleet-view/056: a click of its own is not timed by %s", async (_name, type, key, on) => {
    const fleet = draw(listing(page(one("a", "Hold") + one("other", "Wait"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge") + one("other", "Wait"));
    const before = type === "keydown" ? new live.win.KeyboardEvent(type, { key, bubbles: true }) : new live.win.MouseEvent(type, { bubbles: true });
    Object.defineProperty(before, "timeStamp", { value: live.now() });
    live.element(on).dispatchEvent(before);
    live.paint(); live.wait(500);
    await press(live, "#a", { by: "none" });
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: the machine is slow. The new page reaches the screen two seconds late, and a click made a tenth of a second after that is handled a second later. Neither makes the time to read shorter.
  it("desktop/fleet-view/056: a slow machine does not shorten the time to read a new button", async () => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge"));
    live.stall(2000);
    live.paint();
    live.wait(100);
    live.stall(1000);
    for (const by of ["pointerdown", "none"] as const) {
      await press(live, "#a", { ago: 1000, by });
      expect(fleet.sent(), by).toEqual([]);
      expect(refusals(), by).toEqual([early("Merge")]);
    }
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: the new page is longer than its frame, so its last button is cut off until the app makes the frame taller, which takes a while. The time to read that button counts from then; a button already on the screen does not start again.
  it("desktop/fleet-view/056: a button the frame had no room for counts from when it has", async () => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge") + one("foot", "Tag it"));
    live.element("#foot").getBoundingClientRect = () => ({ top: live.win.innerHeight + 40 }) as DOMRect;
    live.paint(); live.wait(600);
    live.element("#foot").getBoundingClientRect = () => ({ top: live.win.innerHeight - 40 }) as DOMRect;
    live.win.dispatchEvent(new live.win.Event("resize"));
    await press(live, "#foot");
    expect(fleet.sent()).toEqual([]);
    live.paint(); live.wait(499);
    await press(live, "#foot");
    expect(refusals()).toEqual([early("Tag it")]);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
    live.wait(1);
    await press(live, "#foot");
    expect(fleet.sent()).toEqual(["Merge", "Tag it"]);
  });

  /// Scenario: two pages come one after the other, and Merge is new in the first. Merged in, its time goes on. Loaded anew, it starts again, unless the user had time to read it before: then it sends at once.
  it("desktop/fleet-view/056: a later page neither restarts nor forgives the time to read a button", async () => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge"));
    live.paint(); live.wait(400);
    await change(fleet, live, "merged in", `<p>News</p>${one("a", "Merge")}`, 9);
    live.paint(); live.wait(99);
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
    live.wait(1);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: after saved appearance has loaded, the user opens a `<details>`, types in a field and focuses the page's second button when the app's theme changes, with no new page. The page takes the new theme's class, colours and colour scheme in the same document: the focus, the open part and the typed text stay. The page's own rules for the theme may have moved any button, so a press sends nothing for half a second, and then sends.
  it("desktop/fleet-view/048: a theme change keeps the page's document, with the user's focus in it", async () => {
    const root = document.documentElement;
    root.style.setProperty("--paper", "rgb(1, 1, 1)"); // theme-invariant: a stand-in token value, never drawn.
    onTestFinished(() => { root.style.removeProperty("--paper"); });
    const fleet = draw(listing(page(`<details id="d"><summary>More</summary><p>Detail</p></details><input id="field">${one("a", "Merge")}${one("b", "Hold")}`)));
    // The real shell applies its asynchronous settings load before the user's later theme change.
    await act(async () => { await vi.mocked(fleet.runtime.getSettings).mock.results[0].value; });
    const live = held();
    const before = iframe();
    const srcdoc = before.getAttribute("srcdoc");
    const button = live.element("#b");
    live.element<HTMLDetailsElement>("#d").open = true;
    live.element<HTMLInputElement>("#field").value = "half a sen";
    button.focus();
    expect(live.doc.documentElement.classList.contains("deck-light")).toBe(true);
    root.style.setProperty("--paper", "rgb(2, 2, 2)"); // theme-invariant: a stand-in token value, never drawn.
    await act(async () => { darken(); });
    expect(iframe(), "the same frame").toBe(before);
    expect(iframe().getAttribute("srcdoc"), "loaded with the same document").toBe(srcdoc);
    const page_ = live.doc.documentElement;
    expect([page_.classList.contains("deck-dark"), page_.classList.contains("deck-light"), page_.style.getPropertyValue("color-scheme")]).toEqual([true, false, "dark"]);
    expect(live.element("style[data-deck=theme]").textContent, "the new theme's colours").toContain("--deck-bg: rgb(2, 2, 2);"); // theme-invariant: the stand-in read back.
    expect(live.doc.activeElement, "the user's place").toBe(button);
    expect([live.element<HTMLDetailsElement>("#d").open, live.element<HTMLInputElement>("#field").value]).toEqual([true, "half a sen"]);
    live.paint(); live.wait(499);
    await press(live, "#b");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Hold")]);
    live.wait(1);
    await press(live, "#b");
    expect(fleet.sent()).toEqual(["Hold"]);
  });

  /// Scenario: the dock lists a press of the page as not sent, and the user has the keyboard focus on its ×. The deck lists it again, then the dispatcher's next view arrives, which makes the line one of an earlier view, then the app's theme changes. The line stays, with the focus on the same ×.
  it("desktop/fleet-view/046: the × of a page's outcome keeps the focus through a new listing, a new view and a new theme", async () => {
    const failed = (revision: number) => {
      const views = listing(page(one("a", "Merge")), revision);
      views.dispatchers[0].deliveries = [{ requestId: "not-sent", sourceComponentId: "page", text: "Merge", sentAt: "2026-12-01T10:00:00Z", route: "typed", messageId: "t-1", revision: 7, state: "not_delivered", typedState: "failed", failReason: "left_in_input" }] as never;
      return views;
    };
    const fleet = draw(failed(7));
    held();
    const dismiss = screen.getByRole("button", { name: "Dismiss" });
    dismiss.focus();
    await fleet.update(failed(7));
    expect(document.activeElement, "after a new listing").toBe(dismiss);
    await fleet.update(failed(8));
    expect(document.activeElement, "after a new view").toBe(dismiss);
    await act(async () => { darken(); });
    expect(document.activeElement, "after a new theme").toBe(dismiss);
  });

  /// Scenario: open Brief in the agent pane on a page. Its buttons send at once: the user came to this page.
  it("desktop/fleet-view/056: the page shown when the user opens Fleet sends at once", async () => {
    const fleet = draw(listing(page(one("a", "Merge"))));
    await press(held(), "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: a page arrives in a Fleet view the user already had open, where there was no view yet, a view with no page, or a page too large to draw. Nothing the user could aim at before was this button, so it waits the same half second.
  it.each([["no view yet", undefined], ["a view with no page", STRUCTURED], ["a page too large to draw", page(TOO_LARGE)]] as const)("desktop/fleet-view/056: a page that arrives over %s waits as a changed one does", async (_name, before) => {
    const fleet = draw(listing(before as Record<string, unknown>[] | undefined));
    await fleet.update(listing(page(one("a", "Merge")), 8));
    let live!: Live;
    await act(async () => { live = held(); });
    live.paint();
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Merge")]);
    live.wait(500);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });
});

describe("desktop/fleet-view — what the dock says when a new page undoes a press (PRD #2737)", () => {
  const REVIEWED = one("m", "Merge", " data-fleet-review");
  /// Scenario: the confirm step is open when the dispatcher's next view arrives: the same page, one without that button, one in a new theme, one too large to draw, or no page at all. The step closes, nothing is sent, and the dock says that the dispatcher updated its view, which is true of the same page sent again too.
  it.each([
    ["the same button", "merged in", page(REVIEWED), closed("Merge")],
    ["no such button", "merged in", page("<p>Merged</p>"), closed("Merge")],
    ["the same button in a new theme", "merged in, in a new theme", page(REVIEWED), closed("Merge")],
    ["a page too large to draw", "merged in", page(TOO_LARGE), "Nothing was sent: the dispatcher updated its view while you were checking “Merge”, and the new page is too large to draw."],
    ["no page", "merged in", STRUCTURED, "Nothing was sent: the dispatcher updated its view while you were checking “Merge”, and the new view has no page."],
  ] as const)("desktop/fleet-view/052: a new view with %s closes an open confirm step and says so", async (_name, how, next, words) => {
    const fleet = draw(listing(page(REVIEWED)));
    await press(held(), "#m");
    expect(step()).not.toBeNull();
    if (how === "merged in, in a new theme") darken();
    await fleet.update(listing([...next], 8));
    expect(step()).toBeNull();
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([words]);
    await fleet.update(listing([...next], 9));
    expect(refusals(), "a later view does not repeat it").toEqual([]);
  });

  /// Scenario: the confirm step is open when the app's theme changes, with no new view. The step stays, and Send sends once.
  it("desktop/fleet-view/052: a theme change leaves the confirm step open", async () => {
    const fleet = draw(listing(page(REVIEWED)));
    await press(held(), "#m");
    darken();
    await fleet.update(listing(page(REVIEWED)));
    expect(refusals()).toEqual([]);
    await act(async () => { fireEvent.click(within(step()!).getByRole("button", { name: /^Send/ })); });
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: the user clicks a button as the view that replaces its page comes in, and that view has no page, or one too large to draw. The old frame's click arrives once the frame is gone, with the frame as its source (Chromium) or none (WebKit). Nothing is sent, and the dock says why. A click of some other frame that is gone says nothing.
  it.each((["its frame", "none"] as const).flatMap((source) => ([
    ["no page", STRUCTURED, "Nothing was sent: the page changed before your press of “Ship A” went out, and the new view has no page."],
    ["a page too large to draw", page(TOO_LARGE), "Nothing was sent: the page changed before your press of “Ship A” went out, and the new page is too large to draw."],
  ] as const).map(([what, next, words]) => [what, source, next, words] as const)))("desktop/fleet-view/049: a click on a page replaced by %s says so (source %s)", async (_what, source, next, words) => {
    const fleet = draw(listing(page(one("a", "Ship A"))));
    const { win } = held();
    await fleet.update(listing([...next], 8));
    const post = async (text: string, from: typeof source) => act(async () => {
      window.dispatchEvent(new MessageEvent("message", { source: from === "none" ? null : win, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId: "a", key: "#a", decision: "", text } }));
    });
    await post("Another page's", "none");
    expect(refusals()).toEqual([]);
    await post("Ship A", source);
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([words]);
    await fleet.update(listing([...next], 9));
    expect(refusals()).toEqual([]);
    await post("Ship A", source);
    expect(refusals(), "a view later, it is no click of the page just replaced").toEqual([]);
  });

  /// Scenario: a decision name is longer than Fleet takes, which only a deck from before that limit lets through. Its button sends nothing and the dock says why; a name at the limit works.
  it("desktop/fleet-view/051: a button whose decision name is too long sends nothing and says so", async () => {
    const name = "é".repeat(FLEET_PAGE_MAX_DECISION);
    const fleet = draw(listing(page(one("a", "Yes", ` data-fleet-decision="${name}"`) + one("b", "No", ` data-fleet-decision="${name}x"`))));
    const live = held();
    await press(live, "#b");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([`Nothing was sent: the name of this button's decision is longer than ${FLEET_PAGE_MAX_DECISION} characters. Ask the dispatcher for a shorter one.`]);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(["Yes"]);
  });
});

describe("desktop/fleet-view — two buttons never share a key (PRD #2737)", () => {
  /* "bA" and "ab" end two strings with the same 32-bit digest (h * 33 + c), so any two ids alike before them share one. */
  const FIRST = `${"x".repeat(198)}bA`;
  const SECOND = `${"x".repeat(198)}ab`;
  const stage = (live: Live, id: string) => live.doc.getElementById(id)!.getAttribute("data-fleet-stage");
  const clickId = async (live: Live, id: string) => { await act(async () => { live.doc.getElementById(id)!.dispatchEvent(new live.win.MouseEvent("click", { bubbles: true, cancelable: true })); }); };

  /// Scenario: a page has two buttons whose ids are 200 characters long and share a digest. Pressing the second marks the second and not the first, and the first still sends.
  it("desktop/fleet-view/049: two long ids with one digest are marked apart", async () => {
    expect([FIRST.length, SECOND.length]).toEqual([200, 200]);
    const fleet = draw(listing(page(one(FIRST, "Ship A") + one(SECOND, "Ship B"))));
    const live = held();
    await clickId(live, SECOND);
    expect(stage(live, SECOND)).not.toBeNull();
    expect(stage(live, FIRST)).toBeNull();
    await clickId(live, FIRST);
    expect(fleet.sent()).toEqual(["Ship B", "Ship A"]);
    expect(refusals()).toEqual([]);
  });

  /// Scenario: the two are one decision's. Pressing either holds the other: it is dimmed, and a press of it sends nothing.
  it.each([[FIRST, SECOND, "No"], [SECOND, FIRST, "Yes"]])("desktop/fleet-view/051: a decision's buttons with long ids that share a digest hold each other (%#)", async (pressed, other, refusedText) => {
    const rest = ' data-fleet-decision="merge-pr-41"';
    const fleet = draw(listing(page(one(FIRST, "Yes", rest) + one(SECOND, "No", rest))));
    const live = held();
    await clickId(live, pressed);
    expect(live.doc.getElementById(other)!.hasAttribute("data-deck-held")).toBe(true);
    expect(live.doc.getElementById(pressed)!.hasAttribute("data-deck-held")).toBe(false);
    await clickId(live, other);
    expect(fleet.sent()).toEqual([refusedText === "No" ? "Yes" : "No"]);
    expect(refusals()).toHaveLength(1);
  });
});

describe("desktop/fleet-view — words set as the new page is drawn (PRD #2737)", () => {
  /** Runs `then` right after React put a new view on the screen and before its passive effects, and `done` once those ran. */
  function AfterCommit({ at, then, done }: { at: number; then: () => void; done: () => void }) {
    useLayoutEffect(() => { if (at > 7) queueMicrotask(then); }, [at, then]);
    useEffect(() => { if (at > 7) done(); }, [at, done]);
    return null;
  }
  /// Scenario: with React's own scheduler (no `act`, which runs every effect before the click), the user's click on the old page is handled just after the new page is drawn: the new page has no such button, or has it marked for review. The dock's words, or the confirm step, are there afterwards and stay.
  it.each([["the words", "<p>Gone</p>"], ["the confirm step", one("a", "Yes", " data-fleet-review")]] as const)("desktop/fleet-view/049: %s set just after a new page is drawn stay", async (what, next) => {
    const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    const was = env.IS_REACT_ACT_ENVIRONMENT;
    env.IS_REACT_ACT_ENVIRONMENT = false;
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    onTestFinished(() => { root.unmount(); host.remove(); env.IS_REACT_ACT_ENVIRONMENT = was; });
    const views = listing(page(one("a", "Yes")));
    const runtime = fleetRuntime(views);
    let win: Window | null = null;
    const click = () => { window.dispatchEvent(new MessageEvent("message", { source: win as never, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId: "a", key: "#a", decision: "", review: false, text: "Yes" } })); };
    let done!: () => void;
    const settled = new Promise<void>((resolve) => { done = resolve; });
    const tree = (current: FleetViews, at: number) => <><AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} /><AfterCommit at={at} then={click} done={done} /></>;
    root.render(tree(views, 7));
    fireEvent.click(await screen.findByRole("tab", { name: "Brief" }));
    await waitFor(() => expect(iframe()).not.toBeNull());
    livePage(iframe());
    win = iframe().contentWindow;
    root.render(tree(listing(page(next), 8), 8));
    await settled;
    await new Promise((later) => { setTimeout(later, 50); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    if (what === "the words") expect(refusals()).toEqual(["Nothing was sent: the page changed before your press of “Yes” went out, and its choices are not the same now. Read the page, then choose again."]);
    else expect(step()).not.toBeNull();
  });
});
