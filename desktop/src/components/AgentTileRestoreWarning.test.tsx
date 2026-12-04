import { render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import { AgentTile } from "./AgentTile";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

/// Scenario: A running agent's record carries a launcher warning, and then the same tile receives a record without it. The tile shows the TUI's exact restart sentence only while the warning is present (journal/restore/136).
it("journal/restore/136: shows the same launcher warning as the TUI and removes it when absent", () => {
  const original = createFixtureStartedAgent({ id: "7", daemonId: "deck-1790", displayName: "Bypassed launcher", command: "/opt/claude", cwd: "/project" });
  const card = (restoreWarning: string | undefined) => <AgentTile agent={{ ...original, ...{ restoreWarning } }} presentation="tile" showDetails={false} mode="live"
    selected={false} tab="terminal" evidence={[]} onSelect={vi.fn()} onTabChange={vi.fn()}
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})}
    onEvidenceSelect={vi.fn()} />;
  const { rerender } = render(card(undefined));
  expect(screen.queryByText(/Won't come back after a restart:/)).toBeNull();
  rerender(card("it was started outside the deck's launcher."));
  expect(screen.getByText("Won't come back after a restart: it was started outside the deck's launcher.")).toBeInTheDocument();
  rerender(card(undefined));
  expect(screen.queryByText(/Won't come back after a restart:/)).toBeNull();
});
