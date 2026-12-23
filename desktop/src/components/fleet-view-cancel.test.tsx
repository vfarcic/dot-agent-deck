import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentOverview } from "./AgentOverview";
import { FLEET_MESSAGE_LABEL, FLEET_MESSAGE_SOURCE_ID } from "./FleetView";
import { FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { DECK, PANE, SENT_AT, VIEW_ID, fleetRuntime, fleetViews, livePage, messagesWith, type FleetViews } from "../test/fleetView";

/*
 * PRD #2737 (issue #2876, PR #2918 review) — a cancel the deck confirmed settles its press at once: nothing of it was
 * sent, so its button is free whatever the next listing does (it fails, it lacks the press, or it is an older one that
 * still shows the press waiting). A cancel the deck did not confirm settles nothing.
 */

type Delivery = FleetViews["dispatchers"][number]["deliveries"][number] & Record<string, unknown>;

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

const TEXT = "Ship B";
const PAGE = [{ id: "page", component: "HtmlPage", html: `<button id="b" data-fleet-decision="b" data-fleet-prompt="${TEXT}">B</button><button id="h" data-fleet-decision="b" data-fleet-prompt="Hold B">H</button><button id="c" data-fleet-prompt="Rerun CI">C</button>` }];
const STRUCTURED = [
  { id: "card", component: "Card", children: ["b", "h"] },
  { id: "b", component: "PromptButton", agent: "dispatcher", text: TEXT },
  { id: "h", component: "PromptButton", agent: "dispatcher", text: "Hold B" },
];
const SHAPES = { "a page's button": { components: PAGE, source: "page" }, "a structured button": { components: STRUCTURED, source: "b" } } as const;
type Shape = keyof typeof SHAPES;
const BOTH = Object.keys(SHAPES) as Shape[];

/** The dispatcher's listing with `deliveries`, at `revision`. */
function listing(shape: Shape, deliveries: Delivery[] = [], revision = 7): FleetViews {
  const views = fleetViews(messagesWith(SHAPES[shape].components as never));
  if (shape === "a structured button") {
    const update = views.dispatchers[0].view!.messages[1] as { updateComponents: { components: { children?: string[] }[] } };
    update.updateComponents.components[0].children = ["card"];
  }
  Object.assign(views, { incarnation: "daemon-1" });
  Object.assign(views.dispatchers[0], { incarnation: "daemon-1", deliveries, status: "idle" });
  Object.assign(views.dispatchers[0].view!, { revision, viewId: `${VIEW_ID}-r${revision}` });
  return views;
}
const delivery = (requestId: string, source: string, change: Record<string, unknown>, text = TEXT) => ({ requestId, sourceComponentId: source, text, sentAt: SENT_AT, revision: 7, messageId: `m-${requestId}`, route: "typed", ...change }) as unknown as Delivery;
const WAITING = { state: "queued", typedState: "waiting", waitReason: "agent_busy" };

function draw(views: FleetViews) {
  const runtime = Object.assign(fleetRuntime(views), {
    cancelTypedPress: vi.fn(async (_id: string, _deck: string): Promise<void> => undefined),
    sendFleetViewMessage: vi.fn(async (_request: { requestId: string; text: string }) => ({ messageId: "t-message" })),
  });
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
  let drawn: ReturnType<typeof render> | undefined = render(tree(views));
  let shown = views;
  const show = () => fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  show();
  const update = async (current: FleetViews) => {
    shown = current;
    await act(async () => {
      if (drawn !== undefined) drawn.rerender(tree(current));
      /* What `useDeckRuntime` does with every listing, whether or not the Dashboard is drawn. */
      else runtime.fleetPresses!.reconcile({ [DECK]: current } as never);
    });
  };
  return {
    runtime,
    update,
    sent: () => runtime.sendFleetControl.mock.calls.map(([request]) => request),
    /** The deck did not answer the listing: `useDeckRuntime` keeps the one shown, marked stale. */
    fail: () => update({ ...shown, stale: "the daemon was busy" } as never),
    close: async () => { await act(async () => { drawn!.unmount(); drawn = undefined; }); },
    reopen: async () => {
      await act(async () => { drawn = render(tree(shown)); });
      await act(async () => { show(); });
    },
  };
}

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const cancels = () => within(dispatcher()).queryAllByRole("button", { name: "Cancel" });
const click = async (element: Element) => { await act(async () => { fireEvent.click(element); }); };
const pages = new WeakMap<HTMLIFrameElement, ReturnType<typeof livePage>>();
function pageNow() {
  const frame = dispatcher().querySelector<HTMLIFrameElement>("iframe.fleet-page-frame")!;
  const live = pages.get(frame) ?? livePage(frame);
  pages.set(frame, live);
  return live;
}
async function press(shape: Shape, text = TEXT) {
  if (shape === "a structured button") return click(within(dispatcher()).getByRole("button", { name: text }));
  const shown = pageNow();
  await act(async () => { shown.click(`[data-fleet-prompt="${text}"]`); });
}
/** Press the button once and have the deck list that press as waiting. */
async function waitingPress(shape: Shape) {
  const fleet = draw(listing(shape));
  await press(shape);
  const { requestId } = fleet.sent()[0];
  const waiting = [delivery(requestId, SHAPES[shape].source, WAITING)];
  await fleet.update(listing(shape, waiting));
  await press(shape);
  expect(fleet.sent(), "held while it waits").toHaveLength(1);
  return { ...fleet, requestId, waiting };
}

type Fleet = Awaited<ReturnType<typeof waitingPress>>;
/** What the deck's listings do once a cancel was answered, in order. */
const AFTER = {
  "the next listing fails": (fleet: Fleet) => fleet.fail(),
  "the next listing lacks the press": (fleet: Fleet, shape: Shape) => fleet.update(listing(shape)),
  "an older listing still shows it waiting": (fleet: Fleet, shape: Shape) => fleet.update(listing(shape, fleet.waiting)),
  "an older listing shows it taken up for typing": (fleet: Fleet, shape: Shape) => fleet.update(listing(shape, [delivery(fleet.requestId, SHAPES[shape].source, { state: "queued", typedState: "typing" })])),
  "a listing lacks it, then an older one shows it waiting": async (fleet: Fleet, shape: Shape) => {
    await fleet.update(listing(shape));
    await fleet.update(listing(shape, fleet.waiting));
  },
  "a new view arrives, then an older listing shows it waiting": async (fleet: Fleet, shape: Shape) => {
    await fleet.update(listing(shape, [], 8));
    await fleet.update(listing(shape, [], 9));
    await fleet.update(listing(shape, fleet.waiting, 9));
  },
} as const;
const ORDERS = Object.keys(AFTER) as (keyof typeof AFTER)[];

describe("desktop/fleet-view — a cancelled press is settled at once (PRD #2737, issue #2876)", () => {
  /// Scenario: press a page's button or a structured one, the deck lists the press as waiting, and Cancel succeeds. Then the next listing fails, lacks the press, or is an older one that still shows it on its way. The button sends again, and no Cancel is left for the press the deck already cancelled.
  it.each(BOTH.flatMap((shape) => ORDERS.map((after) => [shape, after] as const)))("desktop/fleet-view/050: %s is free once its press is cancelled and %s", async (shape, after) => {
    const fleet = await waitingPress(shape);
    await click(cancels()[0]);
    expect(fleet.runtime.cancelTypedPress).toHaveBeenCalledWith(`m-${fleet.requestId}`, DECK);
    await AFTER[after](fleet, shape);
    expect(cancels()).toHaveLength(0);
    await press(shape);
    expect(fleet.sent().map(({ text }) => text)).toEqual([TEXT, TEXT]);
  });

  /// Scenario: the same, and the user presses the other choice of the cancelled press's decision instead: it goes out, since the cancelled press holds nothing.
  it.each(BOTH.flatMap((shape) => ORDERS.map((after) => [shape, after] as const)))("desktop/fleet-view/050: the other choice of a decision (%s) is free once the press is cancelled and %s", async (shape, after) => {
    const fleet = await waitingPress(shape);
    await click(cancels()[0]);
    await AFTER[after](fleet, shape);
    await press(shape, "Hold B");
    expect(fleet.sent().map(({ text }) => text)).toEqual([TEXT, "Hold B"]);
  });

  /// Scenario: the user presses Cancel and closes the dashboard before the deck answers. The cancel succeeds, the listings that follow fail, lack the press or are older, and the user opens Fleet again: the button sends.
  it.each(BOTH.flatMap((shape) => ORDERS.map((after) => [shape, after] as const)))("desktop/fleet-view/050: %s is free after Fleet was closed during the cancel and %s", async (shape, after) => {
    const fleet = await waitingPress(shape);
    let answer!: () => void;
    fleet.runtime.cancelTypedPress.mockImplementationOnce(() => new Promise((resolve) => { answer = () => resolve(undefined); }));
    await click(cancels()[0]);
    await fleet.close();
    await act(async () => { answer(); });
    await AFTER[after](fleet, shape);
    await fleet.reopen();
    expect(cancels()).toHaveLength(0);
    await press(shape);
    expect(fleet.sent()).toHaveLength(2);
  });

  /// Scenario: Cancel fails: the deck says it is too late, or its answer never came. Whatever the next listing does, a second press sends nothing: only an answer that proves the press was not sent frees the button.
  it.each(BOTH.flatMap((shape) => (["the next listing fails", "the next listing lacks the press", "an older listing still shows it waiting"] as const).map((after) => [shape, after] as const)))("desktop/fleet-view/050: %s stays held when the cancel failed and %s", async (shape, after) => {
    const fleet = await waitingPress(shape);
    fleet.runtime.cancelTypedPress.mockRejectedValueOnce(new Error("the deck has already typed this press, or it ended; it can no longer be cancelled"));
    await click(cancels()[0]);
    expect(dispatcher()).toHaveTextContent("Not cancelled: the deck has already typed this press");
    await AFTER[after](fleet, shape);
    const button = shape === "a structured button" ? within(dispatcher()).getByRole("button", { name: TEXT }) : undefined;
    if (button !== undefined) expect(button).toBeDisabled();
    else await press(shape);
    expect(fleet.sent()).toHaveLength(1);
  });

  /// Scenario: a cancel succeeded, and a listing then says the press was delivered or not confirmed, which no older listing can: the deck is believed, and the button is held.
  it.each(BOTH)("desktop/fleet-view/050: a listing that says a cancelled press of %s may have arrived is believed", async (shape) => {
    const fleet = await waitingPress(shape);
    await click(cancels()[0]);
    await fleet.update(listing(shape, [delivery(fleet.requestId, SHAPES[shape].source, { state: "uncertain", typedState: "unconfirmed" })]));
    if (shape === "a structured button") expect(within(dispatcher()).getByRole("button", { name: TEXT })).toBeDisabled();
    else await press(shape);
    expect(fleet.sent()).toHaveLength(1);
  });

  /// Scenario: a cancel succeeds a minute after the last listing, which still shows the press waiting, and no other listing arrives. The deck's list is as old as it was: the cancel does not count as a new one, which would settle other presses by their age.
  it.each(BOTH)("desktop/fleet-view/050: cancelling a press of %s is no new listing", async (shape) => {
    const fleet = await waitingPress(shape);
    const store = fleet.runtime.fleetPresses!;
    const arrived = store.listedAt(DECK);
    expect(arrived).toBeDefined();
    vi.spyOn(Date, "now").mockReturnValue(arrived! + 60_000);
    await click(cancels()[0]);
    expect(cancels()).toHaveLength(0);
    expect(store.listedAt(DECK)).toBe(arrived);
  });

  /// Scenario: one press of a page waits, and the user presses another button of it, which the deck takes and has not listed yet. A minute later the first press is cancelled and no listing arrives. The second button still reads Sending: only a listing that lacks its press says anything about it.
  it("desktop/fleet-view/050: another page press not listed yet still reads Sending after a cancel", async () => {
    const fleet = await waitingPress("a page's button");
    await press("a page's button", "Rerun CI");
    expect(fleet.sent().map(({ text }) => text)).toEqual([TEXT, "Rerun CI"]);
    expect(pageNow().element("#c")).toHaveAttribute("data-fleet-stage", "sending");
    vi.spyOn(Date, "now").mockReturnValue(Date.now() + 60_000);
    await click(cancels()[0]);
    expect(cancels()).toHaveLength(0);
    expect(pageNow().element("#c")).toHaveAttribute("data-fleet-stage", "sending");
  });

  /// Scenario: a press's answer is lost, and Check again hears that the deck cancelled or failed it. An older listing that still shows it waiting arrives afterwards: the button stays free.
  it.each(BOTH.flatMap((shape) => (["cancelled", "failed"] as const).map((state) => [shape, state] as const)))("desktop/fleet-view/050: %s whose press Check again says %s is not held by an older listing", async (shape, state) => {
    const fleet = draw(listing(shape));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the answer was not read", true));
    fleet.runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "accepted", typedState: state } as never);
    await press(shape);
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    await fleet.update(listing(shape, [delivery(fleet.sent()[0].requestId, SHAPES[shape].source, WAITING)]));
    expect(cancels()).toHaveLength(0);
    await press(shape);
    expect(fleet.sent()).toHaveLength(2);
  });

  /// Scenario: a press's answer is lost and the user asks Check again. While the deck answers, a listing shows the press waiting; the answer is that it was cancelled or failed, and the next listing fails or lacks the press. The button sends again, and a structured button's line still names the press, with its text and time, as cancelled or not sent.
  it.each(BOTH.flatMap((shape) => (["cancelled", "failed"] as const).flatMap((state) => (["the next listing fails", "the next listing lacks the press"] as const).map((after) => [shape, state, after] as const))))("desktop/fleet-view/050: %s listed as waiting while Check again hears %s is free when %s", async (shape, state, after) => {
    const fleet = draw(listing(shape));
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the answer was not read", true));
    let answer!: (status: unknown) => void;
    fleet.runtime.typedPressStatus.mockImplementationOnce((() => new Promise((resolve) => { answer = resolve; })) as never);
    await press(shape);
    const { requestId } = fleet.sent()[0];
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    const waiting = [delivery(requestId, SHAPES[shape].source, WAITING)];
    await fleet.update(listing(shape, waiting));
    await act(async () => { answer({ outcome: "accepted", typedState: state }); });
    await AFTER[after]({ ...fleet, requestId, waiting }, shape);
    if (shape === "a structured button") {
      const line = within(dispatcher()).getByTestId("fleet-view-delivery-b");
      expect(line).toHaveTextContent(new RegExp(`^Sent \\d\\d:\\d\\d .*${state === "cancelled" ? "Cancelled: nothing was sent" : "Not sent"}.*${TEXT}`));
    }
    await press(shape);
    expect(fleet.sent()).toHaveLength(2);
  });

  /** Press the button, or send a message, and lose the deck's answer; then ask Check again, whose answer comes when `answer` is called. `pressedAt` is when it was sent; the clock stands five minutes later once it was asked. */
  async function askedAgain(what: Shape | "a message") {
    const shape = what === "a message" ? "a structured button" : what;
    const source = what === "a message" ? FLEET_MESSAGE_SOURCE_ID : SHAPES[shape].source;
    const pressedAt = Date.parse(SENT_AT);
    const clock = vi.spyOn(Date, "now").mockReturnValue(pressedAt);
    const fleet = draw(listing(shape));
    const lost = new FleetControlUnanswered("the answer was not read", true);
    let answer!: (status: unknown) => void;
    fleet.runtime.typedPressStatus.mockImplementationOnce((() => new Promise((resolve) => { answer = resolve; })) as never);
    if (what === "a message") {
      fleet.runtime.sendFleetViewMessage.mockRejectedValueOnce(lost);
      fireEvent.change(screen.getByLabelText(FLEET_MESSAGE_LABEL), { target: { value: TEXT } });
      await click(within(dispatcher()).getByRole("button", { name: "Send" }));
    } else {
      fleet.runtime.sendFleetControl.mockRejectedValueOnce(lost);
      await press(shape);
    }
    const { requestId } = what === "a message" ? fleet.runtime.sendFleetViewMessage.mock.calls[0][0] : fleet.sent()[0];
    await click(within(dispatcher()).getByRole("button", { name: /^Check again/ }));
    clock.mockReturnValue(pressedAt + 5 * 60_000);
    return {
      fleet,
      shape,
      list: (...states: Record<string, unknown>[]) => fleet.update(listing(shape, states.map((state) => delivery(requestId, source, state)))),
      answer: async (typedState: string) => { await act(async () => { answer({ outcome: "accepted", typedState }); }); },
      /** What Fleet says of it now: a page's on its button, any other on its line. */
      said: () => (what === "a page's button"
        ? pageNow().element("#b [data-deck=stage-reason]").textContent
        : within(dispatcher()).getAllByText(/^Sent \d\d:\d\d/).map((line) => line.parentElement!.textContent).join("\n")),
    };
  }
  const LEFT = { state: "not_delivered", typedState: "failed", failReason: "left_in_input" };
  const LEFT_WORDS = "the text was left in its input box. Check its pane.";
  const clockOf = (at: number) => new Date(at).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });

  /// Scenario: a structured button's press, or a message, loses its answer. While Check again is being answered, a listing shows it waiting and the next one lacks it; five minutes after the press the answer is that it was cancelled or failed. Its line says when it was sent, not when Check again was answered.
  it.each((["a structured button", "a message"] as const).flatMap((what) => (["cancelled", "failed"] as const).map((state) => [what, state] as const)))("desktop/fleet-view/050: the line of %s Check again says %s has the time it was sent", async (what, state) => {
    const asked = await askedAgain(what);
    if (what !== "a message") await asked.list(WAITING);
    await asked.list();
    await asked.answer(state);
    expect(asked.said()).toContain(`Sent ${clockOf(Date.parse(SENT_AT))}`);
    expect(asked.said()).toContain(TEXT);
  });

  /** The orders in which Check again's answer (failed, with no reason) and a listing that gives the reason can come. */
  type Asked = Awaited<ReturnType<typeof askedAgain>>;
  const REASON = {
    "after the answer": async (asked: Asked) => { await asked.list(WAITING); await asked.answer("failed"); await asked.list(LEFT); },
    "after the answer, with an older listing next": async (asked: Asked) => { await asked.list(WAITING); await asked.answer("failed"); await asked.list(LEFT); await asked.list(WAITING); },
    "before the answer": async (asked: Asked) => { await asked.list(LEFT); await asked.answer("failed"); },
    "before the answer, and is dropped before it": async (asked: Asked) => { await asked.list(LEFT); await asked.list(); await asked.answer("failed"); },
  } as const;
  /// Scenario: Check again hears that a press or message failed, which gives no reason, and a listing says the text was left in the input box: after the answer, also with an older listing behind it, or before it. Once the deck drops it from its list, the line still says the text was left there and to check the pane; a page's button, which keeps the answer's own words, says to check the pane too.
  it.each(([...BOTH, "a message"] as const).flatMap((what) => (Object.keys(REASON) as (keyof typeof REASON)[]).map((when) => [what, when] as const)))("desktop/fleet-view/050: %s that failed keeps the reason a listing gave %s", async (what, when) => {
    const asked = await askedAgain(what);
    await REASON[when](asked);
    await asked.list();
    expect(asked.said()).toContain(what === "a page's button" ? "Check the dispatcher's pane before you send it again." : LEFT_WORDS);
  });

  /// Scenario: a message to the dispatcher waits and is cancelled, then the listings fail, lack it or are older. Its text is back in the field, as for any message that was not sent, and no Cancel is left.
  it.each(["the next listing fails", "the next listing lacks the press", "an older listing still shows it waiting", "a listing lacks it, then an older one shows it waiting"] as const)("desktop/fleet-view/050: a cancelled message is back in its field when %s", async (after) => {
    const fleet = draw(listing("a structured button"));
    const field = () => screen.getByLabelText<HTMLTextAreaElement>(FLEET_MESSAGE_LABEL);
    fireEvent.change(field(), { target: { value: "Hold the release" } });
    await click(within(dispatcher()).getByRole("button", { name: "Send" }));
    const { requestId } = fleet.runtime.sendFleetViewMessage.mock.calls[0][0];
    const waiting = [delivery(requestId, FLEET_MESSAGE_SOURCE_ID, WAITING, "Hold the release")];
    await fleet.update(listing("a structured button", waiting));
    expect(field()).toHaveValue("");
    await click(cancels()[0]);
    await AFTER[after]({ ...fleet, requestId, waiting }, "a structured button");
    expect(field()).toHaveValue("Hold the release");
    expect(cancels()).toHaveLength(0);
  });
});
