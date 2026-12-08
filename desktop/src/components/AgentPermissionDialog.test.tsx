import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  AGENT_PERMISSION_ALLOW,
  AGENT_PERMISSION_BODY,
  AGENT_PERMISSION_KEEP,
  AGENT_PERMISSION_KEYS_ARM_MS,
  AGENT_PERMISSION_NOT_SHOWN,
  AGENT_PERMISSION_TITLE,
  AGENT_PERMISSION_TOO_SMALL,
  AGENT_PERMISSION_CHANGED,
  answerShownAgentPermission,
  FOLDER_BUDGET,
  folderLabel,
  labelLine,
  NO_AGENT_PERMISSION_QUESTION,
  PANE_NAME_BUDGET,
  paneLabel,
  shownAgentPermissionToken,
} from "../lib/agentPermissions";
import type { AgentPermissionRequest, DeckFleet } from "../types";
import { AgentPermissionDialog, AgentPermissionGate, pendingAgentPermission } from "./AgentPermissionDialog";

/** The labels and the hostile inputs the deck and the TUI are pinned to. */
const fixture = JSON.parse(readFileSync(resolve("../tests/fixtures/agent-permission-labels.json"), "utf8")) as {
  title: string; body: string; keep: string; allow: string;
  folder_prefix: string; clean_folder_prefix: string; pane_raw: string; clean_pane: string;
  pane_budget: number; folder_budget: number;
  budget_cases: { what: string; kind: "pane" | "folder"; raw: string; shown: string }[];
};

function request(overrides: Partial<AgentPermissionRequest> = {}): AgentPermissionRequest {
  return { requestId: "0a".repeat(16), key: "stop-deck", paneId: "p-1", paneName: "coder", folder: "/srv/app", askedAt: "2026-12-08T00:00:00Z", ...overrides };
}

async function keysReady(dialog: HTMLElement): Promise<void> {
  await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: AGENT_PERMISSION_KEYS_ARM_MS * 5 });
}

