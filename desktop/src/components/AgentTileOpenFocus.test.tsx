import { fireEvent, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import type { NoTerminalState, TerminalCut } from "../lib/terminalInput";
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

function tile(props: { agent?: AgentSession; noTerminal?: NoTerminalState; terminalCut?: TerminalCut } = {}) {
  return (
    <AgentTile
      agent={props.agent ?? agent}
      mode="live"
      noTerminal={props.noTerminal}
      terminalCut={props.terminalCut}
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

/// Scenario (PRD #2829): The keyboard is in the terminal when its daemon stops answering, or when its connection is lost. Once the terminal is back it has the keyboard again.
it.each([
  ["the daemon stopped answering", { noTerminal: unreachable }],
  ["the connection was lost", { terminalCut: "lost" as const }],
])("gives the keyboard back to a terminal that comes back: %s", (_, away) => {
  const { rerender, getByTestId } = render(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile()}</div>);
  getByTestId("keys-7").focus();
  rerender(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile(away)}</div>);
  expect(focused.count).toBe(1);
  rerender(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile()}</div>);
  expect(focused.count).toBe(2);
});

/// Scenario (PRD #2829): The user types into the terminal when its daemon stops answering. The keyboard stays on the notice that takes the terminal's place, inside the part of the pane whose keys are not the app's, and once the terminal is back it has the keyboard again. With the keyboard elsewhere, the notice does not take it.
it("keeps the keyboard where the terminal was while it is away", () => {
  const pane = (props = {}) => <div role="dialog" aria-modal="true" tabIndex={-1}><button data-testid="other">Other</button>{tile(props)}</div>;
  const { rerender, getByTestId } = render(pane());
  getByTestId("keys-7").focus();
  rerender(pane({ noTerminal: unreachable }));
  expect(document.activeElement).toBe(getByTestId("terminal-absent-7"));
  expect(document.activeElement?.closest(".agent-terminal-stack")).not.toBeNull();
  rerender(pane());
  expect(focused.count).toBe(2);

  getByTestId("other").focus();
  rerender(pane({ noTerminal: unreachable }));
  expect(document.activeElement).toBe(getByTestId("other"));
});

/// Scenario (PRD #2829): While the terminal is away the user moves the keyboard to another control. The terminal comes back without taking it.
it("does not take the keyboard back from what the user went to", () => {
  const pane = (props = {}) => <div role="dialog" aria-modal="true" tabIndex={-1}><button data-testid="other">Other</button>{tile(props)}</div>;
  const { rerender, getByTestId } = render(pane());
  getByTestId("keys-7").focus();
  rerender(pane({ noTerminal: unreachable }));
  getByTestId("other").focus();
  rerender(pane());
  expect(focused.count).toBe(1);
  expect(document.activeElement).toBe(getByTestId("other"));
});

/// Scenario (PRD #2829): A terminal whose connection ended says so beside it: while it is opened again it takes keys and says they are held, and once that failed it takes none.
it("says that the terminal's connection ended", () => {
  const { rerender, getByTestId } = render(tile({ terminalCut: "reopening" }));
  expect(getByTestId("terminal-input-status-7")).toHaveTextContent("what you type is sent once it is back");
  rerender(tile({ terminalCut: "lost" }));
  expect(getByTestId("terminal-input-status-7")).toHaveTextContent("You can type again once it is back");
});

/// Scenario: The pane opens for an agent whose terminal is read-only. The disabled terminal is not asked to take focus.
it("does not focus a read-only terminal", () => {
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

  // A control beside the pane that the pane leaves reachable keeps
  // its Ctrl+D (PR #2686 review).
  dialog.remove();
  const peer = document.createElement("button");
  document.body.append(peer);
  peer.focus();
  expect(ctrlD(peer)).toBe(true);
  expect(focused.count).toBe(2);
});

/// Scenario: A pane whose terminal is read-only has no terminal to go back to: Ctrl+D from the pane asks nothing.
it("Ctrl+D asks no focus for a read-only terminal", () => {
  const readOnly = render(<div role="dialog" aria-modal="true" tabIndex={-1}>{tile({ agent: { ...agent, status: "passed" } })}</div>);
  readOnly.getByRole("dialog").focus();
  expect(ctrlD(readOnly.getByRole("dialog"))).toBe(true);
  expect(focused.count).toBe(0);
});
