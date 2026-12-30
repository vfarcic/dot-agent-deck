import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { agentPagePress, agentPageSend, type AgentPageEvent, type AgentPageMarks, type AgentPageNative, type AgentPagePlace, type AgentPageRequest, type AgentPageSendResult } from "../lib/agentPage";
import { useAgentPageLeft } from "../lib/agentPageLeft";
import { createAgentPageNative } from "../lib/agentPageNative";
import { pageRoom } from "../test/agentPage";
import { AgentPageHost } from "./AgentPageHost";

beforeEach(() => { vi.useFakeTimers(); });
beforeEach(pageRoom);
afterEach(() => { cleanup(); vi.useRealTimers(); });

const MARKS: AgentPageMarks = { stages: [], holds: [], refs: { "pr:1": { text: "#1 open", tone: "info", title: "Open" } } };

async function draw({ html = "<script></script>", onOpen }: { html?: string; onOpen?: (place: AgentPagePlace) => string | undefined } = {}) {
  let listener: (event: AgentPageEvent) => void = () => undefined;
  let serial = 0;
  const native = {
    open: vi.fn(async () => `v${++serial}`),
    setBounds: vi.fn(async () => undefined), setVisible: vi.fn(async () => undefined), close: vi.fn(async () => undefined),
    subscribe: vi.fn(async (heard: typeof listener) => { listener = heard; return () => undefined; }),
    tell: vi.fn<NonNullable<AgentPageNative["tell"]>>(async () => undefined),
    update: vi.fn<NonNullable<AgentPageNative["update"]>>(async () => true),
    focus: vi.fn(async () => undefined),
  } satisfies AgentPageNative;
  const onSend = vi.fn(async (_request: AgentPageRequest): Promise<AgentPageSendResult> => ({ ok: true }));
  const element = (page: { key: string; html: string }, visible = true) => <AgentPageHost page={page} visible={visible} obscured={false} native={native} onSend={onSend} onOpen={onOpen} marks={MARKS} />;
  const drawn = render(element({ key: "page", html }));
  await act(async () => undefined);
  return {
    native, onSend, ...drawn,
    async show(next: string, visible = true) { await act(async () => { drawn.rerender(element({ key: "page", html: next }, visible)); }); },
    async says(message: Record<string, unknown>, pageId = `v${serial}`) { await act(async () => { listener({ pageId, kind: "message", message: JSON.stringify(message) }); }); },
    async event(event: AgentPageEvent) { await act(async () => { listener(event); }); },
    answers: () => native.tell.mock.calls.map(([, told]) => told).filter((told) => told.type === "answer"),
  };
}
const press = async (name: string) => { await act(async () => { fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name })); }); };
const read = async () => { await act(async () => { vi.advanceTimersByTime(600); }); };

/** The app's own adapter, over stand-ins for Tauri's calls: what the crate was asked for, and what it says. */
function crate() {
  const calls: [string, Record<string, unknown>][] = [];
  const listeners = new Set<(event: { payload: unknown }) => void>();
  const opened: ((id: string) => void)[] = [];
  const native = createAgentPageNative(async () => ({
    invoke: <T,>(command: string, args: Record<string, unknown> = {}) => {
      calls.push([command.replace("desktop_agent_page_", ""), args]);
      return (command.endsWith("_open") ? new Promise<string>((resolve) => opened.push(resolve)) : Promise.resolve()) as Promise<T>;
    },
    listen: async <T,>(_name: string, listener: (event: { payload: T }) => void) => {
      const heard = listener as (event: { payload: unknown }) => void;
      listeners.add(heard);
      return () => listeners.delete(heard);
    },
  }));
  const settle = () => act(async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); });
  return {
    native, settle, calls,
    async opens(...ids: string[]) { ids.forEach((id, i) => opened[i](id)); opened.length = 0; await settle(); },
    async emit(event: AgentPageEvent) { await act(async () => { for (const listener of listeners) listener({ payload: event }); }); await settle(); },
    said: (command: string, id: string) => calls.filter(([made, { pageId }]) => made === command && pageId === id).map(([, args]) => args),
  };
}

