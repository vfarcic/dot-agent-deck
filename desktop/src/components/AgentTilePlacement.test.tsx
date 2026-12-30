import { render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { createFixtureStartedAgent } from "../data/fixture";
import { StartAgainContext } from "../lib/startAgain";
import { AgentTile } from "./AgentTile";
import { SANDBOX_KEPT_NOTICE, START_AGAIN_NOTICE, START_FAILED_NOTICE } from "../lib/terminalInput";
import { statusFromDaemon } from "../lib/bridge";
import { statusWord } from "../lib/statusWords";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

/// Scenario: A Substrate agent's pane header shows the placement badge in the TUI card's words, follows it through `starting` and `reconnecting`, and a local agent's tile shows none.
it("substrate/pane: shows the Substrate badge with its link state, and none for a local agent", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const card = (placement: string | undefined) => <AgentTile agent={{ ...original, ...{ placement } }} mode="live"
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

/// Scenario: An agent on a cluster deck whose start failed for good is shown as the TUI's card shows it: the badge reads `Substrate · start failed`, the tile carries `Did not start:` with the reason, never `link lost`, and its terminal takes no input and says the agent did not start and that closing it starts over.
it("substrate/pane: an agent whose start failed reads start failed, with its reason, and its terminal takes no input", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const line = "Did not start: the cluster has no room for the agent: no worker has room for the actor";
  render(<AgentTile agent={{ ...original, placement: "Substrate · start failed", startFailedLine: line }} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
  expect(screen.getByTestId("placement-badge-9")).toHaveTextContent("Substrate · start failed");
  expect(screen.getByTestId("start-failed-line-9")).toHaveTextContent(line);
  expect(screen.getByText(START_FAILED_NOTICE)).toBeInTheDocument();
  expect(document.body.textContent).not.toContain("link lost");
});

/// Scenario: The same agent, which the deck says may be started again: where the window can do that, its terminal names Start again and its key; where it cannot, or while the record is the deck's last answer and not its current one, closing it starts over (PRD #2662 M9h).
it("substrate/pane: a terminal names Start again only where the tile offers it", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const agent = { ...original, placement: "Substrate · start failed", startFailedLine: "Did not start: no room", startAgain: true };
  const tile = (can: boolean, held: boolean) => <StartAgainContext.Provider value={can ? vi.fn() : undefined}>
    <AgentTile agent={agent} mode="live" recordFreshness={held ? "held" : undefined}
      onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />
  </StartAgainContext.Provider>;
  const { rerender } = render(tile(true, false));
  expect(screen.getByTestId("terminal-input-status-9")).toHaveTextContent(START_AGAIN_NOTICE);
  for (const [can, held] of [[false, false], [true, true]]) {
    rerender(tile(can, held));
    expect(screen.getByTestId("terminal-input-status-9")).toHaveTextContent(START_FAILED_NOTICE);
  }
});

/// Scenario: An agent on a cluster deck that ended by itself, whose sandbox was kept, is shown as the TUI's card shows it: the badge reads `Substrate · ended`, the tile carries `Ended:` with why and that closing the agent deletes the sandbox, its status reads error, and its terminal takes no input and says the sandbox was kept (PRD #2662 M9b, CLAUDE.md rule 22).
it("substrate/pane: an agent that ended with its sandbox kept says so, reads error, and its terminal takes no input", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const line = "Ended: the agent exited by itself. Its sandbox was kept, with its clone and files. Close the agent to delete it.";
  const ended = { ...original, status: statusFromDaemon("error"), daemonStatus: "error" as const, placement: "Substrate · ended", keptLine: line };
  expect(statusWord(ended)).toBe("error");
  const { container } = render(<AgentTile agent={ended} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
  expect(screen.getByTestId("placement-badge-9")).toHaveTextContent("Substrate · ended");
  expect(screen.getByTestId("kept-line-9")).toHaveTextContent(line);
  expect(screen.getByText(SANDBOX_KEPT_NOTICE)).toBeInTheDocument();
  expect(container.querySelector(".status-label")).toHaveTextContent(/^error$/);
});

/// Scenario: An agent's pane header shows what its sandbox uses, and marks the line once it is close to the limit, with what a person can do then. A record that is the deck's last answer and not its current one shows no use (PRD #2662 M9i).
it("substrate/pane: the header says what the sandbox uses, and when it is close to its limit", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const tile = (use: { sandboxUse?: string; closeToLimit?: boolean; sizeAdvice?: string }, held = false) => <AgentTile agent={{ ...original, placement: "Substrate", ...use }} mode="live" {...(held ? { recordFreshness: "held" as const } : {})}
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />;
  const { rerender } = render(tile({ sandboxUse: "Using 1.3 CPU, 6.1Gi of 8Gi" }));
  expect(screen.getByTestId("sandbox-use-9")).toHaveTextContent(/^Using 1\.3 CPU, 6\.1Gi of 8Gi$/);
  expect(screen.getByTestId("sandbox-use-9")).not.toHaveClass("is-close");
  expect(screen.queryByTestId("size-advice-9")).toBeNull();
  const sizeAdvice = "A running agent keeps its size. Have it push its work, then start a new one with more memory.";
  const close = { sandboxUse: "Using 7.4Gi of 8Gi: close to its limit", closeToLimit: true, sizeAdvice };
  rerender(tile(close));
  expect(screen.getByTestId("size-advice-9")).toHaveTextContent(sizeAdvice);
  expect(screen.getByTestId("sandbox-use-9")).toHaveClass("is-close");
  rerender(tile(close, true));
  expect(screen.queryByTestId("sandbox-use-9")).toBeNull();
  expect(screen.queryByTestId("size-advice-9")).toBeNull();
  rerender(tile({}));
  expect(screen.queryByTestId("sandbox-use-9")).toBeNull();
});

