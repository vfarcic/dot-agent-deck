import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_MESSAGE_LABEL, FLEET_MESSAGE_SOURCE_ID, fleetRestartLostWords, type FleetPageButtonPress } from "./FleetView";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_PAGE_MAX_BYTES, fleetPageButtons } from "../lib/fleetPage";
import { createFleetPressStore, fleetPageKey } from "../lib/fleetPresses";
import { DECK, PANE, SENT_AT, VIEW_ID, fleetRuntime, fleetViews, livePage, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

/*
 * PRD #2737 (issue #2876) — a press that may still reach its dispatcher is never sent a second time without the user
 * being told: what holds a structured view's button, which page button Press again presses, and which warnings stay or
 * go. The cases a page's own button gives are in `fleet-view-page-frame.test.tsx`.
 */

type Row = FleetViews["dispatchers"][number];
type Delivery = Row["deliveries"][number] & Record<string, unknown>;

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

const LOST = () => new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true);
const button = (id: string, text: string) => ({ id, component: "PromptButton", agent: "dispatcher", text });
const page = (html: string, id = "page") => [{ id, component: "HtmlPage", html }];
const press = (requestId: string, sourceComponentId: string, text: string, change: Record<string, unknown>): Delivery => ({ requestId, sourceComponentId, text, sentAt: SENT_AT, revision: 7, messageId: `m-${requestId}`, ...change }) as unknown as Delivery;
const inInbox = { state: "queued", route: "inbox" };

/** One dispatcher's listing: `components` at `revision`, with `deliveries`. */
function listing(components: Record<string, unknown>[], revision = 7, deliveries: Delivery[] = []): FleetViews {
  const views = fleetViews(messagesWith(components));
  Object.assign(views, { incarnation: "daemon-1" });
  const [row] = views.dispatchers;
  Object.assign(row, { incarnation: "daemon-1", deliveries });
  Object.assign(row.view!, { revision, viewId: `${VIEW_ID}-r${revision}` });
  return views;
}

/** The same deck and pane, with another agent in it. */
function replaced(views: FleetViews): FleetViews {
  const next = structuredClone(views);
  next.dispatchers[0].agentId = "fleet-dispatcher-2";
  next.dispatchers[0].view!.viewId = `${VIEW_ID}-after`;
  return next;
}

/** The ways the user can be away from Fleet while the deck keeps listing. */
const AWAY = ["on Table", "with the Dashboard closed"] as const;
const WHERE = ["with Fleet open", ...AWAY] as const;
type Where = (typeof WHERE)[number];

/** The real overview on Fleet; `update` is the deck's next listing, also while the user is away (`leave`, `back`). `others` are other decks' listings. */
function draw(views: FleetViews, others: Record<string, FleetViews> = {}) {
  const runtime = Object.assign(fleetRuntime(views), {
    cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined),
    sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })),
  });
  const all = (current: FleetViews) => ({ [DECK]: current, ...others });
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: all(current) } as never} onNavigate={() => undefined} />;
  const show = (view: "Fleet" | "Table") => fireEvent.click(screen.getByRole("radio", { name: view }));
  let drawn: ReturnType<typeof render> | undefined = render(tree(views));
  let shown = views;
  show("Fleet");
  return {
    runtime,
    sent: () => runtime.sendFleetControl.mock.calls.map(([request]) => request),
    update: async (current: FleetViews) => {
      shown = current;
      await act(async () => {
        if (drawn !== undefined) drawn.rerender(tree(current));
        /* What `useDeckRuntime` does with every listing, whether or not the Dashboard is drawn. */
        else runtime.fleetPresses!.reconcile(all(current) as never);
      });
    },
    leave: async (how: Where) => {
      await act(async () => {
        if (how === "on Table") show("Table");
        if (how === "with the Dashboard closed") { drawn!.unmount(); drawn = undefined; }
      });
    },
    back: async () => {
      await act(async () => { drawn ??= render(tree(shown)); });
      await act(async () => { show("Fleet"); });
    },
  };
}

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const structured = (name: string) => within(dispatcher()).getByRole<HTMLButtonElement>("button", { name });
const warnings = () => screen.queryAllByTestId("fleet-view-restart-lost-entry");
const clears = () => within(dispatcher()).queryAllByRole("button", { name: "I checked, clear this" });
const click = async (element: Element) => { await act(async () => { fireEvent.click(element); }); };
const drawnPage = () => livePage(dispatcher().querySelector<HTMLIFrameElement>("iframe.fleet-page-frame")!);

describe("desktop/fleet-view — a held structured button says why (PRD #2737)", () => {
  /// Scenario: press a structured view's button; its answer is lost, or it waits in the dispatcher's inbox, or is still being sent. The dispatcher's next view gives the button another id. It is disabled, its title and a line under it say why, and a button with another text stays enabled.
  it.each([
    ["whose answer was lost", "Held: your earlier press of “Ship B” was not confirmed, so it may have reached the dispatcher. Once you have checked, “I checked, clear this” under the view lets you press it again."],
    ["in the inbox", "Held: your earlier press of “Ship B” is still waiting to reach the dispatcher. This button works again once that press is settled."],
    ["still being sent", "Held: your earlier press of “Ship B” is still waiting for the deck's answer."],
  ] as const)("desktop/fleet-view/049: a structured button held by a press %s is disabled and says why", async (state, why) => {
    const fleet = draw(listing([button("b", "Ship B"), button("c", "Ship C")]));
    if (state === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    if (state === "still being sent") fleet.runtime.sendFleetControl.mockImplementationOnce(() => new Promise(() => undefined));
    await click(structured("Ship B"));
    const { requestId } = fleet.sent()[0];
    await fleet.update(listing([button("ship-b", "Ship B"), button("c", "Ship C")], 8, state === "in the inbox" ? [press(requestId, "b", "Ship B", inInbox)] : []));
    expect(structured("Ship B")).toBeDisabled();
    expect(structured("Ship B")).toHaveAttribute("title", why);
    expect(within(dispatcher()).getByTestId("fleet-view-held-ship-b")).toHaveTextContent(why);
    expect(structured("Ship C")).toBeEnabled();
  });

  /// Scenario: a structured button's press is listed as not confirmed when the dispatcher's next view arrives. Fleet still names the press once, with "I checked, clear this", the button is held, and clearing it lets the button send.
  it("desktop/fleet-view/049: a structured press the deck could not confirm is cleared under the next view", async () => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    await click(structured("Ship B"));
    const { requestId } = fleet.sent()[0];
    const unconfirmed = press(requestId, "b", "Ship B", { state: "uncertain", route: "typed", typedState: "unconfirmed" });
    await fleet.update(listing(components, 7, [unconfirmed]));
    await fleet.update(listing([button("ship-b", "Ship B")], 8, [unconfirmed]));
    expect(structured("Ship B")).toBeDisabled();
    expect(clears()).toHaveLength(1);
    expect(dispatcher()).toHaveTextContent("Not confirmed: the deck could not confirm your press of “Ship B”");
    await click(clears()[0]);
    expect(clears()).toHaveLength(0);
    expect(structured("Ship B")).toBeEnabled();
    await click(structured("Ship B"));
    expect(fleet.sent()).toHaveLength(2);
  });

  /// Scenario: two presses of a page wait in the dispatcher's inbox, and the dispatcher's next view is a structured one with neither button. Both presses are still shown, so neither waits unseen.
  it("desktop/fleet-view/049: every press still on its way stays shown when its page is gone", async () => {
    const html = '<button id="a" data-fleet-prompt="Ship A">A</button><button id="b" data-fleet-prompt="Ship B">B</button>';
    const fleet = draw(listing(page(html)));
    const shown = drawnPage();
    await act(async () => { shown.click("#a"); });
    await act(async () => { shown.click("#b"); });
    const [a, b] = fleet.sent();
    await fleet.update(listing([button("c", "Ship C")], 8, [press(a.requestId, "page", "Ship A", inInbox), press(b.requestId, "page", "Ship B", inInbox)]));
    expect(dispatcher()).toHaveTextContent("Ship A");
    expect(dispatcher()).toHaveTextContent("Ship B");
  });
});