describe("desktop/agent-page — what a page asks for, and what it hears", () => {
  /// Scenario: two pages with scripts are on the screen at once, over the app's one adapter, and the second is opened first. Each asks a question: each question is in its own page's place, and only that page is hidden for it and hears its answer. One ends and the other goes on; taking the first away closes only that one.
  it("desktop/agent-page/029: two pages at once keep apart", async () => {
    const app = crate();
    const onSend = vi.fn(async (_request: AgentPageRequest): Promise<AgentPageSendResult> => ({ ok: true }));
    const host = (key: string) => <section key={key} aria-label={key}><AgentPageHost page={{ key, html: `<script>${key}</script>` }} visible obscured={false} native={app.native} onSend={onSend} /></section>;
    const drawn = render(<>{host("left")}{host("right")}</>);
    await app.settle();
    await app.opens("1", "2");
    const place = (key: string) => within(screen.getByRole("region", { name: key }));
    const asks = (pageId: string, text: string) => app.emit({ pageId, kind: "message", message: JSON.stringify({ type: "send", id: 1, text }) });
    await asks("2", "From the right");
    expect(place("left").queryByRole("dialog")).toBeNull();
    expect(place("right").getByRole("dialog").textContent).toContain("From the right");
    expect(app.said("set_visible", "1")).toEqual([{ pageId: "1", visible: true }]);
    expect(app.said("set_visible", "2").at(-1)).toEqual({ pageId: "2", visible: false });
    await asks("1", "From the left");
    fireEvent.click(place("left").getByRole("button", { name: "Cancel" }));
    await app.settle();
    const answers = (id: string) => app.said("tell", id).map(({ message }) => JSON.parse(message as string) as { type: string }).filter(({ type }) => type === "answer");
    expect(answers("1")).toEqual([{ type: "answer", id: 1, status: "cancelled" }]);
    expect(answers("2")).toEqual([]);
    expect(place("right").getByRole("dialog")).toBeInTheDocument();
    await app.emit({ pageId: "2", kind: "ended", reason: "crashed" });
    expect(place("right").getByRole("alert").textContent).toMatch(/crashed/);
    expect(place("left").queryByRole("alert")).toBeNull();
    await asks("1", "Still here");
    expect(place("left").getByRole("dialog").textContent).toContain("Still here");
    drawn.rerender(<>{host("right")}</>);
    await app.settle();
    expect(app.said("close", "1")).toHaveLength(1);
    expect(app.said("close", "2")).toHaveLength(0);
  });

  /// Scenario: the user goes to another tab, or opens a dialog, while a page is still being opened. The host asks the native adapter to hide the late view and requests its bounds before asking to show it on return; actual native visibility is checked by the engine scenario.
  it.each([["hidden", { visible: false }], ["covered", { obscured: true }]])("desktop/agent-page/030: a host %s during open requests hiding, then placement before showing", async (_how, away) => {
    const app = crate();
    const host = (state: object) => <AgentPageHost page={{ key: "page", html: "<script></script>" }} visible obscured={false} native={app.native} onSend={async () => ({ ok: true })} {...state} />;
    const drawn = render(host({}));
    await app.settle();
    drawn.rerender(host(away));
    await app.opens("1");
    expect(app.said("set_visible", "1")).toEqual([{ pageId: "1", visible: false }]);
    expect(app.said("set_visible", "1").filter(({ visible }) => visible)).toEqual([]);
    const placed = app.said("set_bounds", "1").length;
    const beforeReturn = app.calls.length;
    drawn.rerender(host({}));
    await app.settle();
    expect(app.said("set_visible", "1").at(-1)).toEqual({ pageId: "1", visible: true });
    expect(app.said("set_bounds", "1").length).toBeGreaterThan(placed);
    const returning = app.calls.slice(beforeReturn);
    const placement = returning.findIndex(([command, { pageId }]) => command === "set_bounds" && pageId === "1");
    const showing = returning.findIndex(([command, { pageId, visible }]) => command === "set_visible" && pageId === "1" && visible === true);
    expect(placement).toBeGreaterThanOrEqual(0);
    expect(showing).toBeGreaterThan(placement);
  });

  /// Scenario: a page is closed and its process runs on, then another's does too. The app says so once for each, though no page is on the screen, and again after the user closed the notice only for the second; it stops saying so once both are gone.
  it("desktop/agent-page/031: the app says that a closed page may still be running", async () => {
    const app = crate();
    const adapter = () => app.native;
    const Shell = () => {
      const { text, dismiss } = useAgentPageLeft(adapter);
      return text === undefined ? null : <button onClick={dismiss}>{text}</button>;
    };
    render(<Shell />);
    await app.settle();
    const runs = (pageId: string) => app.emit({ pageId, kind: "still-running" });
    await runs("1");
    expect(screen.getByRole("button").textContent).toMatch(/could not stop it, so it may still be running/);
    fireEvent.click(screen.getByRole("button"));
    await runs("1");
    expect(screen.queryByRole("button")).toBeNull();
    await runs("2");
    expect(screen.getByRole("button").textContent).toContain("2 pages");
    await app.emit({ pageId: "1", kind: "gone" });
    await app.emit({ pageId: "2", kind: "gone" });
    expect(screen.queryByRole("button")).toBeNull();
  });

  /// Scenario: a page calls deck.send three times. The user sends the first, cancels the second and sends the third, which the deck refuses; the page is told each outcome under its own call.
  it("desktop/agent-page/023: the page hears what became of each text", async () => {
    const page = await draw();
    await page.says({ type: "send", id: 1, text: "One" });
    await read();
    await press("Send");
    await page.says({ type: "send", id: 2, text: "Two" });
    await press("Cancel");
    page.onSend.mockResolvedValueOnce({ ok: false, reason: "Already answered." });
    await page.says({ type: "send", id: 3, text: "Three" });
    await read();
    await press("Send");
    await press("Cancel");
    expect(page.answers()).toEqual([
      { type: "answer", id: 1, status: "sent" }, { type: "answer", id: 2, status: "cancelled" }, { type: "answer", id: 3, status: "refused", reason: "Already answered." },
    ]);
    expect(page.native.focus).toHaveBeenCalledTimes(3);
  });

  /// Scenario: a page asks a second time while the user reads, and again while it is hidden. Both are refused with a reason, and the question that was waiting when the page was hidden is answered as cancelled.
  it("desktop/agent-page/023: a page hears why it was not asked about", async () => {
    const page = await draw();
    await page.says({ type: "send", id: 1, text: "One" });
    await page.says({ type: "send", id: 2, text: "Two" });
    await page.show("<script></script>", false);
    await page.says({ type: "send", id: 3, text: "Three" });
    expect(page.answers()).toEqual([
      { type: "answer", id: 2, status: "refused", reason: expect.stringMatching(/last question/) },
      { type: "answer", id: 1, status: "cancelled" },
      { type: "answer", id: 3, status: "refused", reason: expect.stringMatching(/not on the screen/) },
    ]);
  });

  /// Scenario: Cancel one question and have the page ask the next at once. The next question is read from the start: a press meant for the first does not send it.
  it("desktop/agent-page/023: each question has its own time to be read", async () => {
    const page = await draw();
    await page.says({ type: "send", id: 1, text: "Harmless" });
    await read();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    });
    await page.says({ type: "send", id: 2, text: "Delete everything" });
    await press("Send");
    expect(page.onSend).not.toHaveBeenCalled();
    await read();
    await press("Send");
    expect(page.onSend).toHaveBeenCalledExactlyOnceWith({ text: "Delete everything" });
  });

  /// Scenario: a page asks to open a web address and a pull request, with no word from the user. The deck shows where each goes and opens nothing until the user presses Open; Cancel opens nothing.
  it.each([
    [" https://EXAMPLE.com/a b ", "https://example.com/a%20b", { kind: "web", address: "https://example.com/a%20b" }],
    ["pr:12", "pull request", { kind: "deck", target: { kind: "pr", value: "12" } }],
  ])("desktop/agent-page/024: %s opens on the user's press in the deck alone", async (address, shown, place) => {
    const onOpen = vi.fn(() => undefined);
    const page = await draw({ onOpen });
    await page.says({ type: "open", address });
    expect(screen.getByRole("dialog").textContent).toContain(shown);
    await press("Open");
    expect(onOpen).not.toHaveBeenCalled();
    await press("Cancel");
    expect(onOpen).not.toHaveBeenCalled();
    await page.says({ type: "open", address });
    await read();
    await press("Open");
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(place);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  /// Scenario: a page asks to open a script, a file, an address with a password in it and one far too long. Each question says why it cannot be opened and has no Open to press.
  it.each(["javascript:alert(1)", "file:///etc/passwd", "https://user:pass@example.com/", `https://example.com/${"a".repeat(9000)}`])("desktop/agent-page/024: %.40s is not opened", async (address) => {
    const onOpen = vi.fn(() => undefined);
    const page = await draw({ onOpen });
    await page.says({ type: "open", address });
    await read();
    expect(screen.getByRole("alert").textContent).toMatch(/cannot be opened/);
    expect(screen.getByRole("button", { name: "Open" })).toBeDisabled();
  });

  /// Scenario: the agent sends a new version of the page while a question of the old one waits. The question goes, the open view merges the version, and one that cannot be merged is opened anew.
  it("desktop/agent-page/025: a new version is merged, or opened anew", async () => {
    const page = await draw();
    await page.says({ type: "send", id: 1, text: "Old" });
    await page.show("<p>2</p><script></script>");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(page.native.update).toHaveBeenCalledExactlyOnceWith("v1", "<p>2</p><script></script>");
    expect(page.native.open).toHaveBeenCalledTimes(1);
    page.native.update.mockResolvedValueOnce(false);
    await page.show("<script>other()</script>");
    expect(page.native.close).toHaveBeenCalledWith("v1");
    expect(page.native.open).toHaveBeenCalledTimes(2);
    expect(page.native.open).toHaveBeenLastCalledWith(expect.objectContaining({ html: "<script>other()</script>" }));
  });

  /// Scenario: the page says that it listens, and the user presses a key of the app's in it, then F6. The page gets the deck's marks, the app's own key handlers get the key, and the keyboard is on the control that leads back into the page.
  it("desktop/agent-page/025: marks, the app's keys and the way back", async () => {
    const page = await draw();
    page.native.tell.mockClear();
    await page.says({ type: "ready" });
    expect(page.native.tell).toHaveBeenCalledExactlyOnceWith("v1", { type: "marks", ...MARKS });
    const keys = vi.fn();
    window.addEventListener("keydown", keys);
    await page.event({ pageId: "v1", kind: "key", key: { key: "n", code: "KeyN", ctrlKey: true, metaKey: false, shiftKey: false } });
    window.removeEventListener("keydown", keys);
    expect(keys.mock.calls[0][0]).toMatchObject({ key: "n", ctrlKey: true });
    await page.event({ pageId: "v1", kind: "left" });
    const back = screen.getByRole("button", { name: /into the page/ });
    expect(back).toHaveFocus();
    fireEvent.click(back);
    expect(page.native.focus).toHaveBeenCalledExactlyOnceWith("v1");
  });
});

