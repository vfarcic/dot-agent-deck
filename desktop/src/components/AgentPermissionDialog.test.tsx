import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import {
  AGENT_PERMISSION_ALLOW,
  AGENT_PERMISSION_BODY,
  AGENT_PERMISSION_KEEP,
  AGENT_PERMISSION_KEYS_ARM_MS,
  AGENT_PERMISSION_TITLE,
  answerShownAgentPermission,
  FOLDER_BUDGET,
  labelLine,
  NO_AGENT_PERMISSION_QUESTION,
  PANE_NAME_BUDGET,
} from "../lib/agentPermissions";
import type { AgentPermissionRequest, DeckFleet } from "../types";
import { AgentPermissionDialog, AgentPermissionGate, pendingAgentPermission } from "./AgentPermissionDialog";

/** The labels and the hostile inputs the deck and the TUI are pinned to. */
const fixture = JSON.parse(readFileSync(resolve("../tests/fixtures/agent-permission-labels.json"), "utf8")) as {
  title: string; body: string; keep: string; allow: string;
  folder_prefix: string; clean_folder_prefix: string; pane_raw: string; clean_pane: string;
  pane_budget: number; folder_budget: number;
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
    expect(answerShownAgentPermission(true)).toBe(NO_AGENT_PERMISSION_QUESTION);
    const onAnswer = vi.fn();
    const { unmount } = render(<AgentPermissionDialog request={request()} onAnswer={onAnswer} onDismiss={vi.fn()} />);
    expect(answerShownAgentPermission(true)).toBeUndefined();
    expect(onAnswer).toHaveBeenCalledWith(true);
    unmount();
    expect(answerShownAgentPermission(false)).toBe(NO_AGENT_PERMISSION_QUESTION);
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
});