/// Scenario: An agent the daemon took back after DOT Deck restarted shows, in its pane header, the TUI card's two lines: that the deck restarted, and the message that may not have arrived. Its terminal clears the screen and redraws, and its pane is resized; the header still shows both lines, and the terminal never carries them (PRD #2662 M9a, CLAUDE.md rule 22).
it("substrate/pane: the restart lines stay in the pane header whatever the terminal draws", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const lines = [
    "DOT Deck restarted: earlier output is gone; check your last input arrived.",
    "May not have arrived, not sent again: m-oj4hazfz-5d1c2e7a90b34f61",
  ];
  const tile = (transcript: string, rows: number, cols: number) => <AgentTile agent={{ ...original, placement: "Substrate", restartLines: lines, transcript, rows, cols }} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />;
  const { rerender } = render(tile("Ready for a task.\r\n", 30, 90));
  const header = () => [screen.getByTestId("restart-line-9-0"), screen.getByTestId("restart-line-9-1")];
  expect(header().map((line) => line.textContent)).toEqual(lines);
  rerender(tile("\x1b[?1049h\x1b[H\x1b[2JReady for a task.\r\n", 26, 80));
  expect(header().map((line) => line.textContent)).toEqual(lines);
  expect(screen.getByText("synthetic terminal").textContent).not.toContain("DOT Deck restarted");
  rerender(<AgentTile agent={{ ...original, placement: "Substrate" }} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
  expect(screen.queryByTestId("restart-line-9-0")).toBeNull();
});

/// Scenario: An agent whose start failed for good comes from the daemon with the status `error` (it never ran, so no hook ever reported one); its pane header and the Dashboard's status word read error, as the TUI's card does, never working (PRD #2662 M9a, CLAUDE.md rule 22).
it("substrate/pane: an agent whose start failed reads error, not working", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const failed = { ...original, status: statusFromDaemon("error"), daemonStatus: "error" as const, placement: "Substrate · start failed", startFailedLine: "Did not start: the cluster has no room for the agent" };
  expect(statusWord(failed)).toBe("error");
  const { container } = render(<AgentTile agent={failed} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
  const label = container.querySelector(".status-label");
  expect(label).toHaveTextContent(/^error$/);
  expect(label).not.toHaveTextContent(/working|running/);
});

/// Scenario: An agent whose role names an image of its own says so in its pane's header, in the TUI card's words, beside its size. One that runs the deck's image has no such line (PRD #2662).
it("substrate/sizes/013: the header names an image that is not the deck's", () => {
  const original = createFixtureStartedAgent({ id: "9", daemonId: "deck-2662", displayName: "In the cluster", command: "claude", cwd: "/project" });
  const tile = (sandboxImage?: string) => <AgentTile agent={{ ...original, placement: "Substrate", sandboxSize: "2 CPU, 8Gi memory (the deck's default)", ...(sandboxImage ? { sandboxImage } : {}) }} mode="live"
    onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />;
  const { container, rerender } = render(tile());
  expect(container).toHaveTextContent("2 CPU, 8Gi memory");
  expect(container).not.toHaveTextContent("Image:");
  rerender(tile("tools@sha256:1a2b3c4d5e6f… (from the project file)"));
  expect(container).toHaveTextContent("Image: tools@sha256:1a2b3c4d5e6f… (from the project file)");
});