describe("desktop/agent-page — from the user's Send to the app's press path", () => {
  const HTML = `<button id="yes" data-fleet-prompt="Yes" data-fleet-decision="release">Yes</button><button data-fleet-prompt="Look">Look</button><script></script>`;

  /// Scenario: a page's script sends the text of a declared button under another decision's name, and under none. The press is that button's own, so a held decision still holds it; only a text no button declares keeps the script's word.
  it("desktop/agent-page/026: the decision is the deck's own copy's where the page declares it", () => {
    const yes = { key: "#yes", text: "Yes", decision: "release" };
    expect(agentPagePress(HTML, { text: "Yes" })).toEqual(yes);
    expect(agentPagePress(HTML, { text: "Yes", decision: "another" })).toEqual(yes);
    expect(agentPagePress(HTML, { text: "Look", decision: "release" })).toEqual({ key: "~pLook.0", text: "Look" });
    expect(agentPagePress(HTML, { text: "Mine", decision: "d" })).toEqual({ key: "~sMine", text: "Mine", decision: "d" });
  });

  /// Scenario: a page names the button it says was pressed. Where the deck's own copy has that button with the same text and decision, the press is that button's; a name with another text or decision, or of no button, counts for nothing.
  it("desktop/agent-page/026: a button's name counts only where the deck's own copy agrees", () => {
    const html = `<button id="a" data-fleet-prompt="Retry">1</button><button id="b" data-fleet-prompt="Retry">2</button>
      <button id="c" data-fleet-prompt="Yes" data-fleet-decision="one">3</button><button id="d" data-fleet-prompt="Yes" data-fleet-decision="two">4</button><script></script>`;
    expect(agentPagePress(html, { text: "Retry", key: "#b" })).toEqual({ key: "#b", text: "Retry" });
    expect(agentPagePress(html, { text: "Retry", key: "#gone" })).toEqual({ key: "#a", text: "Retry" });
    expect(agentPagePress(html, { text: "Yes", decision: "one", key: "#d" })).toEqual({ key: "#c", text: "Yes", decision: "one" });
    expect(agentPagePress(html, { text: "Yes", key: "#d" })).toEqual({ key: "#c", text: "Yes", decision: "one" });
    expect(agentPagePress(html, { text: "Mine", key: "#a" })).toEqual({ key: "~sMine", text: "Mine" });
  });

  /// Scenario: press a button whose text a script made longer than a message may be. The deck's question says that only the beginning is shown and why it cannot be sent, and offers no Send.
  it("desktop/agent-page/023: a text too long to send is never shown as though it were all", async () => {
    const page = await draw();
    await page.says({ type: "send", text: "The beginning", cut: true });
    await read();
    const question = screen.getByRole("dialog");
    expect(question.textContent).toMatch(/begins/);
    expect(question.textContent).toContain("longer than 4000 characters");
    expect(within(question).getByRole("button", { name: "Send" })).toBeDisabled();
    expect(page.onSend).not.toHaveBeenCalled();
  });

  /// Scenario: a page gets past `deck.send` and asks to send a text, and then a decision, with half of a character. The deck's question says why it cannot be sent and offers no Send, and the press path is not reached either.
  it.each([["text", { text: "Ship \uD83D" }], ["decision", { text: "Ship", decision: "re\uDEA2lease" }]])("desktop/agent-page/026: a %s with half of a character is not sent", async (_what, request) => {
    const page = await draw();
    await page.says({ type: "send", ...request });
    await read();
    const question = screen.getByRole("dialog");
    expect(question.textContent).toContain("half of a character");
    expect(within(question).getByRole("button", { name: "Send" })).toBeDisabled();
    const press = vi.fn(() => undefined);
    expect(await agentPageSend(HTML, press)(request)).toMatchObject({ ok: false, reason: expect.stringContaining("half of a character") });
    expect(press).not.toHaveBeenCalled();
  });

  /// Scenario: the user sends texts that are blank, too long, hide a character or start as a command. None reaches the press path, whichever way the deck would deliver it; a plain text does, exactly, and the path's refusal comes back in its words.
  it("desktop/agent-page/026: every text is checked ahead of the press path", async () => {
    const press = vi.fn((): string | undefined => undefined);
    const send = agentPageSend(HTML, press);
    for (const text of ["", " \n", "a".repeat(4001), "a\u200Bb", "/clear", " !ls", "\u00A0#note"]) expect(await send({ text })).toMatchObject({ ok: false, reason: expect.stringMatching(/\S/) });
    expect(press).not.toHaveBeenCalled();
    expect(await send({ text: "  Yes\tplease\n" })).toEqual({ ok: true });
    expect(press).toHaveBeenCalledExactlyOnceWith({ key: "~s  Yes\tplease\n", text: "  Yes\tplease\n" });
    press.mockReturnValueOnce("Already answered.");
    expect(await send({ text: "Yes" })).toEqual({ ok: false, reason: "Already answered." });
  });
});
