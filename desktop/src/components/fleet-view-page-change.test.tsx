import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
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
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return {
    runtime, tree,
    sent: () => runtime.sendFleetControl.mock.calls.map(([request]) => request.text),
    update: async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); },
  };
}
const press = async (live: Live, ...how: Parameters<Live["press"]>) => { await act(async () => { live.press(...how); }); };

/** The app's theme changes: the frame loads its page anew. */
function darken() {
  document.documentElement.dataset.theme = "dark";
  onTestFinished(() => { delete document.documentElement.dataset.theme; });
}
const CHANGES = ["merged in", "loaded anew"] as const;
/** The dispatcher's next page, merged into the document shown or, with the theme changing too, loaded as a new one; `live` is the page's document then. */
async function change(fleet: ReturnType<typeof draw>, live: Live, how: (typeof CHANGES)[number], html: string, revision = 8): Promise<Live> {
  const before = iframe().getAttribute("srcdoc");
  if (how === "loaded anew") darken();
  await fleet.update(listing(page(html), revision));
  if (how === "merged in") { expect(iframe().getAttribute("srcdoc")).toBe(before); return live; }
  expect(iframe().getAttribute("srcdoc"), "the frame loads a new document").not.toBe(before);
  let next: Live;
  await act(async () => { next = held(); });
  return next!;
}

const early = (text: string) => `Nothing was sent: the page changed just before your press of “${text}”. Read the page, then choose again.`;
const closed = (text: string) => `Nothing was sent: the page changed while you were checking “${text}”. Read the page, then choose again.`;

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

  /// Scenario: the same change, with a button that stays exactly as it was. It sends at once, before the new page is even on the screen.
  it.each(CHANGES)("desktop/fleet-view/056: a button that did not change (page %s) sends at once", async (how) => {
    const fleet = draw(listing(page(one("a", "Hold") + one("same", "Wait"))));
    const first = held();
    first.paint(); first.wait(500);
    const live = await change(fleet, first, how, `<p>News</p>${one("a", "Merge")}${one("same", "Wait")}`);
    await press(live, "#same");
    expect(fleet.sent()).toEqual(["Wait"]);
    expect(refusals()).toEqual([]);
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

  /// Scenario: the user presses the new button with Enter, or holds the mouse button down on it from before it could be read. The time counts from the key or the mouse button going down, whatever the click itself says.
  it.each([["Enter", "keydown"], ["the mouse button", "pointerdown"]] as const)("desktop/fleet-view/056: a press that begins too early with %s sends nothing", async (_name, by) => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const live = await change(fleet, held(), "merged in", one("a", "Merge"));
    live.paint(); live.wait(600);
    await press(live, "#a", { by, before: 200 });
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Merge")]);
    await press(live, "#a", { by, before: 50 });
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
  it.each([["no time to read it", 100, []], ["had time to read it", 500, ["Merge"]]] as const)("desktop/fleet-view/056: a page loaded anew, whose button the user had %s", async (_name, ms, sent) => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const first = await change(fleet, held(), "merged in", one("a", "Merge"));
    first.paint();
    await act(async () => { first.wait(ms); });
    const live = await change(fleet, first, "loaded anew", `<p>News</p>${one("a", "Merge")}`, 9);
    await press(live, "#a");
    expect(fleet.sent()).toEqual(sent);
    live.paint(); live.wait(500);
    if (sent.length === 0) await press(live, "#a");
    expect(fleet.sent()).toEqual(["Merge"]);
  });

  /// Scenario: Hold becomes Merge and the user had no time to read it when the frame loads that page anew; the old document's word that an earlier page was read arrives only then. So with a page that was shown before one too large to draw, and is back for a moment when the frame loads it anew. Neither counts Merge as read.
  it("desktop/fleet-view/056: a late word from the document before does not count a page as read", async () => {
    const fleet = draw(listing(page(one("a", "Hold"))));
    const first = await change(fleet, held(), "merged in", one("a", "Merge"));
    const again = await change(fleet, first, "loaded anew", one("a", "Merge") + one("b", "Tag it"), 9);
    for (const name of ["", "0.1", "1.1"]) await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: again.win, origin: "null", data: { type: "dot-agent-deck:fleet-read", componentId: "page", page: name } })); });
    delete document.documentElement.dataset.theme;
    await fleet.update(listing(page(one("a", "Merge") + one("b", "Tag it")), 9));
    let live!: Live;
    await act(async () => { live = held(); });
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
  });
  it("desktop/fleet-view/056: a page that is back after one too large to draw has not been read", async () => {
    const fleet = draw(listing(page(one("a", "Merge"))));
    await fleet.update(listing(page(TOO_LARGE), 8));
    await fleet.update(listing(page(one("a", "Merge")), 9));
    darken();
    await fleet.update(listing(page(one("a", "Merge")), 9));
    let live!: Live;
    await act(async () => { live = held(); });
    await press(live, "#a");
    expect(fleet.sent()).toEqual([]);
    expect(refusals()).toEqual([early("Merge")]);
  });

  /// Scenario: open Fleet on a page. Its buttons send at once: the user came to this page.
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
  /// Scenario: the confirm step is open when the dispatcher's next view arrives: the same page, one without that button, one in a new document, one too large to draw, or no page at all. The step closes, nothing is sent, and the dock says that the page changed.
  it.each([
    ["the same button", "merged in", page(REVIEWED), closed("Merge")],
    ["no such button", "merged in", page("<p>Merged</p>"), closed("Merge")],
    ["the same button in a new document", "loaded anew", page(REVIEWED), closed("Merge")],
    ["a page too large to draw", "merged in", page(TOO_LARGE), "Nothing was sent: the page changed while you were checking “Merge”, and the new one is too large to draw."],
    ["no page", "merged in", STRUCTURED, "Nothing was sent: the page changed while you were checking “Merge”, and the new view has no page."],
  ] as const)("desktop/fleet-view/052: a new view with %s closes an open confirm step and says so", async (_name, how, next, words) => {
    const fleet = draw(listing(page(REVIEWED)));
    await press(held(), "#m");
    expect(step()).not.toBeNull();
    if (how === "loaded anew") darken();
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
    ["a page too large to draw", page(TOO_LARGE), "Nothing was sent: the page changed before your press of “Ship A” went out, and the new one is too large to draw."],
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
    fireEvent.click(await screen.findByRole("radio", { name: "Fleet" }));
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
