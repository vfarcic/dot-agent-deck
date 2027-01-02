import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BriefOverview as AgentOverview, reopenReplacedBrief, returnToBrief } from "../test/briefView";
import { fleetRestartLostWords } from "./FleetView";
import { DEFAULT_DESKTOP_SETTINGS, FleetControlUnanswered } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { FLEET_PAGE_HOVER, FLEET_PAGE_PREVIEW } from "../lib/fleetPage";
import { typedWaitWords } from "../lib/typedDelivery";
import { COMPOSED_AT, CONTROL_TEXT, DECK, PANE, SENT_AT, VIEW_ID, fleetRuntime, fleetViews, htmlPageViews, livePage, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { BriefShell as DeckShell } from "../test/briefView";

/*
 * PRD #2737 (the follow-up to PR #2759) — the page a dispatcher designs, with
 * its frame's real bridge running in the frame's own document (`livePage`):
 * a new page merges into the frame in place, a press is staged on the button
 * pressed, a waiting press is never sent twice (issue #2876), buttons of one
 * decision hold each other, a button marked for review is confirmed first,
 * deck targets open in the app and fill badges, and the header says how old
 * the view is beside the dispatcher's replies.
 *
 * What the tests assume of the page's markup is the contract's
 * (`.dot-agent-deck/prd2737-contract.md`): `data-fleet-review`,
 * `data-fleet-decision`, `data-fleet-open` and `data-fleet-ref` with the
 * target forms `agent:<agent id>`, `pr:<number>` and `issue:<number>`. What
 * they read back: `data-fleet-stage` on a pressed button (`sending`,
 * `waiting`, `needs-you`, `working`, `finished-no-update`, `delivered`,
 * `not-sent`, `not-confirmed`) with its icon (`data-deck-icon`), its reason in
 * its accessible description and the dock's hover preview, and words on the
 * button only where the user must act; and `data-fleet-changed` on a section a
 * new page changed.
 */

type Dispatcher = FleetViews["dispatchers"][number];
type Delivery = Dispatcher["deliveries"][number] & Record<string, unknown>;

beforeEach(() => {
  window.localStorage.clear();
  setDashboardFilter(clearDashboardFilter());
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
    addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

/** A dispatcher whose view is one page of `html`, at revision 7. */
function pageViews(html: string): FleetViews {
  const views = htmlPageViews();
  views.dispatchers[0].view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html }]);
  return views;
}

/** The dispatcher's next publication: a new view id and revision with `html` as its page, the rest of the row kept. */
function nextPage(views: FleetViews, html: string): FleetViews {
  const next = structuredClone(views);
  const view = next.dispatchers[0].view!;
  view.revision += 1;
  view.viewId = `${VIEW_ID}-r${view.revision}`;
  view.messages = messagesWith([{ id: "page", component: "HtmlPage", html }]);
  return next;
}

/** The same view with the deck's later listing of its deliveries or facts. */
function listed(views: FleetViews, change: (row: Dispatcher) => void): FleetViews {
  const next = structuredClone(views);
  change(next.dispatchers[0]);
  return next;
}

function runtimeFor(views: FleetViews) {
  return Object.assign(fleetRuntime(views), {
    cancelTypedPress: vi.fn(async (_id: string, _deck: string) => undefined),
    openWebPage: vi.fn(async (_url: string) => undefined),
    openGithubPage: vi.fn(async (_url: string): Promise<string | undefined> => undefined),
  });
}

/** The real overview on Fleet; `update` draws the deck's next listing. */
function draw(views: FleetViews) {
  const runtime = runtimeFor(views);
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  const update = async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); reopenReplacedBrief(current); };
  return { runtime, update };
}

/** The real shell on Fleet, for what opens a pane or a pull request. */
function drawShell(views: FleetViews) {
  const runtime = runtimeFor(views);
  runtime.getSettings = vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: undefined }));
  const tree = (current: FleetViews) => <DeckShell runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} initialView={{ kind: "overview" }} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  const update = async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); reopenReplacedBrief(current); };
  return { runtime, openGithubPage: runtime.openGithubPage, update };
}

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const dock = () => dispatcher().querySelector<HTMLElement>(".fleet-dock")!;
/** The one page frame drawn, whichever pane its dispatcher is in. */
const anyFrame = () => {
  const found = document.querySelector<HTMLIFrameElement>("iframe.fleet-page-frame");
  expect(found, "a dispatcher's page is drawn in its frame").not.toBeNull();
  return found!;
};
const frame = () => {
  const found = dispatcher().querySelector<HTMLIFrameElement>("iframe.fleet-page-frame");
  expect(found, "the dispatcher's page is drawn in its frame").not.toBeNull();
  return found!;
};

/** A press the test answers when it chooses. */
function deferredSend(runtime: ReturnType<typeof runtimeFor>) {
  let answer: ((value: { messageId: string }) => void) | undefined;
  let refuse: ((error: Error) => void) | undefined;
  runtime.sendFleetControl.mockImplementationOnce(() => new Promise((resolve, reject) => { answer = resolve; refuse = reject; }));
  return {
    answer: async (messageId: string) => { await act(async () => { answer!({ messageId }); }); },
    refuse: async (error: Error) => { await act(async () => { refuse!(error); }); },
  };
}

/** The deck's delivery of a page press, as a typed press it lists. */
function pagePress(requestId: string, text: string, typed: Record<string, unknown>): Delivery {
  return { requestId, sourceComponentId: "page", text, sentAt: SENT_AT, route: "typed", revision: 7, ...typed } as unknown as Delivery;
}

const waiting = (requestId: string, text: string, messageId: string) => pagePress(requestId, text, { state: "queued", typedState: "waiting", waitReason: "agent_busy", messageId });
const delivered = (requestId: string, text: string, messageId: string) => pagePress(requestId, text, { state: "delivered", typedState: "delivered", messageId });
const failed = (requestId: string, text: string, messageId: string) => pagePress(requestId, text, { state: "not_delivered", typedState: "failed", failReason: "left_in_input", messageId });

const lastRequest = (runtime: ReturnType<typeof runtimeFor>) => runtime.sendFleetControl.mock.calls.at(-1)![0];

