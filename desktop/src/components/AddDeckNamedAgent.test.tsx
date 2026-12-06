import { render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AddDeckDialog, namedAgent } from "./AddDeck";
import { createFixtureFleet, FIXTURE_DAEMON_ID } from "../data/fixture";
import type { DeckDirectoryListing, DeckRuntimeState, NewAgentOptions } from "../types";

const HOME: Extract<DeckDirectoryListing, { kind: "listing" }> = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false };
const AGENTS = [
  { id: "claude", displayName: "Claude Code", defaultCommand: "claude" },
  { id: "codex", displayName: "Codex", defaultCommand: "codex" },
  { id: "pi", displayName: "Pi", defaultCommand: "pi" },
];

function runtime(options: Partial<Extract<NewAgentOptions, { kind: "deck" }>>): DeckRuntimeState {
  const fleet = createFixtureFleet("fleet").slice(0, 1);
  const answer = { kind: "deck" as const, agents: AGENTS, authoringKinds: ["schedule", "dispatcher", "add-deck"], installedAgents: ["claude", "codex"], ...options };
  return {
    snapshot: fleet[0], fleet,
    runAction: vi.fn(async () => ({ ok: true })),
    listDirectories: vi.fn(async () => structuredClone(HOME)),
    newAgentOptions: vi.fn(async () => structuredClone(answer)),
  } as unknown as DeckRuntimeState;
}

beforeEach(() => window.localStorage.clear());

describe("Add a deck with a named agent (issue #2663)", () => {
  /// Scenario: Resolve spoken agent names against the registry. Ids and display names match regardless of case, spacing and a trailing full stop; an uninstalled agent is reported as such; an unknown name matches nothing.
  it("resolves a spoken name to an installed or known agent", () => {
    const installed = AGENTS.slice(0, 2);
    expect(namedAgent("Claude Code.", AGENTS, installed)).toEqual({ agent: AGENTS[0], installed: true });
    expect(namedAgent("CODEX", AGENTS, installed)).toEqual({ agent: AGENTS[1], installed: true });
    expect(namedAgent("pi", AGENTS, installed)).toEqual({ agent: AGENTS[2], installed: false });
    expect(namedAgent("rm -rf ~", AGENTS, installed)).toBeUndefined();
    expect(namedAgent("", AGENTS, installed)).toBeUndefined();
  });

  /// Scenario: Voice asks Add a deck for Claude Code while a default command is configured. The named installed agent's registered command starts on the local daemon in HOME, ahead of the default.
  it("starts the named installed agent's registered command ahead of the default command", async () => {
    const current = runtime({ defaultCommand: "devbox run agent" });
    const onClose = vi.fn();
    render(<AddDeckDialog runtime={current} requestedAgent="Claude Code" onClose={onClose} />);
    await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({
      type: "start_agent", deckId: FIXTURE_DAEMON_ID, authoringKind: "add-deck", command: "claude", cwd: HOME.path,
    })));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  /// Scenario: Voice asks Add a deck for Pi, which the deck knows but is not installed here. Nothing starts; the picker opens and says Pi is not installed.
  it("opens the picker saying a known agent is not installed", async () => {
    const current = runtime({});
    render(<AddDeckDialog runtime={current} requestedAgent="pi" onClose={vi.fn()} />);
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(dialog).findByTestId("add-deck-notice")).toHaveTextContent("Pi is not installed on this machine");
    expect(within(dialog).getByTestId("add-deck-picker")).toBeInTheDocument();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: Voice asks Add a deck for words that name no agent. Nothing starts, and the words are never run as a command; the picker opens and says the deck knows no such agent.
  it("opens the picker for a name the deck does not know, and runs nothing", async () => {
    const current = runtime({ installedAgents: ["codex"] });
    render(<AddDeckDialog runtime={current} requestedAgent="rm -rf ~." onClose={vi.fn()} />);
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(dialog).findByTestId("add-deck-notice")).toHaveTextContent("“rm -rf ~” is not an agent the deck knows");
    expect(current.runAction).not.toHaveBeenCalled();
  });
});