describe("desktop agent-permission question (PRD #1886 part B)", () => {
  /** Scenario: compare the webview's words with the fixture the deck and the TUI read. Title, body, both buttons and both budgets are the same. */
  it("says what the TUI says", () => {
    expect(AGENT_PERMISSION_TITLE).toBe(fixture.title);
    expect(AGENT_PERMISSION_BODY).toBe(fixture.body);
    expect(AGENT_PERMISSION_KEEP).toBe(fixture.keep);
    expect(AGENT_PERMISSION_ALLOW).toBe(fixture.allow);
    expect(PANE_NAME_BUDGET).toBe(fixture.pane_budget);
    expect(FOLDER_BUDGET).toBe(fixture.folder_budget);
  });

  /** Scenario: label a hostile pane name and folder. Bidi, invisible and control characters go; markup and escape text stay as plain text; each is cut to its budget. */
  it("labels untrusted text as the deck does", () => {
    expect(labelLine(fixture.pane_raw, PANE_NAME_BUDGET)).toBe(fixture.clean_pane);
    expect(labelLine(fixture.folder_prefix, FOLDER_BUDGET)).toBe(fixture.clean_folder_prefix);
    expect([...labelLine("x".repeat(500), FOLDER_BUDGET)]).toHaveLength(FOLDER_BUDGET);
  });

  /** Scenario: label each pane name and folder in the shared fixture's budget cases. One its budget cuts ends with an ellipsis within the budget, one that fits is unchanged, and the dialog shows exactly what the TUI shows. */
  it("ends a label its budget cuts with an ellipsis, as the TUI does", () => {
    expect(fixture.budget_cases.length).toBeGreaterThanOrEqual(4);
    for (const { what, kind, raw, shown } of fixture.budget_cases) {
      const [label, budget] = kind === "pane" ? [paneLabel, PANE_NAME_BUDGET] : [folderLabel, FOLDER_BUDGET];
      expect(label(raw), what).toBe(shown);
      expect([...label(raw)].length, what).toBeLessThanOrEqual(budget);
      expect(label(shown), `${what}: applied twice`).toBe(shown);
    }
    const pane = fixture.budget_cases.find((c) => c.kind === "pane" && c.shown.endsWith("…"))!;
    const folder = fixture.budget_cases.find((c) => c.kind === "folder" && c.shown.endsWith("…"))!;
    render(<AgentPermissionDialog request={request({ paneName: pane.raw, folder: folder.raw })} onAnswer={vi.fn()} onDismiss={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-pane").textContent).toContain(`“${pane.shown}”`);
    expect(screen.getByTestId("agent-permission-folder").textContent).toBe(`Folder: “${folder.shown}”`);
  });

  /** Scenario: open the dialog for a pane whose name carries HTML and an RLO. The name shows as literal text, no element is created from it, and Keep it to me has the focus. */
  it("shows the asking pane as text and focuses Keep", () => {
    render(<AgentPermissionDialog request={request({ paneName: fixture.pane_raw, folder: fixture.folder_prefix })} onAnswer={vi.fn()} onDismiss={vi.fn()} />);
    const dialog = screen.getByRole("alertdialog");
    expect(dialog.querySelector("b")).toBeNull();
    expect(screen.getByTestId("agent-permission-pane").textContent).toBe(`An agent in pane “${fixture.clean_pane}” asked to stop the deck.`);
    expect(screen.getByTestId("agent-permission-folder").textContent).toBe(`Folder: “${fixture.clean_folder_prefix}”`);
    expect(document.activeElement?.textContent).toContain(AGENT_PERMISSION_KEEP);
  });

  /** Scenario: click each button, then press `a`, `k` and `Esc` once the keys arm. Keep answers false, Let agents answers true, and Esc dismisses without answering. */
  it("answers with its buttons and keys", async () => {
    const onAnswer = vi.fn();
    const onDismiss = vi.fn();
    render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={onDismiss} />);
    fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_KEEP) }), { detail: 1 });
    fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_ALLOW) }), { detail: 1 });
    expect(onAnswer.mock.calls).toEqual([[false], [true]]);
    const dialog = screen.getByRole("alertdialog");
    await keysReady(dialog);
    fireEvent.keyDown(window, { key: "a" });
    fireEvent.keyDown(window, { key: "k" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onAnswer.mock.calls).toEqual([[false], [true], [true], [false]]);
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  /** Scenario: speak an answer with no question on screen, then with one. Without one the app says nothing is asking; with one the answer reaches the dialog. */
  it("is answered by voice only while it shows", () => {
    expect(answerShownAgentPermission(true, undefined)).toBe(NO_AGENT_PERMISSION_QUESTION);
    const onAnswer = vi.fn();
    const { unmount } = render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={vi.fn()} />);
    expect(answerShownAgentPermission(true, shownAgentPermissionToken())).toBeUndefined();
    expect(onAnswer).toHaveBeenCalledWith(true);
    unmount();
    expect(answerShownAgentPermission(false, undefined)).toBe(NO_AGENT_PERMISSION_QUESTION);
  });

  /** Scenario: a fleet with an answered deck, a disconnected deck and a connected deck asking. Only the connected, unanswered deck's question is pending. */
  it("picks the waiting question of a connected deck", () => {
    const asking = { revision: 2, requests: [request()] };
    const fleet = [
      { connection: { deckId: "a", status: "connected", agentPermissions: { revision: 1, requests: [request()], stopDeckAllowed: false } } },
      { connection: { deckId: "b", status: "disconnected", agentPermissions: asking } },
      { connection: { deckId: "c", status: "connected", agentPermissions: asking } },
    ] as unknown as DeckFleet;
    expect(pendingAgentPermission(fleet)?.deckId).toBe("c");
  });

  /** Scenario: the gate shows a deck's question; the user presses Esc, and it stays away until the deck's revision moves; the user then answers Let agents. The deck is sent the answer and the toast says agents may stop the deck. */
  it("re-asks after Esc only when an agent asks again, and sends the answer", async () => {
    const answer = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const onNotice = vi.fn();
    const fleetAt = (revision: number) => [{ connection: { deckId: "c", status: "connected", agentPermissions: { revision, requests: [request()] } } }] as unknown as DeckFleet;
    const { rerender } = render(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={fleetAt(1)} onNotice={onNotice} />);
    await keysReady(screen.getByRole("alertdialog"));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    rerender(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={fleetAt(1)} onNotice={onNotice} />);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    rerender(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={fleetAt(2)} onNotice={onNotice} />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_ALLOW) }), { detail: 1 });
    });
    expect(answer).toHaveBeenCalledWith("c", request().requestId, true);
    await waitFor(() => expect(onNotice).toHaveBeenCalledWith({ message: "Agents may now stop the deck. DOT Deck won't ask again." }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  afterEach(() => { vi.useRealTimers(); });

  /** Two connected decks at different addresses, each asking with the same pane name and folder. */
  function twoDecks(revisionA = 1, revisionB = 1): DeckFleet {
    return [
      { connection: { deckId: "a", status: "connected", deckKind: "remote", name: "build box", socketPath: "dev@build-a", agentPermissions: { revision: revisionA, requests: [request({ requestId: "aa".repeat(16) })] } } },
      { connection: { deckId: "b", status: "connected", deckKind: "remote", name: "lab", socketPath: "dev@lab-b", agentPermissions: { revision: revisionB, requests: [request({ requestId: "bb".repeat(16) })] } } },
    ] as unknown as DeckFleet;
  }

  /** Scenario: two decks ask at once; the user presses Esc on the first deck's question. The second deck's question shows next, and the first stays away until its deck's revision moves (review R2). */
  it("shows the next deck's question after Esc on one", async () => {
    const answer = vi.fn(async () => ({ allowed: false, alreadyAnswered: false }));
    const runtime = { answerAgentPermission: answer };
    const { rerender } = render(<AgentPermissionGate runtime={runtime} fleet={twoDecks()} onNotice={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “build box” (dev@build-a)");
    await keysReady(screen.getByRole("alertdialog"));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “lab” (dev@lab-b)");
    await keysReady(screen.getByRole("alertdialog"));
    await act(async () => { fireEvent.keyDown(window, { key: "k" }); });
    expect(answer).toHaveBeenCalledWith("b", "bb".repeat(16), false);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    rerender(<AgentPermissionGate runtime={runtime} fleet={twoDecks(2, 1)} onNotice={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “build box” (dev@build-a)");
  });

  /** Scenario: a question is answered on one deck while the other deck's waits; the answered one is in flight. The other deck's question shows at once, not after the first deck's snapshot drops its question (review R2). */
  it("shows the next deck's question while an answer is in flight", async () => {
    let settle: (value: { allowed: boolean; alreadyAnswered: boolean }) => void = () => undefined;
    const answer = vi.fn(() => new Promise<{ allowed: boolean; alreadyAnswered: boolean }>((resolve) => { settle = resolve; }));
    render(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={twoDecks()} onNotice={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_ALLOW) }), { detail: 1 });
    expect(answer).toHaveBeenCalledWith("a", "aa".repeat(16), true);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “lab” (dev@lab-b)");
    await act(async () => { settle({ allowed: true, alreadyAnswered: false }); });
  });

  /** Scenario: two decks with identical pane names and folders, the second selected in the app, and only the first asking. The dialog names the first deck by its own name and address, and both a click and a spoken answer go to that deck (audit A4). */
  it("names the deck that asks and answers that deck, by click and by voice", async () => {
    const answer = vi.fn(async () => ({ allowed: false, alreadyAnswered: false }));
    const fleet = twoDecks();
    (fleet[1].connection as { agentPermissions?: unknown }).agentPermissions = { revision: 1, requests: [] };
    const { unmount } = render(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={fleet} onNotice={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “build box” (dev@build-a)");
    expect(screen.getByTestId("agent-permission-pane").textContent).toBe("An agent in pane “coder” asked to stop the deck.");
    await act(async () => { expect(answerShownAgentPermission(false, shownAgentPermissionToken())).toBeUndefined(); });
    expect(answer).toHaveBeenLastCalledWith("a", "aa".repeat(16), false);
    unmount();
    answer.mockClear();
    render(<AgentPermissionGate runtime={{ answerAgentPermission: answer }} fleet={fleet} onNotice={vi.fn()} />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_KEEP) }), { detail: 1 });
    });
    expect(answer).toHaveBeenCalledWith("a", "aa".repeat(16), false);
    expect(answer).not.toHaveBeenCalledWith("b", expect.anything(), expect.anything());
  });

  /** Scenario: two decks ask; the user starts saying "let agents" while the first deck's question shows. Before the words are worked out another client answers that deck and the second deck's question takes its place. The spoken answer is refused with a sentence saying the question changed, and the second deck is not answered (PRD #1886 review, Qodo 1 / Greptile P1). */
  it("refuses a spoken answer when the question changed after the words were spoken", async () => {
    const answer = vi.fn(async () => ({ allowed: true, alreadyAnswered: false }));
    const runtime = { answerAgentPermission: answer };
    const { rerender, unmount } = render(<AgentPermissionGate runtime={runtime} fleet={twoDecks()} onNotice={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “build box” (dev@build-a)");
    const declared = shownAgentPermissionToken();
    expect(declared).toBeDefined();
    /* Another client answers deck a: its snapshot drops the question, and deck b's shows. */
    const answeredElsewhere = twoDecks(2, 1);
    (answeredElsewhere[0].connection as { agentPermissions?: unknown }).agentPermissions = { revision: 2, requests: [], stopDeckAllowed: false };
    rerender(<AgentPermissionGate runtime={runtime} fleet={answeredElsewhere} onNotice={vi.fn()} />);
    expect(screen.getByTestId("agent-permission-deck").textContent).toBe("Deck: “lab” (dev@lab-b)");
    let refused: string | undefined;
    await act(async () => { refused = answerShownAgentPermission(true, declared); });
    expect(refused).toBe(AGENT_PERMISSION_CHANGED);
    expect(answer).not.toHaveBeenCalled();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    /* Words spoken with no question on screen answer the one that appeared since with nothing either. */
    await act(async () => { refused = answerShownAgentPermission(true, undefined); });
    expect(refused).toBe(AGENT_PERMISSION_CHANGED);
    expect(answer).not.toHaveBeenCalled();
    /* Words spoken against the question now on screen answer it, on its own deck. */
    await act(async () => { refused = answerShownAgentPermission(false, shownAgentPermissionToken()); });
    expect(refused).toBeUndefined();
    expect(answer).toHaveBeenCalledWith("b", "bb".repeat(16), false);
    unmount();
  });

  /** Scenario: the question opens while the user is typing a key every 300 ms for over a second, `a` among them, then pauses. Nothing is answered while they type, a keyboard press of a button is refused too, and after a full quiet period `a` answers (audit A3). */
  it("arms its keys only after a pause in typing", () => {
    vi.useFakeTimers();
    const onAnswer = vi.fn();
    render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={vi.fn()} />);
    const dialog = screen.getByRole("alertdialog");
    for (const key of ["h", "e", "a", "l", "a", "k", "Enter"]) {
      act(() => { vi.advanceTimersByTime(AGENT_PERMISSION_KEYS_ARM_MS - 100); });
      fireEvent.keyDown(window, { key });
    }
    fireEvent.click(screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_ALLOW) }), { detail: 0 });
    expect(dialog).toHaveAttribute("data-keys-ready", "false");
    expect(onAnswer).not.toHaveBeenCalled();
    act(() => { vi.advanceTimersByTime(AGENT_PERMISSION_KEYS_ARM_MS); });
    expect(dialog).toHaveAttribute("data-keys-ready", "true");
    fireEvent.keyDown(window, { key: "a" });
    expect(onAnswer).toHaveBeenCalledWith(true);
  });

  /** Scenario: read the dialog's stylesheet for a short window. The choices never shrink, and the warning is what gives way, down to a single scrollable line, before the dialog itself has to scroll; the TUI's prompt cuts its warning the same way (PRD #1886 review, Qodo 4; jsdom lays nothing out, so the rules are what is checked). */
  it("lets the warning give way before the choices in a short window", () => {
    const css = readFileSync(resolve("src/styles.css"), "utf8").split("\n");
    const rule = (selector: string) => css.find((line) => line.startsWith(`${selector} {`)) ?? "";
    expect(rule(".confirm-dialog.agent-permission-dialog > *")).toContain("flex-shrink: 0");
    const body = rule(".confirm-dialog.agent-permission-dialog > #agent-permission-body");
    expect(body).toContain("flex-shrink: 1");
    expect(body).toContain("overflow-y: auto");
    expect(body).toContain("min-height: 1.5em");
    render(<AgentPermissionDialog request={request()} onAnswer={vi.fn()} onDismiss={vi.fn()} />);
    const choices = screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_KEEP) }).parentElement;
    expect(choices?.parentElement).toBe(screen.getByRole("alertdialog"));
    expect(choices).toHaveClass("agent-permission-choices");
  });

  /** Scenario: in a window so short (or zoomed so far) that the dialog cannot show both choices, a key finds the question not all in view: `a`, `k`, a keyboard press of a button and a spoken answer answer nothing, the dialog says to enlarge the window or zoom out, and `Esc` still decides later. Once the choices are back in view, the first key arms the keys afresh rather than answering, and after the arm delay `a` answers (PR #2733 audit P2, the TUI's "enlarge the terminal" notice's counterpart; jsdom lays nothing out, so the boxes are given, and `e2e/agent-permission-layout.spec.ts` measures the real layout). */
  it("answers nothing while the question is not all in view, and arms afresh once it is", () => {
    vi.useFakeTimers();
    const onAnswer = vi.fn();
    const onDismiss = vi.fn();
    render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={onDismiss} />);
    const dialog = screen.getByRole("alertdialog");
    const keep = screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_KEEP) });
    const allow = screen.getByRole("button", { name: new RegExp(AGENT_PERMISSION_ALLOW) });
    const box = (top: number, bottom: number) => ({ top, bottom, left: 0, right: 100, width: 100, height: bottom - top, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;
    vi.spyOn(dialog, "getBoundingClientRect").mockReturnValue(box(0, 200));
    let choicesAt = 260;
    vi.spyOn(keep, "getBoundingClientRect").mockImplementation(() => box(choicesAt, choicesAt + 30));
    vi.spyOn(allow, "getBoundingClientRect").mockImplementation(() => box(choicesAt, choicesAt + 30));
    act(() => { vi.advanceTimersByTime(AGENT_PERMISSION_KEYS_ARM_MS); });
    expect(dialog).toHaveAttribute("data-keys-ready", "true");

    act(() => { fireEvent.keyDown(window, { key: "a" }); });
    fireEvent.keyDown(window, { key: "k" });
    fireEvent.click(allow, { detail: 0 });
    expect(answerShownAgentPermission(true, request().requestId)).toBe(AGENT_PERMISSION_NOT_SHOWN);
    expect(onAnswer).not.toHaveBeenCalled();
    expect(screen.getByTestId("agent-permission-too-small")).toHaveTextContent(AGENT_PERMISSION_TOO_SMALL);
    expect(dialog).toHaveAttribute("data-whole", "false");

    choicesAt = 160;
    act(() => { fireEvent.keyDown(window, { key: "a" }); });
    expect(onAnswer).not.toHaveBeenCalled();
    expect(screen.queryByTestId("agent-permission-too-small")).toBeNull();
    expect(dialog).toHaveAttribute("data-keys-ready", "false");
    act(() => { vi.advanceTimersByTime(AGENT_PERMISSION_KEYS_ARM_MS); });
    fireEvent.keyDown(window, { key: "a" });
    expect(onAnswer).toHaveBeenCalledWith(true);

    choicesAt = 260;
    act(() => { fireEvent.keyDown(window, { key: "k" }); });
    expect(onAnswer).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onDismiss).toHaveBeenCalled();
  });

  /** Scenario: a choice drawn over the pane line (as a choice pinned to a scrolling dialog's bottom edge once was) leaves the question not answerable by key, though both choices are inside the dialog (PR #2733 audit P2). */
  it("answers nothing by key while a choice covers an identifying line", () => {
    vi.useFakeTimers();
    const onAnswer = vi.fn();
    render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={vi.fn()} />);
    const dialog = screen.getByRole("alertdialog");
    const box = (top: number, bottom: number) => ({ top, bottom, left: 0, right: 100, width: 100, height: bottom - top, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;
    vi.spyOn(dialog, "getBoundingClientRect").mockReturnValue(box(0, 200));
    vi.spyOn(screen.getByTestId("agent-permission-pane"), "getBoundingClientRect").mockReturnValue(box(120, 140));
    for (const button of screen.getAllByRole("button")) vi.spyOn(button, "getBoundingClientRect").mockReturnValue(box(130, 160));
    act(() => { vi.advanceTimersByTime(AGENT_PERMISSION_KEYS_ARM_MS); });
    act(() => { fireEvent.keyDown(window, { key: "a" }); });
    expect(onAnswer).not.toHaveBeenCalled();
    expect(screen.getByTestId("agent-permission-too-small")).toBeInTheDocument();
  });

  /** Scenario: a dialog so narrow that the sentence "An agent in pane “…” asked to stop the deck." would leave the pane's name past the row's edge shows the TUI's narrow form, `Pane: “coder”`, instead (PR #2733 review M4; jsdom lays nothing out, so the name's place is given). */
  it("names the pane on a line of its own where the sentence leaves no room for the name", () => {
    render(<AgentPermissionDialog request={request()} onAnswer={vi.fn()} onDismiss={vi.fn()} />);
    const pane = screen.getByTestId("agent-permission-pane");
    expect(pane).toHaveTextContent("An agent in pane “coder” asked to stop the deck.");
    const box = (left: number, right: number) => ({ top: 0, bottom: 20, left, right, width: right - left, height: 20, x: left, y: 0, toJSON: () => ({}) }) as DOMRect;
    vi.spyOn(pane, "getBoundingClientRect").mockReturnValue(box(0, 100));
    vi.spyOn(pane.querySelector(".agent-permission-name")!, "getBoundingClientRect").mockReturnValue(box(120, 160));
    act(() => { window.dispatchEvent(new Event("resize")); });
    expect(pane).toHaveTextContent(/^Pane: “coder”$/u);
    expect(pane).toHaveAttribute("title", "Pane: “coder”");
  });

  /** Scenario: read the dialog's stylesheet. The dialog clips rather than scrolls, and nothing is pinned over another part: the choices follow the warning in the dialog's flow (PR #2733 audit P2). */
  it("lays the choices out after the lines rather than over them", () => {
    const css = readFileSync(resolve("src/styles.css"), "utf8").split("\n");
    const rule = (selector: string) => css.find((line) => line.startsWith(`${selector} {`)) ?? "";
    expect(rule(".confirm-dialog.agent-permission-dialog")).toContain("overflow: clip");
    expect(rule(".agent-permission-dialog .agent-permission-choices")).not.toContain("position: sticky");
  });

  /** Scenario: open the dialog for a deck, pane and folder at the length it shows. Each label is a single-line row of its own, outside the warning and the choices, and the stylesheet keeps those rows to one line with an ellipsis (audit A5; jsdom lays nothing out, so the screenshot scenario `agent-permission-long-labels` shows the drawn result). */
  it("gives each label a single line of its own", () => {
    const long = "長".repeat(PANE_NAME_BUDGET);
    render(<AgentPermissionDialog request={request({ paneName: long, folder: "/".concat("Ｗ".repeat(FOLDER_BUDGET)) })} deck={{ name: "n".repeat(200), address: "dev@".concat("h".repeat(200)) }} onAnswer={vi.fn()} onDismiss={vi.fn()} />);
    const labels = ["agent-permission-deck", "agent-permission-pane", "agent-permission-folder"].map((id) => screen.getByTestId(id));
    for (const label of labels) {
      expect(label).toHaveClass("agent-permission-label");
      expect(label.getAttribute("title")).toBe(label.textContent);
      expect(label.closest(".agent-permission-labels")).not.toBeNull();
    }
    const body = document.getElementById("agent-permission-body");
    expect(body?.closest(".agent-permission-labels")).toBeNull();
    for (const button of screen.getAllByRole("button")) expect(button.closest(".agent-permission-labels")).toBeNull();
    const css = readFileSync(resolve("src/styles.css"), "utf8");
    const rule = css.split("\n").find((line) => line.startsWith(".confirm-dialog.agent-permission-dialog p.agent-permission-label {"));
    expect(rule).toContain("white-space: nowrap");
    expect(rule).toContain("text-overflow: ellipsis");
    expect(rule).toContain("overflow: hidden");
    expect(rule).toContain("overflow-wrap: normal");
  });
});