describe("desktop/fleet-view — a new page merges into the frame in place (PRD #2737)", () => {
  const FIRST = '<h1>Train 7</h1><section id="a"><details id="more"><summary>More</summary><p>Hidden detail</p></details><label>Note <input id="note" value="first"></label></section><section id="b"><p>Build 41 is running</p><button id="watch" data-fleet-prompt="Watch build 41">Watch</button></section><section id="gone"><p>Old section</p></section>';
  const SECOND = '<h1>Train 8</h1><section id="a"><details id="more"><summary>More</summary><p>Hidden detail</p></details><label>Note <input id="note" value="first"></label></section><section id="b"><p>Build 41 passed</p><button id="ship" data-fleet-prompt="Ship build 41">Ship</button></section><section id="c"><p>New section</p></section>';

  /// Scenario: a dispatcher's page has sections a and b; the user opens a `<details>` in a, types in its field and selects part of it, then the dispatcher sends a new page that changes only b. The frame is not drawn again: section a is the same element with its details open and its field focused with the draft and selection kept, b shows the new content marked as changed for a moment, a removed section goes, a new one appears, and b's new button presses against the new view.
  it("desktop/fleet-view/048: a new page keeps an unchanged section's open details, focus and selection", async () => {
    const views = pageViews(FIRST);
    const { runtime, update } = draw(views);
    const drawn = frame();
    const srcdoc = drawn.getAttribute("srcdoc");
    const page = livePage(drawn);
    const sectionA = page.element("#a");
    page.element<HTMLDetailsElement>("#more").open = true;
    const note = page.element<HTMLInputElement>("#note");
    note.focus();
    note.value = "draft the user typed";
    note.setSelectionRange(6, 9);
    const next = nextPage(views, SECOND);
    await update(next);
    expect(frame(), "a new page for the same dispatcher must not draw a new frame").toBe(drawn);
    expect(drawn.getAttribute("srcdoc"), "a new page must not reload the frame's document").toBe(srcdoc);
    expect(page.reloads(), "a new page must not reload the frame's document").toBe(0);
    expect(page.doc.getElementById("a"), "an unchanged section stays the same element").toBe(sectionA);
    expect(page.element<HTMLDetailsElement>("#more").open, "an open <details> in an unchanged section stays open").toBe(true);
    expect(page.doc.activeElement, "focus stays where the user left it").toBe(note);
    expect(note.value).toBe("draft the user typed");
    expect([note.selectionStart, note.selectionEnd], "a text selection stays").toEqual([6, 9]);
    expect(page.element("#b")).toHaveTextContent("Build 41 passed");
    expect(page.doc.body).toHaveTextContent("Train 8");
    expect(page.doc.getElementById("gone"), "a section the new page dropped goes").toBeNull();
    expect(page.element("#c")).toHaveTextContent("New section");
    expect(page.element("#b"), "a changed section is marked as changed").toHaveAttribute("data-fleet-changed");
    expect(page.element("#a"), "an unchanged section is not").not.toHaveAttribute("data-fleet-changed");
    await waitFor(() => expect(page.element("#b"), "the changed mark is brief").not.toHaveAttribute("data-fleet-changed"), { timeout: 5_000 });
    await act(async () => { page.click("#ship"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(lastRequest(runtime), "a press after the merge acts on the new view").toMatchObject({ text: "Ship build 41", revision: 8, viewId: next.dispatchers[0].view!.viewId, sourceComponentId: "page" });
  });
});

describe("desktop/fleet-view — a press is staged on the button pressed (PRD #2737)", () => {
  const PAGE = '<button id="a" data-fleet-prompt="Ship A">A</button><button data-fleet-prompt="Ship B">B</button><button data-fleet-prompt="Ship C">C</button>';
  const B = "button:nth-of-type(2)";

  /*
   * The maintainer's decision of 2026-12-19 on PR #2918: a pressed button shows its stage as an icon and a colour the
   * deck draws, and says why in its accessible description and in the dock's hover preview; it writes words on the
   * button only where the user must act (needs-you, finished-no-update, not-sent, not-confirmed). What each stage
   * looks like is pinned here once: the icon's marker, never its SVG.
   */
  const ICON: Record<string, string> = {
    sending: "spinner", waiting: "hourglass", "needs-you": "alert", working: "gear",
    "finished-no-update": "check-refresh", delivered: "check", "not-sent": "cross", "not-confirmed": "question",
  };
  const SHOWS_WORDS = new Set(["needs-you", "finished-no-update", "not-sent", "not-confirmed"]);

  /** What a pressed button shows for `stage`: its icon, its words where the user must act, and the full reason in its description, not in its title alone, while its name stays its own. */
  function expectStage(page: ReturnType<typeof livePage>, selector: string, own: string, stage: string, spoken: RegExp, shown?: RegExp) {
    const button = page.element(selector);
    expect(button, `the button is marked ${stage}`).toHaveAttribute("data-fleet-stage", stage);
    const icons = button.querySelectorAll("[data-deck-icon]");
    expect(icons, `a ${stage} button has exactly one icon of the deck's`).toHaveLength(1);
    expect(icons[0], `${stage} has its own icon shape`).toHaveAttribute("data-deck-icon", ICON[stage]);
    expect(icons[0], "the icon is the deck's, so a merge never takes it for the page's").toHaveAttribute("data-deck");
    expect(icons[0], "the icon itself says nothing to a screen reader").toHaveAttribute("aria-hidden", "true");
    const label = button.querySelector("[data-deck=stage]");
    if (SHOWS_WORDS.has(stage)) {
      expect(label, `a ${stage} button writes its reason where the user sees it`).not.toBeNull();
      expect(label).toHaveTextContent(shown ?? spoken);
    } else {
      expect(label, `a ${stage} button writes no words on itself: its icon and colour say it`).toBeNull();
    }
    /* The reason is the button's description, never in its title alone: with the title gone it is still there. */
    const title = button.getAttribute("title");
    button.removeAttribute("title");
    try {
      expect(button, `a ${stage} button's description carries the full reason`).toHaveAccessibleDescription(spoken);
    } finally {
      if (title !== null) button.setAttribute("title", title);
    }
    expect(button, "the button keeps its own name").toHaveAccessibleName(own);
  }

  /** A button the deck has not marked: no stage, no icon, no words. */
  function expectUnmarked(page: ReturnType<typeof livePage>, selector: string) {
    const button = page.element(selector);
    expect(button).not.toHaveAttribute("data-fleet-stage");
    expect(button.querySelector("[data-deck-icon]"), `${selector} is not pressed and has no icon`).toBeNull();
    expect(button.querySelector("[data-deck=stage]")).toBeNull();
  }

  /** The dock's hover preview while the pointer is on `selector`: the exact text it sends, and now the reason for its stage. */
  async function hover(page: ReturnType<typeof livePage>, selector: string) {
    await act(async () => { page.element(selector).dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true })); });
    return screen.getByTestId("fleet-view-page-hover-page");
  }

  /// Scenario: an ordinary agent's Brief receives a page press and then each sending, waiting, delivered, working, needs-input or failed outcome. The page's real bridge and progress dock show that state, and all their visible sentences, tooltips, accessible names and descriptions use generic agent wording.
  it.each([
    ["sending", "sending"], ["busy", "waiting"], ["input draft", "needs-you"],
    ["typing", "sending"], ["delivered", "delivered"], ["working", "working"],
    ["needs input", "needs-you"], ["blocked", "needs-you"], ["finished", "finished-no-update"],
    ["lost answer", "not-confirmed"], ["typed unconfirmed", "not-confirmed"],
    ["view replaced", "not-sent"], ["cancelled", "not-sent"], ["refused", "not-sent"],
    ["inbox queued", "waiting"],
  ] as const)("desktop/fleet-view/049: an ordinary agent's Brief never calls it a dispatcher (%s)", async (kind, stage) => {
    const views = pageViews('<button id="a" data-fleet-prompt="Ship A">A</button><button data-fleet-prompt="Ship B" data-fleet-decision="release">B</button><button data-fleet-prompt="Ship C" data-fleet-decision="release">C</button>');
    views.dispatchers[0].name = "Everyday agent";
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    const send = deferredSend(runtime);
    await act(async () => { page.click(B); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const requestId = lastRequest(runtime).requestId;
    expect(lastRequest(runtime).text).toBe("Ship B");
    try {
      if (kind === "lost answer") await send.refuse(new FleetControlUnanswered("the deck's answer was lost", true));
      else if (kind === "refused") await send.refuse(new Error("the agent's terminal is gone; nothing was sent"));
      else if (kind !== "sending") {
        await send.answer("t-ordinary");
        let fields: Record<string, unknown> = { state: "delivered", typedState: "delivered", messageId: "t-ordinary" };
        if (kind === "busy" || kind === "input draft") fields = { state: "queued", typedState: "waiting", waitReason: kind === "busy" ? "agent_busy" : "input_not_empty" };
        if (kind === "typing") fields = { state: "queued", typedState: "typing" };
        if (kind === "typed unconfirmed") fields = { state: "uncertain", typedState: "unconfirmed" };
        if (kind === "view replaced") fields = { state: "not_delivered", typedState: "failed", failReason: "view_replaced" };
        if (kind === "cancelled") fields = { state: "not_delivered", typedState: "cancelled" };
        if (kind === "inbox queued") fields = { state: "queued", route: "inbox" };
        const next = listed(views, (row) => {
          row.deliveries = [pagePress(requestId, "Ship B", fields)];
          row.status = kind === "delivered" ? "idle" : kind === "needs input" ? "waiting_for_input" : kind === "blocked" ? "error" : "working";
        });
        await update(next);
        if (kind === "finished") await update(listed(next, (row) => { row.status = "idle"; }));
      }
      expect(page.element(B), "the requested press state is actually drawn").toHaveAttribute("data-fleet-stage", stage);
      await hover(page, B);
      const words = (root: HTMLElement) => {
        const copy = root.cloneNode(true) as HTMLElement;
        for (const hidden of copy.querySelectorAll("script,style")) hidden.remove();
        return [copy.textContent, ...[root, ...root.querySelectorAll("*")].flatMap((element) => ["title", "aria-label", "aria-description"].map((attribute) => element.getAttribute(attribute)))].filter(Boolean).join("\n");
      };
      expect([words(screen.getByRole("tabpanel", { name: "Brief" })), words(page.doc.body)].join("\n"), "an ordinary agent's Brief uses agent wording, including progress and accessible text").not.toMatch(/dispatcher/i);
    } finally {
      if (kind === "sending") await send.answer("t-ordinary");
    }
  });

  const escaped = (words: string) => new RegExp(words.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));

  /// Scenario: press the second of three page buttons, none but the first with an id, while the dispatcher is working. The button shows a spinner while the deck has not answered, an hourglass while the deck queues it behind the busy dispatcher (the reason in its description and in the dock's hover preview, not written on it), a working icon once it is delivered while the dispatcher works, and once the dispatcher goes idle with no new view, a check with Refresh and the words "Finished without an update". The other buttons show nothing, and the dock still lists the press.
  it("desktop/fleet-view/049: the pressed button shows Sending, Waiting, Working, then Finished without an update", async () => {
    const views = pageViews(PAGE);
    expect(views.dispatchers[0].status, "the dispatcher is working when the user presses").toBe("working");
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    const send = deferredSend(runtime);
    await act(async () => { page.click(B); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const requestId = lastRequest(runtime).requestId;
    expectStage(page, B, "B", "sending", /Sending/);
    expectUnmarked(page, "#a");
    expectUnmarked(page, "button:nth-of-type(3)");
    await send.answer("t-b");
    const queued = listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; });
    await update(queued);
    expectStage(page, B, "B", "waiting", escaped(typedWaitWords("agent_busy", "the agent")));
    expect(await hover(page, B), "the hover says why the button waits, beside what it sends").toHaveTextContent(/Waiting: the agent is busy/);
    expect(screen.getByTestId("fleet-view-page-hover-page")).toHaveTextContent("Ship B");
    expect(await hover(page, "#a"), "an unpressed button's hover has no stage").not.toHaveTextContent(/Waiting/);
    expect(dock(), "the status line under the page still lists it").toHaveTextContent(/Waiting: the agent is busy/);
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /Delivered.*working/i);
    expect(await hover(page, B)).toHaveTextContent(/working/i);
    await update(listed(taken, (row) => { row.status = "idle"; }));
    expectStage(page, B, "B", "finished-no-update", /Finished without an update.*Refresh/i);
    expect(await hover(page, B)).toHaveTextContent(/Finished without an update/i);
    expect(dock()).toHaveTextContent("Ship B");
    expectUnmarked(page, "#a");
  });

  /*
   * The orchestrator's decisions of 2026-12-19 (round 2): the deck's working mark sits beside the agent's own
   * "Working on …" line and is not replaced by it, so it survives the agent's section update for as long as the
   * dispatcher is busy; once the dispatcher stops, a press the agent answered on the page lets its mark go, and one it
   * did not reads finished-no-update. A status that only the user can clear reads needs-you.
   */
  const BUSY = ["working", "thinking", "compacting", "running"] as const;
  const WORKING_ON = '<p id="progress">Working on it: shipping B</p>';

  /// Scenario: press a page button and have it delivered while the dispatcher is busy (working, thinking, compacting or running); the dispatcher then sends a new revision of its page with a "Working on it" line beside the button. The button still shows the working gear and the line is shown beside it; once the dispatcher goes idle, the button is unmarked, not "Finished without an update", because the dispatcher did update its page.
  it.each(BUSY)("desktop/fleet-view/049: the working mark survives the agent's own update while the dispatcher is %s", async (busy) => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = busy;
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    const answered = nextPage(taken, PAGE + WORKING_ON);
    await update(answered);
    expect(page.element("#progress"), "the agent's own line is shown beside the button").toHaveTextContent("Working on it: shipping B");
    expectStage(page, B, "B", "working", /working/i);
    expect(await hover(page, B), "the hover still says the dispatcher is working on it").toHaveTextContent(/working/i);
    expectUnmarked(page, "#a");
    await update(listed(answered, (row) => { row.status = "idle"; }));
    expectUnmarked(page, B);
    expect(page.doc.querySelector("[data-fleet-stage=finished-no-update]"), "the dispatcher updated its page after the press: nothing finished without an update").toBeNull();
    expect(page.element("#progress")).toHaveTextContent("Working on it: shipping B");
  });

  /// Scenario: press a page button and have it delivered while the dispatcher works; its next page no longer has that button. No button of the new page is marked and nothing errs, while the dispatcher works and once it goes idle.
  it("desktop/fleet-view/049: a working press whose button leaves the page marks nothing", async () => {
    const views = pageViews(PAGE);
    const errors = vi.spyOn(console, "error");
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    const without = nextPage(taken, '<button id="a" data-fleet-prompt="Ship A">A</button><button data-fleet-prompt="Ship C">C</button>' + WORKING_ON);
    await update(without);
    expect(page.doc.querySelectorAll("[data-fleet-stage]"), "no button of the new page carries the press").toHaveLength(0);
    expect(page.doc.querySelectorAll("[data-deck-icon]"), "and no icon is left behind").toHaveLength(0);
    await update(listed(without, (row) => { row.status = "idle"; }));
    expect(page.doc.querySelectorAll("[data-fleet-stage]")).toHaveLength(0);
    expect(page.doc.querySelectorAll("[data-deck-icon]")).toHaveLength(0);
    expect(errors, "nothing errs").not.toHaveBeenCalled();
  });

  /// Scenario: press a page button and have it delivered while the dispatcher works; the dispatcher then asks the user something in its pane, or stops with an error. Only the user can unblock it, so the button shows the alert icon and writes why on itself, beginning with a capital letter, and its description and the dock's hover say the same.
  it.each([
    ["waiting_for_input", /agent.*(asking you|needs you|needs your (input|answer)|waiting for you)/i],
    ["error", /agent.*(stopped|failed|ended).*error|error.*agent/i],
  ] as const)("desktop/fleet-view/049: a delivered press whose dispatcher turns %s reads needs-you", async (status, reason) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    await update(listed(taken, (row) => { row.status = status; }));
    expectStage(page, B, "B", "needs-you", reason);
    expect(page.element(B).querySelector("[data-deck=stage]")!.textContent!.trim(), "the words on the button begin with a capital letter").toMatch(/^\p{Lu}/u);
    expect(await hover(page, B)).toHaveTextContent(reason);
  });

  /*
   * The orchestrator's decisions of 2026-12-19 (round 3, the reviewer's B1 and S1, the auditor's 1, 3 and 5): a press
   * is final once answered. Working and needs-you apply only during the first busy or blocked stretch after delivery;
   * once the dispatcher has gone idle (or unknown, or empty) after it, the press is settled for good: no mark if a newer
   * view arrived, finished-no-update if none did, and never working or needs-you again. That the dispatcher worked on
   * a press is kept with the presses, not by the frame, so it survives leaving Fleet.
   */

  /** A press of B delivered while the dispatcher works, answered by the agent on its page, then the dispatcher idle: settled with a newer view. */
  async function answeredThenIdle(views: FleetViews, page: ReturnType<typeof livePage>, runtime: ReturnType<typeof runtimeFor>, update: (current: FleetViews) => Promise<void>) {
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    const answered = nextPage(taken, PAGE + WORKING_ON);
    await update(answered);
    expectStage(page, B, "B", "working", /working/i);
    const idle = listed(answered, (row) => { row.status = "idle"; });
    await update(idle);
    expectUnmarked(page, B);
    return idle;
  }

  /// Scenario: press a page button; it is delivered, the dispatcher works on it and answers on its page, then goes idle, so the mark goes. The dispatcher later works again, or asks the user something in its pane, and sends another page meanwhile: the old press never comes back as working or needs-you, on its button or any other.
  it.each(["working", "waiting_for_input"] as const)("desktop/fleet-view/049: a press settled with a newer view stays unmarked when the dispatcher turns %s again", async (again) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    const idle = await answeredThenIdle(views, page, runtime, update);
    const later = listed(idle, (row) => { row.status = again; });
    await update(later);
    expectUnmarked(page, B);
    expect(page.doc.querySelectorAll("[data-fleet-stage]"), "no button of the page carries the old press").toHaveLength(0);
    await update(nextPage(later, PAGE + '<p id="progress">Working on something else</p>'));
    expect(page.doc.querySelectorAll("[data-fleet-stage]"), "nor after another page arrives in that stretch").toHaveLength(0);
  });

  /// Scenario: press a page button; the dispatcher works on it and goes idle without a new page, so it reads "Finished without an update". The user then presses another button and the dispatcher works on that one: only the second button shows the working gear, and the first keeps "Finished without an update", also once the dispatcher is idle again.
  it("desktop/fleet-view/049: a finished press stays finished while the dispatcher works on the next press", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const first = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(first, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    const finished = listed(taken, (row) => { row.status = "idle"; });
    await update(finished);
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
    await act(async () => { page.click("#a"); });
    const second = lastRequest(runtime).requestId;
    expect(second).not.toBe(first);
    const both = listed(finished, (row) => { row.deliveries = [delivered(first, "Ship B", "t-b"), delivered(second, "Ship A", "t-a")]; });
    await update(both);
    const busy = listed(both, (row) => { row.status = "working"; });
    await update(busy);
    expectStage(page, "#a", "A", "working", /working/i);
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
    expect(page.doc.querySelectorAll("[data-fleet-stage=working]"), "one button shows the gear: the press being worked on").toHaveLength(1);
    await update(listed(busy, (row) => { row.status = "idle"; }));
    expectStage(page, "#a", "A", "finished-no-update", /Finished without an update/i);
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
  });

  /// Scenario: press a page button; the dispatcher works on it, answers on its page and goes idle, so the mark goes. The user switches to Table and back to Fleet, and the dispatcher then works again: the old press stays unmarked.
  it("desktop/fleet-view/049: a settled press stays unmarked after leaving Fleet and coming back", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const first = livePage(frame());
    const idle = await answeredThenIdle(views, first, runtime, update);
    first.stop();
    fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
    vi.restoreAllMocks();
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    expectUnmarked(page, B);
    await update(listed(idle, (row) => { row.status = "working"; }));
    expectUnmarked(page, B);
    expect(page.doc.querySelectorAll("[data-fleet-stage]")).toHaveLength(0);
  });

  /// Scenario: press a page button while the agent is idle, so it is delivered and reads Delivered; the user switches to Terminal, keeping the Brief mounted and inert while the agent works and goes idle without a new page. Back on Brief, the button reads "Finished without an update", not Delivered.
  it("desktop/fleet-view/049: a dispatcher that worked while the user was on Table reads Finished without an update on return", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const first = livePage(frame());
    await act(async () => { first.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(first, B, "B", "delivered", /Delivered/);
    fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
    expect(dispatcher().closest(".agent-brief")).toHaveAttribute("inert");
    expect(dispatcher().closest(".agent-brief")).toHaveAttribute("aria-hidden", "true");
    const working = listed(taken, (row) => { row.status = "working"; });
    await update(working);
    await update(listed(working, (row) => { row.status = "idle"; }));
    first.stop();
    vi.restoreAllMocks();
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
  });

  /// Scenario: press a page button while the dispatcher is idle, so it reads Delivered, then leave the Dashboard altogether. The deck's runtime still reads every listing, as it does in the app: the dispatcher works and goes idle without a new page. Back on Fleet, the button reads "Finished without an update", not Delivered.
  it("desktop/fleet-view/049: a dispatcher that worked while the Dashboard was closed reads Finished without an update on return", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const runtime = runtimeFor(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    const drawn = render(tree(views));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const first = livePage(frame());
    await act(async () => { first.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await act(async () => { drawn.rerender(tree(taken)); });
    expectStage(first, B, "B", "delivered", /Delivered/);
    first.stop();
    drawn.unmount();
    /* What `useDeckRuntime` does with every listing, whether or not the Dashboard is drawn. */
    const store = (runtime as unknown as { fleetPresses: { reconcile: (views: Record<string, FleetViews>) => void } }).fleetPresses;
    const working = listed(taken, (row) => { row.status = "working"; });
    const idle = listed(working, (row) => { row.status = "idle"; });
    store.reconcile({ [DECK]: working });
    store.reconcile({ [DECK]: idle });
    vi.restoreAllMocks();
    render(tree(idle));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    await waitFor(() => expect(page.element(B)).toHaveAttribute("data-fleet-stage", "finished-no-update"));
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
  });

  /*
   * PR #2918 review (Qodo finding 3): the deck's ledger keeps only the latest presses, so a press can be listed, settle
   * and be dropped again while Fleet is not drawn. What its listings showed is kept for the button all the same, as it
   * is with Fleet open.
   */
  /* The historical "on Table" cases now leave Brief for the retained agent's Terminal tab. */
  const AWAY = ["on Table", "with the Dashboard closed"] as const;
  /** The same steps with the user staying on Fleet, which is what being away must match. */
  const WHERE = ["with Fleet open", ...AWAY] as const;

  /**
   * Brief drawn at `views`, left inert behind Terminal or with the whole Dashboard closed, and drawn again; with Brief open, `leave`
   * does nothing and `back` reads the page's new frame only if a listing with no view took the old one away. `listing` is
   * the deck's next listing, whether or not Fleet is drawn. `back` waits for the mark on `marked`, so a button that must
   * have none is read once the page has its marks; `null` waits for none, for a page that has no pressed button.
   */
  function leavable(views: FleetViews, how: (typeof WHERE)[number]) {
    const runtime = runtimeFor(views);
    /* `undefined`: the app has no listing of the deck. */
    const listings = (current: FleetViews | undefined): Record<string, FleetViews> => (current === undefined ? {} : { [DECK]: current });
    const tree = (current: FleetViews | undefined) => <AgentOverview runtime={{ ...runtime, fleetViews: listings(current) } as never} onNavigate={() => undefined} />;
    let drawn: ReturnType<typeof render> | undefined = render(tree(views));
    let shown: FleetViews | undefined = views;
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    let drawnFrame = frame();
    let page = livePage(drawnFrame);
    return {
      runtime,
      page: () => page,
      listing: async (current: FleetViews | undefined) => {
        shown = current;
        await act(async () => {
          if (drawn !== undefined) drawn.rerender(tree(current));
          /* What `useDeckRuntime` does with every listing, whether or not the Dashboard is drawn. */
          else (runtime as unknown as { fleetPresses: { reconcile: (views: Record<string, FleetViews>) => void } }).fleetPresses.reconcile(listings(current));
        });
        if (drawn !== undefined) reopenReplacedBrief(current);
      },
      leave: () => {
        if (how === "with Fleet open") return;
        if (how !== "on Table") page.stop();
        if (how === "on Table") fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
        else { drawn!.unmount(); drawn = undefined; }
        const kept = screen.queryByTestId(`fleet-view-dispatcher-${PANE}`);
        if (how === "on Table") {
          expect(kept, "Terminal keeps the same Brief mounted").not.toBeNull();
          expect(kept!.closest(".agent-brief")).toHaveAttribute("inert");
          expect(kept!.closest(".agent-brief")).toHaveAttribute("aria-hidden", "true");
          expect(kept).toContainElement(drawnFrame);
        } else expect(kept, "closing the Dashboard unmounts Brief").toBeNull();
      },
      /** The Dashboard, including when its prior agent pane has gone. */
      dashboard: () => {
        if (drawn === undefined) drawn = render(tree(shown));
        fireEvent.click(screen.getByRole("button", { name: "Dashboard" }));
      },
      back: async (marked: string | null = B) => {
        if (drawnFrame.isConnected && how === "on Table") returnToBrief(shown);
        if (!drawnFrame.isConnected) {
          page.stop();
          vi.restoreAllMocks();
          if (drawn === undefined) drawn = render(tree(shown));
          returnToBrief(shown);
          drawnFrame = anyFrame();
          page = livePage(drawnFrame);
        }
        if (marked !== null) await waitFor(() => expect(page.element(marked), "back on Fleet, the pressed button has its mark").toHaveAttribute("data-fleet-stage"));
      },
    };
  }

  /// Scenario: press a page button of an idle dispatcher and leave Fleet, for Table or by closing the Dashboard; meanwhile one listing shows the press delivered and the next no longer carries it. Back on Fleet the button reads Delivered, also when a listing a minute later still lacks the press, and pressing it again sends again.
  it.each(AWAY)("desktop/fleet-view/049: a press delivered and dropped from the deck's list while the user was away (%s) reads Delivered on return", async (how) => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const start = new Date(SENT_AT).getTime();
    vi.setSystemTime(start);
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    await fleet.listing(listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; }));
    const dropped = listed(views, (row) => { row.deliveries = []; });
    await fleet.listing(dropped);
    await fleet.back();
    expectStage(fleet.page(), B, "B", "delivered", /Delivered/);
    vi.setSystemTime(start + 61_000);
    await fleet.listing(listed(dropped, () => undefined));
    expectStage(fleet.page(), B, "B", "delivered", /Delivered/);
    expect(screen.queryByTestId("fleet-view-page-forgotten-page"), "a delivered press is not one the user has to check").toBeNull();
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "a delivered press does not hold its button").toHaveBeenCalledTimes(2);
    expect(dispatcher()).not.toHaveTextContent(/Nothing was sent/);
  });

  /// Scenario: press a page button of an idle dispatcher and switch to Table; meanwhile a listing shows the press delivered, the dispatcher works and goes idle again without a new page, and the deck's list drops the press when the work starts, when it ends, or after it. Back on Fleet the button reads "Finished without an update".
  it.each(["when the work starts", "when the work ends", "after the work"] as const)("desktop/fleet-view/049: a press worked on while the user was on Table, dropped from the deck's list %s, reads Finished without an update on return", async (drop) => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const fleet = leavable(views, "on Table");
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    const now = (status: string, carried: boolean) => listed(views, (row) => { row.status = status; row.deliveries = carried ? [delivered(requestId, "Ship B", "t-b")] : []; });
    await fleet.listing(now("idle", true));
    await fleet.listing(now("working", drop !== "when the work starts"));
    await fleet.listing(now("idle", drop === "after the work"));
    await fleet.listing(now("idle", false));
    await fleet.back();
    expectStage(fleet.page(), B, "B", "finished-no-update", /Finished without an update/i);
  });

  /// Scenario: press a page button and leave Fleet, for Table or by closing the Dashboard; meanwhile one listing shows the press failed and the next no longer carries it. Back on Fleet the button reads Not sent with the deck's reason in its description, and pressing it again sends again.
  it.each(AWAY)("desktop/fleet-view/049: a press that failed and was dropped from the deck's list while the user was away (%s) reads Not sent on return", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    await fleet.listing(listed(views, (row) => { row.deliveries = [failed(requestId, "Ship B", "t-b")]; }));
    await fleet.listing(listed(views, (row) => { row.deliveries = []; }));
    await fleet.back();
    expectStage(fleet.page(), B, "B", "not-sent", /Not sent: the text was left in its input box/, /Not sent/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "a press that was not sent does not hold its button").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button whose press the deck lists only as waiting, seen before the user switches to Table or only while on Table, and have the deck's list drop it while they are there. Back on Fleet the button reads Not confirmed, as it does with Fleet open, never Delivered; pressing it again sends nothing, and the page offers "I checked, clear this".
  it.each(["before the user left", "while the user was away"] as const)("desktop/fleet-view/049: a press listed only as waiting %s, then dropped while they were on Table, reads Not confirmed on return", async (seen) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, "on Table");
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; });
    if (seen === "before the user left") await fleet.listing(queued);
    fleet.leave();
    if (seen === "while the user was away") await fleet.listing(queued);
    await fleet.listing(listed(views, (row) => { row.deliveries = []; }));
    await fleet.back();
    expectStage(fleet.page(), B, "B", "not-confirmed", /no longer lists this press/, /Not confirmed/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "nothing can say whether it reached the dispatcher, so nothing more is sent").toHaveBeenCalledTimes(1);
    expect(within(screen.getByTestId("fleet-view-page-forgotten-page")).getByRole("button", { name: /I checked, clear this/i })).toBeInTheDocument();
  });

  /*
   * PR #2918 review: a new page lets go of a settled press's mark, and keeps the mark of a press that may still reach the
   * dispatcher or that it is working on. That holds whether the page arrives with Fleet open or while it is not drawn.
   */
  const NEXT = PAGE + '<p id="news">Build 42 is ready</p>';
  const NOT_SENT_BEFORE_THE_PAGE = [
    "failed before the user left and still listed",
    "failed before the user left and dropped from the deck's list",
    "failed while the user was away and dropped from the deck's list",
    "refused by the deck",
  ] as const;

  /// Scenario: press two page buttons; the deck queues the first and the second ends as Not sent, then the dispatcher sends a new page while the user is on Fleet, on Table or has the Dashboard closed. On the new page the first button still shows its waiting press, the second has no mark, and pressing the second sends again.
  it.each(WHERE.flatMap((how) => NOT_SENT_BEFORE_THE_PAGE.map((end) => [end, how] as const)))("desktop/fleet-view/049: a press %s loses its Not sent mark to a new page that arrives %s", async (end, how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click("#a"); });
    const queued = waiting(lastRequest(fleet.runtime).requestId, "Ship A", "t-a");
    if (end === "refused by the deck") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone"));
    await act(async () => { fleet.page().click(B); });
    const notSent = failed(lastRequest(fleet.runtime).requestId, "Ship B", "t-b");
    const now = (from: FleetViews, deliveries: Delivery[]) => listed(from, (row) => { row.deliveries = deliveries; });
    const before = end === "failed before the user left and still listed" || end === "failed before the user left and dropped from the deck's list";
    await fleet.listing(now(views, before ? [queued, notSent] : [queued]));
    if (before || end === "refused by the deck") expectStage(fleet.page(), B, "B", "not-sent", /Not sent/);
    fleet.leave();
    if (end === "failed while the user was away and dropped from the deck's list") {
      await fleet.listing(now(views, [queued, notSent]));
      await fleet.listing(now(views, [queued]));
    }
    await fleet.listing(now(nextPage(views, NEXT), end === "failed before the user left and still listed" ? [queued, notSent] : [queued]));
    await fleet.back("#a");
    expect(fleet.page().element("#news"), "the new page is shown").toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), "#a", "A", "waiting", /Waiting/);
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "the button sends again").toHaveBeenCalledTimes(3);
    expect(lastRequest(fleet.runtime)).toMatchObject({ text: "Ship B", revision: 8 });
  });

  /// Scenario: press a page button that the deck queues; the dispatcher then sends a new page while the press still waits, with the user on Fleet, on Table or with the Dashboard closed. The button still shows the hourglass on the new page, and pressing it again sends nothing and says the first press is still waiting.
  it.each(WHERE)("desktop/fleet-view/049: a waiting press keeps its mark and its hold on a new page that arrives %s", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const queued = listed(views, (row) => { row.deliveries = [waiting(lastRequest(fleet.runtime).requestId, "Ship B", "t-b")]; });
    await fleet.listing(queued);
    fleet.leave();
    await fleet.listing(nextPage(queued, NEXT));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), B, "B", "waiting", /Waiting: the agent is busy/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "the first press may still reach the dispatcher").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/still waiting/i);
  });

  /// Scenario: press a page button that the deck queues; the dispatcher sends a new page, and only a later listing shows the press failed, with the user on Fleet, on Table or with the Dashboard closed. The button reads Not sent on that new page, since the press ended after the page arrived, and the page after it clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: a press that fails after a new page arrived reads Not sent on that page until the next (%s)", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; });
    await fleet.listing(queued);
    fleet.leave();
    const next = nextPage(queued, NEXT);
    await fleet.listing(next);
    const ended = listed(next, (row) => { row.deliveries = [failed(requestId, "Ship B", "t-b")]; });
    await fleet.listing(ended);
    await fleet.listing(listed(ended, () => undefined));
    await fleet.back();
    expectStage(fleet.page(), B, "B", "not-sent", /Not sent: the text was left in its input box/, /Not sent/);
    await fleet.listing(nextPage(ended, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press two page buttons that the deck queues; one listing then brings a new page and both presses failed because of it, with the user on Fleet, on Table or with the Dashboard closed. Both buttons read Not sent on that page with the reason, also once the deck's list drops them; pressing one again sends, and the page after that clears the other's mark.
  it.each(WHERE)("desktop/fleet-view/049: a press that fails in the same listing as the new page reads Not sent on that page until the next (%s)", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click("#a"); });
    const first = lastRequest(fleet.runtime).requestId;
    await act(async () => { fleet.page().click(B); });
    const second = lastRequest(fleet.runtime).requestId;
    await fleet.listing(listed(views, (row) => { row.deliveries = [waiting(first, "Ship A", "t-a"), waiting(second, "Ship B", "t-b")]; }));
    fleet.leave();
    /* As the daemon lists a typed press it failed because the view changed: still at the revision it was pressed in. */
    const replaced = (requestId: string, text: string, messageId: string) => pagePress(requestId, text, { state: "not_delivered", typedState: "failed", failReason: "view_replaced", detail: "view_replaced", messageId });
    const next = listed(nextPage(views, NEXT), (row) => { row.deliveries = [replaced(first, "Ship A", "t-a"), replaced(second, "Ship B", "t-b")]; });
    await fleet.listing(next);
    if (how !== "with Fleet open") await fleet.back();
    expect(fleet.page().element("#news"), "the new page is shown").toHaveTextContent("Build 42 is ready");
    const why = /Not sent: the agent sent a newer view first\. Press again in the new view/;
    expectStage(fleet.page(), "#a", "A", "not-sent", why, /Not sent/);
    expectStage(fleet.page(), B, "B", "not-sent", why, /Not sent/);
    const dropped = listed(next, (row) => { row.deliveries = []; });
    await fleet.listing(dropped);
    expectStage(fleet.page(), "#a", "A", "not-sent", why, /Not sent/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "a press that was not sent does not hold its button").toHaveBeenCalledTimes(3);
    expect(lastRequest(fleet.runtime)).toMatchObject({ text: "Ship B", revision: 8 });
    await fleet.listing(nextPage(dropped, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), "#a");
  });

  /**
   * A button the deck refused, for the reason `why`: Not sent, with that reason in its own description, which names a line
   * under the page only while the dock draws one that says it (PR #2918 review).
   */
  function expectRefused(page: ReturnType<typeof livePage>, selector: string, own: string, why: string) {
    const drawn = (dispatcher().textContent ?? "").includes(why);
    if (!drawn) expect(page.element(selector), "the description names a line under the page that is not drawn").not.toHaveAccessibleDescription(/line under the page/i);
    expectStage(page, selector, own, "not-sent", escaped(why), /Not sent/);
  }

  /// Scenario: press a page button whose answer is slow; the dispatcher sends a new page first, and only then does the deck refuse the press, with the user on Fleet, on Table or with the Dashboard closed. The button reads Not sent on that new page with the deck's reason in its description, also after another listing of it, and the page after that clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: a press refused after a new page arrived reads Not sent on that page until the next (%s)", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    const send = deferredSend(fleet.runtime);
    await act(async () => { fleet.page().click(B); });
    fleet.leave();
    const next = nextPage(views, NEXT);
    await fleet.listing(next);
    await send.refuse(new Error("the agent's terminal is gone"));
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectRefused(fleet.page(), B, "B", "the agent's terminal is gone");
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press two page buttons that the deck refuses for different reasons. Each reads Not sent with its own reason in its description, also while the one line under the page is about the other press.
  it("desktop/fleet-view/049: two refused presses each carry their own reason, whichever the line under the page names", async () => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone")).mockRejectedValueOnce(new Error("the deck was too busy to take this within 5s"));
    await act(async () => { page.click("#a"); });
    expectRefused(page, "#a", "A", "the agent's terminal is gone");
    await act(async () => { page.click(B); });
    expectRefused(page, B, "B", "the deck was too busy to take this within 5s");
    expectRefused(page, "#a", "A", "the agent's terminal is gone");
  });

  /// Scenario: press a page button that the deck refuses. The button's description, the dock's hover preview and the line under the page all give the deck's own sentence, without the "daemon returned error:" the client library puts in front of it.
  it("desktop/fleet-view/049: a refusal reads as the deck's own sentence, without daemon returned error", async () => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("daemon returned error: the agent's terminal is gone; nothing was sent"));
    await act(async () => { page.click(B); });
    expect(await hover(page, B)).toHaveTextContent("Not sent: the agent's terminal is gone; nothing was sent");
    expectStage(page, B, "B", "not-sent", /Not sent: the agent's terminal is gone; nothing was sent/, /Not sent/);
    expect(dispatcher()).toHaveTextContent("Not sent: the agent's terminal is gone; nothing was sent");
    expect(document.body).not.toHaveTextContent(/daemon returned error/);
    expect(page.doc.body).not.toHaveTextContent(/daemon returned error/);
  });

  /// Scenario: press a page button whose prompt starts with "#", which the deck refuses (issue #3007). The button itself says why it was not sent, without a hover, and what to do about it is under the page in full.
  it("desktop/fleet-view/049: a refused press writes why on the button, not a bare Not sent", async () => {
    const { runtime } = draw(pageViews('<section id="s"><button id="a" data-fleet-prompt="#2997: option A">A</button></section>')); // theme-invariant: an issue number in prompt text, not a colour.
    const page = livePage(frame());
    const why = "this button's prompt starts with `#`, which the agent's input box runs as a command";
    runtime.sendFleetControl.mockRejectedValueOnce(Object.assign(new Error(`daemon returned error: ${why}; ask the agent to start that prompt with a word; nothing was sent`), { code: "text_invalid" }));
    await act(async () => { page.click("#a"); });
    expect(page.element("#a").querySelector("[data-deck=stage]")?.textContent).toBe(`Not sent: ${why}`);
    expect(dispatcher()).toHaveTextContent(`Not sent: ${why}; ask the agent to start that prompt with a word`);
  });

  /// Scenario: press a page button; the deck lists the press as not delivered, with a reason. The button says that reason, not a bare Not sent. A reason too long for a button is cut on it and whole in its description.
  it.each([["a short reason", "the agent closed before delivery"], ["a long reason", `the agent ${"kept on refusing it and ".repeat(12)}closed`]])("desktop/fleet-view/049: a press listed as not delivered writes %s on the button", async (_name, detail) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    await update(listed(views, (row) => { row.deliveries = [pagePress(lastRequest(runtime).requestId, "Ship B", { state: "not_delivered", detail })]; }));
    const label = page.element(B).querySelector("[data-deck=stage]")?.textContent ?? "";
    expect(label.startsWith("Not sent: the agent ")).toBe(true);
    expect(label.length).toBeLessThanOrEqual(121);
    if (detail.length < 100) expect(label).toBe(`Not sent: ${detail}`);
    expect(page.element(B)).toHaveAccessibleDescription(new RegExp(`Not sent: ${detail}`));
  });

  /// Scenario: a page has several earlier presses that were not sent when the deck refuses a new one. The new refusal is the last line of the receipts, which open at their foot, so it is the one in view.
  it("desktop/fleet-view/049: a refusal is drawn below the earlier outcomes, where the receipts open", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].deliveries = Array.from({ length: 6 }, (_, n) => pagePress(`old-${n}`, `Earlier ${n}`, { state: "not_delivered", typedState: "failed", failReason: "left_in_input" }));
    const { runtime } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone"));
    await act(async () => { page.click(B); });
    const progress = within(dispatcher()).getByTestId("fleet-view-page-progress-page");
    expect(progress.children.length).toBeGreaterThan(6);
    expect(progress.lastElementChild).toHaveTextContent("Not sent: the agent's terminal is gone");
  });

  /*
   * PR #2918 review: the deck refuses a press made in a view it has already replaced, and that refusal can reach the
   * desktop before the listing with the new view does. The refusal says so by its code (`CODE_STALE_VIEW`, "stale_view",
   * in `src/typed_delivery.rs`), an optional `code` on the error the bridge rejects with, never by its sentence's wording.
   */
  const STALE_WHY = "the view this control was pressed in (revision 7) is no longer shown";
  const STALE_SENTENCE = `daemon returned error: ${STALE_WHY}: the agent in pane ${PANE} composed another view or was restarted (it is at revision 8); nothing was sent`;

  /// Scenario: the dispatcher has sent page 8 but the desktop still shows page 7 when the user presses a button; the deck refuses the press as made in a replaced view, page 7 is listed twice more, and then page 8 arrives, with the user on Fleet, on Table or with the Dashboard closed. Page 8 shows Not sent on the button with the deck's reason, also when listed again, and page 9 clears it.
  it.each(WHERE)("desktop/fleet-view/049: a press refused because its page was already replaced reads Not sent on the page that replaced it (%s)", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    const send = deferredSend(fleet.runtime);
    await act(async () => { fleet.page().click(B); });
    fleet.leave();
    await send.refuse(Object.assign(new Error(STALE_SENTENCE), { code: "stale_view" }));
    await fleet.listing(listed(views, () => undefined));
    await fleet.listing(listed(views, () => undefined));
    if (how === "with Fleet open") expect(fleet.page().element(B), "the page it was pressed on says it was not sent").toHaveAttribute("data-fleet-stage", "not-sent");
    const next = nextPage(views, NEXT);
    await fleet.listing(next);
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectRefused(fleet.page(), B, "B", STALE_WHY);
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: the deck refuses a page press with the sentence it uses for a replaced view, but with another refusal's code or with none, as an older deck does. The button reads Not sent on the page shown, and the next page clears the mark: only the code says the page was replaced.
  it.each([["another code", "control_invalid"], ["no code", undefined]] as const)("desktop/fleet-view/049: a refusal with %s loses its Not sent mark to the next page, whatever its sentence says", async (_name, code) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(Object.assign(new Error(STALE_SENTENCE), code === undefined ? {} : { code }));
    await act(async () => { page.click(B); });
    expect(page.element(B)).toHaveAttribute("data-fleet-stage", "not-sent");
    await update(nextPage(views, NEXT));
    expect(page.element("#news")).toHaveTextContent("Build 42 is ready");
    expectUnmarked(page, B);
  });

  /// Scenario: press a page button; the press fails, listed so or refused, while the deck lists the dispatcher with no view this desktop can draw, with the user on Fleet, on Table or with the Dashboard closed. The next page that is shown carries Not sent with the reason, and the page after it clears the mark.
  it.each(WHERE.flatMap((how) => (["listed as failed", "refused"] as const).map((end) => [end, how] as const)))("desktop/fleet-view/049: a press %s while there is no view to draw reads Not sent on the next page shown (%s)", async (end, how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    const send = end === "refused" ? deferredSend(fleet.runtime) : undefined;
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const replaced = pagePress(requestId, "Ship B", { state: "not_delivered", typedState: "failed", failReason: "view_replaced", detail: "view_replaced", messageId: "t-b" });
    if (end === "listed as failed") await fleet.listing(listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; }));
    fleet.leave();
    const deliveries = end === "listed as failed" ? [replaced] : [];
    const undrawn = listed(views, (row) => { row.view = null; row.deliveries = deliveries; });
    await fleet.listing(undrawn);
    if (how === "with Fleet open") expect(dispatcher().querySelector("iframe.fleet-page-frame"), "there is no page to draw").toBeNull();
    await send?.refuse(new Error("the agent's terminal is gone"));
    await fleet.listing(listed(undrawn, () => undefined));
    const next = listed(nextPage(views, NEXT), (row) => { row.deliveries = deliveries; });
    await fleet.listing(next);
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    if (end === "refused") expectRefused(fleet.page(), B, "B", "the agent's terminal is gone");
    else expectStage(fleet.page(), B, "B", "not-sent", /Not sent: the agent sent a newer view first/, /Not sent/);
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press a page button of an idle dispatcher; the press is first listed delivered while the deck lists the dispatcher with no view this desktop can draw, with the user on Fleet, on Table or with the Dashboard closed. The next page that is shown carries Delivered, also when listed again, and the page after it clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: a press first listed delivered while there is no view to draw reads Delivered on the next page shown (%s)", async (how) => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    const undrawn = listed(views, (row) => { row.view = null; row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await fleet.listing(undrawn);
    await fleet.listing(listed(undrawn, () => undefined));
    const next = listed(nextPage(views, NEXT), (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await fleet.listing(next);
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), B, "B", "delivered", /Delivered/);
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press two page buttons; both are first listed delivered, and the dispatcher works and stops, while there is no view to draw. The next page is the dispatcher's answer, so it never says the press it worked on finished without an update; the other press reads Delivered there until the page after.
  it.each(WHERE)("desktop/fleet-view/049: a press worked on while there is no view to draw is answered by the next page shown (%s)", async (how) => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click("#a"); });
    const first = lastRequest(fleet.runtime).requestId;
    await act(async () => { fleet.page().click(B); });
    const second = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    const deliveries = [delivered(first, "Ship A", "t-a"), delivered(second, "Ship B", "t-b")];
    const at = (status: string) => listed(views, (row) => { row.view = null; row.status = status; row.deliveries = deliveries; });
    await fleet.listing(at("idle"));
    await fleet.listing(at("working"));
    await fleet.listing(at("idle"));
    const next = listed(nextPage(views, NEXT), (row) => { row.status = "idle"; row.deliveries = deliveries; });
    await fleet.listing(next);
    await fleet.back("#a");
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), "#a", "A", "delivered", /Delivered/);
    expectUnmarked(fleet.page(), B);
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), "#a");
  });

  /*
   * PR #2918 review: Check again is only a lookup, and a new page can arrive before the deck answers it. The press is then
   * no longer one of the page shown, but it is still the user's only word on whether the text was sent.
   */
  /** Button B pressed with its answer lost, then Check again pressed, the user gone and a new page listed; `lookup` settles the deck's answer to that check. */
  async function checkedAcrossAPage(views: FleetViews, how: (typeof WHERE)[number]) {
    const fleet = leavable(views, how);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true));
    await act(async () => { fleet.page().click(B); });
    expectStage(fleet.page(), B, "B", "not-confirmed", /Not confirmed/);
    type Status = Awaited<ReturnType<typeof fleet.runtime.typedPressStatus>>;
    let answer: ((value: Status) => void) | undefined;
    let fail: ((error: Error) => void) | undefined;
    fleet.runtime.typedPressStatus.mockImplementationOnce(() => new Promise<Status>((resolve, reject) => { answer = resolve; fail = reject; }));
    const block = within(dock()).getByTestId("fleet-view-uncertain-page");
    await act(async () => { fireEvent.click(within(block).getByRole("button", { name: /^Check again/ })); });
    expect(fleet.runtime.typedPressStatus).toHaveBeenCalledTimes(1);
    const requestId = lastRequest(fleet.runtime).requestId;
    fleet.leave();
    const next = nextPage(views, NEXT);
    await fleet.listing(next);
    return { fleet, next, requestId, lookup: async (status: Status | Error) => { await act(async () => { if (status instanceof Error) fail!(status); else answer!(status); }); } };
  }
  const CANNOT_SAY = [
    ["the deck no longer knows the press", { outcome: "unknown" }],
    ["the deck restarted", { outcome: "restarted" }],
    ["the deck cannot be asked", { outcome: "unsupported" }],
    ["the lookup failed", new Error("the deck did not answer within 15s")],
  ] as const;

  /// Scenario: press a page button and lose the deck's answer, press Check again, and have a new page arrive before the deck answers the check, with the user on Fleet, on Table or with the Dashboard closed; the deck then cannot say, or the check fails. The button still reads Not confirmed on the new page and sends nothing when pressed again, and "I checked, clear this" is offered, after which it sends again.
  it.each(WHERE.flatMap((how) => CANNOT_SAY.map(([name, status]) => [name, how, status] as const)))("desktop/fleet-view/049: Check again answered after a new page arrived leaves the press Not confirmed when %s (%s)", async (_name, how, status) => {
    const { fleet, next, lookup } = await checkedAcrossAPage(pageViews(PAGE), how);
    await lookup(status);
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), B, "B", "not-confirmed", /Not confirmed/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "nobody said the first press was not sent, so nothing more is sent").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/Nothing was sent/);
    await act(async () => { fireEvent.click(within(screen.getByTestId("fleet-view-page-forgotten-page")).getByRole("button", { name: /I checked, clear this/i })); });
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "once cleared, the button sends again").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button and lose the deck's answer, press Check again, and have a new page arrive before the deck answers that it refused the press, with the user on Fleet, on Table or with the Dashboard closed. The button reads Not sent on the new page with the deck's reason, and the page after clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: Check again answered as refused after a new page arrived reads Not sent on that page until the next (%s)", async (how) => {
    const { fleet, next, lookup } = await checkedAcrossAPage(pageViews(PAGE), how);
    await lookup({ outcome: "refused", message: "the agent's terminal is gone" });
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expectRefused(fleet.page(), B, "B", "the agent's terminal is gone");
    expect(screen.queryByTestId("fleet-view-page-forgotten-page"), "a refused press is not one the user has to check").toBeNull();
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press a page button of an idle dispatcher and lose the deck's answer, press Check again, and have a new page arrive before the deck answers that it took the press, with the user on Fleet, on Table or with the Dashboard closed. Once the deck lists the press delivered the button reads Delivered on the new page, and the page after clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: Check again answered as taken after a new page arrived follows the delivered press (%s)", async (how) => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { fleet, next, requestId, lookup } = await checkedAcrossAPage(views, how);
    await lookup({ outcome: "accepted" });
    const taken = listed(next, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await fleet.listing(taken);
    await fleet.back();
    expectStage(fleet.page(), B, "B", "delivered", /Delivered/);
    expect(screen.queryByTestId("fleet-view-page-forgotten-page")).toBeNull();
    await fleet.listing(nextPage(taken, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press a page button and lose the deck's answer; the dispatcher then sends a new page with the user on Fleet, on Table or with the Dashboard closed. The button still reads Not confirmed on the new page and sends nothing when pressed again, and "I checked, clear this" is offered, after which it sends again.
  it.each(WHERE)("desktop/fleet-view/049: a press whose answer was lost stays held on a new page that arrives %s", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)"));
    await act(async () => { fleet.page().click(B); });
    expectStage(fleet.page(), B, "B", "not-confirmed", /Not confirmed/);
    fleet.leave();
    await fleet.listing(nextPage(views, NEXT));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), B, "B", "not-confirmed", /Not confirmed/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "nothing can say whether it reached the dispatcher, so nothing more is sent").toHaveBeenCalledTimes(1);
    await act(async () => { fireEvent.click(within(screen.getByTestId("fleet-view-page-forgotten-page")).getByRole("button", { name: /I checked, clear this/i })); });
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "once cleared, the button sends again").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button and lose the deck's answer; Check again answers that the deck refused the press because its view was already replaced, and only then is the replacing page listed, with the user on Fleet, on Table or with the Dashboard closed. That page shows Not sent on the button with the deck's reason, also when listed again, and the page after it clears the mark.
  it.each(WHERE)("desktop/fleet-view/049: Check again answered as refused because the page was already replaced reads Not sent on the page that replaced it (%s)", async (how) => {
    const { fleet, views } = await checkedOnItsPage("stale_view", how);
    const next = nextPage(views, NEXT);
    await fleet.listing(next);
    await fleet.listing(listed(next, () => undefined));
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectRefused(fleet.page(), B, "B", STALE_WHY);
    expect(screen.queryByTestId("fleet-view-page-forgotten-page"), "a refused press is not one the user has to check").toBeNull();
    await fleet.listing(nextPage(next, PAGE + '<p id="news">Build 43 is ready</p>'));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 43 is ready");
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: press a page button and lose the deck's answer; Check again answers that the deck refused the press, with another code or with none, and then a new page arrives. The new page clears the mark, whatever the refusal's sentence says, and the button sends again.
  it.each([["another code", "control_invalid"], ["no code", undefined]] as const)("desktop/fleet-view/049: Check again answered as refused with %s loses its Not sent mark to the next page", async (_name, code) => {
    const { fleet, views } = await checkedOnItsPage(code, "with Fleet open");
    await fleet.listing(nextPage(views, NEXT));
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /** Button B pressed with its answer lost, then Check again answered as refused, with `code` beside the sentence for a replaced view, while the page it was pressed on is still the one listed; the user is then gone. */
  async function checkedOnItsPage(code: string | undefined, how: (typeof WHERE)[number]) {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click(B); });
    /* The optional `code` of the deck's answer to Check again (`TypedPressStatus.code`), as a refused press's error carries it. */
    const refusal = { outcome: "refused" as const, message: STALE_WHY, ...(code !== undefined ? { code } : {}) };
    fleet.runtime.typedPressStatus.mockResolvedValueOnce(refusal);
    const block = within(dock()).getByTestId("fleet-view-uncertain-page");
    await act(async () => { fireEvent.click(within(block).getByRole("button", { name: /^Check again/ })); });
    expectStage(fleet.page(), B, "B", "not-sent", escaped(STALE_WHY), /Not sent/);
    fleet.leave();
    await fleet.listing(listed(views, () => undefined));
    return { fleet, views };
  }

  const ANSWER_LOST = "the deck took the press but its answer was not read (connection reset)";

  /*
   * PR #2918 review (the reviewer's F1, the auditor's finding 1): a press made before its dispatcher stopped (the deck
   * or the dispatcher restarted, or the dispatcher was closed) may have arrived, and the page a new dispatcher sends has
   * a fresh button that sends. Every press that was not settled then becomes the warning a waiting one gets
   * (`FleetLostPress`). It warns and does not hold the new button, the orchestrator's decision of 2026-12-19.
   */
  const GONE = [["daemon", "another daemon process lists the dispatcher"], ["dispatcher", "another agent runs in the dispatcher's pane"], ["pane", "the dispatcher is back in another pane of another daemon process"], ["closed", "the same daemon process no longer lists the dispatcher"]] as const;
  /** The two ways another dispatcher is listed in the same pane. */
  const REPLACED = GONE.slice(0, 2);
  /** Those, and the dispatcher closed. */
  const STOPPED = GONE.filter(([gone]) => gone !== "pane");
  type Gone = (typeof GONE)[number][0];
  /** The pane id of an agent the deck brings back after its restart: never the one it had (`restored_pane_id` in `src/agent_restore.rs`). */
  const BACK_IN = "restored-fleet-dispatcher-a1b2c3";

  /** `views` as the bridge lists them: from one daemon process, named on the listing and on each row. */
  function ofProcess(views: FleetViews, incarnation: string): FleetViews {
    const next = structuredClone(views);
    Object.assign(next, { incarnation });
    for (const row of next.dispatchers) Object.assign(row, { incarnation });
    return next;
  }

  /** The first listing once the deck restarted, or another agent took the dispatcher's pane: `html` as its first page, and no delivery; or, with the dispatcher closed, no dispatcher. */
  function afterRestart(gone: Gone, html = PAGE): FleetViews {
    const next = ofProcess(pageViews(html), gone === "dispatcher" || gone === "closed" ? "daemon-1" : "daemon-2");
    const row = next.dispatchers[0];
    row.view!.viewId = `${VIEW_ID}-after`;
    row.view!.revision = 1;
    if (gone === "dispatcher") row.agentId = "fleet-dispatcher-2";
    if (gone === "pane") row.dispatcherPaneId = BACK_IN;
    if (gone === "closed") next.dispatchers = [];
    return next;
  }

  /** The restart warnings drawn, under their dispatcher or, for a pane no longer listed, above the deck's views. */
  const warnings = () => screen.queryAllByTestId("fleet-view-restart-lost-entry");

  /**
   * What a press's restart warning says. It has to be true whether the deck restarted, the dispatcher did, or it was
   * closed: in each the dispatcher stopped. And whether the press was last seen waiting, being typed or not at all, and
   * whether the agent now shown kept the conversation (then it may get the text twice) or is another one (then it did
   * not get the first press): no listing says which.
   */
  const RESTART_WORDS = "Not confirmed: the agent stopped before this press was confirmed, so it may or may not have got it. Check what it did before you press again; if it came back with its conversation, it may then get this twice:";

  /** Exactly one restart warning, for the press (or the message, with `words`) of `text`. */
  function expectRestartWarning(text: string, words = RESTART_WORDS) {
    expect(warnings(), "the press that may have arrived gives one warning").toHaveLength(1);
    const [entry] = warnings();
    expect(entry).toHaveTextContent(words);
    expect(entry, "the warning names what was sent").toHaveTextContent(text);
    expect(entry.outerHTML, "nor do its buttons claim what the app did not see").not.toMatch(/last seen waiting|deck restarted/);
    expect(entry).not.toHaveTextContent(/Not sent/);
    return entry;
  }

  /** The user sees the missing pane's warning on the Dashboard, with no possible resend target. */
  function expectDashboardWarning(text: string) {
    expect(screen.getByRole("table")).toBeVisible();
    const notices = screen.queryAllByRole("status").filter((notice) => notice.textContent?.includes(text));
    expect(notices, "the Dashboard shows the missing pane's exact press once").toHaveLength(1);
    expect(notices[0]).toHaveTextContent(/not confirmed|may or may not|may have/i);
    expect(within(notices[0]).queryByRole("button", { name: /^Press again/ })).toBeNull();
    return notices[0];
  }

  const UNSETTLED_AT_RESTART = [
    "whose answer was lost",
    "still being sent, its answer lost afterwards",
    "still being sent",
    "the deck took but did not list yet",
    "last listed as waiting",
    "last listed as being typed",
    "last listed as not confirmed",
    "the deck stopped listing while it waited",
  ] as const;

  /** Button B pressed in `fleet` and left as `state` says when the restart comes; `after` is what happens to it once the restart is listed. */
  async function pressedBeforeRestart(fleet: ReturnType<typeof leavable>, views: FleetViews, state: (typeof UNSETTLED_AT_RESTART)[number]) {
    const inFlight = state.startsWith("still being sent") ? deferredSend(fleet.runtime) : undefined;
    if (state === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const now = (deliveries: Delivery[]) => fleet.listing(listed(views, (row) => { row.deliveries = deliveries; }));
    if (state === "last listed as waiting" || state === "the deck stopped listing while it waited") await now([waiting(requestId, "Ship B", "t-b")]);
    if (state === "the deck stopped listing while it waited") await now([]);
    if (state === "last listed as being typed") await now([pagePress(requestId, "Ship B", { state: "queued", typedState: "typing", messageId: "t-b" })]);
    if (state === "last listed as not confirmed") await now([pagePress(requestId, "Ship B", { state: "uncertain", typedState: "unconfirmed", messageId: "t-b" })]);
    return async () => { if (state === "still being sent, its answer lost afterwards") await inFlight!.refuse(new FleetControlUnanswered(ANSWER_LOST, true)); };
  }

  /// Scenario: press a page button that is not settled when the deck or agent restarts, with Brief open, on Terminal or with the Dashboard closed; the successor sends a page with the same button. The same pane's Brief keeps its warning and its new button sends; if the agent moved to another pane, that Brief shows no warning and the missing original pane's warning is on the Dashboard.
  it.each(WHERE.flatMap((how) => GONE.filter(([gone]) => gone !== "closed").flatMap(([gone, name]) => (gone === "pane" ? UNSETTLED_AT_RESTART.slice(0, 1) : UNSETTLED_AT_RESTART).map((state) => [state, name, how, gone] as const))))("desktop/fleet-view/049: a press %s when %s gives one restart warning (%s)", async (state, _name, how, gone) => {
    const views = ofProcess(pageViews(PAGE), "daemon-1");
    const fleet = leavable(views, how);
    const finish = await pressedBeforeRestart(fleet, views, state);
    fleet.leave();
    const after = afterRestart(gone);
    await fleet.listing(after);
    await finish();
    await fleet.listing(listed(after, () => undefined));
    await fleet.back(null);
    if (gone === "pane") expect(warnings(), "another pane's Brief cannot inherit the warning").toHaveLength(0);
    else expectRestartWarning("Ship B");
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "the warning does not hold the new dispatcher's button").toHaveBeenCalledTimes(2);
    if (gone === "pane") { fleet.dashboard(); expectDashboardWarning("Ship B"); }
  });

  const SETTLED_AT_RESTART = ["listed as delivered", "delivered and dropped from the deck's list", "listed as failed", "cancelled", "refused by the deck", "the user cleared"] as const;

  /// Scenario: press a page button whose press is settled (delivered, also once the deck's list drops it, failed, cancelled or refused), or whose lost answer the user cleared, and then the deck restarts, another agent takes the dispatcher's pane or the dispatcher is closed. No restart warning is shown, and a new dispatcher's button sends.
  it.each(STOPPED.flatMap(([gone, name]) => SETTLED_AT_RESTART.map((state) => [state, name, gone] as const)))("desktop/fleet-view/049: a press %s gives no restart warning when %s", async (state, _name, gone) => {
    const views = ofProcess(pageViews(PAGE), "daemon-1");
    const fleet = leavable(views, "with Fleet open");
    if (state === "refused by the deck") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone"));
    if (state === "the user cleared") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST));
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const now = (deliveries: Delivery[]) => fleet.listing(listed(views, (row) => { row.deliveries = deliveries; }));
    if (state === "listed as failed") await now([failed(requestId, "Ship B", "t-b")]);
    if (state === "cancelled") await now([pagePress(requestId, "Ship B", { state: "not_delivered", typedState: "cancelled", messageId: "t-b" })]);
    if (state === "listed as delivered" || state === "delivered and dropped from the deck's list") await now([delivered(requestId, "Ship B", "t-b")]);
    if (state === "delivered and dropped from the deck's list") await now([]);
    if (state === "the user cleared") await act(async () => { fireEvent.click(within(dock()).getByRole("button", { name: /I checked, clear this/i })); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    await fleet.listing(listed(after, () => undefined));
    if (gone !== "closed") await fleet.back(null);
    expect(warnings(), "nothing about this press is left to check").toHaveLength(0);
    if (gone === "closed") return;
    expectUnmarked(fleet.page(), B);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button, and the deck restarts, another agent takes the dispatcher's pane or the dispatcher is closed before the deck answers; the deck's answer that it refused the press comes only then. Nothing was sent, so no restart warning is left.
  it.each(STOPPED.map(([gone, name]) => [name, gone] as const))("desktop/fleet-view/049: a press refused only after %s leaves no restart warning", async (_name, gone) => {
    const fleet = leavable(ofProcess(pageViews(PAGE), "daemon-1"), "with Fleet open");
    const send = deferredSend(fleet.runtime);
    await act(async () => { fleet.page().click(B); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    await send.refuse(new Error("the agent's terminal is gone"));
    await fleet.listing(listed(after, () => undefined));
    expect(warnings(), "the deck said nothing was sent").toHaveLength(0);
  });

  /// Scenario: press a page button, and the deck restarts, another agent takes its pane or the pane closes before the deck answers. The user dismisses the warning in that same pane's Brief or, for a missing pane, on the Dashboard; losing the answer later and another listing do not bring it back.
  it.each(STOPPED.map(([gone, name]) => [name, gone] as const))("desktop/fleet-view/049: a dismissed restart warning stays gone when the press's answer is lost after %s", async (_name, gone) => {
    const fleet = leavable(ofProcess(pageViews(PAGE), "daemon-1"), "with Fleet open");
    const send = deferredSend(fleet.runtime);
    await act(async () => { fleet.page().click(B); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    if (gone === "closed") fleet.dashboard();
    const entry = gone === "closed" ? expectDashboardWarning("Ship B") : expectRestartWarning("Ship B");
    await act(async () => { fireEvent.click(within(entry).getByRole("button", { name: "Dismiss" })); });
    expect(warnings()).toHaveLength(0);
    await send.refuse(new FleetControlUnanswered(ANSWER_LOST, true));
    await fleet.listing(listed(after, () => undefined));
    expect(warnings(), "the user cleared this press").toHaveLength(0);
  });

  /// Scenario: press two page buttons whose answers are both lost, and then the deck restarts or another agent takes the dispatcher's pane. Each press has a warning of its own; Press again on the first one sends its text once more, to the dispatcher now shown, and leaves only the second's warning.
  it.each(REPLACED.map(([gone, name]) => [name, gone] as const))("desktop/fleet-view/049: two unconfirmed presses give two restart warnings when %s, and Press again settles its own", async (_name, gone) => {
    const fleet = leavable(ofProcess(pageViews(PAGE), "daemon-1"), "with Fleet open");
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true)).mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click("#a"); });
    await act(async () => { fleet.page().click(B); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    await fleet.back(null);
    expect(warnings()).toHaveLength(2);
    const first = warnings().find((entry) => (entry.textContent ?? "").includes("Ship A"))!;
    await act(async () => { fireEvent.click(within(first).getByRole("button", { name: "Press again: Ship A" })); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(3);
    expect(lastRequest(fleet.runtime)).toMatchObject({ text: "Ship A", viewId: after.dispatchers[0].view!.viewId, revision: 1 });
    expectRestartWarning("Ship B");
  });

  /// Scenario: press a structured view's button and lose the deck's answer, then the deck restarts, another agent takes its pane or the pane closes. Its same-pane Brief shows the warning; a missing pane's warning is on the Dashboard, as for a page button.
  it.each(STOPPED.map(([gone, name]) => [name, gone] as const))("desktop/fleet-view/049: a structured button's unconfirmed press gives one restart warning when %s", async (_name, gone) => {
    const { runtime, update } = draw(ofProcess(fleetViews(), "daemon-1"));
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: new RegExp(escaped(CONTROL_TEXT).source) })); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    const after = afterRestart(gone);
    for (const row of after.dispatchers) row.view!.messages = fleetViews().dispatchers[0].view!.messages;
    await update(after);
    if (gone === "closed") { fireEvent.click(screen.getByRole("button", { name: "Dashboard" })); expectDashboardWarning(CONTROL_TEXT); }
    else expectRestartWarning(CONTROL_TEXT);
  });

  /// Scenario: the words of a press's and of a message's restart warning, which every such warning draws.
  it("desktop/fleet-view/049: a restart warning says only what is true of a restart and of a closed dispatcher", () => {
    expect(fleetRestartLostWords()).toBe(RESTART_WORDS);
  });

  /// Scenario: an unsettled page press loses its agent's pane, with Brief open, on Terminal or with the Dashboard closed. The Dashboard shows its exact text once with dismissal and no Press again, also after another listing, and dismissal sends nothing.
  it.each(WHERE.flatMap((how) => (how === "with Fleet open" ? UNSETTLED_AT_RESTART : UNSETTLED_AT_RESTART.slice(0, 5)).map((state) => [state, how] as const)))("desktop/fleet-view/049: a press %s when its pane is closed gives one Dashboard warning (%s, F5)", async (state, how) => {
    const views = ofProcess(pageViews(PAGE), "daemon-1");
    const fleet = leavable(views, how);
    const finish = await pressedBeforeRestart(fleet, views, state);
    fleet.leave();
    const after = afterRestart("closed");
    await fleet.listing(after);
    await finish();
    await fleet.listing(listed({ ...after, dispatchers: [] }, () => undefined));
    fleet.dashboard();
    const entry = expectDashboardWarning("Ship B");
    await act(async () => { fireEvent.click(within(entry).getByRole("button", { name: "Dismiss" })); });
    expect(warnings()).toHaveLength(0);
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  const NO_LISTING = {
    "failed": (views: FleetViews) => Object.assign(structuredClone(views), { stale: "the deck did not answer within 15s" }),
    "is missing because the deck cannot be reached": () => undefined,
  } as const;

  /// Scenario: press a page button and lose the deck's answer; then the deck's listing fails, so the last one stays with a note that it may be out of date, or the app has no listing because the deck cannot be reached, and later the same deck lists the same dispatcher again, with the user on Fleet, on Table or with the Dashboard closed. No restart warning is shown at any point, and the button still reads Not confirmed and sends nothing.
  it.each(WHERE.flatMap((how) => (Object.keys(NO_LISTING) as (keyof typeof NO_LISTING)[]).map((why) => [why, how] as const)))("desktop/fleet-view/049: a listing that %s gives no restart warning (%s)", async (why, how) => {
    const views = ofProcess(pageViews(PAGE), "daemon-1");
    const fleet = leavable(views, how);
    await pressedBeforeRestart(fleet, views, "whose answer was lost");
    fleet.leave();
    await fleet.listing(NO_LISTING[why](views));
    expect(warnings(), "the app knows nothing new about the dispatcher").toHaveLength(0);
    await fleet.listing(structuredClone(views));
    await fleet.back();
    expect(warnings()).toHaveLength(0);
    expectStage(fleet.page(), B, "B", "not-confirmed", /Not confirmed/);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "the press is still held on its button").toHaveBeenCalledTimes(1);
  });

  /*
   * The orchestrator's decision of 2026-12-19: Press again on a page press's restart warning acts as a press of the
   * page's button that sends its text, so that button gets the mark and the usual hold, and the press follows the rules
   * of any other from there.
   */
  /** `delivery` as a press made at `revision`. */
  const atRevision = <T extends object>(delivery: T, revision: number): T => Object.assign(delivery, { revision });
  /** A lost press of "Ship B", the restart `gone`, then Press again on its warning, whose own press ends in `state`. */
  async function pressedAgainAfterRestart(gone: Gone, state: "whose answer is lost" | "listed as waiting" | "queued in the dispatcher's inbox") {
    const fleet = leavable(ofProcess(pageViews(PAGE), "daemon-1"), "with Fleet open");
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click(B); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    await fleet.back(null);
    const entry = expectRestartWarning("Ship B");
    if (state === "whose answer is lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fireEvent.click(within(entry).getByRole("button", { name: "Press again: Ship B" })); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(warnings(), "the new press carries on from here").toHaveLength(0);
    const { requestId } = lastRequest(fleet.runtime);
    const now = listed(after, (row) => {
      row.deliveries = state === "whose answer is lost" ? [] : [atRevision(state === "listed as waiting" ? waiting(requestId, "Ship B", "t-b2") : inboxPress(requestId, "Ship B", "queued"), 1)];
    });
    await fleet.listing(now);
    return { fleet, now };
  }

  /// Scenario: press a page button and lose the deck's answer, the deck restarts or another agent takes the dispatcher's pane, and the user presses Press again on the warning; that press's answer is lost too, or the deck lists it as waiting. The page's button shows that press's mark and pressing it sends nothing and says why, while the page's other buttons still send.
  it.each(REPLACED.flatMap(([gone, name]) => ([["whose answer is lost", "not-confirmed"], ["listed as waiting", "waiting"]] as const).map(([state, stage]) => [state, name, gone, stage] as const)))("desktop/fleet-view/049: a Press again %s holds the page's button once %s", async (state, _name, gone, stage) => {
    const { fleet } = await pressedAgainAfterRestart(gone, state);
    expect(fleet.page().element(B), "Press again pressed this button").toHaveAttribute("data-fleet-stage", stage);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl, "that press may still reach the dispatcher").toHaveBeenCalledTimes(2);
    expect(dispatcher()).toHaveTextContent(/Nothing was sent: .*“Ship B”/);
    await act(async () => { fleet.page().click("#a"); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(3);
    expect(lastRequest(fleet.runtime).text).toBe("Ship A");
  });

  /// Scenario: after a restart the user presses Press again on the warning, and that press's answer is lost or it waits in the dispatcher's inbox; the dispatcher's next page gives the button an id, or has no button with that text. The press is still shown in the dock, and the button that now sends its text sends nothing.
  it.each((["whose answer is lost", "queued in the dispatcher's inbox"] as const).flatMap((state) => (["gives the button an id", "has no such button"] as const).map((page) => [state, page] as const)))("desktop/fleet-view/049: a Press again %s stays visible and held when the next page %s", async (state, page) => {
    const { fleet, now } = await pressedAgainAfterRestart("daemon", state);
    await fleet.listing(nextPage(now, page === "has no such button" ? '<button id="a" data-fleet-prompt="Ship A">A</button>' : '<button id="a" data-fleet-prompt="Ship A">A</button><button id="b" data-fleet-prompt="Ship B">B</button>'));
    expect(dispatcher(), "the press is still shown").toHaveTextContent(state === "whose answer is lost" ? /Not confirmed[^“]*“Ship B”/ : /inbox.*Ship B/);
    if (page === "has no such button") return;
    await act(async () => { fleet.page().click("#b"); });
    expect(fleet.runtime.sendFleetControl, "that press may still reach the dispatcher").toHaveBeenCalledTimes(2);
    expect(dispatcher()).toHaveTextContent(/Nothing was sent: .*“Ship B”/);
  });

  /// Scenario: after a restart the user first presses the new page's button, which the deck lists as waiting, and then Press again on the old press's warning. Nothing more is sent, Fleet says the button's press is still waiting, and the warning stays.
  it.each(REPLACED.map(([gone, name]) => [name, gone] as const))("desktop/fleet-view/049: Press again sends nothing while the button's own press waits, once %s", async (_name, gone) => {
    const fleet = leavable(ofProcess(pageViews(PAGE), "daemon-1"), "with Fleet open");
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click(B); });
    const after = afterRestart(gone);
    await fleet.listing(after);
    await fleet.back(null);
    await act(async () => { fleet.page().click(B); });
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    const { requestId } = lastRequest(fleet.runtime);
    await fleet.listing(listed(after, (row) => { row.deliveries = [atRevision(waiting(requestId, "Ship B", "t-b2"), 1)]; }));
    const entry = expectRestartWarning("Ship B");
    await act(async () => { fireEvent.click(within(entry).getByRole("button", { name: "Press again: Ship B" })); });
    expect(fleet.runtime.sendFleetControl, "the same text is already on its way").toHaveBeenCalledTimes(2);
    expect(dispatcher()).toHaveTextContent(/still waiting to reach the agent/);
    expect(warnings(), "a press that was not made settles nothing").toHaveLength(1);
  });

  /*
   * PR #2918 review (the reviewer's F2): a new page can give the pressed button another id, or its `HtmlPage` component
   * another id, and the same-looking button then sends the same text a second time. While a press may still arrive and
   * its own button has left the page, no button of that dispatcher sends its text again, in the words an id-less
   * button's refusal uses. "Its own button" is the one with its id that still sends its text, as a mark reads it.
   */
  const PRESSED = '<button id="b" data-fleet-prompt="Ship B">B</button><button id="c" data-fleet-prompt="Ship C">C</button>';
  const NEWS = '<p id="news">Build 42 is ready</p>';
  /** How the next page renames the pressed button: the page's component id and html, the pressed button before, and the button that then sends its text. */
  const RENAMED = {
    "its id changed": { component: "page", before: PRESSED, pressed: "#b", html: PRESSED.replace('id="b"', 'id="ship-b"') + NEWS, now: "#ship-b" },
    "its page's component id changed": { component: "board", before: PRESSED, pressed: "#b", html: PRESSED + NEWS, now: "#b" },
    "it got an id": { component: "page", before: PRESSED.replace(' id="b"', ""), pressed: "button:nth-of-type(1)", html: PRESSED + NEWS, now: "#b" },
    "it lost its id": { component: "page", before: PRESSED, pressed: "#b", html: PRESSED.replace(' id="b"', "") + NEWS, now: "button:nth-of-type(1)" },
    "its id moved to a button that sends something else": { component: "page", before: PRESSED, pressed: "#b", html: '<button id="b" data-fleet-prompt="Hold B">Hold</button><button id="ship-b" data-fleet-prompt="Ship B">B</button><button id="c" data-fleet-prompt="Ship C">C</button>' + NEWS, now: "#ship-b" },
  } as const;
  type Renamed = keyof typeof RENAMED;
  const MAY_STILL_ARRIVE = {
    "whose answer was lost": "Nothing was sent: the deck's answer to your first press of “Ship B” was lost, so it may have reached the agent. Once you have checked, “I checked, clear this” under the page lets you press it again.",
    "queued in the dispatcher's inbox": "Nothing was sent: your first press of “Ship B” is still waiting to reach the agent.",
    "still being sent": "Nothing was sent: your first press of “Ship B” is still waiting for the deck's answer.",
  } as const;
  type MayArrive = keyof typeof MAY_STILL_ARRIVE;

  /** The next page with `component` as its `HtmlPage` component's id. */
  function renamedPage(views: FleetViews, component: string, html: string): FleetViews {
    const next = nextPage(views, html);
    next.dispatchers[0].view!.messages = messagesWith([{ id: component, component: "HtmlPage", html }]);
    return next;
  }

  /** A button that sends "Ship B" pressed and left in `state`, then the next page as `how` renames it, with the user gone meanwhile or not. */
  async function renamedAfterPress(state: MayArrive, renamed: Renamed, how: (typeof WHERE)[number]) {
    const rename = RENAMED[renamed];
    const views = pageViews(rename.before);
    const fleet = leavable(views, how);
    if (state === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    if (state === "still being sent") deferredSend(fleet.runtime);
    await act(async () => { fleet.page().click(rename.pressed); });
    expect(lastRequest(fleet.runtime).text).toBe("Ship B");
    const requestId = lastRequest(fleet.runtime).requestId;
    const before = listed(views, (row) => { row.deliveries = state === "queued in the dispatcher's inbox" ? [inboxPress(requestId, "Ship B", "queued")] : []; });
    await fleet.listing(before);
    fleet.leave();
    const next = renamedPage(before, rename.component, rename.html);
    await fleet.listing(next);
    await fleet.back(null);
    expect(fleet.page().element("#news"), "the new page is shown").toHaveTextContent("Build 42 is ready");
    return { fleet, next, requestId, now: rename.now };
  }
  const RENAMES = Object.keys(RENAMED) as Renamed[];
  const ARRIVING = Object.keys(MAY_STILL_ARRIVE) as MayArrive[];
  /* Every rename with Fleet open; the two the review measured also while Fleet is not drawn. */
  const RENAME_CASES = [
    ...RENAMES.flatMap((renamed) => ARRIVING.map((state) => [state, renamed, WHERE[0]] as const)),
    ...AWAY.flatMap((how) => RENAMES.slice(0, 2).flatMap((renamed) => ARRIVING.slice(0, 2).map((state) => [state, renamed, how] as const))),
  ];

  /// Scenario: press a page button whose answer is lost, whose press waits in the dispatcher's inbox or is still being sent; the dispatcher's next page gives that button, or the whole page component, another id, with the user on Fleet, on Table or with the Dashboard closed. The button that now sends the same text sends nothing and says why, while a button with another text sends.
  it.each(RENAME_CASES)("desktop/fleet-view/049: a press %s is not sent again by the next page's button when %s (%s)", async (state, renamed, how) => {
    const { fleet, now } = await renamedAfterPress(state, renamed, how);
    await act(async () => { fleet.page().click(now); });
    expect(fleet.runtime.sendFleetControl, "the first press may still reach the dispatcher").toHaveBeenCalledTimes(1);
    expect(dispatcher(), "and the refusal says so, as for a button without an id").toHaveTextContent(MAY_STILL_ARRIVE[state]);
    await act(async () => { fleet.page().click("#c"); });
    expect(fleet.runtime.sendFleetControl, "another text is another press").toHaveBeenCalledTimes(2);
    expect(lastRequest(fleet.runtime).text).toBe("Ship C");
  });

  /// Scenario: press a page button and lose the deck's answer; the dispatcher's next page gives that button, or the whole page component, another id, with the user on Fleet, on Table or with the Dashboard closed. Under the page Fleet still lists the press as not confirmed, once, and "I checked, clear this" lets the button that now sends its text send.
  it.each(RENAME_CASES.filter(([state]) => state === "whose answer was lost").map(([, renamed, how]) => [renamed, how] as const))("desktop/fleet-view/049: a press whose answer was lost keeps its warning when %s, and clearing it releases the new button (%s)", async (renamed, how) => {
    const { fleet, now } = await renamedAfterPress("whose answer was lost", renamed, how);
    expect(dispatcher(), "the warning is still drawn").toHaveTextContent(/Not confirmed: the deck's answer to your press of “Ship B” was lost/);
    const clears = within(dispatcher()).getAllByRole("button", { name: /I checked, clear this/i });
    expect(clears, "one press, one warning").toHaveLength(1);
    await act(async () => { fireEvent.click(clears[0]); });
    expect(dispatcher()).not.toHaveTextContent(/Not confirmed/);
    await act(async () => { fleet.page().click(now); });
    expect(fleet.runtime.sendFleetControl, "once cleared, the button sends").toHaveBeenCalledTimes(2);
    expect(lastRequest(fleet.runtime)).toMatchObject({ text: "Ship B", revision: 8 });
  });

  /// Scenario: press a page button whose press waits in the dispatcher's inbox; the next page gives that button, or the whole page component, another id. Once the deck lists the press as delivered or as not delivered, the button that now sends its text sends.
  it.each(RENAMES.flatMap((renamed) => (["delivered", "not delivered"] as const).map((end) => [end, renamed] as const)))("desktop/fleet-view/049: a press %s refuses nothing on the next page when %s", async (end, renamed) => {
    const { fleet, next, requestId, now } = await renamedAfterPress("queued in the dispatcher's inbox", renamed, "with Fleet open");
    const ended = end === "delivered" ? inboxPress(requestId, "Ship B", "delivered") : pagePress(requestId, "Ship B", { state: "not_delivered", route: "inbox", messageId: "m-b" });
    await fleet.listing(listed(next, (row) => { row.deliveries = [ended]; }));
    await act(async () => { fleet.page().click(now); });
    expect(fleet.runtime.sendFleetControl, "a settled press holds nothing").toHaveBeenCalledTimes(2);
    expect(dispatcher()).not.toHaveTextContent(/Nothing was sent/);
  });

  /// Scenario: press a page button whose answer is lost or whose press waits in the dispatcher's inbox; the next page keeps that button and adds another one, with an id of its own, that sends the same text. The added button sends, and the pressed one still does not.
  it.each(ARRIVING.slice(0, 2))("desktop/fleet-view/049: a press %s holds only its own button while that button is still in the page", async (state) => {
    const views = pageViews(PRESSED);
    const fleet = leavable(views, "with Fleet open");
    if (state === "whose answer was lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await act(async () => { fleet.page().click("#b"); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const before = listed(views, (row) => { row.deliveries = state === "whose answer was lost" ? [] : [inboxPress(requestId, "Ship B", "queued")]; });
    await fleet.listing(renamedPage(before, "page", PRESSED + '<button id="ship-b" data-fleet-prompt="Ship B">B, from the summary</button>'));
    await act(async () => { fleet.page().click("#b"); });
    expect(fleet.runtime.sendFleetControl, "the pressed button is held").toHaveBeenCalledTimes(1);
    await act(async () => { fleet.page().click("#ship-b"); });
    expect(fleet.runtime.sendFleetControl, "its neighbour is a button of its own").toHaveBeenCalledTimes(2);
    expect(lastRequest(fleet.runtime).text).toBe("Ship B");
  });

  /*
   * The orchestrator's decision of 2026-12-19: the same for a button of a structured view (a PromptButton). The store
   * keys a press by its view so that a new view's button never shows an old press's warning (round 14 of the 2026-11-28
   * review), and so dropped a press that may have arrived with the view it was made in. A press that the deck settles
   * with the view change keeps what it did.
   */
  const button = (id: string, text: string) => ({ id, component: "PromptButton", agent: "dispatcher", text });
  const STRUCTURED = [button("b", "Ship B"), button("c", "Ship C")];
  /** The next view with `components`, whatever the one before held. */
  function nextView(views: FleetViews, components: Record<string, unknown>[]): FleetViews {
    const next = nextPage(views, "");
    next.dispatchers[0].view!.messages = messagesWith(components);
    return next;
  }
  const PAGE_OF_B = [{ id: "page", component: "HtmlPage", html: '<button id="b" data-fleet-prompt="Ship B">B</button><button id="c" data-fleet-prompt="Ship C">C</button>' }];
  const NEXT_VIEW = {
    "keeps the button": STRUCTURED,
    "gives the button another id": [button("ship-b", "Ship B"), button("c", "Ship C")],
    "is a page with a button for it": PAGE_OF_B,
  } as const;
  type NextView = keyof typeof NEXT_VIEW;
  /** The user presses the button that sends `text`, in a structured view or in a page; a disabled one does nothing. */
  async function pressText(text: "Ship B" | "Ship C") {
    const pageFrame = document.querySelector<HTMLIFrameElement>("iframe.fleet-page-frame");
    if (pageFrame === null) { await act(async () => { fireEvent.click(within(dispatcher()).getByRole("button", { name: text })); }); return; }
    const page = livePage(pageFrame);
    await act(async () => { page.click(text === "Ship B" ? "#b" : "#c"); });
    page.stop();
  }
  /** Fleet drawn at `views`, with no page to run: `leave` for Table or with the Dashboard closed, `back` on Fleet. */
  function structured(views: FleetViews, how: (typeof WHERE)[number] = "with Fleet open") {
    const runtime = runtimeFor(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    let drawn: ReturnType<typeof render> | undefined = render(tree(views));
    let shown = views;
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    return {
      runtime,
      listing: async (current: FleetViews) => {
        shown = current;
        await act(async () => {
          if (drawn !== undefined) drawn.rerender(tree(current));
          else runtime.fleetPresses!.reconcile({ [DECK]: current } as never);
        });
      },
      leave: () => {
        if (how === "on Table") fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
        if (how === "with the Dashboard closed") { drawn!.unmount(); drawn = undefined; }
      },
      back: () => {
        if (drawn === undefined) drawn = render(tree(shown));
        if (how !== "with Fleet open") fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
      },
    };
  }
  const clearButtons = () => within(dispatcher()).queryAllByRole("button", { name: /I checked, clear this/i });

  /// Scenario: press a structured view's button and lose the deck's answer, at once or only after the dispatcher's next view arrived; that view keeps the button, gives it another id, or is a page with a button that sends the same text, with the user on Fleet, on Table or with the Dashboard closed. Fleet still shows the press as Not confirmed, once, the button sends nothing, one with another text sends, and after "I checked, clear this" the button sends.
  it.each([
    ...(Object.keys(NEXT_VIEW) as NextView[]).flatMap((next) => (["at once", "after the new view arrived"] as const).map((when) => [when, next, WHERE[0]] as const)),
    ...AWAY.map((how) => ["at once", "keeps the button", how] as const),
  ])("desktop/fleet-view/049: a structured button's press whose answer is lost %s stays held when the next view %s (%s)", async (when, next, how) => {
    const views = fleetViews(messagesWith(STRUCTURED));
    const fleet = structured(views, how);
    const late = when === "at once" ? undefined : deferredSend(fleet.runtime);
    if (late === undefined) fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await pressText("Ship B");
    fleet.leave();
    const after = nextView(views, [...NEXT_VIEW[next]]);
    await fleet.listing(after);
    await late?.refuse(new FleetControlUnanswered(ANSWER_LOST, true));
    await fleet.listing(listed(after, () => undefined));
    fleet.back();
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl, "the first press may still have reached the dispatcher").toHaveBeenCalledTimes(1);
    expect(dispatcher(), "its warning is still drawn").toHaveTextContent(/Not confirmed[^“]*“Ship B”/);
    expect(clearButtons(), "one press, one warning").toHaveLength(1);
    await pressText("Ship C");
    expect(fleet.runtime.sendFleetControl, "another text is another press").toHaveBeenCalledTimes(2);
    await act(async () => { fireEvent.click(clearButtons()[0]); });
    expect(clearButtons()).toHaveLength(0);
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl, "once cleared, the button sends").toHaveBeenCalledTimes(3);
    expect(lastRequest(fleet.runtime)).toMatchObject({ text: "Ship B", revision: 8 });
  });

  /// Scenario: press a structured view's button; the press is still being sent, or waits in the dispatcher's inbox, when the next view arrives with the same button or with another id for it. The button that sends its text sends nothing until the press is delivered, and then sends.
  it.each((["still being sent", "queued in the dispatcher's inbox"] as const).flatMap((state) => (["keeps the button", "gives the button another id"] as const).map((next) => [state, next] as const)))("desktop/fleet-view/049: a structured button's press %s stays held when the next view %s", async (state, next) => {
    const views = fleetViews(messagesWith(STRUCTURED));
    const fleet = structured(views);
    const send = state === "still being sent" ? deferredSend(fleet.runtime) : undefined;
    await pressText("Ship B");
    const { requestId } = lastRequest(fleet.runtime);
    const press = (listedAs: "queued" | "delivered") => ({ ...inboxPress(requestId, "Ship B", listedAs), sourceComponentId: "b" });
    const before = send === undefined ? listed(views, (row) => { row.deliveries = [press("queued")]; }) : views;
    await fleet.listing(before);
    const after = nextView(before, [...NEXT_VIEW[next]]);
    await fleet.listing(after);
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl, "the first press may still reach the dispatcher").toHaveBeenCalledTimes(1);
    await send?.answer("m-b");
    await fleet.listing(listed(after, (row) => { row.deliveries = [press("delivered")]; }));
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl, "a delivered press holds nothing in a later view").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a structured view's button; the listing that brings the next view, with the same button, also shows the press failed because of that view, or delivered, also when its answer was lost. No warning is shown and the button sends.
  it.each((["taken", "lost"] as const).flatMap((answer) => (["failed as view_replaced", "delivered"] as const).map((end) => [answer, end] as const)))("desktop/fleet-view/049: a structured button's press whose answer was %s and which the next view's listing shows %s holds nothing", async (answer, end) => {
    const views = fleetViews(messagesWith(STRUCTURED));
    const fleet = structured(views);
    if (answer === "lost") fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await pressText("Ship B");
    const { requestId } = lastRequest(fleet.runtime);
    const ended = end === "delivered" ? delivered(requestId, "Ship B", "t-b") : pagePress(requestId, "Ship B", { state: "not_delivered", typedState: "failed", failReason: "view_replaced", messageId: "t-b" });
    await fleet.listing(listed(nextView(views, STRUCTURED), (row) => { row.deliveries = [{ ...ended, sourceComponentId: "b" }]; }));
    expect(clearButtons()).toHaveLength(0);
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a structured view's button and lose the deck's answer; the next view keeps that button and adds another one, with an id of its own, that sends the same text. The added button sends, and the pressed one still does not.
  it("desktop/fleet-view/049: a structured button's lost press holds only its own button while that button is still in the view", async () => {
    const views = fleetViews(messagesWith(STRUCTURED));
    const fleet = structured(views);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await pressText("Ship B");
    await fleet.listing(nextView(views, [...STRUCTURED, button("ship-b", "Ship B")]));
    const [own, added] = within(dispatcher()).getAllByRole("button", { name: "Ship B" });
    await act(async () => { fireEvent.click(own); });
    expect(fleet.runtime.sendFleetControl, "the pressed button is held").toHaveBeenCalledTimes(1);
    await act(async () => { fireEvent.click(added); });
    expect(fleet.runtime.sendFleetControl, "its neighbour is a button of its own").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page's button and lose the deck's answer; the dispatcher's next view is a structured one with a button that sends the same text. Fleet still shows the press as Not confirmed, the new button sends nothing, and after "I checked, clear this" it sends.
  it("desktop/fleet-view/049: a page button's lost press stays held when the next view is a structured one", async () => {
    const views = pageViews(PAGE_OF_B[0].html);
    const fleet = structured(views);
    fleet.runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(ANSWER_LOST, true));
    await pressText("Ship B");
    await fleet.listing(nextView(views, STRUCTURED));
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/Not confirmed[^“]*“Ship B”/);
    expect(clearButtons()).toHaveLength(1);
    await act(async () => { fireEvent.click(clearButtons()[0]); });
    await pressText("Ship B");
    expect(fleet.runtime.sendFleetControl).toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button that is delivered while the dispatcher works; the dispatcher sends a new page and works on, with the user on Fleet, on Table or with the Dashboard closed. The button still shows the working gear on the new page, and loses it once the dispatcher goes idle.
  it.each(WHERE)("desktop/fleet-view/049: a press being worked on keeps the gear on a new page that arrives %s", async (how) => {
    const views = pageViews(PAGE);
    const fleet = leavable(views, how);
    await act(async () => { fleet.page().click(B); });
    const requestId = lastRequest(fleet.runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await fleet.listing(taken);
    expectStage(fleet.page(), B, "B", "working", /working/i);
    fleet.leave();
    const next = nextPage(taken, NEXT);
    await fleet.listing(next);
    await fleet.back();
    expect(fleet.page().element("#news")).toHaveTextContent("Build 42 is ready");
    expectStage(fleet.page(), B, "B", "working", /working/i);
    await fleet.listing(listed(next, (row) => { row.status = "idle"; }));
    expectUnmarked(fleet.page(), B);
  });

  /// Scenario: a page puts hidden spans with the ids the deck might give its reason (deck-stage-reason-1 to 5, reading "Delivered fake") before its buttons; the user presses a button and the deck queues it. The button's accessible description is the deck's own reason, never the page's text.
  it("desktop/fleet-view/049: a page cannot put its own words in the pressed button's description", async () => {
    const SPOOF = [1, 2, 3, 4, 5].map((n) => `<span hidden id="deck-stage-reason-${n}">Delivered fake</span>`).join("");
    const views = pageViews(SPOOF + PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; }));
    expectStage(page, B, "B", "waiting", escaped(typedWaitWords("agent_busy", "the agent")));
    expect(page.element(B), "the page's text is not the button's description").not.toHaveAccessibleDescription(/fake/);
  });

  /// Scenario: press the page's #go button, which sends "Merge #41", and have it delivered while the dispatcher works; the dispatcher's next page reuses the id #go for a button that sends "Close #41". That button carries no mark, and hovering it shows only what it sends, with no stage reason: a kept mark and its reason are checked against the text the button sends.
  it("desktop/fleet-view/049: a working mark does not move to a different button that reuses the id", async () => {
    const views = pageViews('<button id="go" data-fleet-prompt="Merge #41">Merge</button>');
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Merge #41", "t-go")]; });
    await update(taken);
    expectStage(page, "#go", "Merge", "working", /working/i);
    await update(nextPage(taken, '<button id="go" data-fleet-prompt="Close #41">Close</button>' + WORKING_ON));
    expectUnmarked(page, "#go");
    const preview = await hover(page, "#go");
    expect(preview, "the hover shows what the new button sends").toHaveTextContent("Close #41");
    expect(preview, "and no stage of the old press").not.toHaveTextContent(/working|delivered|finished/i);
  });

  /// Scenario: press the page's #go button ("Merge #41") and have it delivered while the dispatcher works; the next page reuses #go for an open-in-browser link with no prompt. The link carries no stage, no icon and no stage reason in its description.
  it("desktop/fleet-view/049: a working mark does not move to an open link that reuses the id", async () => {
    const views = pageViews('<button id="go" data-fleet-prompt="Merge #41">Merge</button>');
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Merge #41", "t-go")]; });
    await update(taken);
    expectStage(page, "#go", "Merge", "working", /working/i);
    await update(nextPage(taken, '<a id="go" href="https://example.com/pr/41" data-fleet-open="https://example.com/pr/41">Open #41</a>' + WORKING_ON));
    const link = page.element("#go");
    expect(link, "the link is not marked").not.toHaveAttribute("data-fleet-stage");
    expect(link.querySelector("[data-deck-icon]"), "the link carries no icon").toBeNull();
    expect(link.querySelector("[data-deck=stage]"), "the link carries no stage words").toBeNull();
    expect(link, "the link's description carries no stage").not.toHaveAccessibleDescription(/working|delivered|finished|agent/i);
  });

  /*
   * Round 4 (the reviewer's N-2, the auditor's N1): only the press being worked on shows the gear. A delivered press the
   * deck never saw worked on is answered as soon as a later press of the same dispatcher is delivered, or the dispatcher
   * is seen idle while a view newer than the press's own is shown; it never reads working or needs-you after that.
   */

  /// Scenario: with the dispatcher idle, press one page button and have it delivered (it reads Delivered), then press another and have that delivered too; the dispatcher then works. Only the second button shows the working gear: the first never reads working.
  it("desktop/fleet-view/049: a later delivered press takes the gear from an earlier one never seen worked", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const first = lastRequest(runtime).requestId;
    const one = listed(views, (row) => { row.deliveries = [delivered(first, "Ship B", "t-b")]; });
    await update(one);
    expectStage(page, B, "B", "delivered", /Delivered/);
    await act(async () => { page.click("#a"); });
    const second = lastRequest(runtime).requestId;
    const both = listed(one, (row) => { row.deliveries = [delivered(first, "Ship B", "t-b"), delivered(second, "Ship A", "t-a")]; });
    await update(both);
    const busy = listed(both, (row) => { row.status = "working"; });
    await update(busy);
    expectStage(page, "#a", "A", "working", /working/i);
    expect(page.element(B), "the earlier press never reads working").not.toHaveAttribute("data-fleet-stage", "working");
    expect(page.element(B).querySelector("[data-deck-icon=gear]"), "the earlier press shows no gear").toBeNull();
    expect(page.doc.querySelectorAll("[data-fleet-stage=working]"), "one button shows the gear").toHaveLength(1);
    await update(listed(busy, (row) => { row.status = "waiting_for_input"; }));
    expect(page.element(B), "nor needs-you").not.toHaveAttribute("data-fleet-stage", "needs-you");
  });

  /// Scenario: press a page button while the dispatcher is idle, then switch to Table; meanwhile the press is delivered and the dispatcher answers with a new page without the deck ever seeing it work. Back on Fleet, the dispatcher works on something else: the button carries no mark.
  it("desktop/fleet-view/049: a press answered while unseen does not read working on later work", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const first = livePage(frame());
    await act(async () => { first.click(B); });
    const requestId = lastRequest(runtime).requestId;
    first.stop();
    fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    const answered = nextPage(taken, PAGE + WORKING_ON);
    await update(answered);
    vi.restoreAllMocks();
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    await update(listed(answered, (row) => { row.status = "working"; }));
    expectUnmarked(page, B);
    expect(page.doc.querySelectorAll("[data-fleet-stage]"), "no button of the page carries the old press").toHaveLength(0);
  });

  /*
   * Round 5 (the auditor's R1 and R2, the reviewer's nit 1): a view counts as a press's unseen answer only if it arrived
   * after the deck first saw the press delivered, and the newest press is the one the user pressed last, whether or not
   * the deck's answer to it was read. The typed route cannot carry a press across a view change (the daemon fails a
   * waiting typed press as view_replaced), but the inbox route can: a press queued in the dispatcher's inbox while the
   * dispatcher works is delivered once it is idle, after the turn's own page update.
   */
  const inboxPress = (requestId: string, text: string, state: "queued" | "delivered") => pagePress(requestId, text, { state, route: "inbox", inboxReason: "no_input_signal", messageId: "m-b" });

  /// Scenario: press a page button while the dispatcher works, so the press waits in its inbox; the dispatcher's turn ends with a page update, and the deck then delivers the press to the now idle dispatcher. When the dispatcher works on it, the button shows the working gear, and once it is idle again with no newer page, "Finished without an update".
  it("desktop/fleet-view/049: a press delivered after a page update that came while it waited still shows its work", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [inboxPress(requestId, "Ship B", "queued")]; });
    await update(queued);
    expect(page.element(B)).toHaveAttribute("data-fleet-stage", "waiting");
    const updated = nextPage(queued, PAGE + '<p id="progress">Build 41 passed</p>');
    await update(updated);
    expect(page.element(B), "the press still waits across the page update").toHaveAttribute("data-fleet-stage", "waiting");
    const taken = listed(updated, (row) => { row.status = "idle"; row.deliveries = [inboxPress(requestId, "Ship B", "delivered")]; });
    await update(taken);
    const working = listed(taken, (row) => { row.status = "working"; });
    await update(working);
    expectStage(page, B, "B", "working", /working/i);
    await update(listed(working, (row) => { row.status = "idle"; }));
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
  });

  /// Scenario: the same press, queued while the dispatcher works and delivered after its page update; the dispatcher works on it and sends another page while working, then goes idle. The button shows the gear while it works and no mark once it is idle, since the dispatcher answered on its page.
  it("desktop/fleet-view/049: a press delivered after a page update is answered by the next page", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [inboxPress(requestId, "Ship B", "queued")]; });
    await update(queued);
    const updated = nextPage(queued, PAGE + '<p id="progress">Build 41 passed</p>');
    await update(updated);
    const taken = listed(updated, (row) => { row.status = "idle"; row.deliveries = [inboxPress(requestId, "Ship B", "delivered")]; });
    await update(taken);
    const working = listed(taken, (row) => { row.status = "working"; });
    await update(working);
    expectStage(page, B, "B", "working", /working/i);
    const answered = nextPage(working, PAGE + WORKING_ON);
    await update(answered);
    expectStage(page, B, "B", "working", /working/i);
    await update(listed(answered, (row) => { row.status = "idle"; }));
    expectUnmarked(page, B);
  });

  /// Scenario: with the dispatcher idle, press one page button and have it delivered (it reads Delivered); then press another, whose answer from the deck is lost, and have the deck list that one delivered too. When the dispatcher works, the later press shows the working gear and the earlier one does not.
  it("desktop/fleet-view/049: the press made last takes the gear even when the deck's answer to it was lost", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    const C = "button:nth-of-type(3)";
    await act(async () => { page.click(C); });
    const first = lastRequest(runtime).requestId;
    const one = listed(views, (row) => { row.deliveries = [delivered(first, "Ship C", "t-c")]; });
    await update(one);
    expectStage(page, C, "C", "delivered", /Delivered/);
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true));
    await act(async () => { page.click("#a"); });
    const second = lastRequest(runtime).requestId;
    expect(second).not.toBe(first);
    const both = listed(one, (row) => { row.deliveries = [delivered(first, "Ship C", "t-c"), delivered(second, "Ship A", "t-a")]; });
    await update(both);
    await update(listed(both, (row) => { row.status = "working"; }));
    expectStage(page, "#a", "A", "working", /working/i);
    expect(page.element(C), "the earlier press never reads working").not.toHaveAttribute("data-fleet-stage", "working");
    expect(page.doc.querySelectorAll("[data-fleet-stage=working]"), "one button shows the gear").toHaveLength(1);
  });

  /// Scenario: press a page button and have the deck list it delivered in a typed state this build does not know (state "delivered"); the dispatcher works on it, answers on its page and goes idle. When the dispatcher works again, the button stays unmarked, as for a press listed delivered.
  it("desktop/fleet-view/049: a press delivered in a typed state this build does not know is answered like a delivered one", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [pagePress(requestId, "Ship B", { state: "delivered", typedState: "handed_over", messageId: "t-b" })]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    const answered = nextPage(taken, PAGE + WORKING_ON);
    await update(answered);
    expectStage(page, B, "B", "working", /working/i);
    const idle = listed(answered, (row) => { row.status = "idle"; });
    await update(idle);
    expectUnmarked(page, B);
    await update(listed(idle, (row) => { row.status = "working"; }));
    expectUnmarked(page, B);
  });

  /// Scenario: press a page button, have it delivered while the dispatcher works, then have its status become unknown or empty (the listing always carries a status, so an empty one stands for none), with no new page since the press. The button reads "Finished without an update", as for an idle dispatcher.
  it.each(["unknown", ""] as const)("desktop/fleet-view/049: a dispatcher whose status turns %j after working reads Finished without an update", async (status) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "working", /working/i);
    await update(listed(taken, (row) => { row.status = status; }));
    expectStage(page, B, "B", "finished-no-update", /Finished without an update.*Refresh/i);
  });

  /// Scenario: press a page button while the dispatcher is idle, so the deck delivers it at once. The button shows a check while the dispatcher has not started on it, the working icon once the dispatcher works, and "Finished without an update" once it goes idle again with no new view.
  it("desktop/fleet-view/049: a press delivered to an idle dispatcher reads Delivered until it starts working", async () => {
    const views = pageViews(PAGE);
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Ship B", "t-b")]; });
    await update(taken);
    expectStage(page, B, "B", "delivered", /Delivered/);
    const working = listed(taken, (row) => { row.status = "working"; });
    await update(working);
    expectStage(page, B, "B", "working", /working/i);
    await update(listed(working, (row) => { row.status = "idle"; }));
    expectStage(page, B, "B", "finished-no-update", /Finished without an update/i);
  });

  /*
   * Which wait reasons need the user: those that no wait ends and that only the user can clear (answer the prompt or
   * dialog, submit or clear the draft, check or restart the agent). The others end on their own: the dispatcher goes
   * idle, the earlier press goes, the paste finishes, and a box the deck cannot check goes to the inbox within two
   * minutes. A reason this build does not know, or none, reads as waiting.
   */
  const NEEDS_YOU = ["agent_not_ready", "input_not_empty", "cannot_type", "screen_not_recognised"] as const;
  const JUST_WAITS = ["agent_busy", "behind_earlier", "paste_open", "cannot_check_input", undefined] as const;

  /// Scenario: press a page button and have the deck queue it for a reason only the user can clear: a prompt or dialog in the dispatcher's pane, a draft in its input box, a pane the deck cannot type into, or a screen it does not recognise. The button shows the alert icon and writes the short reason on itself, beginning with a capital letter, its description carries the deck's full words, and the hover says the same.
  it.each(NEEDS_YOU)("desktop/fleet-view/049: a press waiting for the user (%s) shows its reason on the button", async (reason) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [pagePress(requestId, "Ship B", { state: "queued", typedState: "waiting", waitReason: reason, messageId: "t-b" })]; }));
    const words = typedWaitWords(reason, "the agent");
    const short = words.slice(0, words.indexOf(". ") < 0 ? undefined : words.indexOf(". ")).replace(/^Waiting: /, "").replace(/\.$/, "");
    const shortWords = new RegExp(escaped(short).source, "i");
    expectStage(page, B, "B", "needs-you", escaped(words), shortWords);
    expect(page.element(B).querySelector("[data-deck=stage]")!.textContent!.trim(), "the words on the button begin with a capital letter").toMatch(/^\p{Lu}/u);
    expect(await hover(page, B)).toHaveTextContent(shortWords);
  });

  /// Scenario: press a page button and have the deck queue it for a reason that ends on its own: a busy dispatcher, an earlier press ahead, a paste still open, a box the deck cannot check yet, or no reason given. The button shows the hourglass and no words, and its description and hover carry the deck's full words.
  it.each(JUST_WAITS)("desktop/fleet-view/049: a press that just waits (%s) shows the hourglass and no words", async (reason) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(B); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [pagePress(requestId, "Ship B", { state: "queued", typedState: "waiting", ...(reason !== undefined ? { waitReason: reason } : {}), messageId: "t-b" })]; }));
    const words = typedWaitWords(reason, "the agent");
    expectStage(page, B, "B", "waiting", escaped(words));
    expect(await hover(page, B)).toHaveTextContent(escaped(words.replace(/\..*$/, "")));
  });

  /// Scenario: press a page button whose press the deck refuses, or later lists as not sent. The pressed button shows the cross icon and writes Not sent on itself, its description carries why, and the dock says why.
  it.each(["refused", "listed as failed"] as const)("desktop/fleet-view/049: a press %s shows Not sent on its button", async (how) => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    if (how === "refused") {
      runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone"));
      await act(async () => { page.click(B); });
      expect(dock()).toHaveTextContent(/the agent's terminal is gone/);
      expectStage(page, B, "B", "not-sent", /Not sent/);
    } else {
      await act(async () => { page.click(B); });
      const requestId = lastRequest(runtime).requestId;
      await update(listed(views, (row) => { row.deliveries = [failed(requestId, "Ship B", "t-b")]; }));
      expect(dock()).toHaveTextContent(/Not sent: the text was left in its input box/);
      expectStage(page, B, "B", "not-sent", /Not sent: the text was left in its input box/, /Not sent/);
    }
    expectUnmarked(page, "#a");
  });

  /// Scenario: press a page button and lose the deck's answer. The pressed button shows the question-mark icon and writes Not confirmed on itself, beside the dock's Not confirmed warning.
  it("desktop/fleet-view/049: a press whose answer was lost shows Not confirmed on its button", async () => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true));
    await act(async () => { page.click(B); });
    expect(dock()).toHaveTextContent(/Not confirmed/);
    expectStage(page, B, "B", "not-confirmed", /Not confirmed/);
  });
});

