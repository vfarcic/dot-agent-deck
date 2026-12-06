import { render } from "@testing-library/react";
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
const focused = vi.hoisted(() => ({ count: 0 }));
vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ focusToken = 0 }: { focusToken?: number }) => {
    useEffect(() => {
      if (focusToken > 0) focused.count += 1;
    }, [focusToken]);
    return <pre data-testid="viewport" />;
  },
}));

const agent = createFixtureStartedAgent({ id: "7", daemonId: "deck-2685", displayName: "Typist", command: "claude", cwd: "/project" });
const unreachable: NoTerminalState = { reason: "unreachable-deck", notice: "The daemon is not answering." };

function tile(props: { presentation: "tile" | "overlay"; agent?: AgentSession; tab?: "terminal" | "card"; terminalFocusToken?: number; noTerminal?: NoTerminalState }) {
  return (
    <AgentTile
      agent={props.agent ?? agent}
      presentation={props.presentation}
      showDetails={false}
      mode="live"
      selected={false}
      tab={props.tab ?? "terminal"}
      cardTab={props.tab === "card" ? { needsYou: false, panel: <p>card</p> } : undefined}
      terminalFocusToken={props.terminalFocusToken}
      noTerminal={props.noTerminal}
      evidence={[]}
      onSelect={vi.fn()}
      onTabChange={vi.fn()}
      onTerminalInput={vi.fn(async () => {})}
      onTerminalResize={vi.fn(async () => {})}
      onEvidenceSelect={vi.fn()}
    />
  );
}

beforeEach(() => { focused.count = 0; });
afterEach(() => { document.body.innerHTML = ""; });

/// Scenario: A writable agent's tile is promoted to the open pane, closed, and opened again, then the open pane shows another agent. Each opening focuses the terminal once; closing and moving between agents focus nothing (issue #2685).
it("focuses the terminal once per opening of the pane, not on a move between agents", () => {
  const { rerender } = render(tile({ presentation: "tile" }));
  expect(focused.count).toBe(0);
  rerender(tile({ presentation: "overlay" }));
  expect(focused.count).toBe(1);
  rerender(tile({ presentation: "tile" }));
  expect(focused.count).toBe(1);
  rerender(tile({ presentation: "overlay" }));
  expect(focused.count).toBe(2);
  rerender(tile({ presentation: "overlay", agent: { ...agent, id: "8", displayName: "Next one" } }));
  expect(focused.count).toBe(2);
});

/// Scenario: A pane mounted already open, as the Dashboard's is, focuses once; the palette's Focus request focuses again, and the palette then targeting another agent focuses nothing here (PR #2686 review).
it("focuses a pane that mounts open, keeps the palette's request, and ignores the palette moving on", () => {
  const { rerender } = render(tile({ presentation: "overlay" }));
  expect(focused.count).toBe(1);
  rerender(tile({ presentation: "overlay", terminalFocusToken: 1 }));
  expect(focused.count).toBe(2);
  rerender(tile({ presentation: "overlay", terminalFocusToken: 0 }));
  expect(focused.count).toBe(2);
  rerender(tile({ presentation: "overlay", terminalFocusToken: 2 }));
  expect(focused.count).toBe(3);
});

/// Scenario: A tile whose pane was opened and closed loses its terminal (its daemon stops answering) and gets it back. The returning terminal takes no focus, since nobody opened anything (PR #2686 review).
it("does not replay an old opening when a closed tile's terminal comes back", () => {
  const { rerender } = render(tile({ presentation: "overlay" }));
  rerender(tile({ presentation: "tile" }));
  expect(focused.count).toBe(1);
  rerender(tile({ presentation: "tile", noTerminal: unreachable }));
  rerender(tile({ presentation: "tile" }));
  expect(focused.count).toBe(1);
});

/// Scenario: The pane opens on its Card tab, or for an agent whose terminal is read-only. Neither asks the covered or disabled terminal to take focus.
it("does not focus on the Card tab or for a read-only terminal", () => {
  const { unmount } = render(tile({ presentation: "overlay", tab: "card" }));
  expect(focused.count).toBe(0);
  unmount();
  render(tile({ presentation: "overlay", agent: { ...agent, status: "passed" } }));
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
  render(tile({ presentation: "overlay" }));
  expect(focused.count).toBe(0);
});
