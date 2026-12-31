import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { exactTextString } from "../lib/exactText";
import { FLEET_LIMITS, fleetLeadingCommandProblem, fleetTypedProblem } from "../lib/fleetLimits";
import { sendPanel, type AgentPageRequest, type AgentPageSendResult } from "../test/agentPage";

afterEach(() => { cleanup(); vi.useRealTimers(); });

/** The page's request is shown in the deck's document; the page cannot supply this dialog. */
async function draw(request: AgentPageRequest) {
  const AgentPageSend = await sendPanel();
  vi.useFakeTimers();
  const onSend = vi.fn(async (_request: AgentPageRequest): Promise<AgentPageSendResult> => ({ ok: true }));
  const onCancel = vi.fn();
  const result = render(<AgentPageSend request={request} onSend={onSend} onCancel={onCancel} />);
  return { ...result, onSend, onCancel };
}

async function ready() { await act(async () => { vi.advanceTimersByTime(600); }); }
const dialog = () => screen.getByRole("dialog");
const send = () => within(dialog()).getByRole("button", { name: /^Send$/i });

describe("desktop/agent-page — the deck's Send panel", () => {
  /// Scenario: a page proposes a text with tabs, control characters, invisible marks or apparent HTML. The deck's own dialog shows the whole exact text as text, makes hidden characters visible and attributes the request to the page.
  it.each([
    ["controls and invisible marks", "Keep\tmain\nthen\u0007stop\u202Ehere\u200B."],
    ["literal marker and markup", 'Use ⟦tab⟧ and <button>Send</button> literally.'],
    ["long text", `START\n${"a".repeat(3900)}\nTAIL: do not omit this`],
  ])("desktop/agent-page/002: %s is shown whole outside the page", async (_kind, text) => {
    const { onSend } = await draw({ text });
    const panel = dialog();
    expect(panel.ownerDocument).toBe(document);
    expect(panel.querySelector("iframe, webview")).toBeNull();
    expect(panel.textContent).toContain(exactTextString(text));
    expect(panel.textContent).toMatch(/(?:page (?:asks|wants|requests)|(?:from|requested by) (?:the )?page)/i);
    expect(panel.textContent).not.toMatch(/(?:DOT Deck|the deck) (?:asks|wants|requests)/i);
    expect(panel.querySelector("button button")).toBeNull();
    expect(onSend).not.toHaveBeenCalled();
  });

  /// Scenario: read a proposed message, wait for the panel to be ready and double-click Send while its callback is still waiting. Exactly one callback receives the original untrimmed text and decision, including tabs and line breaks.
  it.each([undefined, "release-choice"])("desktop/agent-page/003: Send calls back once with exact text and decision %s", async (decision) => {
    const text = "  Keep\tmain\nDo not trim this.  ";
    const request = decision === undefined ? { text } : { text, decision };
    const { onSend } = await draw(request);
    let answer!: (result: AgentPageSendResult) => void;
    onSend.mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
    expect(onSend).not.toHaveBeenCalled();
    await ready();
    const button = send();
    fireEvent.click(button);
    fireEvent.click(button);
    fireEvent.doubleClick(button);
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend).toHaveBeenCalledWith(request);
    await act(async () => { answer({ ok: true }); });
    fireEvent.click(button);
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a page asks to send a message and the user cancels with the button or Escape. The deck dismisses the proposal through onCancel and sends nothing, even after the readiness delay passes.
  it.each(["Cancel", "Escape"])("desktop/agent-page/004: %s sends nothing", async (action) => {
    const { onSend, onCancel } = await draw({ text: "Keep the release" });
    await ready();
    if (action === "Cancel") fireEvent.click(within(dialog()).getByRole("button", { name: /^Cancel$/i }));
    else fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
  });

  /// Scenario: a send request appears while an existing deck control has focus, and an immediate click or Enter arrives. Send does not take focus, presses through 499 milliseconds send nothing, and a fresh click at 500 milliseconds sends once.
  it("desktop/agent-page/005: arrival does not focus Send or accept an accidental immediate confirmation", async () => {
    const previous = document.createElement("button");
    previous.textContent = "Existing deck control";
    document.body.append(previous);
    previous.focus();
    try {
      const { onSend } = await draw({ text: "Ship the release" });
      const button = send();
      expect(button).not.toHaveFocus();
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Enter" });
      fireEvent.keyUp(document.activeElement ?? document.body, { key: "Enter" });
      fireEvent.click(button);
      expect(onSend).not.toHaveBeenCalled();
      await act(async () => { vi.advanceTimersByTime(100); });
      fireEvent.click(button);
      expect(onSend).not.toHaveBeenCalled();
      await act(async () => { vi.advanceTimersByTime(399); });
      fireEvent.click(button);
      expect(onSend).not.toHaveBeenCalled();
      await act(async () => { vi.advanceTimersByTime(1); });
      fireEvent.click(button);
      expect(onSend).toHaveBeenCalledTimes(1);
    } finally { previous.remove(); }
  });

  /// Scenario: a page proposes an empty string, whitespace alone, a text above the fleet limit, a refused character or a command leader after whitespace. The panel explains the same fleet-policy refusal and has no enabled Send action.
  it.each([
    ["empty string", ""],
    ["blank", " \t\n "],
    ["over the character limit", "a".repeat(FLEET_LIMITS.sentText + 1)],
    ["a refused character", "Keep\u200Bmain"],
    ["slash command", " \t/run"],
    ["shell command", "\n!run"],
    ["hash command", " \u00A0#run"],
  ])("desktop/agent-page/007: %s is refused visibly", async (_kind, text) => {
    const { onSend } = await draw({ text });
    await ready();
    const problem = fleetTypedProblem(text, true) ?? fleetLeadingCommandProblem(text);
    if (problem) expect(dialog().textContent).toContain(problem);
    else expect(dialog().textContent).toMatch(/(?:empty|blank|no text|enter (?:some |a )?(?:text|message))/i);
    const button = within(dialog()).queryByRole("button", { name: /^Send$/i });
    if (button) { expect(button).toBeDisabled(); fireEvent.click(button); }
    expect(onSend).not.toHaveBeenCalled();
  });

  /// Scenario: a page proposes exactly the maximum number of Unicode characters, with astral characters taking two UTF-16 code units apiece. The deck offers Send and passes the complete text, applying the existing fleet limit in code points.
  it("desktop/agent-page/007: the exact character limit is accepted without truncation", async () => {
    const text = "🦀".repeat(FLEET_LIMITS.sentText);
    const { onSend } = await draw({ text });
    await ready();
    expect(send()).toBeEnabled();
    fireEvent.click(send());
    expect(onSend).toHaveBeenCalledWith({ text });
  });

  /// Scenario: the user presses Send but the callback refuses because the decision was already answered. The deck keeps the refusal visible instead of implying that the message reached the agent.
  it("desktop/agent-page/008: the callback's refusal is shown to the user", async () => {
    const { onSend } = await draw({ text: "Ship", decision: "release" });
    const reason = "This decision was already answered. Publish a new page to choose again.";
    onSend.mockResolvedValueOnce({ ok: false, reason });
    await ready();
    await act(async () => { fireEvent.click(send()); });
    expect(screen.getByText(reason)).toBeVisible();
    expect(onSend).toHaveBeenCalledTimes(1);
  });
});