describe("desktop/fleet-view — a press is never sent twice while it is unsettled (issue #2876)", () => {
  const PAGE = '<button id="go" data-fleet-prompt="Merge #41">Merge</button>';

  /// Scenario: press a page button, have the deck queue it as waiting for a busy dispatcher, and press the same button again. Nothing more is sent; the frame says the first press is still waiting and offers Cancel, which cancels that first press.
  it("desktop/fleet-view/050: pressing a waiting button again sends nothing and offers Cancel", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Merge #41", "t-go")]; }));
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "a second press of a waiting button must send nothing").toHaveBeenCalledTimes(1);
    expect(`${dispatcher().textContent ?? ""} ${page.doc.body.textContent ?? ""}`, "the frame says the first press is still waiting").toMatch(/still waiting/i);
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "waiting");
    const cancels = within(dock()).getAllByRole("button", { name: "Cancel" });
    await act(async () => { fireEvent.click(cancels.at(-1)!); });
    expect(runtime.cancelTypedPress).toHaveBeenCalledWith("t-go", DECK);
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: press a page button, have the deck queue it as waiting, then leave the Dashboard and come back to Fleet. The button still shows Waiting, pressing it again sends nothing and says the first press is still waiting, and the page's other button still sends.
  it("desktop/fleet-view/050: the hold on a waiting button survives leaving and reopening the overview", async () => {
    const views = pageViews('<button id="go" data-fleet-prompt="Merge #41">Merge</button><button id="other" data-fleet-prompt="Rerun CI on #42">Rerun</button>');
    const runtime = runtimeFor(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    const drawn = render(tree(views));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const first = livePage(frame());
    await act(async () => { first.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [waiting(requestId, "Merge #41", "t-go")]; });
    await act(async () => { drawn.rerender(tree(queued)); });
    expect(first.element("#go")).toHaveAttribute("data-fleet-stage", "waiting");
    first.stop();
    drawn.unmount();
    vi.restoreAllMocks();
    render(tree(queued));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    await waitFor(() => expect(page.element("#go"), "back on Fleet, the button still shows its waiting press").toHaveAttribute("data-fleet-stage", "waiting"));
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "a waiting button sends nothing after the overview is drawn again").toHaveBeenCalledTimes(1);
    expect(`${dispatcher().textContent ?? ""} ${page.doc.body.textContent ?? ""}`).toMatch(/still waiting/i);
    await act(async () => { page.click("#other"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Rerun CI on #42");
  });

  /// Scenario: press a page button and press it again while the first press is still sending, or after its answer was lost. Nothing more is sent either way.
  it.each(["sending", "not confirmed"] as const)("desktop/fleet-view/050: pressing again while the first press is %s sends nothing", async (stage) => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    if (stage === "sending") deferredSend(runtime);
    else runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true));
    await act(async () => { page.click("#go"); });
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });
});