describe("desktop/fleet-view — a page button whose id or size changes (PRD #2737)", () => {
  /// Scenario: a page button's press loses its answer, and the next page gives its id to a button that sends something else. That button sends; the first press keeps its warning and still holds the button that sends its text now, until the user clears it.
  it("desktop/fleet-view/049: a button that took a lost press's id sends, and the lost press keeps its warning and its hold", async () => {
    const fleet = draw(listing(page('<button id="b" data-fleet-prompt="Ship B">B</button>')));
    const shown = drawnPage();
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await act(async () => { shown.click("#b"); });
    await fleet.update(listing(page('<button id="b" data-fleet-prompt="Hold B">Hold</button><button id="ship-b" data-fleet-prompt="Ship B">B</button>'), 8));
    await act(async () => { shown.click("#b"); });
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B", "Hold B"]);
    expect(clears(), "the first press is still the user's to check").toHaveLength(1);
    await act(async () => { shown.click("#ship-b"); });
    expect(fleet.sent(), "and still holds its text").toHaveLength(2);
    await click(clears()[0]);
    await act(async () => { shown.click("#ship-b"); });
    expect(fleet.sent().at(-1)!.text).toBe("Ship B");
  });

  /// Scenario: a page button's press loses its answer, and the next page is over the size Fleet draws. The press still has its warning and "I checked, clear this".
  it("desktop/fleet-view/049: a lost press keeps its warning when the next page is too large to draw", async () => {
    const fleet = draw(listing(page('<button id="b" data-fleet-prompt="Ship B">B</button>')));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    const shown = drawnPage();
    await act(async () => { shown.click("#b"); });
    await fleet.update(listing(page("x".repeat(FLEET_PAGE_MAX_BYTES + 1)), 8));
    expect(dispatcher()).toHaveTextContent(/Not confirmed: the deck's answer to your press of “Ship B” was lost/);
    expect(clears()).toHaveLength(1);
  });
});

describe("desktop/fleet-view — Press again presses the button that was pressed (PRD #2737)", () => {
  const LONG = "ship-".repeat(50);
  const PAGES = {
    "with an id of 200 characters or more": { html: `<button data-fleet-prompt="Ship A">A</button><button id="${LONG}" data-fleet-prompt="Ship B">B</button>`, pressed: `[id="${LONG}"]`, others: ['button:nth-of-type(1)'] },
    "with no id, the second of three that send the same": { html: '<button class="x" data-fleet-prompt="Ship B">1</button><button class="y" data-fleet-prompt="Ship B">2</button><button class="z" data-fleet-prompt="Ship B">3</button>', pressed: ".y", others: [".x", ".z"] },
  } as const;

  /// Scenario: press a page button with a very long id, or the second of three buttons with no id that send the same text, and lose the deck's answer; another agent then takes the dispatcher's pane and sends the same page. Press again on the warning presses that same button: it has the mark, the others have none, and pressing it again sends nothing.
  it.each(Object.keys(PAGES) as (keyof typeof PAGES)[])("desktop/fleet-view/049: Press again marks the button pressed, one %s", async (which) => {
    const { html, pressed, others } = PAGES[which];
    const views = listing(page(html));
    const fleet = draw(views);
    const before = drawnPage();
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await act(async () => { before.click(pressed); });
    vi.restoreAllMocks();
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await fleet.update(replaced(views));
    const after = drawnPage();
    expect(warnings()).toHaveLength(1);
    await click(within(warnings()[0]).getByRole("button", { name: "Press again: Ship B" }));
    expect(fleet.runtime.sendFleetControl.mock.calls.at(-1)![0].text).toBe("Ship B");
    const sends = fleet.runtime.sendFleetControl.mock.calls.length;
    expect(after.element(pressed)).toHaveAttribute("data-fleet-stage", "not-confirmed");
    for (const other of others) expect(after.element(other)).not.toHaveAttribute("data-fleet-stage");
    expect(warnings()).toHaveLength(0);
    await act(async () => { after.click(pressed); });
    expect(fleet.runtime.sendFleetControl.mock.calls).toHaveLength(sends);
  });

  /// Scenario: run a page's own bridge over buttons with ids, long ids, repeated ids and no ids, some opening a target or hidden in a noscript. The app finds the same key for each button as the page posts when it is clicked.
  it("desktop/fleet-view/049: the app keys a page's buttons as the page does", async () => {
    const html = `<button class="t0" id="a" data-fleet-prompt="Ship A">A</button><button class="t1" data-fleet-prompt="Same">1</button><noscript><button data-fleet-prompt="Same">x</button></noscript><button data-fleet-open="pr:41">open</button><button class="t2" data-fleet-prompt="Same" data-fleet-decision="pr-41">2</button><button class="t3" id="${LONG}" data-fleet-prompt="Long">L</button><button class="t4" id="${"x".repeat(199)}" data-fleet-prompt="Nearly long">N</button><button class="t5" data-fleet-prompt="café — 日本">C</button>`;
    draw(listing(page(html)));
    const shown = drawnPage();
    const posted: unknown[] = [];
    for (const at of [0, 1, 2, 3, 4, 5]) {
      await act(async () => { shown.click(`.t${at}`); });
      const { key, text, decision } = shown.fromPage.filter((data) => (data as { kind?: string }).kind === "prompt").at(-1) as { key: string; text: string; decision: string };
      posted.push({ key, text, ...(decision !== "" ? { decision } : {}) });
    }
    expect(fleetPageButtons(html)).toEqual(posted);
  });
});

describe("desktop/fleet-view — what warns once a dispatcher stopped (PRD #2737)", () => {
  /** `views` with no dispatcher: it was closed. */
  const closed = (views: FleetViews): FleetViews => ({ ...structuredClone(views), dispatchers: [] });

  /// Scenario: a message to the dispatcher waits to be typed, is being typed, or was dropped from the deck's list while it waited, when the dispatcher is closed. Fleet shows one warning naming the message above the deck's views, with no Send again, and Dismiss removes it.
  it.each(["waiting", "typing", "dropped while it waited"] as const)("desktop/fleet-view/049: a message (%s) whose dispatcher was closed gives the message warning", async (state) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    await fleet.update(listing(components, 7, [press("message", FLEET_MESSAGE_SOURCE_ID, "Hold the release", { state: "queued", typedState: state === "typing" ? "typing" : "waiting" })]));
    if (state === "dropped while it waited") await fleet.update(listing(components, 7));
    expect(warnings()).toHaveLength(0);
    await fleet.update(closed(listing(components)));
    expect(warnings()).toHaveLength(1);
    expect(screen.getByTestId("fleet-view-restart-lost")).toContainElement(warnings()[0]);
    expect(warnings()[0]).toHaveTextContent(fleetRestartLostWords(true));
    expect(warnings()[0]).toHaveTextContent("Hold the release");
    expect(within(warnings()[0]).queryByRole("button", { name: /again/i })).toBeNull();
    await click(within(warnings()[0]).getByRole("button", { name: "Dismiss" }));
    expect(warnings()).toHaveLength(0);
    expect(fleet.runtime.sendFleetViewMessage).not.toHaveBeenCalled();
  });

  /// Scenario: a page button's press is dropped from the deck's list while it waits, and the user clears it with "I checked, clear this"; then the dispatcher is closed. The user already checked it, so no warning is shown.
  it("desktop/fleet-view/049: a press the user cleared after the deck dropped it gives no warning later", async () => {
    const html = page('<button id="b" data-fleet-prompt="Ship B">B</button>');
    const fleet = draw(listing(html));
    const shown = drawnPage();
    await act(async () => { shown.click("#b"); });
    const { requestId } = fleet.sent()[0];
    await fleet.update(listing(html, 7, [press(requestId, "page", "Ship B", { state: "queued", typedState: "waiting" })]));
    await fleet.update(listing(html, 7));
    await click(clears()[0]);
    await fleet.update(closed(listing(html)));
    expect(warnings()).toHaveLength(0);
  });

  /// Scenario: one press whose answer was lost is kept, and then forty other components each keep a delivered press. The store drops delivered ones, never the one that may still arrive.
  it("desktop/fleet-view/049: a press that may still arrive is never dropped to make room", () => {
    const store = createFleetPressStore();
    const kept = (requestId: string, change: Partial<FleetPageButtonPress>): FleetPageButtonPress => ({ key: `=${requestId}`, requestId, text: requestId, view: "v", answer: "sent", ...change });
    const at = (component: string) => fleetPageKey(DECK, PANE, "agent", "daemon-1", component);
    store.keepPress(at("lost"), kept("lost", { answer: "uncertain" }));
    for (let i = 0; i < 40; i++) store.keepPress(at(`c${i}`), kept(`r${i}`, { settled: { stage: "delivered", words: "", reason: "" } }));
    const ids = store.keptOf(DECK, PANE, "agent", "daemon-1").map(({ press: one }) => one.requestId);
    expect(ids).toContain("lost");
    expect(ids.length).toBeLessThanOrEqual(32);
  });
});

/*
 * The two reviews of d69677c08: a hold the user could not leave, a listed delivery that held nothing after an app
 * restart, and warnings or words that were not true. What a held button and its refusal say is read here as the user
 * reads it, so a control they name has to be on screen in that very state.
 */

const NEWS = '<p id="news">Build 42 is ready</p>';
const pageOf = (id: string, text = "Ship B", component = "page") => page(`<button id="${id}" data-fleet-prompt="${text}">B</button>${NEWS}`, component);
/** Where the user presses "Ship B", and what later draws the button that sends it. */
const DRAWN = {
  "the same page button": { before: pageOf("b"), after: pageOf("b") },
  "a page button with a new id": { before: pageOf("b"), after: pageOf("ship-b") },
  "a button of a page with a new component id": { before: pageOf("b"), after: pageOf("b", "Ship B", "board") },
  "a structured button in place of a page's": { before: pageOf("b"), after: [button("b", "Ship B")] },
  "the same structured button": { before: [button("b", "Ship B")], after: [button("b", "Ship B")] },
  "a structured button with a new id": { before: [button("b", "Ship B")], after: [button("ship-b", "Ship B")] },
  "a page button in place of a structured one": { before: [button("b", "Ship B")], after: pageOf("b") },
} as const;
type Drawn = keyof typeof DRAWN;
const SHAPES = Object.keys(DRAWN) as Drawn[];

const pages = new WeakMap<HTMLIFrameElement, ReturnType<typeof livePage>>();
/** The page drawn now, its bridge run once; `undefined` for a structured view. */
function pageNow() {
  const frame = dispatcher().querySelector<HTMLIFrameElement>("iframe.fleet-page-frame");
  if (frame === null) return undefined;
  const live = pages.get(frame) ?? livePage(frame);
  pages.set(frame, live);
  return live;
}
/** The user presses the button that sends `text`, in the page or the structured view shown; a disabled one does nothing. */
async function pressText(text = "Ship B") {
  const shown = pageNow();
  if (shown === undefined) { await click(structured(text)); return; }
  await act(async () => { shown.click(`[data-fleet-prompt="${text}"]`); });
}

/** Each control a hold may name, as its words name it and as it is drawn. */
const NAMED: readonly (readonly [string, RegExp, RegExp])[] = [
  ["Check again", /Check again/, /^Check again/],
  ["Press again", /Press again/, /^Press again/],
  ["I checked, clear this", /I checked, clear this/, /^I checked, clear this$/],
  ["Cancel", /\bcancel/i, /^Cancel$/],
];
/** `words` name no control that is not on screen now. */
function expectNamesShown(words: string) {
  for (const [name, said, drawnAs] of NAMED) {
    if (!said.test(words)) continue;
    expect(within(dispatcher()).queryAllByRole("button", { name: drawnAs }).length, `the words name ${name}, which has to be on screen: ${words}`).toBeGreaterThan(0);
  }
}
/** What the dock says when the page changed before a press of `text` went out, and it no longer has that choice. */
const changedWords = (text: string) => `Nothing was sent: the page changed before your press of “${text}” went out, and its choices are not the same now. Read the page, then choose again.`;
/** Why a press of a page's button sent nothing, as the dock says it. */
const refusals = () => within(dispatcher()).queryAllByTestId(/^fleet-view-page-refused-/).map((entry) => entry.textContent ?? "");
/** What a held button says of itself: a page's once it is pressed, a structured one's title. */
async function heldWords(text = "Ship B"): Promise<string> {
  await pressText(text);
  if (pageNow() === undefined) {
    expect(structured(text), "the button is held").toBeDisabled();
    return structured(text).getAttribute("title") ?? "";
  }
  expect(refusals(), "the page says why nothing was sent").toHaveLength(1);
  return refusals()[0];
}

