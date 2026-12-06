import { render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import type { AgentSession } from "../types";
import { AgentTile } from "./AgentTile";

/* The terminal's half is the browser tier's (`desktop/e2e/agent-pane-overlay.spec.ts`
   types into a real xterm); this file pins which openings ask it to focus. */
vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ focusToken }: { focusToken?: number }) => <pre data-testid="viewport" data-focus-token={focusToken ?? 0} />,
}));

const agent = createFixtureStartedAgent({ id: "7", daemonId: "deck-2685", displayName: "Typist", command: "claude", cwd: "/project" });

function tile(props: { presentation: "tile" | "overlay"; agent?: AgentSession; tab?: "terminal" | "card"; terminalFocusToken?: number }) {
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
      evidence={[]}
      onSelect={vi.fn()}
      onTabChange={vi.fn()}
      onTerminalInput={vi.fn(async () => {})}
      onTerminalResize={vi.fn(async () => {})}
      onEvidenceSelect={vi.fn()}
    />
  );
}

const token = () => Number(screen.getByTestId("viewport").dataset.focusToken);

afterEach(() => { document.body.innerHTML = ""; });

/// Scenario: A writable agent's tile is promoted to the open pane, closed, and opened again, then the pane moves to another agent. Each opening asks the terminal to take focus once; closing and moving between agents ask nothing (issue #2685).
it("asks the terminal to focus once per opening of the pane, not on a move between agents", () => {
  const { rerender } = render(tile({ presentation: "tile" }));
  expect(token()).toBe(0);
  rerender(tile({ presentation: "overlay" }));
  expect(token()).toBe(1);
  rerender(tile({ presentation: "tile" }));
  expect(token()).toBe(1);
  rerender(tile({ presentation: "overlay" }));
  expect(token()).toBe(2);
  rerender(tile({ presentation: "overlay", agent: { ...agent, id: "8", displayName: "Next one" } }));
  expect(token()).toBe(2);
});

/// Scenario: A pane mounted already open, as the Dashboard's is, asks once; the palette's Focus request still moves the token on top of it.
it("asks on a pane that mounts open, and keeps the palette's own request", () => {
  const { rerender } = render(tile({ presentation: "overlay" }));
  expect(token()).toBe(1);
  rerender(tile({ presentation: "overlay", terminalFocusToken: 1 }));
  expect(token()).toBe(2);
});

/// Scenario: The pane opens on its Card tab, or for an agent whose terminal is read-only. Neither asks the covered or disabled terminal to take focus.
it("does not ask on the Card tab or for a read-only terminal", () => {
  const { unmount } = render(tile({ presentation: "overlay", tab: "card" }));
  expect(token()).toBe(0);
  unmount();
  render(tile({ presentation: "overlay", agent: { ...agent, status: "passed" } }));
  expect(token()).toBe(0);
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
  expect(token()).toBe(0);
});