describe("desktop/fleet-view — buttons of one decision hold each other (PRD #2737)", () => {
  const PAGE = '<button id="yes" data-fleet-decision="merge-41" data-fleet-prompt="Merge #41">Merge</button><button id="no" data-fleet-decision="merge-41" data-fleet-prompt="Close #41">Close</button><button id="other" data-fleet-prompt="Rerun CI on #42">Rerun</button>';
  const held = (button: Element) => button.matches(":disabled, [aria-disabled=true]");

  /// Scenario: a page has Merge and Close in one decision group and an unrelated Rerun button; press Merge and have the deck queue it. Close is held and a press of it sends nothing, while Rerun still sends.
  it("desktop/fleet-view/051: a press holds the other buttons of its decision, and only them", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#yes"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Merge #41", "t-yes")]; }));
    expect(held(page.element("#no")), "the other button of the decision is held").toBe(true);
    expect(held(page.element("#other")), "a button in no decision is not").toBe(false);
    await act(async () => { page.click("#no"); });
    expect(runtime.sendFleetControl, "a held button sends nothing").toHaveBeenCalledTimes(1);
    await act(async () => { page.click("#other"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Rerun CI on #42");
  });

  /// Scenario: press Merge of a two-button decision and have the deck refuse it. Close is usable again and sends.
  it("desktop/fleet-view/051: a refused press releases its decision", async () => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new Error("the agent's terminal is gone"));
    await act(async () => { page.click("#yes"); });
    expect(held(page.element("#no"))).toBe(false);
    await act(async () => { page.click("#no"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Close #41");
  });

  /// Scenario: press Merge of a two-button decision and have the deck deliver it. Close stays held until the dispatcher's next view arrives, then a press of it sends against that view.
  it("desktop/fleet-view/051: a delivered press holds its decision until the next view", async () => {
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#yes"); });
    const requestId = lastRequest(runtime).requestId;
    const taken = listed(views, (row) => { row.deliveries = [delivered(requestId, "Merge #41", "t-yes")]; });
    await update(taken);
    await act(async () => { page.click("#no"); });
    expect(runtime.sendFleetControl, "a taken decision holds its other buttons").toHaveBeenCalledTimes(1);
    await update(nextPage(taken, PAGE));
    const current = livePage(frame());
    expect(held(current.element("#no")), "the next view releases the decision").toBe(false);
    await act(async () => { current.click("#no"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime)).toMatchObject({ text: "Close #41", revision: 8 });
  });
});

describe("desktop/fleet-view — a button marked for review is confirmed before it is sent (PRD #2737)", () => {
  const TEXT = "Delete branch release/7 and close #41 — this cannot be undone";
  const PAGE = `<button id="drop" data-fleet-review data-fleet-prompt="${TEXT}">Drop release 7</button><button id="plain" data-fleet-prompt="Rerun CI">Rerun</button>`;
  const review = () => screen.queryByTestId("fleet-view-page-review-page");

  /// Scenario: press a page button marked `data-fleet-review`. Nothing is sent; the deck's own confirm step, outside the page, shows the exact text; Cancel sends nothing and closes it; pressing again and confirming sends exactly that text once. A button without the mark sends at once.
  it("desktop/fleet-view/052: a review button sends nothing until the user confirms the exact text", async () => {
    const { runtime } = draw(pageViews(PAGE));
    const page = livePage(frame());
    await act(async () => { page.click("#drop"); });
    expect(runtime.sendFleetControl, "a review button sends nothing on its own").not.toHaveBeenCalled();
    expect(review(), "the deck asks the user to confirm").not.toBeNull();
    expect(review()!, "the confirm step shows the exact text").toHaveTextContent(TEXT);
    await act(async () => { fireEvent.click(within(review()!).getByRole("button", { name: "Cancel" })); });
    expect(review()).toBeNull();
    expect(runtime.sendFleetControl, "Cancel sends nothing").not.toHaveBeenCalled();
    await act(async () => { page.click("#drop"); });
    await act(async () => { fireEvent.click(within(review()!).getByRole("button", { name: /^Send/ })); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(lastRequest(runtime)).toMatchObject({ text: TEXT, sourceComponentId: "page" });
    expect(review()).toBeNull();
    await act(async () => { page.click("#plain"); });
    expect(runtime.sendFleetControl, "a button without the mark sends at once").toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Rerun CI");
  });
});

const REPO = "o/r";
const CHECKED_TITLE = "Release 7 train";

function checkedReference(kind: "issue" | "pull_request", number: number, result: Record<string, unknown> = {}) {
  return {
    type: "reference", field: "reference", kind, claim: `${REPO}#${number}`, repo: REPO, number,
    url: `https://github.com/${REPO}/${kind === "issue" ? "issues" : "pull"}/${number}`,
    result: { status: "checked", title: CHECKED_TITLE, state: "open", verdict: "needs_review", checked_at: COMPOSED_AT, stale: false, ...result },
  };
}
const CHECKED_AGENT = { type: "agent", agent: "Owned unit must not be listed", agent_id: "fleet-child", pane_id: "pane-fleet-child", status: "working" };

describe("desktop/fleet-view — a page's deck targets open (PRD #2737)", () => {
  /// Scenario: press a page link whose target is `agent:<id>` of an agent the deck checked. That agent's pane opens over Fleet, through the same path an AgentRef opens it.
  it("desktop/fleet-view/053: an agent target opens that agent's pane", async () => {
    const views = pageViews('<button id="open" data-fleet-open="agent:fleet-child">Open the unit</button>');
    views.dispatchers[0].checkedRefs = { "agent:fleet-child": CHECKED_AGENT };
    const { runtime } = drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(screen.getByTestId("agent-pane-overlay")).toHaveTextContent("Owned unit must not be listed");
    expect(screen.getByTestId("terminal-fleet-child")).toBeVisible();
    expect(runtime.openWebPage, "a deck target never goes to the browser").not.toHaveBeenCalled();
  });

  /// Scenario: press a page link whose target is `pr:<n>` or `issue:<n>` the deck checked. The user's browser opens the page the deck checked, as a DeckRef opens it, and the page's own link path is not used.
  it.each([["pr", "pull_request"], ["issue", "issue"]] as const)("desktop/fleet-view/053: a %s target opens in the user's browser", async (prefix, kind) => {
    const target = `${prefix}:41`;
    const views = pageViews(`<button id="open" data-fleet-open="${target}">Open #41</button>`);
    const fact = checkedReference(kind, 41);
    views.dispatchers[0].checkedRefs = { [target]: fact };
    const { runtime, openGithubPage } = drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(fact.url));
    expect(runtime.openWebPage).not.toHaveBeenCalled();
  });

  /// Scenario: press page links whose targets the deck does not know or cannot read: an agent it did not check, a malformed pull request number, an empty target and an unknown kind. Nothing opens anywhere, and the frame says why for each.
  it.each(["agent:nobody", "pr:abc", "pr:", "deck:whatever"])("desktop/fleet-view/053: an unknown or malformed target (%s) opens nothing and says so", async (target) => {
    const views = pageViews(`<button id="open" data-fleet-open="${target}">Open it</button>`);
    views.dispatchers[0].checkedRefs = { "agent:fleet-child": CHECKED_AGENT, "pr:41": checkedReference("pull_request", 41) };
    const { runtime, openGithubPage } = drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(screen.getByTestId("agent-pane-overlay")).toContainElement(dispatcher());
    expect(openGithubPage).not.toHaveBeenCalled();
    expect(runtime.openWebPage).not.toHaveBeenCalled();
    expect(await screen.findByTestId("fleet-view-page-open-page"), "the frame says why nothing opened").toHaveTextContent(/Nothing was opened/);
  });

  /// Scenario: press a page link whose target is an https address. It still opens in the user's browser, as before.
  it("desktop/fleet-view/053: an http or https target still opens in the browser", async () => {
    const { runtime, openGithubPage } = drawShell(pageViews('<button id="open" data-fleet-open="https://example.com/notes">Notes</button>'));
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(runtime.openWebPage).toHaveBeenCalledWith("https://example.com/notes");
    expect(openGithubPage).not.toHaveBeenCalled();
  });

  /// Scenario: press a page link twice while the browser is slow. The second press fails, then the first one fails too. The frame keeps the second's reason.
  it("desktop/fleet-view/053: an earlier link's late failure leaves a later link's reason", async () => {
    const { runtime } = drawShell(pageViews('<button id="open" data-fleet-open="https://example.com/notes">Notes</button>'));
    const answers: ((why: string | undefined) => void)[] = [];
    vi.mocked(runtime.openWebPage!).mockImplementation(() => new Promise((resolve) => { answers.push(resolve); }));
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    await act(async () => { page.click("#open"); });
    await act(async () => { answers[1]("The second did not open."); });
    await act(async () => { answers[0]("The first did not open."); });
    expect(screen.getByTestId("fleet-view-page-open-page")).toHaveTextContent("The second did not open.");
  });
});

describe("desktop/fleet-view — a page's embedded badges are the deck's (PRD #2737)", () => {
  /// Scenario: a page holds an element marked `data-fleet-ref="pr:41"` and one marked `data-fleet-ref="agent:fleet-child"`. The frame fills them with the deck-checked state of that pull request and that agent, and when the deck's next listing reports the pull request merged and the agent idle, the badges change in place without a new page or a reload.
  it("desktop/fleet-view/054: data-fleet-ref is filled with the deck's badge and kept current", async () => {
    const views = pageViews('<p>Release PR <span id="pr" data-fleet-ref="pr:41"></span></p><p>Unit <span id="unit" data-fleet-ref="agent:fleet-child"></span></p>');
    views.dispatchers[0].checkedRefs = { "pr:41": checkedReference("pull_request", 41), "agent:fleet-child": CHECKED_AGENT };
    const { update } = draw(views);
    const drawn = frame();
    const page = livePage(drawn);
    await waitFor(() => expect(page.element("#pr")).toHaveTextContent("#41"));
    expect(page.element("#pr"), "the deck's verdict for the pull request").toHaveTextContent(/needs review/i);
    expect(page.element("#unit"), "the deck's status for the agent").toHaveTextContent(/working/i);
    await update(listed(views, (row) => {
      row.checkedRefs = { "pr:41": checkedReference("pull_request", 41, { state: "merged", verdict: "merged" }), "agent:fleet-child": { ...CHECKED_AGENT, status: "idle" } };
    }));
    expect(frame(), "a badge update draws no new frame").toBe(drawn);
    expect(page.reloads(), "a badge update reloads nothing").toBe(0);
    expect(page.element("#pr")).toHaveTextContent(/merged/i);
    expect(page.element("#pr")).not.toHaveTextContent(/needs review/i);
    expect(page.element("#unit")).toHaveTextContent(/idle/i);
    expect(page.element("#unit")).not.toHaveTextContent(/working/i);
  });
});

describe("desktop/fleet-view — a page's badge opens what it names (issue #3152)", () => {
  /// Scenario: a page shows the deck's badge for a pull request and for an issue, with no button beside it. Pressing the badge opens the page the deck checked in the user's browser, as a DeckRef and a `data-fleet-open` button do.
  it.each([["pr", "pull_request"], ["issue", "issue"]] as const)("desktop/fleet-view/066: a pressed %s badge opens in the user's browser", async (prefix, kind) => {
    const target = `${prefix}:41`;
    const views = pageViews(`<p>Next: <span id="badge" data-fleet-ref="${target}"></span></p>`);
    const fact = checkedReference(kind, 41);
    views.dispatchers[0].checkedRefs = { [target]: fact };
    const { runtime, openGithubPage } = drawShell(views);
    const page = livePage(frame());
    await waitFor(() => expect(page.element("#badge")).toHaveTextContent("#41"));
    await act(async () => { page.click("#badge"); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(fact.url));
    expect(runtime.openWebPage).not.toHaveBeenCalled();
    expect(screen.queryByTestId("fleet-view-page-open-page")).toBeNull();
  });

  /// Scenario: a page shows the deck's badge for an agent. Pointing at the badge says it opens that agent's pane, not the browser, and pressing it opens the pane.
  it("desktop/fleet-view/066: a pressed agent badge opens that agent's pane", async () => {
    const views = pageViews('<p><span id="badge" data-fleet-ref="agent:fleet-child"></span></p>');
    views.dispatchers[0].checkedRefs = { "agent:fleet-child": CHECKED_AGENT };
    const { runtime } = drawShell(views);
    const page = livePage(frame());
    await waitFor(() => expect(page.element("#badge")).toHaveTextContent(/working/i));
    await act(async () => { page.element("#badge").dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true })); });
    const preview = await screen.findByTestId("fleet-view-page-hover-page");
    expect(preview).toHaveTextContent("Opens the pane of agent fleet-child");
    expect(preview).not.toHaveTextContent("browser");
    await act(async () => { page.click("#badge"); });
    expect(screen.getByTestId("agent-pane-overlay")).toHaveTextContent("Owned unit must not be listed");
    expect(screen.getByTestId("terminal-fleet-child")).toBeVisible();
    expect(runtime.openWebPage).not.toHaveBeenCalled();
  });
});

describe("desktop/fleet-view — the header's age and the dispatcher's replies (PRD #2737)", () => {

  /// Scenario: open Brief in the agent pane two minutes after the dispatcher's view was composed. The header says how old the view is in the overview's own words, "2m ago".
  it("desktop/fleet-view/055: the header shows the view's age", () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date(new Date(COMPOSED_AT).getTime() + 2 * 60_000 + 5_000));
    draw(pageViews("<p>Status</p>"));
    expect(screen.getAllByTestId("fleet-view-header")[0]).toHaveTextContent("2m ago");
  });

});

describe("desktop/fleet-view — a page button's preview answers its own button (PR #2759 review, deferred to PRD #2737)", () => {
  /// Scenario: point at a page button so the frame shows its Sends to preview. The frame's word to the page about whether that preview scrolls names the very preview the page asked for, so a late word about an earlier button's preview can be told apart.
  it("desktop/fleet-view/047: the frame's scrollability word names the preview it measured", async () => {
    draw(pageViews('<button id="long" data-fleet-prompt="Line 1&#10;Line 2">Long</button><button id="short" data-fleet-prompt="Short">Short</button>'));
    const page = livePage(frame());
    await act(async () => { page.element("#long").dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true })); });
    const hover = page.fromPage.filter((message) => (message as { type?: string }).type === FLEET_PAGE_HOVER).at(-1) as { preview?: unknown } | undefined;
    expect(hover?.preview, "the page names each preview it asks for").toBeDefined();
    const word = page.toPage.filter((message) => (message as { type?: string }).type === FLEET_PAGE_PREVIEW).at(-1) as { preview?: unknown } | undefined;
    expect(word, "the frame tells the page whether the preview scrolls").toBeDefined();
    expect(word!.preview, "and names the preview it measured").toEqual(hover!.preview);
  });
});