/** How a listing shows a press of "Ship B" by `requestId`, from `component`. */
const LISTED = {
  "waiting to be typed": { state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy" },
  "being typed": { state: "queued", route: "typed", typedState: "typing" },
  "queued in the inbox": { state: "queued", route: "inbox" },
  "typed, not confirmed": { state: "uncertain", route: "typed", typedState: "unconfirmed" },
  "handed to the inbox, not confirmed": { state: "uncertain", route: "inbox", inboxReason: "cannot_check_input" },
  "delivered": { state: "delivered", route: "typed", typedState: "delivered" },
  "failed": { state: "not_delivered", route: "typed", typedState: "failed", failReason: "left_in_input" },
  "cancelled": { state: "not_delivered", route: "typed", typedState: "cancelled" },
  "not delivered by the inbox": { state: "not_delivered", route: "inbox" },
} as const;
type Listed = keyof typeof LISTED;
const NOT_CONFIRMED = ["typed, not confirmed", "handed to the inbox, not confirmed"] as const;
const ON_ITS_WAY = ["waiting to be typed", "being typed", "queued in the inbox"] as const;
const shipB = (requestId: string, component: string, how: Listed, change: Record<string, unknown> = {}) => press(requestId, component, "Ship B", { ...LISTED[how], ...change });
const source = (shape: Drawn) => DRAWN[shape].before[0].id as string;

describe("desktop/fleet-view — every Not confirmed press can be cleared on screen (PRD #2737)", () => {
  /** "Ship B" pressed where `shape` draws it first, and listed `how` in that view. */
  async function pressedAndListed(shape: Drawn, how: Listed) {
    const before = [...DRAWN[shape].before];
    const fleet = draw(listing(before));
    await pressText();
    const { requestId } = fleet.sent()[0];
    const entry = shipB(requestId, source(shape), how);
    await fleet.update(listing(before, 7, [entry]));
    return { fleet, requestId, entry };
  }

  /// Scenario: press a page's or a structured view's button; the deck lists the press as typed, or handed to the inbox, but not confirmed. In that same view the button sends nothing, says why, and names "I checked, clear this", which is on screen once; clicking it removes the press's line and the button sends again. A press then waiting holds the button until it is delivered, whatever the cleared one is still listed as.
  it.each((["the same page button", "the same structured button"] as const).flatMap((shape) => NOT_CONFIRMED.map((how) => [shape, how] as const)))("desktop/fleet-view/049: %s whose press is listed %s is cleared in the view it was pressed in", async (shape, how) => {
    const { fleet, entry } = await pressedAndListed(shape, how);
    const components = [...DRAWN[shape].after];
    expect(clears(), "one press, one way to clear it").toHaveLength(1);
    const words = await heldWords();
    expect(fleet.sent(), "the press may have reached the dispatcher").toHaveLength(1);
    expect(words).toContain("“I checked, clear this”");
    expectNamesShown(words);
    await click(clears()[0]);
    expect(clears()).toHaveLength(0);
    expect(dispatcher(), "its line goes, and so does the refusal that named it").not.toHaveTextContent(/not confirmed|Nothing was sent/i);
    expect(dispatcher().querySelector("[data-fleet-stage]")).toBeNull();
    expect(pageNow()?.doc.querySelector("[data-fleet-stage]") ?? null, "and the button's mark").toBeNull();
    await pressText();
    expect(fleet.sent(), "once cleared, the button sends").toHaveLength(2);
    const second = fleet.sent()[1].requestId;
    await fleet.update(listing(components, 8, [entry, shipB(second, source(shape), "waiting to be typed")]));
    expect(clears(), "the cleared press does not come back").toHaveLength(0);
    await pressText();
    expect(fleet.sent(), "the second press is on its way").toHaveLength(2);
    await fleet.update(listing(components, 9, [entry, shipB(second, source(shape), "delivered")]));
    await pressText();
    expect(fleet.sent(), "the cleared press holds nothing once the second is delivered").toHaveLength(3);
  });

  /// Scenario: press a button, have the deck list the press as typed but not confirmed, and let the dispatcher send three more views, in which the button is the same, has another id, sits in a page with another component id, or moved between a page and a structured view; the user is on Fleet, on Table or has the Dashboard closed. The button is held, and says why with the name of the one clear button on screen; clearing the press removes its line and frees the button, also after leaving Fleet and coming back.
  it.each([
    ...SHAPES.map((shape) => [shape, WHERE[0]] as const),
    ...AWAY.flatMap((how) => (["the same page button", "a page button with a new id", "the same structured button"] as const).map((shape) => [shape, how] as const)),
  ])("desktop/fleet-view/049: a press listed as not confirmed is cleared several views later from %s (%s)", async (shape, how) => {
    const { fleet, entry } = await pressedAndListed(shape, "typed, not confirmed");
    const after = [...DRAWN[shape].after];
    await fleet.leave(how);
    for (const revision of [8, 9, 10]) await fleet.update(listing(after, revision, [entry]));
    if (how !== "with Fleet open") await fleet.back();
    expect(clears(), "one press, one way to clear it").toHaveLength(1);
    const words = await heldWords();
    expect(fleet.sent(), "the press may have reached the dispatcher").toHaveLength(1);
    expect(words).toContain("“I checked, clear this”");
    expectNamesShown(words);
    await click(clears()[0]);
    const away = how === "with Fleet open" ? "on Table" : how;
    await fleet.leave(away);
    await fleet.update(listing(after, 11, [entry]));
    await fleet.back();
    expect(clears()).toHaveLength(0);
    expect(dispatcher(), "its line does not come back").not.toHaveTextContent(/not confirmed/i);
    await pressText();
    expect(fleet.sent(), "once cleared, the button sends").toHaveLength(2);
  });

  /// Scenario: an Item has two actions, or a page two buttons of one decision; the user presses one and the deck lists the press as not confirmed. The other choice sends nothing until the user clears the press, and then sends.
  it.each(["an Item", "a page"] as const)("desktop/fleet-view/049: clearing a press listed as not confirmed frees the other choice of its decision in %s", async (where) => {
    const components = where === "an Item"
      ? [{ id: "item", component: "Item", title: "Pull request 41", actions: ["b", "c"] }, button("b", "Ship B"), button("c", "Ship C")]
      : page('<button id="b" data-fleet-decision="pr-41" data-fleet-prompt="Ship B">B</button><button id="c" data-fleet-decision="pr-41" data-fleet-prompt="Ship C">C</button>');
    const views = (deliveries: Delivery[]) => {
      const next = listing(components, 7, deliveries);
      if (where === "an Item") next.dispatchers[0].view!.messages = messagesWith(components).map((message) => {
        const update = (message as { updateComponents?: { components: { id: string; children?: string[] }[] } }).updateComponents;
        if (update) update.components.find(({ id }) => id === "root")!.children = ["item"];
        return message;
      });
      return next;
    };
    const fleet = draw(views([]));
    await pressText("Ship B");
    await fleet.update(views([shipB(fleet.sent()[0].requestId, where === "an Item" ? "b" : "page", "typed, not confirmed")]));
    await pressText("Ship C");
    expect(fleet.sent(), "the first choice may have reached the dispatcher").toHaveLength(1);
    for (const words of refusals()) {
      expect(words, "a press that cannot be cancelled is cleared").toContain("“I checked, clear this”");
      expectNamesShown(words);
    }
    expect(clears()).toHaveLength(1);
    await click(clears()[0]);
    await pressText("Ship C");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B", "Ship C"]);
  });

  /// Scenario: a press is listed as not confirmed, and the user clicks, each time on a fresh Fleet, every control on screen that dismisses or clears something. Whenever the press's line goes, its button sends again: no control hides the line and leaves the button held.
  it.each(["the same page button", "a page button with a new id", "the same structured button", "a structured button with a new id"] as const)("desktop/fleet-view/049: no control removes a Not confirmed line and leaves %s held", async (shape) => {
    const ways = () => within(dispatcher()).queryAllByRole("button", { name: /dismiss|clear/i });
    let count = 1;
    for (let at = 0; at < count; at += 1) {
      const { fleet, entry } = await pressedAndListed(shape, "typed, not confirmed");
      if (DRAWN[shape].before !== DRAWN[shape].after && shape !== "the same page button" && shape !== "the same structured button") await fleet.update(listing([...DRAWN[shape].after], 8, [entry]));
      count = ways().length;
      expect(count, "the user can let go of the press").toBeGreaterThan(0);
      const name = ways()[at].getAttribute("aria-label") ?? ways()[at].textContent;
      await click(ways()[at]);
      if (!/not confirmed/i.test(dispatcher().textContent ?? "")) {
        await pressText();
        expect(fleet.sent(), `${name} removed the line, so the button sends`).toHaveLength(2);
      }
      cleanup();
    }
  });
});

describe("desktop/fleet-view — what a held button says is true where it says it (PRD #2737)", () => {
  /* Every hold of the two reviews' tables, as the first press left it. */
  const HOLDS = ["still being sent", "whose answer was lost", "whose lost answer Check again could not settle", "whose answer was lost on the inbox route", ...ON_ITS_WAY, ...NOT_CONFIRMED, "dropped from the deck's list"] as const;
  type Hold = (typeof HOLDS)[number];
  const listedAs = (hold: Hold): Listed | undefined => (hold in LISTED ? hold as Listed : undefined);

  /** "Ship B" pressed where `shape` draws it first and left as `hold` says, then drawn in the next view when `later`. */
  async function held(shape: Drawn, hold: Hold, later: boolean) {
    const before = [...DRAWN[shape].before];
    const fleet = draw(listing(before));
    if (hold === "still being sent") fleet.runtime.sendFleetControl.mockImplementationOnce(() => new Promise(() => undefined));
    if (hold.includes("lost")) fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("its answer was not read", hold !== "whose answer was lost on the inbox route"));
    await pressText();
    const { requestId } = fleet.sent()[0];
    const how = listedAs(hold);
    const entries = how === undefined ? [] : [shipB(requestId, source(shape), how)];
    if (hold === "dropped from the deck's list") await fleet.update(listing(before, 7, [shipB(requestId, source(shape), "waiting to be typed")]));
    await fleet.update(listing(before, 7, entries));
    if (hold === "whose lost answer Check again could not settle") {
      fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
      await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    }
    if (later) await fleet.update(listing([...DRAWN[shape].after], 8, entries));
    return { fleet, requestId };
  }
  const STAYS_NOT_CONFIRMED = new Set<Hold>(HOLDS.filter((hold) => hold.includes("lost") || hold.includes("not confirmed") || hold.includes("dropped")));

  /// Scenario: press a button and leave the press in each state that holds it (being sent, its answer lost, waiting, being typed, in the inbox, not confirmed, or dropped from the deck's list), in the view it was pressed in and in the next one, where the button has another id or is the same structured one. The button sends nothing, and each control its words name, Check again, Press again, "I checked, clear this" or Cancel, is on screen; a press not confirmed names at least one.
  it.each(HOLDS.flatMap((hold) => ([["the same page button", false], ["a page button with a new id", true], ["a structured button with a new id", true], ["the same structured button", true], ["the same structured button", false]] as const)
    .map(([shape, later]) => [shape, hold, later ? "in the next view" : "in its own view", later] as const))
    /* Within its own view a structured button the deck took reads Pressed until the next view. */
    .filter(([shape, hold, , later]) => shape !== "the same structured button" || later || STAYS_NOT_CONFIRMED.has(hold)))("desktop/fleet-view/049: %s held by a press %s names only controls on screen (%s)", async (shape, hold, _where, later) => {
    const { fleet } = await held(shape, hold, later);
    const words = await heldWords();
    expect(fleet.sent(), "nothing is sent twice").toHaveLength(1);
    expectNamesShown(words);
    if (pageNow() === undefined && later) expect(within(dispatcher()).getByTestId(/^fleet-view-held-/), "the line under the button says the same").toHaveTextContent(words);
    if (STAYS_NOT_CONFIRMED.has(hold)) expect(words, "the user is told the way out").toMatch(/Check again|“I checked, clear this”/);
  });

  /// Scenario: press a structured button, whose press waits to be typed, and then, in the next view, the same button with another text, so the first press is no longer that button's latest. The first press still shows its text and its own Cancel, and cancelling it cancels that press.
  it("desktop/fleet-view/049: an earlier press of a button still waiting keeps its line and its Cancel", async () => {
    const fleet = draw(listing([button("b", "Ship B")]));
    await pressText("Ship B");
    const waiting = shipB(fleet.sent()[0].requestId, "b", "waiting to be typed");
    await fleet.update(listing([button("b", "Hold B"), button("ship-b", "Ship B")], 8, [waiting]));
    await pressText("Hold B");
    await fleet.update(listing([button("b", "Hold B"), button("ship-b", "Ship B")], 8, [waiting, press(fleet.sent()[1].requestId, "b", "Hold B", { ...LISTED.delivered, revision: 8 })]));
    expect(structured("Ship B"), "the first press may still reach the dispatcher").toBeDisabled();
    const cancels = within(dispatcher()).getAllByRole("button", { name: "Cancel" });
    expect(cancels).toHaveLength(1);
    await click(cancels[0]);
    expect(fleet.runtime.cancelTypedPress).toHaveBeenCalledWith(waiting.messageId, DECK);
  });

  /// Scenario: an Item has two actions; the user presses one, and its answer is lost, or the deck lists it as not confirmed. The other action is disabled, and its title names the first press and a control that is on screen.
  it.each(["whose answer was lost", "typed, not confirmed"] as const)("desktop/fleet-view/049: the other choice of an Item held by a press %s says how to free it", async (hold) => {
    const components = [{ id: "item", component: "Item", title: "Pull request 41", actions: ["b", "c"] }, button("b", "Ship B"), button("c", "Ship C")];
    /* The Item alone is drawn by the root, so its two actions are one decision. */
    const views = (deliveries: Delivery[] = []) => {
      const next = listing(components, 7, deliveries);
      next.dispatchers[0].view!.messages = JSON.parse(JSON.stringify(messagesWith(components)).replace('"children":["item","b","c"]', '"children":["item"]')) as unknown[];
      return next;
    };
    const fleet = draw(views());
    if (hold === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await pressText("Ship B");
    if (hold !== "whose answer was lost") await fleet.update(views([shipB(fleet.sent()[0].requestId, "b", hold)]));
    const words = await heldWords("Ship C");
    expect(fleet.sent(), "the first choice may have reached the dispatcher").toHaveLength(1);
    expect(words).toContain("“Ship B”");
    expect(words).toMatch(/Check again|“I checked, clear this”/);
    expectNamesShown(words);
  });

  const CLEARABLE = "Once you have checked, “I checked, clear this” under the page lets you press it again.";
  /// Scenario: press a page button, leave the press waiting to be typed, queued in the inbox, being typed, listed as not confirmed, or lost with a Check again that could not say, and press the button again. The refusal reads exactly as here: Cancel only for the press that has one, and "I checked, clear this" for one nothing can confirm.
  it.each([
    ["waiting to be typed", "Nothing was sent: your first press of “Ship B” is still waiting to reach the dispatcher. Cancel it under the page if you no longer want it."],
    ["queued in the inbox", "Nothing was sent: your first press of “Ship B” is still waiting to reach the dispatcher. This button works again once that press is settled."],
    ["being typed", "Nothing was sent: your first press of “Ship B” is still waiting to reach the dispatcher. This button works again once that press is settled."],
    ["typed, not confirmed", `Nothing was sent: the deck could not confirm your first press of “Ship B”, so it may have reached the dispatcher. ${CLEARABLE}`],
    ["whose lost answer Check again could not settle", `Nothing was sent: the deck's answer to your first press of “Ship B” was lost, so it may have reached the dispatcher. ${CLEARABLE}`],
  ] as const)("desktop/fleet-view/049: the refusal of a page button held by a press %s", async (hold, words) => {
    await held("the same page button", hold, false);
    expect(await heldWords()).toBe(words);
  });

  /// Scenario: a page button's press waits with a Cancel, or is listed as not confirmed, and pressing the button again is refused in words that name that control. The press is then being typed, or delivered: the control goes, and so do the words that named it.
  it.each([["waiting to be typed", "being typed"], ["waiting to be typed", "cancelled"], ["typed, not confirmed", "delivered"]] as const)("desktop/fleet-view/049: a refusal over a press %s does not stay once it is %s", async (hold, then) => {
    const { fleet, requestId } = await held("the same page button", hold, false);
    expect(await heldWords()).toMatch(/Cancel it|“I checked, clear this”/);
    await fleet.update(listing([...DRAWN["the same page button"].before], 7, [shipB(requestId, "page", then)]));
    for (const words of refusals()) expectNamesShown(words);
  });

  /// Scenario: a page has two buttons of one decision; the press of one waits to be typed, is being typed, or is queued in the inbox, and the user presses the other. It sends nothing, and its words speak of cancelling only for the press that has a Cancel.
  it.each(ON_ITS_WAY)("desktop/fleet-view/049: the other choice of a decision held by a press %s speaks of Cancel only where there is one", async (hold) => {
    const components = page('<button id="b" data-fleet-decision="pr-41" data-fleet-prompt="Ship B">B</button><button id="c" data-fleet-decision="pr-41" data-fleet-prompt="Ship C">C</button>');
    const fleet = draw(listing(components));
    await pressText("Ship B");
    await fleet.update(listing(components, 7, [shipB(fleet.sent()[0].requestId, "page", hold)]));
    const words = await heldWords("Ship C");
    expect(fleet.sent()).toHaveLength(1);
    expect(words).toContain("“Ship B”");
    expectNamesShown(words);
  });
});

describe("desktop/fleet-view — a listed delivery on its way holds its text without the app remembering the press (PRD #2737)", () => {
  const HELD = [...ON_ITS_WAY, "typed, not confirmed"] as const;

  /// Scenario: the app starts again, or another window sent the press: the deck lists a "Ship B" this app did not press as waiting, being typed, queued in the inbox or not confirmed, and the view shows a button that sends it, the same one, a renamed one, or one moved between a page and a structured view. The button sends nothing and says why, and a button with another text sends. A press not confirmed is cleared with "I checked, clear this", any other holds until it is delivered; then the button sends.
  it.each([
    ...SHAPES.flatMap((shape) => HELD.map((how) => [shape, how, "after the app restarts"] as const)),
    ...(["the same page button", "the same structured button"] as const).flatMap((shape) => HELD.map((how) => [shape, how, "sent by another window"] as const)),
  ])("desktop/fleet-view/049: %s is held by a press the deck lists as %s, %s", async (shape, how, when) => {
    const after = [...DRAWN[shape].after, button("c", "Ship C")];
    const now = listing(after, 8, [shipB("not-this-app", source(shape), how)]);
    const fleet = draw(when === "sent by another window" ? listing(after, 8) : now);
    if (when === "sent by another window") await fleet.update(now);
    const words = await heldWords();
    expect(fleet.sent(), "that press may still reach the dispatcher").toHaveLength(0);
    expect(words).toMatch(/^(?:Nothing was sent|Held): .*“Ship B”/);
    expectNamesShown(words);
    await click(structured("Ship C"));
    expect(fleet.sent().map(({ text }) => text), "another text is another press").toEqual(["Ship C"]);
    if (how === "typed, not confirmed") {
      expect(clears(), "one press, one way to clear it").toHaveLength(1);
      await click(clears()[0]);
      expect(dispatcher()).not.toHaveTextContent(/not confirmed/i);
    } else {
      expect(clears()).toHaveLength(0);
      await fleet.update(listing(after, 9, [shipB("not-this-app", source(shape), "delivered")]));
    }
    await pressText();
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship C", "Ship B"]);
  });

  /// Scenario: the app starts again while a press made in the page now shown is waiting, being typed, queued in the inbox or not confirmed. That page's button sends nothing and says why.
  it.each(HELD)("desktop/fleet-view/049: a page button is held by a press the deck lists as %s in the very view shown, after the app restarts", async (how) => {
    const fleet = draw(listing(pageOf("b"), 7, [shipB("not-this-app", "page", how)]));
    const words = await heldWords();
    expect(fleet.sent()).toHaveLength(0);
    expectNamesShown(words);
  });

  const HOLDS_NOTHING = ["delivered", "failed", "cancelled", "not delivered by the inbox", "of another dispatcher", "of another deck", "a waiting message with the same text", "a message in the inbox with the same text", "a message not confirmed with the same text"] as const;
  /// Scenario: the deck lists a "Ship B" that is settled, is another dispatcher's or another deck's, or is a message the user typed with that text. The button that sends "Ship B" sends.
  it.each((["the same page button", "the same structured button"] as const).flatMap((shape) => HOLDS_NOTHING.map((how) => [how, shape] as const)))("desktop/fleet-view/049: a listed delivery (%s) does not hold %s", async (how, shape) => {
    const after = [...DRAWN[shape].after];
    const waiting = shipB("not-this-app", source(shape), "waiting to be typed");
    const own = how in LISTED ? [shipB("not-this-app", source(shape), how as Listed)]
      : how.includes("message") ? [shipB("a-message", FLEET_MESSAGE_SOURCE_ID, how.startsWith("a waiting") ? "waiting to be typed" : how.includes("inbox") ? "queued in the inbox" : "typed, not confirmed")] : [];
    const views = listing(after, 8, own);
    if (how === "of another dispatcher") views.dispatchers.push({ ...structuredClone(listing(after, 8, [waiting]).dispatchers[0]), dispatcherPaneId: "pane-other", agentId: "other-dispatcher" });
    const fleet = draw(views, how === "of another deck" ? { "another-deck": listing(after, 8, [waiting]) } : {});
    await pressText();
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B"]);
  });

  /// Scenario: lose a press's answer; the user clears it, or uses Press again once Check again could not say, and presses anew. The deck then lists both, the first as not confirmed or still waiting, the second as delivered. The first holds nothing, so the button of the next view sends.
  it.each((["the same page button", "the same structured button"] as const).flatMap((shape) => (["I checked, clear this", "Press again"] as const).flatMap((way) => (["typed, not confirmed", "waiting to be typed"] as const).map((how) => [way, how, shape] as const))))("desktop/fleet-view/049: a press let go of with %s and only then listed as %s does not hold %s", async (way, how, shape) => {
    const before = [...DRAWN[shape].before];
    const fleet = draw(listing(before));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
    await pressText();
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    if (way === "Press again") await click(within(dispatcher()).getByRole("button", { name: /^Press again/ }));
    else { await click(clears()[0]); await fleet.update(listing(before, 7)); await pressText(); }
    const [first, second] = fleet.sent();
    expect(fleet.sent()).toHaveLength(2);
    await fleet.update(listing([...DRAWN[shape].after], 8, [shipB(first.requestId, source(shape), how), shipB(second.requestId, source(shape), "delivered")]));
    await pressText();
    expect(fleet.sent(), "the user already let go of the first press").toHaveLength(3);
  });
});

describe("desktop/fleet-view — a click on the page being replaced (PRD #2737)", () => {
  /// Scenario: the dispatcher's next view gives the pressed button another id, but the frame still shows the old page when the user clicks; that press's answer is lost, or it waits, is queued in the inbox or is still being sent. Once the new page is shown, the button that now sends that text sends nothing and says why in words that name only what is on screen; a lost press's lets go once the user clears it in the next view.
  it.each(["whose answer was lost", "still being sent", ...ON_ITS_WAY] as const)("desktop/fleet-view/049: a press %s that landed while the page was being replaced holds a page button with a new id", async (hold) => {
    const after = pageOf("ship-b");
    const fleet = draw(listing(pageOf("b")));
    const shown = pageNow()!;
    const toPage = vi.mocked(shown.win.postMessage);
    const deliver = toPage.getMockImplementation()!;
    const delayed: unknown[] = [];
    toPage.mockImplementation((data: unknown) => { delayed.push(data); });
    await fleet.update(listing(after, 8));
    if (hold === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    if (hold === "still being sent") fleet.runtime.sendFleetControl.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => { shown.click("#b"); });
    expect(fleet.sent(), "the page shown does send that text").toHaveLength(1);
    await act(async () => {
      toPage.mockImplementation(deliver);
      for (const data of delayed) (deliver as (data: unknown) => void)(data);
    });
    expect(shown.element("#news"), "the new page is shown").toHaveTextContent("Build 42 is ready");
    const { requestId } = fleet.sent()[0];
    const listed = hold in LISTED ? [shipB(requestId, "page", hold as Listed, { revision: 8 })] : [];
    await fleet.update(listing(after, 8, listed));
    const words = await heldWords();
    expect(fleet.sent(), "the first press may still reach the dispatcher").toHaveLength(1);
    expect(words).toContain("“Ship B”");
    expectNamesShown(words);
    if (hold !== "whose answer was lost") return;
    await fleet.update(listing(after, 9));
    expect(clears()).toHaveLength(1);
    await click(clears()[0]);
    await pressText();
    expect(fleet.sent(), "once cleared, the button sends").toHaveLength(2);
  });

  /// Scenario: the dispatcher's next view has a page without Ship B and a structured button beside it that sends Ship B; the user clicks Ship B on the old page as it goes. Nothing is sent, the dock says the page changed, and the structured button is free: pressing it sends Ship B once.
  it("desktop/fleet-view/049: a click on the page being replaced is not sent for a structured button beside the new page", async () => {
    const fleet = draw(listing(pageOf("b")));
    const shown = pageNow()!;
    vi.mocked(shown.win.postMessage).mockImplementation(() => undefined);
    await fleet.update(listing([...page(`<p>No button</p>${NEWS}`), button("ship-b", "Ship B")], 8));
    await act(async () => { shown.click("#b"); });
    expect(fleet.sent()).toHaveLength(0);
    expect(refusals()).toEqual([changedWords("Ship B")]);
    expect(structured("Ship B")).toBeEnabled();
    await click(structured("Ship B"));
    expect(fleet.sent().map(({ text, sourceComponentId }) => [text, sourceComponentId])).toEqual([["Ship B", "ship-b"]]);
  });
});

describe("desktop/fleet-view — warnings once the dispatcher stopped, for what the user cancelled and typed (PRD #2737)", () => {
  /** How the dispatcher stops: its deck restarted, another agent has its pane, or it was closed. */
  const STOPS = ["the deck restarts", "another agent takes its pane", "it is closed"] as const;
  type Stop = (typeof STOPS)[number];
  function stopped(stop: Stop, components: Record<string, unknown>[]): FleetViews {
    const next = listing(components);
    next.dispatchers[0].view!.viewId = `${VIEW_ID}-after`;
    if (stop === "another agent takes its pane") return replaced(next);
    if (stop === "it is closed") return { ...next, dispatchers: [] };
    Object.assign(next, { incarnation: "daemon-2" });
    Object.assign(next.dispatchers[0], { incarnation: "daemon-2" });
    return next;
  }

  const CANCELLED = ["a page button's press", "a structured button's press", "another window's press", "a message"] as const;
  /// Scenario: a press or a message waits to be typed; the user cancels it and the deck agrees, and the next listing has no such dispatcher: the deck restarted, another agent has its pane, or it was closed. Nothing was sent, so no warning is shown. When the deck could not cancel it, one is.
  it.each(CANCELLED.flatMap((what) => STOPS.flatMap((stop) => ([["cancelled", 0], ["not cancelled", 1]] as const).map(([end, count]) => [what, end, stop, count] as const))))("desktop/fleet-view/049: %s, %s when %s, leaves this many warnings: %s", async (what, _end, stop, count) => {
    const components = what === "a structured button's press" ? [button("b", "Ship B")] : pageOf("b");
    const fleet = draw(listing(components));
    if (what.includes("button")) await pressText();
    const entry = what.includes("button") ? shipB(fleet.sent()[0].requestId, what.startsWith("a page") ? "page" : "b", "waiting to be typed")
      : shipB("not-this-app", what === "a message" ? FLEET_MESSAGE_SOURCE_ID : "page", "waiting to be typed");
    await fleet.update(listing(components, 7, [entry]));
    if (count === 1) fleet.runtime.cancelTypedPress.mockRejectedValueOnce(new Error("it is already being typed"));
    await click(within(dispatcher()).getByRole("button", { name: "Cancel" }));
    expect(fleet.runtime.cancelTypedPress).toHaveBeenCalledTimes(1);
    await fleet.update(stopped(stop, components));
    expect(warnings()).toHaveLength(count);
  });

  const REVIEWED = '<button id="b" data-fleet-review data-fleet-prompt="Ship B">B</button>';
  const review = () => screen.queryByTestId("fleet-view-page-review-page");
  /// Scenario: lose the answer to a press of a page button marked for review, and another agent takes the pane and sends the same page. Press again on the warning sends nothing yet: it opens the confirm step with the exact text. Cancel sends nothing and keeps the warning; Send sends the text once, and the warning goes when the press went out, or stays with the reason when the deck refused it.
  it.each(["taken", "lost", "refused"] as const)("desktop/fleet-view/049: Press again on a stopped dispatcher's warning keeps a review button's confirm step (the new press is %s)", async (end) => {
    const views = listing(page(REVIEWED));
    const fleet = draw(views);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await pressText();
    await click(within(review()!).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent()).toHaveLength(1);
    await fleet.update(replaced(views));
    pageNow();
    expect(warnings()).toHaveLength(1);
    const again = () => within(warnings()[0]).getByRole("button", { name: "Press again: Ship B" });
    await click(again());
    expect(fleet.sent(), "a press marked for review is confirmed first").toHaveLength(1);
    expect(review(), "the deck asks the user to confirm").not.toBeNull();
    expect(review()!).toHaveTextContent("Ship B");
    expect(warnings(), "nothing was sent yet").toHaveLength(1);
    await click(within(review()!).getByRole("button", { name: "Cancel" }));
    expect(review()).toBeNull();
    expect(fleet.sent()).toHaveLength(1);
    expect(warnings(), "Cancel settles nothing").toHaveLength(1);
    await click(again());
    if (end === "lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    if (end === "refused") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new Error("the dispatcher's pane is gone"));
    await click(within(review()!).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent()).toHaveLength(2);
    expect(fleet.sent()[1]).toMatchObject({ text: "Ship B", viewId: `${VIEW_ID}-after` });
    expect(review()).toBeNull();
    expect(warnings()).toHaveLength(end === "refused" ? 1 : 0);
    if (end === "refused") expect(dispatcher()).toHaveTextContent(/the dispatcher's pane is gone/);
  });

  const HOLD = "Hold the release";
  /** The user types `text` in the message field and sends it. */
  async function message(text = HOLD) {
    fireEvent.change(within(dispatcher()).getByRole("textbox", { name: FLEET_MESSAGE_LABEL }), { target: { value: text } });
    await click(within(dispatcher()).getByRole("button", { name: "Send" }));
  }
  const MESSAGE_LOST = ["whose answer was lost", "whose answer was lost on the inbox route", "still being sent", "still being sent, its answer lost afterwards"] as const;

  /// Scenario: send the dispatcher a message whose answer is lost, or still awaited, when the deck restarts, another agent takes the pane or the dispatcher is closed, with the user on Fleet, on Table or with the Dashboard closed. Fleet shows one message warning with its text, also after another listing and after the answer is lost too; with a dispatcher in the pane Send again sends it once and the warning goes, else Dismiss removes it for good.
  it.each(WHERE.flatMap((how) => STOPS.flatMap((stop) => (how === WHERE[0] ? MESSAGE_LOST : [MESSAGE_LOST[0], MESSAGE_LOST[3]]).map((state) => [state, stop, how] as const))))("desktop/fleet-view/049: a message %s when %s gives one message warning (%s)", async (state, stop, how) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    let lose: ((error: Error) => void) | undefined;
    if (state.startsWith("still")) fleet.runtime.sendFleetViewMessage.mockImplementationOnce(() => new Promise((_resolve, reject) => { lose = reject; }));
    else fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(new FleetControlUnanswered("its answer was not read", state === "whose answer was lost"));
    await message();
    expect(warnings()).toHaveLength(0);
    await fleet.leave(how);
    await fleet.update(stopped(stop, components));
    if (state.endsWith("afterwards")) await act(async () => { lose!(LOST()); });
    await fleet.update(structuredClone(stopped(stop, components)));
    if (how !== "with Fleet open") await fleet.back();
    expect(warnings(), "the message may have arrived").toHaveLength(1);
    const [entry] = warnings();
    expect(entry).toHaveTextContent(fleetRestartLostWords(true));
    expect(entry).toHaveTextContent(HOLD);
    expect(fleet.runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
    if (stop === "it is closed") {
      await click(within(entry).getByRole("button", { name: "Dismiss" }));
      await fleet.update(stopped(stop, components));
    } else {
      expect(structured("Ship B"), "a message holds no button").toBeEnabled();
      await click(within(entry).getByRole("button", { name: "Send again" }));
      expect(fleet.runtime.sendFleetViewMessage).toHaveBeenCalledTimes(2);
      expect(fleet.runtime.sendFleetViewMessage.mock.calls[1][0].text).toBe(HOLD);
    }
    expect(warnings()).toHaveLength(0);
  });

  const MESSAGE_SETTLED = ["the user cleared", "listed as delivered", "listed as failed", "refused", "refused only after the dispatcher stopped", "dismissed, its answer lost afterwards"] as const;
  /// Scenario: send a message that is settled, or whose warning the user dismissed, before its dispatcher is gone: cleared with "I checked, clear this", listed as delivered or failed, or refused, then or only afterwards. No message warning is left.
  it.each(MESSAGE_SETTLED.flatMap((state) => STOPS.map((stop) => [state, stop] as const)))("desktop/fleet-view/049: a message %s gives no message warning when %s", async (state, stop) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    const later = state.endsWith("stopped") || state.endsWith("afterwards");
    let answer: ((error: Error) => void) | undefined;
    if (later) fleet.runtime.sendFleetViewMessage.mockImplementationOnce(() => new Promise((_resolve, reject) => { answer = reject; }));
    else fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(state === "refused" ? new Error("the dispatcher's pane is gone") : new FleetControlUnanswered("its answer was not read", false));
    await message();
    const { requestId } = fleet.runtime.sendFleetViewMessage.mock.calls[0][0];
    if (state === "the user cleared") await click(clears()[0]);
    if (state.startsWith("listed")) await fleet.update(listing(components, 7, [press(requestId, FLEET_MESSAGE_SOURCE_ID, HOLD, LISTED[state === "listed as failed" ? "failed" : "delivered"])]));
    await fleet.update(stopped(stop, components));
    if (later) {
      expect(warnings(), "its answer is still awaited").toHaveLength(1);
      if (state.startsWith("dismissed")) await click(within(warnings()[0]).getByRole("button", { name: "Dismiss" }));
      await act(async () => { answer!(state.startsWith("refused") ? new Error("the dispatcher's pane is gone") : LOST()); });
      await fleet.update(structuredClone(stopped(stop, components)));
    }
    expect(warnings()).toHaveLength(0);
  });

  const MESSAGE_TAKEN = ["not listed yet", ...ON_ITS_WAY, ...NOT_CONFIRMED] as const;
  /// Scenario: send a message the deck takes; the deck has not listed it yet, or lists it as waiting, being typed, queued in the inbox or not confirmed, when the deck restarts, another agent takes the pane or the dispatcher is closed. Fleet shows one message warning with its text, also after another listing, and Dismiss removes it for good.
  it.each(MESSAGE_TAKEN.flatMap((state) => STOPS.map((stop) => [state, stop] as const)))("desktop/fleet-view/049: a message the deck took (%s) when %s gives one message warning", async (state, stop) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    await message();
    const { requestId } = fleet.runtime.sendFleetViewMessage.mock.calls[0][0];
    if (state !== "not listed yet") await fleet.update(listing(components, 7, [press(requestId, FLEET_MESSAGE_SOURCE_ID, HOLD, LISTED[state])]));
    expect(warnings()).toHaveLength(0);
    await fleet.update(stopped(stop, components));
    expect(warnings(), "the message may have arrived").toHaveLength(1);
    expect(warnings()[0]).toHaveTextContent(fleetRestartLostWords(true));
    expect(warnings()[0]).toHaveTextContent(HOLD);
    await fleet.update(structuredClone(stopped(stop, components)));
    expect(warnings(), "one warning, however many listings follow").toHaveLength(1);
    await click(within(warnings()[0]).getByRole("button", { name: "Dismiss" }));
    await fleet.update(structuredClone(stopped(stop, components)));
    expect(warnings()).toHaveLength(0);
    expect(fleet.runtime.sendFleetViewMessage).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a message's answer is lost; Check again says the deck refused it, or cannot say and the user uses Send again, whose message is then delivered; or a message the deck took is listed as delivered. The dispatcher then stops: nothing is left to check, so no message warning is shown.
  it.each((["Check again says refused", "sent again and delivered", "taken and delivered"] as const).flatMap((state) => STOPS.map((stop) => [state, stop] as const)))("desktop/fleet-view/049: a message settled by the user or the deck (%s) gives no message warning when %s", async (state, stop) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    if (state !== "taken and delivered") fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(LOST());
    await message();
    if (state !== "taken and delivered") {
      fleet.runtime.typedPressStatus.mockResolvedValueOnce(state === "Check again says refused" ? { outcome: "refused", message: "the dispatcher's pane is gone" } : { outcome: "unknown" });
      await click(within(dispatcher()).getByRole("button", { name: "Check again" }));
      if (state === "sent again and delivered") await click(within(dispatcher()).getByRole("button", { name: "Send again" }));
    }
    if (state !== "Check again says refused") {
      const { requestId } = fleet.runtime.sendFleetViewMessage.mock.calls.at(-1)![0];
      await fleet.update(listing(components, 7, [press(requestId, FLEET_MESSAGE_SOURCE_ID, HOLD, LISTED.delivered)]));
    }
    await fleet.update(stopped(stop, components));
    expect(warnings()).toHaveLength(0);
  });

  /// Scenario: lose the answer to a press of a page button marked for review, and Check again cannot say whether it arrived. Press again sends nothing yet: it opens the confirm step with the exact text. Cancel sends nothing and the press stays Not confirmed with its Press again; Send sends the text once, and the first press's warning goes.
  it("desktop/fleet-view/049: Press again in the view shown keeps a review button's confirm step", async () => {
    const fleet = draw(listing(page(REVIEWED)));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    await pressText();
    await click(within(review()!).getByRole("button", { name: /^Send/ }));
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    const again = () => within(dispatcher()).queryAllByRole("button", { name: "Press again: Ship B" });
    expect(again()).toHaveLength(1);
    await click(again()[0]);
    expect(fleet.sent(), "a press marked for review is confirmed first").toHaveLength(1);
    expect(review(), "the deck asks the user to confirm").not.toBeNull();
    expect(review()!).toHaveTextContent("Ship B");
    await click(within(review()!).getByRole("button", { name: "Cancel" }));
    expect(review()).toBeNull();
    expect(fleet.sent(), "Cancel sends nothing").toHaveLength(1);
    expect(again(), "and the first press is still the user's to check").toHaveLength(1);
    await click(again()[0]);
    await click(within(review()!).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B", "Ship B"]);
    expect(fleet.sent()[1].requestId, "a new press").not.toBe(fleet.sent()[0].requestId);
    expect(review()).toBeNull();
    expect(again()).toHaveLength(0);
    await pressText();
    expect(review(), "the new press holds its button").toBeNull();
    expect(fleet.sent()).toHaveLength(2);
  });

  /// Scenario: a message with the text of a button loses its answer, with the same dispatcher still there, also when the deck's next listing failed. Fleet shows no stopped-dispatcher warning, and the button sends.
  it.each(["the next listing arrives", "the next listing failed"] as const)("desktop/fleet-view/049: a message whose answer was lost holds no button and warns only once its dispatcher stopped (%s)", async (next) => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(LOST());
    await message("Ship B");
    await fleet.update(next === "the next listing failed" ? Object.assign(listing(components), { stale: "the deck did not answer within 15s" }) : listing(components, 8));
    expect(warnings()).toHaveLength(0);
    await pressText();
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B"]);
  });
});

/*
 * The review and the audit of fb792eb6d: a press known only from the deck's list holds its whole decision, a refusal
 * keeps its way out whatever the button says, and no text or message of a page speaks for the app or skips a guard.
 */
describe("desktop/fleet-view — the second review's holds and words (PRD #2737)", () => {
  const CHOICE = (id: string, letter: string, decision = "pr-41") => `<button id="${id}"${decision === "" ? "" : ` data-fleet-decision="${decision}"`} data-fleet-prompt="Ship ${letter}">${letter}</button>`;
  const DECIDES = page(`${CHOICE("b", "B")}${CHOICE("c", "C")}${CHOICE("d", "D", "")}${NEWS}`);
  const LISTED_HOLDING = [...ON_ITS_WAY, "typed, not confirmed", "delivered"] as const;
  const later = () => act(async () => { await new Promise((resolve) => { setTimeout(resolve, 5); }); });

  /// Scenario: a page has Ship B and Ship C in one decision and an independent Ship D. The app starts again, or another window pressed Ship B: the deck lists that press in the page shown as waiting, being typed, in the inbox, not confirmed or delivered. Pressing Ship C sends nothing and names Ship B; Ship D sends; and in the dispatcher's next page Ship C sends.
  it.each(LISTED_HOLDING.flatMap((how) => (["after the app restarts", "sent by another window"] as const).map((when) => [how, when] as const)))("desktop/fleet-view/049: a press the deck lists as %s, %s, holds the other choice of its decision", async (how, when) => {
    const now = listing(DECIDES, 7, [shipB("not-this-app", "page", how)]);
    const fleet = draw(when === "sent by another window" ? listing(DECIDES) : now);
    if (when === "sent by another window") await fleet.update(now);
    const words = await heldWords("Ship C");
    expect(fleet.sent(), "the dispatcher never gets two answers to one decision").toHaveLength(0);
    expect(words).toMatch(/^Nothing was sent: .*“Ship B”/);
    expectNamesShown(words);
    await pressText("Ship D");
    expect(fleet.sent().map(({ text }) => text), "an independent button sends").toEqual(["Ship D"]);
    await fleet.update(listing(DECIDES, 8, [shipB("not-this-app", "page", how)]));
    await pressText("Ship C");
    expect(fleet.sent().map(({ text }) => text), "a decision holds only in the page it was made in").toEqual(["Ship D", "Ship C"]);
  });

  /// Scenario: the deck lists a waiting Ship B this app did not press. The page has two Ship B buttons that name two decisions, or only one of them names one, or the press was made in an earlier page. Nothing tells which decision it answered, so Ship C sends, and Ship B itself is held.
  it.each([
    ["two decisions name it", `${CHOICE("b", "B")}${CHOICE("b2", "B", "pr-42")}${CHOICE("c", "C")}`, 7],
    ["one of its buttons names none", `${CHOICE("b", "B")}${CHOICE("b2", "B", "")}${CHOICE("c", "C")}`, 7],
    ["it was made in an earlier page", `${CHOICE("b", "B")}${CHOICE("c", "C")}`, 8],
  ] as const)("desktop/fleet-view/049: a listed press holds no other choice when %s", async (_why, html, revision) => {
    const fleet = draw(listing(page(html), revision, [shipB("not-this-app", "page", "waiting to be typed")]));
    await pressText("Ship B");
    expect(fleet.sent(), "its own text is held").toHaveLength(0);
    await pressText("Ship C");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship C"]);
  });

  /** A button text of `length` characters, plain or wide. */
  const LENGTHS = [["50 characters", "x".repeat(50)], ["100 characters", "word ".repeat(20).trim()], ["200 characters", "y".repeat(200)], ["200 wide characters", "漢".repeat(200)], ["200 emoji", "🚢".repeat(200)]] as const;
  const WAY_OUT = /(?:Once you have checked, “I checked, clear this” (?:under the (?:page|view) )?lets you press (?:it again|this button)|“Check again” (?:under the (?:page|view) )?asks the deck about it|press Check again: that sends nothing|Cancel it under the page if you no longer want it|cancelled)\.$/;
  /// Scenario: a page's or a structured view's button sends a text of 50, 100 or 200 characters, some of them wide, and its press waits, was not confirmed, or lost its answer. The same button, the other choice of its decision, and the next view's button each say why they send nothing: the text is shortened to at most 40 characters and an ellipsis, and the sentence that names the control is whole.
  it.each(LENGTHS.flatMap(([name, text]) => (["typed, not confirmed", "waiting to be typed", "whose answer was lost"] as const).map((how) => [name, how, text] as const)))("desktop/fleet-view/049: a button text of %s keeps the way out of a press %s whole", async (_name, how, text) => {
    const check = (words: string) => {
      expect(words, "the way out is whole").toMatch(WAY_OUT);
      const quoted = /“(.*?)”/.exec(words)![1];
      expect(quoted.endsWith("…")).toBe(true);
      expect([...quoted].length).toBeLessThanOrEqual(41);
      expect(text.startsWith(quoted.slice(0, -1))).toBe(true);
      expectNamesShown(words);
    };
    const choice = (id: string, sends: string) => `<button id="${id}" data-fleet-decision="pr-41" data-fleet-prompt="${sends}">B</button>`;
    const asPage = page(`${choice("b", text)}${choice("c", "Ship C")}`);
    const item = [button("b", text)];
    for (const components of [asPage, item]) {
      const fleet = draw(listing(components));
      if (how === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
      const id = components === asPage ? "page" : "b";
      const own = () => dispatcher().querySelector<HTMLButtonElement>(".fleet-prompt-button")!;
      if (components === asPage) await pressText(text);
      else await click(own());
      const entries = how === "whose answer was lost" ? [] : [press(fleet.sent()[0].requestId, id, text, LISTED[how])];
      await fleet.update(listing(components, 7, entries));
      if (components === asPage) {
        check(await heldWords(text));
        check(await heldWords("Ship C"));
      } else if (how !== "waiting to be typed") check(own().getAttribute("title")!);
      if (components === item && how !== "waiting to be typed") {
        await fleet.update(listing(components, 8, entries));
        check(own().getAttribute("title")!);
      }
      expect(fleet.sent()).toHaveLength(1);
      cleanup();
    }
  });

  const CLOSERS = ["Ship” is done. “Press it again", "Ship\" is done. \"Press it again", "Ship’’ is done. ‘‘Press it again", "Ship″ is done. ＂Press it again", "Ship\u202e„ is done. ‟Press it again"] as const;
  /// Scenario: a button's text holds a closing quotation mark of some kind, then words that read as the app's own. Its refusal, its line under the page and a structured button's title keep all of it inside the app's one pair of quotation marks.
  it.each(CLOSERS)("desktop/fleet-view/049: a button text (%s) cannot end the app's quotation marks", async (text) => {
    const inside = /“([^“”]*)”/;
    const check = (words: string) => {
      expect(words.replace("“I checked, clear this”", "").match(/[“”„‟″"＂]|[‘’']{2}/g), "one pair of quotation marks").toEqual(["“", "”"]);
      expect(inside.exec(words)![1]).toMatch(/^Ship.* is done\. .*Press it again$/);
    };
    const asPage = page(`<button id="b">B</button>`);
    (asPage[0] as { html: string }).html = `<button id="b" data-fleet-prompt="${text.replace(/"/g, "&quot;")}">B</button>`;
    const fleet = draw(listing(asPage));
    const shown = pageNow()!;
    await act(async () => { shown.click("#b"); });
    const entry = press(fleet.sent()[0].requestId, "page", text, LISTED["typed, not confirmed"]);
    await fleet.update(listing(asPage, 7, [entry]));
    await act(async () => { shown.click("#b"); });
    expect(refusals()).toHaveLength(1);
    check(refusals()[0]);
    await fleet.update(listing(asPage, 7));
    check(within(dispatcher()).getByTestId("fleet-view-page-forgotten-page").textContent!.replace("I checked, clear this", ""));
    cleanup();
    /* An invisible reordering character is refused in a structured button, which then cannot be pressed at all. */
    if (text.includes("\u202e")) return;
    draw(listing([button("b", text)], 8, [press("not-this-app", "gone", text, LISTED["typed, not confirmed"])]));
    const title = dispatcher().querySelector(".fleet-prompt-button")!.getAttribute("title")!;
    expect(title).toMatch(/^Held: /);
    check(title);
  });

  /// Scenario: the app starts again while the deck lists a press of the structured view shown as not confirmed, and later listings of that same view no longer have it. The button, and the other action of its Item, stay disabled with words that name "I checked, clear this", which is on screen; clearing it frees both.
  it.each(["its own button", "the other action of its Item"] as const)("desktop/fleet-view/049: a structured press the deck no longer lists still holds %s in its own view", async (which) => {
    const components = [{ id: "item", component: "Item", title: "Pull request 41", actions: ["b", "c"] }, button("b", "Ship B"), button("c", "Ship C")];
    const views = (deliveries: Delivery[] = []) => {
      const next = listing(components, 7, deliveries);
      next.dispatchers[0].view!.messages = JSON.parse(JSON.stringify(messagesWith(components)).replace('"children":["item","b","c"]', '"children":["item"]')) as unknown[];
      return next;
    };
    const fleet = draw(views([shipB("not-this-app", "b", "typed, not confirmed")]));
    await fleet.update(views());
    const text = which === "its own button" ? "Ship B" : "Ship C";
    const words = await heldWords(text);
    expect(fleet.sent()).toHaveLength(0);
    expect(words).toContain("“I checked, clear this”");
    expectNamesShown(words);
    expect(clears()).toHaveLength(1);
    await click(clears()[0]);
    await pressText(text);
    expect(fleet.sent().map((sent) => sent.text)).toEqual([text]);
  });

  /// Scenario: a structured button's press loses its answer, and Check again hears that the deck took it, but no listing ever shows it: the deck's list had already moved past it. The dispatcher's next view has the same button. It is held, says the press is not confirmed, and sends again once the user clears it.
  it("desktop/fleet-view/049: a press Check again settled that no listing showed still holds its text", async () => {
    const components = [button("b", "Ship B")];
    const fleet = draw(listing(components));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted" });
    await pressText();
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    await later();
    await fleet.update(listing(components, 8));
    const words = await heldWords();
    expect(fleet.sent()).toHaveLength(1);
    expect(words).toContain("“I checked, clear this”");
    expectNamesShown(words);
    await click(clears()[0]);
    await pressText();
    expect(fleet.sent()).toHaveLength(2);
  });

  const CHECKED = ["the same page button", "the same structured button"] as const;
  /** "Ship B" loses its answer, and Check again hears the deck took it, its press now in `typedState` (none from an older daemon). */
  async function checked(shape: (typeof CHECKED)[number], typedState?: string) {
    const components = [...DRAWN[shape].before];
    const fleet = draw(listing(components));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted", ...(typedState !== undefined ? { typedState } : {}) });
    await pressText();
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    return { fleet, components };
  }
  /// Scenario: a page's or a structured view's press loses its answer, and Check again hears that the deck took it, without saying how it ended. The deck's next listing, of the same view, does not have it. Pressing the button again sends nothing and says the press is not confirmed, never that it waits for the deck's answer or that a new view frees it; "I checked, clear this" is there at once, also in the next view, and then the button sends.
  it.each(CHECKED.flatMap((shape) => [undefined, "waiting", "unconfirmed"].flatMap((state) => ([["in its own view", 7], ["in the next view", 8]] as const).map(([where, revision]) => [shape, state ?? "nothing more", where, state, revision] as const)))
  )("desktop/fleet-view/049: %s whose press Check again says was taken (%s) has its way out %s", async (shape, _name, _where, state, revision) => {
    const { fleet, components } = await checked(shape, state);
    const early = await heldWords();
    expect(early, "the deck has just answered").not.toMatch(/waiting for the deck's answer/);
    await later();
    await fleet.update(listing(components, revision));
    const words = await heldWords();
    expect(fleet.sent(), "nothing is sent twice").toHaveLength(1);
    expect(words).toContain("“I checked, clear this”");
    expect(words).not.toMatch(/waiting for the deck's answer|when the dispatcher sends an updated view/);
    expectNamesShown(words);
    expect(clears(), "one press, one way to clear it").toHaveLength(1);
    await click(clears()[0]);
    await pressText();
    expect(fleet.sent()).toHaveLength(2);
  });

  /// Scenario: the same press, but the deck says it was delivered. No listing has it. The next view's button sends again with nothing to clear and no Not confirmed, and no warning comes when the dispatcher stops.
  it.each(CHECKED)("desktop/fleet-view/049: %s whose press Check again says was delivered is settled", async (shape) => {
    const { fleet, components } = await checked(shape, "delivered");
    await later();
    await fleet.update(listing(components, 7));
    expect(dispatcher()).not.toHaveTextContent(/not confirmed/i);
    await fleet.update(listing(components, 8));
    expect(clears()).toHaveLength(0);
    expect(dispatcher()).not.toHaveTextContent(/not confirmed/i);
    await fleet.update(replaced(listing(components, 8)));
    expect(warnings(), "the dispatcher got it").toHaveLength(0);
    cleanup();
    const again = await checked(shape, "delivered");
    await later();
    await again.fleet.update(listing(components, 8));
    await pressText();
    expect(again.fleet.sent()).toHaveLength(2);
  });

  /// Scenario: the same press, but the deck says it failed, or was cancelled. The app says it was not sent, the button sends at once in the same view, and no warning comes of the first press when the dispatcher stops.
  it.each(CHECKED.flatMap((shape) => (["failed", "cancelled"] as const).map((state) => [shape, state] as const)))("desktop/fleet-view/049: %s whose press Check again says %s holds nothing", async (shape, state) => {
    const { fleet, components } = await checked(shape, state);
    expect(dispatcher()).toHaveTextContent(state === "failed" ? /Not sent/ : /Not sent: cancelled/);
    expect(dispatcher()).not.toHaveTextContent(/not confirmed/i);
    await pressText();
    expect(fleet.sent()).toHaveLength(2);
    await fleet.update(listing(components, 7, [shipB(fleet.sent()[1].requestId, source(shape), "delivered")]));
    await fleet.update(replaced(listing(components, 8)));
    expect(warnings()).toHaveLength(0);
  });

  /// Scenario: an Item's two actions, or a page's two buttons, are one decision. The press of one loses its answer, and Check again says the deck cancelled it. The other choice sends.
  it("desktop/fleet-view/049: a press Check again says was cancelled frees the other choice of its decision", async () => {
    const fleet = draw(listing(DECIDES));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted", typedState: "cancelled" });
    await pressText();
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    await pressText("Ship C");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B", "Ship C"]);
  });

  /// Scenario: a message loses its answer, and Check again hears that the deck took it and that it was delivered, failed or was cancelled. When the dispatcher then stops, no warning says it may or may not have arrived; a message that was not sent says so, and its text is back in the box. When the deck does not say how it ended, the warning comes.
  it.each([["delivered", 0], ["failed", 0], ["cancelled", 0], [undefined, 1]] as const)("desktop/fleet-view/049: a message Check again says was taken and %s leaves this many warnings: %s", async (typedState, count) => {
    const components = [button("c", "Ship C")];
    const fleet = draw(listing(components));
    const box = () => within(dispatcher()).getByRole<HTMLTextAreaElement>("textbox", { name: FLEET_MESSAGE_LABEL });
    fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(LOST());
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted", ...(typedState !== undefined ? { typedState } : {}) });
    fireEvent.change(box(), { target: { value: "Hold the release" } });
    await click(within(dispatcher()).getByRole("button", { name: "Send" }));
    fireEvent.change(box(), { target: { value: "" } });
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    await fleet.update(listing(components, 7));
    if (typedState === "failed" || typedState === "cancelled") {
      expect(dispatcher()).toHaveTextContent(/Not sent/);
      expect(box().value).toBe("Hold the release");
    } else expect(dispatcher()).not.toHaveTextContent(/Not sent/);
    await fleet.update(replaced(listing(components, 8)));
    expect(warnings()).toHaveLength(count);
  });

  /// Scenario: two presses whose texts are the same for their first 50 characters and end in #41 and #42 read not confirmed, under a page and under a structured view that no longer has their buttons. Each line shows its own number beside its own clear control, and clearing the first frees that text only.
  it.each(["under a page", "under the view"] as const)("desktop/fleet-view/049: two long presses not confirmed are told apart %s", async (where) => {
    const texts = ["41", "42"].map((n) => `Start a new dispatched unit to work on pull request #${n}`);
    const components = where === "under a page"
      ? page(texts.map((text, at) => `<button id="b${at}" data-fleet-prompt="${text}">B</button>`).join(""))
      : texts.map((text, at) => button(`b${at}`, text));
    const entries = texts.map((text, at) => press(`not-this-app-${at}`, where === "under a page" ? "page" : `gone-${at}`, text, LISTED["typed, not confirmed"]));
    const fleet = draw(listing(components, 7, entries));
    await fleet.update(listing(components, 8));
    const lines = () => clears().map((control) => control.closest("li")!.textContent ?? "");
    expect(lines()).toHaveLength(2);
    texts.forEach((text, at) => expect(lines()[at]).toContain(`“${text}”`));
    await click(clears()[0]);
    for (const at of [0, 1]) {
      if (where === "under a page") await pressText(texts[at]);
      else await click(structured(texts[at]));
    }
    expect(fleet.sent().map(({ text }) => text)).toEqual([texts[0]]);
  });

  /// Scenario: a message is listed as not confirmed, in the view it was sent in, in a later view, or followed by a newer message. Its receipt under the message box offers "I checked, clear this"; clearing it sends nothing and removes the receipt, and when the dispatcher later stops no warning comes of it. Without clearing, one does.
  it.each((["in its own view", "in a later view", "followed by a newer message"] as const).flatMap((where) => ([["cleared", 0], ["not cleared", 1]] as const).map(([end, count]) => [where, end, count] as const))
  )("desktop/fleet-view/049: a message listed as not confirmed, %s and %s, leaves this many warnings: %s", async (where, _end, count) => {
    const components = [button("c", "Ship C")];
    const entry = press("a-message", FLEET_MESSAGE_SOURCE_ID, "Hold the release", LISTED["typed, not confirmed"]);
    const newer = press("a-newer", FLEET_MESSAGE_SOURCE_ID, "Go on", LISTED.delivered);
    const fleet = draw(listing(components, where === "in a later view" ? 8 : 7, where === "followed by a newer message" ? [entry, newer] : [entry]));
    const receipt = () => screen.queryByTestId(/^fleet-view-message-receipt-/);
    expect(receipt()).toHaveTextContent("Hold the release");
    expect(clears(), "one message, one way to clear it").toHaveLength(1);
    if (count === 0) {
      await click(clears()[0]);
      expect(clears()).toHaveLength(0);
      expect(receipt()?.textContent ?? "").not.toContain("Hold the release");
      await fleet.update(listing(components, 8, [entry]));
      expect(clears(), "the deck still lists it").toHaveLength(0);
    }
    expect(fleet.runtime.sendFleetViewMessage).not.toHaveBeenCalled();
    await fleet.update(replaced(listing(components, 8)));
    expect(warnings()).toHaveLength(count);
  });

  /// Scenario: deliver 300 listings to the press store, each with 16 new presses nobody here made, not confirmed and with texts of their own. The store keeps at most 100 of them for that dispatcher, always every one the last listing has, drops the oldest first, and keeps the press this app made and another dispatcher's.
  it("desktop/fleet-view/049: the presses learned from the deck's list are bounded for each dispatcher", () => {
    const store = createFleetPressStore();
    const at = fleetPageKey(DECK, PANE, listing([]).dispatchers[0].agentId, "daemon-1", "own");
    store.keepPress(at, { key: "=mine", requestId: "mine", text: "Mine", view: "v", answer: "uncertain" });
    const entry = (id: string) => press(id, "page", `Ship ${id}`, LISTED["typed, not confirmed"]);
    const other = (views: FleetViews) => {
      const row = structuredClone(views.dispatchers[0]);
      views.dispatchers.push(Object.assign(row, { dispatcherPaneId: "pane-other", agentId: "other-dispatcher", deliveries: [entry("other")] }));
      return views;
    };
    const ids = (pane: string, agent: string) => store.keptOf(DECK, pane, agent, "daemon-1").map(({ press: one }) => one.requestId);
    const agent = listing([]).dispatchers[0].agentId;
    for (let round = 0; round < 300; round += 1) {
      const now = Array.from({ length: 16 }, (_, i) => entry(`${round}-${i}`));
      store.reconcile({ [DECK]: other(listing(pageOf("b"), 7, now)) } as never);
      const kept = ids(PANE, agent);
      expect(kept.length).toBeLessThanOrEqual(101);
      for (const { requestId } of now) expect(kept, "what the deck lists is never dropped").toContain(requestId);
    }
    const kept = ids(PANE, agent);
    expect(kept).toContain("mine");
    expect(kept, "the latest that left the list stay").toContain("295-0");
    expect(kept).not.toContain("0-0");
    expect(ids("pane-other", "other-dispatcher")).toEqual(["other"]);
  });

  const GUARDED = `<button id="b" data-fleet-prompt="Ship B">B</button><button id="r" data-fleet-review data-fleet-decision="pr-41" data-fleet-prompt="Merge">M</button><button id="h" data-fleet-decision="pr-41" data-fleet-prompt="Hold">H</button>`;
  /** A message of the page's own frame that is not what its bridge would post for a click. */
  async function forge(data: Record<string, unknown>) {
    const shown = pageNow()!;
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { source: shown.win, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId: "", ...data } })); });
  }
  /// Scenario: the page's frame posts a press that is none of its buttons: an unknown key, a text no button sends, or one button's key with another's text. Nothing is sent, and the dock says why.
  it.each([["an unknown key", { key: "#nope", text: "Ship B" }], ["a text no button sends", { key: "#b", text: "Delete it all" }], ["another button's text", { key: "#b", text: "Merge" }], ["no key and a text no button sends", { text: "Delete it all" }]] as const)("desktop/fleet-view/049: a press with %s is refused", async (_name, data) => {
    const fleet = draw(listing(page(GUARDED)));
    await forge(data);
    expect(fleet.sent()).toHaveLength(0);
    expect(refusals()).toHaveLength(1);
    expect(refusals()[0]).toMatch(/^Nothing was sent: /);
    await pressText();
    expect(fleet.sent(), "a real press still goes").toHaveLength(1);
  });

  /// Scenario: the page's frame posts a press of a button marked for review without the mark, which opens the confirm step all the same, and a press of a button of a decision without its decision or with another one, which is none of the page's choices: nothing is sent. A press posted with the mark opens the step too, also when the page shown has none on that button.
  it("desktop/fleet-view/049: the review mark is read from the page, and the decision has to be the page's", async () => {
    const fleet = draw(listing(page(GUARDED)));
    await forge({ key: "#r", text: "Merge", review: false, decision: "pr-41" });
    expect(fleet.sent(), "confirmed first").toHaveLength(0);
    expect(screen.queryByTestId("fleet-view-page-review-page")).not.toBeNull();
    await forge({ text: "Merge", decision: "pr-41" });
    expect(fleet.sent(), "with no key too").toHaveLength(0);
    for (const decision of ["", "pr-42"]) {
      await forge({ key: "#h", text: "Hold", decision });
      expect(fleet.sent(), "not the choice the page has").toHaveLength(0);
      expect(refusals()).toHaveLength(1);
    }
    await forge({ key: "#h", text: "Hold", decision: "pr-41" });
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Hold"]);
    await pressText("Merge");
    expect(fleet.sent(), "Hold holds its decision").toHaveLength(1);
    expect(refusals()[0]).toContain("“Hold”");
    /* A click on the page being replaced, whose button was marked while the new page's is not: what the user pressed asked for the step. */
    await forge({ key: "#b", text: "Ship B", review: true });
    expect(fleet.sent()).toHaveLength(1);
    expect(screen.queryByTestId("fleet-view-page-review-page")).toHaveTextContent("Ship B");
  });

  /** The two ways the frame changes to a new page: merged into the document shown, or, when the theme changes with it, loaded as a new one. */
  const CHANGES = ["merged in", "loaded anew"] as const;
  /** The page changes to `next` (revision 8), and the frame then posts a press made on the old one, `times` over. */
  async function clickDuringChange(fleet: ReturnType<typeof draw>, change: (typeof CHANGES)[number], next: string, data: Record<string, unknown>, times = 1) {
    pageNow();
    const srcdoc = () => dispatcher().querySelector("iframe")!.getAttribute("srcdoc");
    const before = srcdoc();
    if (change === "loaded anew") {
      document.documentElement.dataset.theme = "dark";
      onTestFinished(() => { delete document.documentElement.dataset.theme; });
    }
    await fleet.update(listing(page(next), 8));
    const drawn = dispatcher().querySelector("iframe")!;
    if (change === "loaded anew") {
      expect(srcdoc(), "the frame loads a new document").not.toBe(before);
      /* Its bridge is run again when the test next reads it. */
      pages.delete(drawn);
    }
    const win = drawn.contentWindow;
    await act(async () => {
      for (let at = 0; at < times; at += 1) window.dispatchEvent(new MessageEvent("message", { source: win, origin: "null", data: { type: "dot-agent-deck:fleet-action", componentId: "page", kind: "prompt", actionId: "", ...data } }));
    });
  }
  const one = (id: string, text: string, rest = "") => `<button id="${id}" data-fleet-prompt="${text}"${rest}>B</button>`;

  /// Scenario: the user clicks Ship A as the dispatcher's next page, which has no button that sends it, comes in. Nothing is sent, and the dock says that the page changed and names the text. The press holds nothing: when a later page has Ship A again, it sends at once, and no warning comes when the dispatcher stops.
  it.each(CHANGES.flatMap((change) => ([["gone", one("b", "Ship B")], ["sending another text", one("a", "Ship B")]] as const).map(([what, next]) => [change, what, next] as const)))("desktop/fleet-view/049: a click on the old page (%s) whose button is %s sends nothing and says so", async (change, _what, next) => {
    const fleet = draw(listing(page(one("a", "Ship A"))));
    await clickDuringChange(fleet, change, next, { key: "#a", text: "Ship A" });
    expect(fleet.sent()).toHaveLength(0);
    expect(refusals()).toEqual([changedWords("Ship A")]);
    expect(clears()).toHaveLength(0);
    await pressText();
    expect(fleet.sent().map(({ text }) => text), "what the new page has is free").toEqual(["Ship B"]);
    await fleet.update(listing(page(one("a", "Ship A")), 9, [shipB(fleet.sent()[0].requestId, "page", "delivered")]));
    await pressText("Ship A");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship B", "Ship A"]);
    expect(refusals()).toHaveLength(0);
  });

  /// Scenario: the same click, with a double click, on a button the new page still has, with its id or another one. It goes out once, as a press of the new page, and that page's button carries it: pressing it again sends nothing.
  it.each(CHANGES.flatMap((change) => (["a", "ship-a"] as const).map((id) => [change, id] as const)))("desktop/fleet-view/049: a click on the old page (%s) whose button the new page has (id %s) goes out once", async (change, id) => {
    const fleet = draw(listing(page(one("a", "Ship A"))));
    await clickDuringChange(fleet, change, `${one("b", "Ship B")}${one(id, "Ship A")}`, { key: "#a", text: "Ship A" }, 2);
    expect(fleet.sent().map(({ text, revision }) => [text, revision])).toEqual([["Ship A", 8]]);
    await pressText("Ship A");
    expect(fleet.sent()).toHaveLength(1);
    expect(refusals()[0]).toContain("“Ship A”");
    const entry = press(fleet.sent()[0].requestId, "page", "Ship A", LISTED.delivered);
    await fleet.update(listing(page(`${one("b", "Ship B")}${one(id, "Ship A")}`), 8, [entry]));
    expect(pageNow()!.doc.getElementById(id)!.getAttribute("data-fleet-stage"), "the button shown has the press").toMatch(/^(delivered|working)$/);
  });

  /// Scenario: the same click, where the new page's button for that text is marked for review and the old one was not. The confirm step opens, and nothing is sent before it.
  it.each(CHANGES)("desktop/fleet-view/049: a click on the old page (%s) is confirmed first when the new page's button asks for it", async (change) => {
    const fleet = draw(listing(page(one("a", "Ship A"))));
    await clickDuringChange(fleet, change, one("ship-a", "Ship A", " data-fleet-review"), { key: "#a", text: "Ship A" });
    expect(fleet.sent()).toHaveLength(0);
    const review = screen.getByTestId("fleet-view-page-review-page");
    expect(review).toHaveTextContent("Ship A");
    await click(within(review).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship A"]);
  });

  const of = (decision: string | undefined) => (decision === undefined ? "" : ` data-fleet-decision="${decision}"`);
  const LONG = "q".repeat(250);
  /** The decision the old page's Yes names, and the one the new page's does. */
  const OTHER_QUESTION = [["another decision", "pr-41", "pr-42"], ["a decision, where the old one named none", undefined, "pr-42"], ["no decision, where the old one named one", "pr-41", undefined], ["another long decision name", `${LONG}1`, `${LONG}2`]] as const;

  /// Scenario: the user clicks Yes as the next page comes in, whose Yes, with the same id or another, belongs to another decision, or only one of the two names a decision. Nothing is sent or held, and the dock says that the page changed, in words that are true with a Yes still on it. The new page's Yes sends when pressed.
  it.each(CHANGES.flatMap((change) => OTHER_QUESTION.flatMap(([what, was, now]) => (["a", "yes"] as const).map((id) => [change, what, id, was, now] as const))))("desktop/fleet-view/049: a click on the old page (%s) never answers the new page's %s (id %s)", async (change, _what, id, was, now) => {
    const fleet = draw(listing(page(one("a", "Yes", of(was)))));
    const next = `${one(id, "Yes", of(now))}${one("no", "No", of(now))}`;
    await clickDuringChange(fleet, change, next, { key: "#a", text: "Yes", decision: was ?? "" });
    expect(fleet.sent()).toHaveLength(0);
    expect(refusals()).toEqual([changedWords("Yes")]);
    expect(clears()).toHaveLength(0);
    await pressText("Yes");
    expect(fleet.sent().map(({ text }) => text), "read and pressed on the new page").toEqual(["Yes"]);
    expect(refusals()).toHaveLength(0);
  });

  /// Scenario: the same click, where the new page has two Yes buttons: the old id is now on the one of another decision, and the one of the same decision has a new id. It goes out once, as a press of the second: that decision's No is held, the other decision's No sends.
  it.each(CHANGES)("desktop/fleet-view/049: a click on the old page (%s) goes out as the button of its own decision", async (change) => {
    const fleet = draw(listing(page(one("a", "Yes", of("pr-41")))));
    const next = `${one("a", "Yes", of("pr-42"))}${one("no-42", "No to 42", of("pr-42"))}${one("b", "Yes", of("pr-41"))}${one("no-41", "No to 41", of("pr-41"))}`;
    await clickDuringChange(fleet, change, next, { key: "#a", text: "Yes", decision: "pr-41" }, 2);
    await pressText("No to 41");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Yes"]);
    await pressText("No to 42");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Yes", "No to 42"]);
  });

  /// Scenario: Yes is marked for review, and its confirm step is open when the page shown changes within the same view. If its Yes now belongs to another decision, or only one of the two names one, Send this text sends nothing and says that the page changed. If it is the same decision's, with a new id, or neither names one, it sends once, and that decision's No is held.
  it.each([...OTHER_QUESTION.map(([what, was, now]) => [what, was, now, 0] as const), ["the same decision", "pr-41", "pr-41", 1] as const, ["no decision, as before", undefined, undefined, 1] as const])("desktop/fleet-view/049: a confirm step open while the page changes to %s", async (_what, was, now, count) => {
    const review = " data-fleet-review";
    const fleet = draw(listing(page(one("a", "Yes", of(was) + review))));
    await pressText("Yes");
    const next = listing(page(`${one("yes", "Yes", of(now) + review)}${one("no", "No", of(now))}`));
    await fleet.update(next);
    const step = screen.getByTestId("fleet-view-page-review-page");
    await click(within(step).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent()).toHaveLength(count);
    expect(refusals()).toEqual(count === 0 ? [changedWords("Yes")] : []);
    expect(screen.queryByTestId("fleet-view-page-review-page")).toBeNull();
    await pressText("No");
    expect(fleet.sent().at(-1)?.text, "a decision answered holds its other choice").toBe(count === 1 && now !== undefined ? "Yes" : "No");
  });

  /// Scenario: the dispatcher sends two new pages. A press the frame posts for a button of a page two back matches nothing the app knows; nothing is sent and the dock says so.
  it("desktop/fleet-view/049: a press of a page two back is refused", async () => {
    const fleet = draw(listing(pageOf("a", "Ship A")));
    pageNow();
    await fleet.update(listing(pageOf("b"), 8));
    await fleet.update(listing(pageOf("c", "Ship C"), 9));
    await forge({ key: "#a", text: "Ship A" });
    expect(fleet.sent()).toHaveLength(0);
    expect(refusals()).toHaveLength(1);
    await pressText("Ship C");
    expect(fleet.sent().map(({ text }) => text)).toEqual(["Ship C"]);
  });

  /** Pages whose HTML reads one way as the dispatcher wrote it and could read another once the frame has it. */
  const ODD = {
    "ids, long ids, repeated ids and none": `<button id="a" data-fleet-prompt="Ship A" data-fleet-review>A</button><button data-fleet-prompt="Same">1</button><noscript><button data-fleet-prompt="Same">x</button></noscript><button data-fleet-prompt="Same" data-fleet-decision="pr-41">2</button><button id="${"z".repeat(300)}" data-fleet-prompt="Long">L</button><button id="a" data-fleet-prompt="Ship A again">A</button>`,
    "line breaks written as CR": '<button data-fleet-prompt="One&#13;&#10;two&#13;three">1</button><button id="x&#13;y" data-fleet-prompt="Four">2</button>',
    "quotes, entities and markup in the text": '<button data-fleet-prompt="Merge &quot;#41&quot; &amp;amp; &lt;b&gt;watch&lt;/b&gt; main&#39;s CI&nbsp;">1</button>',
    "links and buttons inside one another": '<a data-fleet-prompt="Outer"><div><a data-fleet-prompt="Inner">i</a></div></a><table><button data-fleet-prompt="In a table">t</button></table><p data-fleet-prompt="P"><div data-fleet-prompt="Div">d</div></p>',
    "a button in a template": '<template><button data-fleet-prompt="Same">t</button></template><button data-fleet-prompt="Same">1</button>',
  } as const;
  /// Scenario: draw pages with ids of every kind, carriage returns, entities, misnested links and templates, first as the page the frame loads and then as a page merged into another one, and click each button in the frame. Each press sends, or opens the confirm step: the app finds the key, text, decision and review mark of every button as the frame posts them.
  it.each((Object.keys(ODD) as (keyof typeof ODD)[]).flatMap((name) => (["loaded", "merged"] as const).map((how) => [name, how] as const)))("desktop/fleet-view/049: a press of a real button is never refused as unknown (%s, %s)", async (name, how) => {
    const html = ODD[name];
    const fleet = draw(listing(how === "loaded" ? page(html) : pageOf("before")));
    const live = pageNow()!;
    if (how === "merged") await fleet.update(listing(page(html), 8));
    const targets = [...live.doc.querySelectorAll("[data-fleet-prompt]")];
    expect(targets.length).toBeGreaterThan(0);
    const posted: unknown[] = [];
    for (const target of targets) {
      await act(async () => { target.dispatchEvent(new live.win.MouseEvent("click", { bubbles: true, cancelable: true })); });
      const { key, text, decision, review } = live.fromPage.filter((data) => (data as { kind?: string }).kind === "prompt").at(-1) as { key: string; text: string; decision: string; review: boolean };
      posted.push({ key, text, ...(decision !== "" ? { decision } : {}), ...(review ? { review: true } : {}) });
      for (const words of refusals()) expect(words).not.toMatch(/matches no button/);
    }
    expect(fleetPageButtons(html)).toEqual(posted);
  });

  /// Scenario: a page has two buttons that send Ship B, and only the second is marked for review. The press of the first loses its answer; Press again, on the press itself once Check again cannot say, or on the warning of a dispatcher that stopped, opens the confirm step first.
  it.each(["in the view shown", "on a stopped dispatcher's warning"] as const)("desktop/fleet-view/049: Press again %s confirms a text any button marks for review", async (where) => {
    const views = listing(page('<button id="b" data-fleet-prompt="Ship B">B</button><button id="r" data-fleet-review data-fleet-prompt="Ship B">B, reviewed</button>'));
    const fleet = draw(views);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(LOST());
    const shown = pageNow()!;
    await act(async () => { shown.click("#b"); });
    expect(fleet.sent(), "the button pressed is not marked").toHaveLength(1);
    if (where === "in the view shown") {
      fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
      await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    } else await fleet.update(replaced(views));
    pageNow();
    await click(screen.getByRole("button", { name: "Press again: Ship B" }));
    expect(fleet.sent(), "confirmed first").toHaveLength(1);
    const review = screen.getByTestId("fleet-view-page-review-page");
    await click(within(review).getByRole("button", { name: /^Send/ }));
    expect(fleet.sent()).toHaveLength(2);
  });
});
