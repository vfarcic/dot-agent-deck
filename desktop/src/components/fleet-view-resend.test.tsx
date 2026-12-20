import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_MESSAGE_SOURCE_ID, fleetRestartLostWords, type FleetPageButtonPress } from "./FleetView";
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

/** The real overview on Fleet; `update` is the deck's next listing. */
function draw(views: FleetViews) {
  const runtime = Object.assign(fleetRuntime(views), {
    cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined),
    sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })),
  });
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return { runtime, sent: () => runtime.sendFleetControl.mock.calls.map(([request]) => request), update: async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); } };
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
