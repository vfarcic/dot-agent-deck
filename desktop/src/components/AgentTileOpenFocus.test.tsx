import { fireEvent, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import type { NoTerminalState } from "../lib/terminalInput";
import type { AgentSession } from "../types";
import { AgentTile } from "./AgentTile";

/* The terminal's half is the browser tier's (`desktop/e2e/agent-pane-overlay.spec.ts`
   types into a real xterm); this file pins which openings ask it to focus.
   The stand-in reacts to `focusToken` exactly as `TerminalViewport` does:
   every change to a positive value, mount included, is one focus. */
const focused = vi.hoisted(() => ({ count: 0, byAgent: {} as Record<string, number> }));
vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId, focusToken = 0 }: { agentId: string; focusToken?: number }) => {
    useEffect(() => {
      if (focusToken <= 0) return;
      focused.count += 1;
      focused.byAgent[agentId] = (focused.byAgent[agentId] ?? 0) + 1;
    }, [agentId, focusToken]);
    return <div className="xterm"><textarea className="xterm-helper-textarea" data-testid={`keys-${agentId}`} /></div>;
  },
}));

const agent = createFixtureStartedAgent({ id: "7", daemonId: "deck-2685", displayName: "Typist", command: "claude", cwd: "/project" });
const unreachable: NoTerminalState = { reason: "unreachable-deck", notice: "The daemon is not answering." };

function tile(props: { agent?: AgentSession; tab?: "terminal" | "card"; noTerminal?: NoTerminalState } = {}) {
  return (
    <AgentTile
      agent={props.agent ?? agent}
      mode="live"
      tab={props.tab ?? "terminal"}
      cardTab={props.tab === "card" ? { needsYou: false, panel: <p>card</p> } : undefined}
      noTerminal={props.noTerminal}
      onTabChange={vi.fn()}
      onTerminalInput={vi.fn(async () => {})}
      onTerminalResize={vi.fn(async () => {})}
    />
  );
}

beforeEach(() => { focused.count = 0; focused.byAgent = {}; });
afterEach(() => { document.body.innerHTML = ""; });

/// Scenario: A writable agent's pane opens, closes and opens again, then the open pane shows another agent. Each opening focuses the terminal once; moving between agents focuses nothing (issue #2685).
it("focuses the terminal once per opening of the pane, not on a move between agents", () => {
  const first = render(tile());
  expect(focused.count).toBe(1);
  first.unmount();
  const { rerender } = render(tile());
  expect(focused.count).toBe(2);
  rerender(tile({ agent: { ...agent, id: "8", displayName: "Next one" } }));
  expect(focused.count).toBe(2);
});

/// Scenario: An open pane loses its terminal (its daemon stops answering) and gets it back. The returning terminal takes no focus, since nobody opened anything (PR #2686 review).
it("does not replay the opening when the pane's terminal comes back", () => {
  const { rerender } = render(tile());
  expect(focused.count).toBe(1);
  rerender(tile({ noTerminal: unreachable }));
  rerender(tile());
  expect(focused.count).toBe(1);
});

/// Scenario: The pane opens on its Card tab, or for an agent whose terminal is read-only. Neither asks the covered or disabled terminal to take focus.
it("does not focus on the Card tab or for a read-only terminal", () => {
  const { unmount } = render(tile({ tab: "card" }));
  expect(focused.count).toBe(0);
  unmount();
  render(tile({ agent: { ...agent, status: "passed" } }));
  expect(focused.count).toBe(0);
});

/// Scenario: A confirmation dialog outside the pane has the keyboard when the pane opens. The pane leaves it there.
it("does not take the keyboard from another dialog", () => {
  const dialog = document.createElement("div");
  dialog.setAttribute("aria-modal", "true");
  const button = document.createElement("button");
  dialog.append(button);
  document.body.append(dialog);
  button.focus();
  expect(document.activeElement).toBe(button);
  render(tile());
  expect(focused.count).toBe(0);
});

const ctrlD = (target: Element) => fireEvent.keyDown(target, { key: "d", ctrlKey: true });

/// Scenario: In the open pane, Ctrl+D moves the keyboard from the terminal to the pane itself, and Ctrl+D again puts it back; while another dialog, or a control beside the pane, has the keyboard, Ctrl+D is not the pane's.
it("Ctrl+D in the open pane switches between its terminal and the pane", () => {
  const { getByTestId, getByRole } = render(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile()}</div>);
  expect(focused.count).toBe(1);
  const keys = getByTestId("keys-7");
  keys.focus();
  expect(ctrlD(keys)).toBe(false);
  expect(document.activeElement).toBe(getByRole("dialog"));
  expect(ctrlD(getByRole("dialog"))).toBe(false);
  expect(focused.count).toBe(2);

  const dialog = document.createElement("div");
  dialog.setAttribute("aria-modal", "true");
  const button = document.createElement("button");
  dialog.append(button);
  document.body.append(dialog);
  button.focus();
  expect(ctrlD(button)).toBe(true);
  expect(focused.count).toBe(2);

  // A control beside the pane that the pane leaves reachable (voice's) keeps
  // its Ctrl+D (PR #2686 review).
  dialog.remove();
  const peer = document.createElement("button");
  document.body.append(peer);
  peer.focus();
  expect(ctrlD(peer)).toBe(true);
  expect(focused.count).toBe(2);
});

/// Scenario: A pane on its Card tab, or one whose terminal is read-only, has no terminal to go back to: Ctrl+D from the pane asks nothing.
it("Ctrl+D asks no focus on the Card tab or for a read-only terminal", () => {
  const { unmount, getByRole } = render(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile({ tab: "card" })}</div>);
  getByRole("dialog").focus();
  expect(ctrlD(getByRole("dialog"))).toBe(true);
  unmount();
  const readOnly = render(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile({ agent: { ...agent, status: "passed" } })}</div>);
  readOnly.getByRole("dialog").focus();
  expect(ctrlD(readOnly.getByRole("dialog"))).toBe(true);
  expect(focused.count).toBe(0);
});
