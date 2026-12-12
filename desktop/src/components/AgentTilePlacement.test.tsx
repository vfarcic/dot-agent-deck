import { render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import { AgentTile } from "./AgentTile";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

/// Scenario: A Substrate agent's pane header shows the placement badge in the TUI card's words, follows it through `starting` and `reconnecting`, and a local agent's tile shows none.
it("substrate/pane: shows the Substrate badge with its link state, and none for a local agent", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const card = (placement: string | undefined) => <AgentTile agent={{ ...original, ...{ placement } }} mode="live"
    tab="terminal" onTabChange={vi.fn()}
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />;
  const { rerender } = render(card(undefined));
  expect(screen.queryByTestId("placement-badge-9")).toBeNull();
  for (const badge of ["Substrate · starting", "Substrate", "Substrate · reconnecting"]) {
    rerender(card(badge));
    expect(screen.getByTestId("placement-badge-9")).toHaveTextContent(badge);
  }
  rerender(card(undefined));
  expect(screen.queryByTestId("placement-badge-9")).toBeNull();
});