/*
 * PRD #2737 review fixes (reviewer 1 to 6 and 9, auditor 5 and 6): what a
 * merge keeps under a wrapper, a press the deck stops listing, a decision's
 * own button, independent buttons, the confirm step across a new view, keys
 * of buttons with no id, and an agent target answered for another agent.
 */
describe("desktop/fleet-view — review fixes (PRD #2737)", () => {
  const WRAPPED = '<main><h1>Train 7</h1><section id="a"><details id="more"><summary>More</summary><p>Hidden detail</p></details><label>Note <input id="note" value="first"></label></section><section id="b"><p>Build 41 is running</p></section></main>';

  /// Scenario: a page wraps its sections in a `<main>` under a heading. The user opens a `<details>` in section a and types in its field; then the dispatcher sends a page that changes only the heading. The `<main>` and section a are the same elements, the details stay open and the draft and focus stay; only the heading shows the new text, and no section is marked as changed.
  it("desktop/fleet-view/048: a changed heading inside a <main> wrapper leaves the sections in it alone", async () => {
    const views = pageViews(WRAPPED);
    const { update } = draw(views);
    const page = livePage(frame());
    const main = page.doc.querySelector("main");
    const sectionA = page.element("#a");
    page.element<HTMLDetailsElement>("#more").open = true;
    const note = page.element<HTMLInputElement>("#note");
    note.focus();
    note.value = "draft the user typed";
    await update(nextPage(views, WRAPPED.replace("Train 7", "Train 8")));
    expect(page.reloads()).toBe(0);
    expect(page.doc.querySelector("main"), "the wrapper stays the same element").toBe(main);
    expect(page.doc.getElementById("a"), "a section under the wrapper stays the same element").toBe(sectionA);
    expect(page.element<HTMLDetailsElement>("#more").open, "its open <details> stays open").toBe(true);
    expect(page.doc.activeElement, "focus stays where the user left it").toBe(note);
    expect(note.value).toBe("draft the user typed");
    expect(page.doc.querySelector("h1")).toHaveTextContent("Train 8");
    expect(page.element("#a")).not.toHaveAttribute("data-fleet-changed");
    expect(page.element("#b")).not.toHaveAttribute("data-fleet-changed");
  });

  /// Scenario: the same wrapped page, and the dispatcher's next page changes the heading and section b's text. Section a keeps its open details; b shows the new text and is the one section marked as changed.
  it("desktop/fleet-view/048: a section changed under a <main> wrapper is marked, and the others are kept", async () => {
    const views = pageViews(WRAPPED);
    const { update } = draw(views);
    const page = livePage(frame());
    const sectionA = page.element("#a");
    page.element<HTMLDetailsElement>("#more").open = true;
    await update(nextPage(views, WRAPPED.replace("Train 7", "Train 8").replace("Build 41 is running", "Build 41 passed")));
    expect(page.doc.getElementById("a")).toBe(sectionA);
    expect(page.element<HTMLDetailsElement>("#more").open).toBe(true);
    expect(page.element("#b")).toHaveTextContent("Build 41 passed");
    expect(page.element("#b"), "the changed section is marked").toHaveAttribute("data-fleet-changed");
    expect(page.element("#a")).not.toHaveAttribute("data-fleet-changed");
  });

  const ONE = '<button id="go" data-fleet-prompt="Merge #41">Merge</button><button id="other" data-fleet-prompt="Rerun CI on #42">Rerun</button>';

  /// Scenario: press a page button, have the deck queue it as waiting, and then have the deck's ledger drop it (it keeps only the latest presses). The button reads Not confirmed rather than waiting for good; pressing it again sends nothing and says the deck no longer lists the first press; once the user clicks "I checked, clear this" under the page, the mark goes and the button sends again.
  it("desktop/fleet-view/049: a press the deck stops listing while it waits reads Not confirmed until the user clears it", async () => {
    const views = pageViews(ONE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Merge #41", "t-go")]; }));
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "waiting");
    await update(listed(views, (row) => { row.deliveries = []; }));
    expect(page.element("#go"), "a press the deck no longer lists is not shown as waiting").toHaveAttribute("data-fleet-stage", "not-confirmed");
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "nothing can say whether the first press reached the dispatcher, so nothing more is sent").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/no longer lists your first press/);
    const notice = screen.getByTestId("fleet-view-page-forgotten-page");
    expect(notice).toHaveTextContent("Merge #41");
    await act(async () => { fireEvent.click(within(notice).getByRole("button", { name: /I checked, clear this/i })); });
    expect(screen.queryByTestId("fleet-view-page-forgotten-page")).toBeNull();
    expect(page.element("#go")).not.toHaveAttribute("data-fleet-stage");
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "once cleared, the button sends again").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button of an idle dispatcher whose press the deck delivers, and then have the deck's ledger drop it. The button still reads Delivered: a settled stage is kept.
  it("desktop/fleet-view/049: a delivered press stays Delivered once the deck stops listing it", async () => {
    const views = pageViews(ONE);
    /* Idle, so the delivered press reads Delivered rather than Working (the maintainer's 2026-12-19 states). */
    views.dispatchers[0].status = "idle";
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [delivered(requestId, "Merge #41", "t-go")]; }));
    await update(listed(views, (row) => { row.deliveries = []; }));
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "delivered");
    expect(screen.queryByTestId("fleet-view-page-forgotten-page")).toBeNull();
  });

  /// Scenario: press a page button; the deck answers that it took the press but never lists it. For a minute the button reads Sending; after that it reads Not confirmed, with "I checked, clear this" under the page.
  it("desktop/fleet-view/049: a press the deck took but never lists reads Sending only for a minute", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const start = new Date(SENT_AT).getTime();
    vi.setSystemTime(start);
    const views = pageViews(ONE);
    const { update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    await update(listed(views, () => undefined));
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "sending");
    vi.setSystemTime(start + 61_000);
    await update(listed(views, () => undefined));
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "not-confirmed");
    expect(screen.getByTestId("fleet-view-page-forgotten-page")).toHaveTextContent("Merge #41");
  });

  /// Scenario: press one page button while its press is still sending, or after its answer was lost, and then press another button of the page that is in no decision. The other button sends at once: page buttons are independent.
  it.each(["sending", "not confirmed"] as const)("desktop/fleet-view/050: while one button's press is %s, another button of the page still sends", async (stage) => {
    const { runtime } = draw(pageViews(ONE));
    const page = livePage(frame());
    if (stage === "sending") deferredSend(runtime);
    else runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered("the deck took the press but its answer was not read (connection reset)", true));
    await act(async () => { page.click("#go"); });
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "the same button sends nothing more").toHaveBeenCalledTimes(1);
    await act(async () => { page.click("#other"); });
    expect(runtime.sendFleetControl, "another button is not held by it").toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Rerun CI on #42");
  });

  /// Scenario: click a page button twice so fast that the frame has not drawn the first press yet. Only one press is sent.
  it("desktop/fleet-view/050: two quick clicks on one button send once", async () => {
    const { runtime } = draw(pageViews(ONE));
    const page = livePage(frame());
    deferredSend(runtime);
    await act(async () => { page.click("#go"); page.click("#go"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a page's two buttons have no id; press the first, have the deck queue it as waiting, leave the Dashboard and come back to Fleet, and click the second button first. The second sends its own text, and the first still shows its waiting press: each button keeps its own press, whichever is clicked first.
  it("desktop/fleet-view/050: buttons with no id keep their own presses after the overview is drawn again", async () => {
    const views = pageViews('<button data-fleet-prompt="Ship B">B</button><button data-fleet-prompt="Ship C">C</button>');
    const runtime = runtimeFor(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    const drawn = render(tree(views));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const first = livePage(frame());
    await act(async () => { first.click("button:nth-of-type(1)"); });
    const requestId = lastRequest(runtime).requestId;
    const queued = listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; });
    await act(async () => { drawn.rerender(tree(queued)); });
    first.stop();
    drawn.unmount();
    vi.restoreAllMocks();
    render(tree(queued));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    const page = livePage(frame());
    await waitFor(() => expect(page.element("button:nth-of-type(1)")).toHaveAttribute("data-fleet-stage", "waiting"));
    await act(async () => { page.click("button:nth-of-type(2)"); });
    expect(runtime.sendFleetControl, "the second button is not refused with the first one's press").toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Ship C");
    expect(page.element("button:nth-of-type(1)"), "the first button still shows its own press").toHaveAttribute("data-fleet-stage", "waiting");
    await act(async () => { page.click("button:nth-of-type(1)"); });
    expect(runtime.sendFleetControl, "and still sends nothing twice").toHaveBeenCalledTimes(2);
  });

  const DECISION = '<button id="yes" data-fleet-decision="merge-41" data-fleet-prompt="Merge #41">Merge</button><button id="no" data-fleet-decision="merge-41" data-fleet-prompt="Close #41">Close</button>';

  /// Scenario: press Merge of a two-button decision and have the deck deliver it, then press Merge again in the same view. Nothing more is sent, and the frame says the decision was already pressed, as an Item's buttons do.
  it("desktop/fleet-view/051: a decision's own button does not repeat a delivered press in the same view", async () => {
    const views = pageViews(DECISION);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#yes"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [delivered(requestId, "Merge #41", "t-yes")]; }));
    await act(async () => { page.click("#yes"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/this decision was already pressed/);
  });

  const REVIEWED = "Delete branch release/7 and close #41";

  /// Scenario: press a page button marked for review, so the deck's confirm step opens, and then the dispatcher sends its next view. The confirm step closes and nothing is sent.
  it("desktop/fleet-view/052: a new view closes an open confirm step", async () => {
    const views = pageViews(`<button id="drop" data-fleet-review data-fleet-prompt="${REVIEWED}">Drop</button>`);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#drop"); });
    expect(screen.queryByTestId("fleet-view-page-review-page")).not.toBeNull();
    await update(nextPage(views, '<p>The release is held.</p>'));
    expect(screen.queryByTestId("fleet-view-page-review-page"), "the confirm step of the page before goes with it").toBeNull();
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
  });

  /// Scenario: press a page button marked for review, and while its confirm step is open the page shown changes so that no button sends that text any more. Send in the confirm step sends nothing and says the page changed.
  it("desktop/fleet-view/052: Send refuses a reviewed text the page no longer declares", async () => {
    const views = pageViews(`<button id="drop" data-fleet-review data-fleet-prompt="${REVIEWED}">Drop</button>`);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#drop"); });
    await update(listed(views, (row) => { row.view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: '<button id="keep" data-fleet-prompt="Keep release/7">Keep</button>' }]); }));
    const step = screen.getByTestId("fleet-view-page-review-page");
    await act(async () => { fireEvent.click(within(step).getByRole("button", { name: /^Send/ })); });
    expect(runtime.sendFleetControl).not.toHaveBeenCalled();
    expect(dispatcher()).toHaveTextContent(/the page changed before your press of .* went out, and its choices are not the same now/);
  });

  /// Scenario: a page names `agent:x`, and the fact listed under that key is for another agent (a component's AgentRef that happened to use the id `agent:x`). Pressing the page's button opens nothing and says why, and the page's badge for it stays the page's own text.
  it("desktop/fleet-view/053: an agent target answered by another agent's fact opens nothing", async () => {
    const views = pageViews('<button id="open" data-fleet-open="agent:x">Open x</button><span id="badge" data-fleet-ref="agent:x">x</span>');
    views.dispatchers[0].checkedRefs = { "agent:x": { ...CHECKED_AGENT, agent: "y" } };
    const { runtime, openGithubPage } = drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(screen.getByTestId("agent-pane-overlay")).toContainElement(dispatcher());
    expect(openGithubPage).not.toHaveBeenCalled();
    expect(runtime.openWebPage).not.toHaveBeenCalled();
    expect(await screen.findByTestId("fleet-view-page-open-page")).toHaveTextContent(/Nothing was opened/);
    expect(page.element("#badge")).toHaveTextContent("x");
    expect(page.element("#badge")).not.toHaveAttribute("data-deck-badge");
  });

  const LOST = "the deck took the press but its answer was not read (connection reset)";

  /// Scenario: press two independent page buttons, and lose the deck's answer to each. The dock shows one Not confirmed block for each press. "I checked, clear this" in the first block clears that press only: its button sends again, while the other button still reads Not confirmed, still sends nothing, and keeps its block.
  it("desktop/fleet-view/050: each unconfirmed press of the page has its own block, cleared on its own", async () => {
    const views = pageViews(ONE);
    const { runtime } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(LOST)).mockRejectedValueOnce(new FleetControlUnanswered(LOST));
    await act(async () => { page.click("#go"); });
    await act(async () => { page.click("#other"); });
    const blocks = within(dock()).getAllByTestId("fleet-view-uncertain-page");
    expect(blocks, "one block for each press not confirmed").toHaveLength(2);
    expect(blocks[0]).toHaveTextContent("Merge #41");
    expect(blocks[1]).toHaveTextContent("Rerun CI on #42");
    await act(async () => { fireEvent.click(within(blocks[0]).getByRole("button", { name: /I checked, clear this/i })); });
    const left = within(dock()).getAllByTestId("fleet-view-uncertain-page");
    expect(left, "clearing one press leaves the other's block").toHaveLength(1);
    expect(left[0]).toHaveTextContent("Rerun CI on #42");
    expect(page.element("#other"), "the other button is not released").toHaveAttribute("data-fleet-stage", "not-confirmed");
    await act(async () => { page.click("#other"); });
    expect(runtime.sendFleetControl, "and it still sends nothing").toHaveBeenCalledTimes(2);
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "the cleared button sends again").toHaveBeenCalledTimes(3);
    expect(lastRequest(runtime).text).toBe("Merge #41");
  });

  /// Scenario: press two independent page buttons and lose the deck's answer to each, then press Check again in the second press's block. The deck is asked about that press, by its own request id, and the first press keeps its block.
  it("desktop/fleet-view/050: Check again asks about the press of its own block", async () => {
    const views = pageViews(ONE);
    const { runtime } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(LOST, true)).mockRejectedValueOnce(new FleetControlUnanswered(LOST, true));
    await act(async () => { page.click("#go"); });
    const first = lastRequest(runtime).requestId;
    await act(async () => { page.click("#other"); });
    const second = lastRequest(runtime).requestId;
    runtime.typedPressStatus.mockResolvedValueOnce({ outcome: "unknown" });
    const blocks = within(dock()).getAllByTestId("fleet-view-uncertain-page");
    await act(async () => { fireEvent.click(within(blocks[1]).getByRole("button", { name: /^Check again/ })); });
    await waitFor(() => expect(runtime.typedPressStatus).toHaveBeenCalledTimes(1));
    expect(runtime.typedPressStatus.mock.calls[0][0], "Check again asks about its own press").toBe(second);
    expect(runtime.sendFleetControl, "and sends nothing").toHaveBeenCalledTimes(2);
    const after = within(dock()).getAllByTestId("fleet-view-uncertain-page");
    expect(after.map((block) => block.getAttribute("data-request-id"))).toEqual([first, second]);
    /* The deck could not say: Press again in that block presses that button afresh, and the page keeps the new press on it. */
    await act(async () => { fireEvent.click(within(after[1]).getByRole("button", { name: /^Press again/ })); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(3);
    expect(lastRequest(runtime).text).toBe("Rerun CI on #42");
    expect(within(dock()).getAllByTestId("fleet-view-uncertain-page"), "the first press keeps its block").toHaveLength(1);
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "not-confirmed");
  });

  /// Scenario: press a page button; the deck answers that it took it, but no listing that arrives later shows it. However long the user waits without a new listing, the button reads Sending; a listing that arrives a minute after the press and still lacks it turns it to Not confirmed.
  it("desktop/fleet-view/049: only a listing that arrives a minute after the press, without it, reads it as not confirmed", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const start = new Date(SENT_AT).getTime();
    vi.setSystemTime(start);
    const views = pageViews(ONE);
    const { update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const soon = listed(views, () => undefined);
    vi.setSystemTime(start + 30_000);
    await update(soon);
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "sending");
    vi.setSystemTime(start + 10 * 60_000);
    await update(soon);
    expect(page.element("#go"), "no listing since: nothing says the deck dropped it").toHaveAttribute("data-fleet-stage", "sending");
    expect(screen.queryByTestId("fleet-view-page-forgotten-page")).toBeNull();
    await update(listed(views, () => undefined));
    expect(page.element("#go"), "a listing that late without it").toHaveAttribute("data-fleet-stage", "not-confirmed");
  });

  /// Scenario: a page has two buttons with no id that send the same text. Press the first and have the deck queue it as waiting; then the dispatcher's page adds a third such button before them. No button sending that text sends it again while the press waits, whichever is clicked, and the dock says the first press is still waiting.
  it("desktop/fleet-view/050: buttons with no id that send the same text hold each other while a press of it waits", async () => {
    const views = pageViews('<button data-fleet-prompt="Ship B">B</button><button data-fleet-prompt="Ship B">B again</button>');
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("button:nth-of-type(1)"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Ship B", "t-b")]; }));
    await act(async () => { page.click("button:nth-of-type(2)"); });
    expect(runtime.sendFleetControl, "the same text from another such button").toHaveBeenCalledTimes(1);
    await update(listed(views, (row) => {
      row.deliveries = [waiting(requestId, "Ship B", "t-b")];
      row.view!.messages = messagesWith([{ id: "page", component: "HtmlPage", html: '<button data-fleet-prompt="Ship B">New</button><button data-fleet-prompt="Ship B">B</button><button data-fleet-prompt="Ship B">B again</button>' }]);
    }));
    for (const at of [1, 2, 3]) await act(async () => { page.click(`button:nth-of-type(${at})`); });
    expect(runtime.sendFleetControl, "a place moved by the new page sends nothing twice").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/still waiting to reach the agent/);
  });

  /// Scenario: a page has two buttons with no id whose texts ("bA" and "ab") have the same digest. Pressing the first marks only the first: the two get keys of their own.
  it("desktop/fleet-view/049: buttons with no id whose texts share a digest are marked apart", async () => {
    const views = pageViews('<button data-fleet-prompt="bA">One</button><button data-fleet-prompt="ab">Two</button>');
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("button:nth-of-type(1)"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "bA", "t-one")]; }));
    expect(page.element("button:nth-of-type(1)")).toHaveAttribute("data-fleet-stage", "waiting");
    expect(page.element("button:nth-of-type(2)"), "the other text's button is not marked").not.toHaveAttribute("data-fleet-stage");
  });

  /// Scenario: the deck names a page target's agent by its display name, as an AgentRef's fact does. A page link to `agent:<id>`, `agent:<pane id>` or `agent:<name>` in another case (a name with no space, the only kind a target can carry) still opens that agent's pane, up to a whole target of 64 characters.
  it.each([["agent:fleet-child", "Owned unit must not be listed"], ["agent:pane-fleet-child", "Owned unit must not be listed"], ["agent:BUILD-worker", "Build-Worker"], [`agent:${"w".repeat(58)}`, "W".repeat(58)]])("desktop/fleet-view/053: %s opens the agent the deck names by its display name", async (target, agent) => {
    const views = pageViews(`<button id="open" data-fleet-open="${target}">Open the unit</button>`);
    views.dispatchers[0].checkedRefs = { [target]: { ...CHECKED_AGENT, agent } };
    drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(screen.getByTestId("agent-pane-overlay")).toHaveTextContent("Owned unit must not be listed");
  });

  /// Scenario: press a page button, and have a newer deck list the press with a delivery state this build does not know. The button reads as on its way, not as a press the deck no longer lists; nothing is listed under the page to clear, and pressing it again sends nothing.
  it("desktop/fleet-view/049: a press listed in a state this build does not know reads as on its way", async () => {
    const views = pageViews(ONE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click("#go"); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [pagePress(requestId, "Merge #41", { state: "relayed", typedState: "relayed", messageId: "t-go" } as never)]; }));
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "sending");
    expect(screen.queryByTestId("fleet-view-page-forgotten-page"), "a listed press is not one the deck dropped").toBeNull();
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a page button's id is too long for the frame to read as its key. Press it and have the deck queue the press as waiting: the button is marked waiting, pressing it again sends nothing, and another long-id button still sends.
  it("desktop/fleet-view/050: a button whose id is too long to be its key keeps its own press while it waits", async () => {
    const long = (name: string) => name.repeat(201);
    const views = pageViews(`<button id="${long("a")}" data-fleet-prompt="Button A">A</button><button id="${long("b")}" data-fleet-prompt="Button B">B</button>`);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    await act(async () => { page.click(`#${long("a")}`); });
    const requestId = lastRequest(runtime).requestId;
    await update(listed(views, (row) => { row.deliveries = [waiting(requestId, "Button A", "t-a")]; }));
    expect(page.element(`#${long("a")}`)).toHaveAttribute("data-fleet-stage", "waiting");
    expect(page.element(`#${long("b")}`)).not.toHaveAttribute("data-fleet-stage");
    await act(async () => { page.click(`#${long("a")}`); });
    expect(runtime.sendFleetControl, "its waiting press is not sent twice").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/still waiting to reach the agent/);
    await act(async () => { page.click(`#${long("b")}`); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(2);
    expect(lastRequest(runtime).text).toBe("Button B");
  });

  /** The overview drawn, taken away and drawn again on one runtime, as leaving Fleet and coming back does. */
  function remountable(views: FleetViews) {
    const runtime = runtimeFor(views);
    const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } } as never} onNavigate={() => undefined} />;
    let drawn = render(tree(views));
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    let page = livePage(frame());
    return {
      runtime,
      page: () => page,
      leave: () => { page.stop(); drawn.unmount(); },
      back: async (current: FleetViews) => {
        await act(async () => { drawn = render(tree(current)); });
        fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
        page = livePage(frame());
      },
      update: async (current: FleetViews) => { await act(async () => { drawn.rerender(tree(current)); }); },
    };
  }

  /// Scenario: press a page button and leave Fleet before the deck answers; the deck then refuses the press. Back on Fleet, the button reads Not sent with the deck's reason in its description, not a press still sending, and pressing it sends again.
  it("desktop/fleet-view/049: an answer that arrives after the user left Fleet shows when they come back", async () => {
    const views = pageViews(ONE);
    const drawn = remountable(views);
    const finish = deferredSend(drawn.runtime);
    await act(async () => { drawn.page().click("#go"); });
    drawn.leave();
    await finish.refuse(new Error("the agent's terminal is gone"));
    await drawn.back(views);
    await waitFor(() => expect(drawn.page().element("#go")).toHaveAttribute("data-fleet-stage", "not-sent"));
    expect(drawn.page().element("#go"), "the button's own description says why").toHaveAccessibleDescription(/the agent's terminal is gone/);
    await act(async () => { drawn.page().click("#go"); });
    expect(drawn.runtime.sendFleetControl, "a press the deck refused does not hold its button").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button and leave Fleet before the deck answers; the deck then takes the press. Back on Fleet, the press is one the deck took: a listing that arrives a minute later without it turns it to Not confirmed rather than leaving it sending for good.
  it("desktop/fleet-view/049: a press the deck took after the user left Fleet is not stuck sending", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const start = new Date(SENT_AT).getTime();
    vi.setSystemTime(start);
    const views = pageViews(ONE);
    const drawn = remountable(views);
    const finish = deferredSend(drawn.runtime);
    await act(async () => { drawn.page().click("#go"); });
    drawn.leave();
    await finish.answer("t-go");
    await drawn.back(views);
    vi.setSystemTime(start + 61_000);
    await drawn.update(listed(views, () => undefined));
    expect(drawn.page().element("#go")).toHaveAttribute("data-fleet-stage", "not-confirmed");
    expect(screen.getByTestId("fleet-view-page-forgotten-page")).toHaveTextContent("Merge #41");
  });

  /// Scenario: press a page button and lose the deck's answer, then the dispatcher sends a new revision that changes another section. The button still reads Not confirmed and sends nothing when pressed again; under the page, "I checked, clear this" is still offered, and once the user clears it the button sends again.
  it("desktop/fleet-view/050: a press whose answer was lost stays held across a new revision until it is cleared", async () => {
    const PAGE = `<section id="s"><p>Build 41 is running</p></section>${ONE}`;
    const views = pageViews(PAGE);
    const { runtime, update } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(LOST));
    await act(async () => { page.click("#go"); });
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "not-confirmed");
    await update(nextPage(views, PAGE.replace("is running", "passed")));
    expect(page.element("#go"), "a new revision does not let go of it").toHaveAttribute("data-fleet-stage", "not-confirmed");
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "nothing can say whether the first press reached the dispatcher").toHaveBeenCalledTimes(1);
    expect(dispatcher()).toHaveTextContent(/answer to your first press of “Merge #41” was lost/);
    const notice = screen.getByTestId("fleet-view-page-forgotten-page");
    expect(notice).toHaveTextContent("Merge #41");
    await act(async () => { fireEvent.click(within(notice).getByRole("button", { name: /I checked, clear this/i })); });
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl, "once cleared, the button sends again").toHaveBeenCalledTimes(2);
  });

  /// Scenario: press a page button and lose the deck's answer, then press Check again in its dock block, and the deck says it took the press. The button reads as a press the deck took (Sending until a listing shows it), with nothing listed under the page to clear, and pressing it again sends nothing.
  it("desktop/fleet-view/050: Check again that finds the press taken keeps it on its button as sent", async () => {
    const views = pageViews(ONE);
    const { runtime } = draw(views);
    const page = livePage(frame());
    runtime.sendFleetControl.mockRejectedValueOnce(new FleetControlUnanswered(LOST, true));
    await act(async () => { page.click("#go"); });
    const block = within(dock()).getByTestId("fleet-view-uncertain-page");
    await act(async () => { fireEvent.click(within(block).getByRole("button", { name: /^Check again/ })); });
    await waitFor(() => expect(within(dock()).queryByTestId("fleet-view-uncertain-page")).toBeNull());
    expect(page.element("#go")).toHaveAttribute("data-fleet-stage", "sending");
    expect(screen.queryByTestId("fleet-view-page-forgotten-page")).toBeNull();
    await act(async () => { page.click("#go"); });
    expect(runtime.sendFleetControl).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a page's button names its target with a character reference (`pr&#58;41`), or with spaces around it, and a badge names its target with spaces around it. The button opens the pull request the deck checked as `pr:41`, and the badge gets that fact.
  it.each(["pr&#58;41", "  pr:41 "])("desktop/fleet-view/053: the target %j is read as the deck reads it, decoded and without spaces at its ends", async (written) => {
    const fact = checkedReference("pull_request", 41);
    const views = pageViews(`<button id="open" data-fleet-open="${written}">Open</button><span id="badge" data-fleet-ref=" pr:41 ">#41</span>`);
    views.dispatchers[0].checkedRefs = { "pr:41": fact };
    const { openGithubPage, runtime } = drawShell(views);
    const page = livePage(frame());
    await waitFor(() => expect(page.element("#badge")).toHaveAttribute("data-deck-badge"));
    await act(async () => { page.click("#open"); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(fact.url));
    expect(runtime.openWebPage).not.toHaveBeenCalled();
  });

  /// Scenario: a page names `agent:Build Worker` (a space inside), or an agent whose whole target, `agent:` included, is 65 characters, one more than the deck checks; each has a fact under that very key naming the agent. Pressing either opens nothing and says "Nothing was opened".
  it.each([["agent:Build Worker", "Build Worker"], [`agent:${"w".repeat(59)}`, "W".repeat(59)]])("desktop/fleet-view/053: %s opens nothing", async (target, agent) => {
    const views = pageViews(`<button id="open" data-fleet-open="${target}">Open</button>`);
    views.dispatchers[0].checkedRefs = { [target]: { ...CHECKED_AGENT, agent } };
    const { runtime, openGithubPage } = drawShell(views);
    const page = livePage(frame());
    await act(async () => { page.click("#open"); });
    expect(screen.getByTestId("agent-pane-overlay")).toContainElement(dispatcher());
    expect(openGithubPage).not.toHaveBeenCalled();
    expect(runtime.openWebPage).not.toHaveBeenCalled();
    expect(await screen.findByTestId("fleet-view-page-open-page")).toHaveTextContent(/Nothing was opened/);
  });
});
