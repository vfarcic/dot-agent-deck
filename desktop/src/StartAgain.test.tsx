// PRD #2662 M9h: an agent, or a team, that did not start on a deck in a cluster is started again.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { createFixtureSnapshot, createFixtureStartedAgent } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { fixtureRepositoryStartApi, REPLACES_AGENT, REPLACES_STOPPED, REPLACES_TEAM, type FailedStart, type RepositoryStartApi, type ReviewedRepository } from "./lib/repositoryStart";
import { fixtureSubstrateApi } from "./lib/substrate";
import type { DeckRuntimeState, DeckSnapshot, EndedRole } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

const CLUSTER = "deck-cluster";
const URL = "https://github.com/acme/widgets";
const WHY = "Did not start: the cluster has no room for the agent";
const STOPPED = "Stopped: it used more than its 8Gi of memory. What it had not pushed is lost.";
const TEAM: FailedStart = { repository: { url: URL, branch: "next" }, orchestration: "docs", name: "widgets", task: "Fix the build.", branches: { base: "mine/{run}", role: "mine/{run}/{role}" }, size: { cpu: "4" } };

/** The fixture's repository, with a second team, `docs`, and what the failed start was given. */
function apiOf(was: FailedStart): RepositoryStartApi {
  const api = fixtureRepositoryStartApi();
  const { resolve } = api;
  api.failedStart = vi.fn(async () => was);
  api.start = vi.fn(api.start);
  api.resolve = vi.fn(async (deckId, asked) => {
    const found = await resolve(deckId, asked);
    if (asked.command !== undefined) return found;
    const [{ review, start }] = found.starts;
    return { ...found, starts: [{ review, start: { ...start, default: true } }, { review: { ...review, team: "docs" }, start: { ...start, orchestration: "docs" } }] } satisfies ReviewedRepository;
  });
  api.nameBranches = vi.fn(async (_of, start, base, role) => {
    const [{ review }] = (await resolve(CLUSTER, { repository: { url: URL } })).starts;
    return { review: { ...review, team: String(start.orchestration), facts: [{ label: "Base branch", value: base }] }, start: { ...start, branches: { base, role } } };
  });
  return api;
}

function runtimeOf(api: RepositoryStartApi, lists: { startAgain?: boolean; endedRoles?: EndedRole[]; stopped?: boolean }) {
  const { endedRoles, startAgain = true, stopped = false } = lists;
  const agent = { ...createFixtureStartedAgent({ id: "7", daemonId: CLUSTER, displayName: "widgets", command: "claude", cwd: "" }), status: "failed" as const, ...(stopped ? { placement: "Substrate · out of memory", keptLine: STOPPED, sandboxLost: true, outOfMemory: true } : { placement: "Substrate · start failed", startFailedLine: WHY }), ...(startAgain ? { startAgain } : {}) };
  const deck: DeckSnapshot = {
    ...createFixtureSnapshot("connected"),
    agents: endedRoles ? [] : [agent],
    ...(endedRoles ? { endedRoles } : {}),
    connection: { status: "connected", deckId: CLUSTER, socketPath: "dev@cluster", deckKind: "remote", clusterDeck: true },
  };
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return {
    mode: "live",
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
    listDirectories: vi.fn(),
    newAgentOptions: vi.fn(async () => ({ kind: "deck", agents: [{ id: "claude", displayName: "Claude Code", defaultCommand: "claude" }], defaultCommand: "claude", authoringKinds: [] })),
    substrate: fixtureSubstrateApi(),
    repositoryStart: api,
    snapshot: deck,
    fleet: [deck],
  } as unknown as DeckRuntimeState;
}

const planner = (startAgain: boolean): EndedRole => ({
  paneId: "lead", agentId: "7", roleIndex: 0, roleName: "planner", orchestrationId: "team-1", orchestrationName: "docs",
  reason: WHY, headline: `planner: ${WHY}`, lastOutput: [], placement: "Substrate · start failed", ...(startAgain ? { startAgain } : {}),
});

const review = async () => {
  fireEvent.click(await screen.findByTestId("new-agent-start"));
  await screen.findByTestId("repository-review-body");
  const dialog = screen.getByTestId("repository-review");
  await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
  return dialog;
};

describe("Start again (PRD #2662 M9h)", () => {
  beforeEach(() => localStorage.clear());

  /** Scenario: A team did not start, and its exited orchestrator's row on the Dashboard says why once, with Start again. Press it: New agent opens with the repository, branch, size, name and task that start had. Its review opens on the same team, not the project file's default, with its branches named as they were, and says that the team that did not start is closed; Start sends which one it replaces, and the name. */
  it("desktop/start-again/001: a team is started again from its row, as it was given", async () => {
    const api = apiOf(TEAM);
    render(<DeckShell runtime={runtimeOf(api, { endedRoles: [planner(true)] })} initialView={{ kind: "overview" }} />);
    const row = await screen.findByTestId("overview-ended-role");
    expect(within(row).getAllByText(WHY)).toHaveLength(1);
    fireEvent.click(within(row).getByRole("button", { name: "Start again" }));
    await waitFor(() => expect(screen.getByTestId("new-agent-repository")).toHaveValue(URL));
    expect(api.failedStart).toHaveBeenCalledExactlyOnceWith(CLUSTER, "7");
    for (const [field, value] of [["branch", "next"], ["cpu", "4"], ["memory", ""], ["name", "widgets"], ["task", "Fix the build."]]) {
      expect(screen.getByTestId(`new-agent-${field}`)).toHaveValue(value);
    }
    expect(screen.getByTestId("new-agent-team")).toBeChecked();
    expect(document.body).not.toHaveTextContent("Restored what was entered");
    await waitFor(() => expect(screen.getByTestId("new-agent-task")).toHaveFocus());

    const dialog = await review();
    expect(within(dialog).getByTestId("repository-review-team")).toHaveDisplayValue("docs");
    expect(dialog).toHaveTextContent("Base branch: mine/{run}");
    expect(within(dialog).getByTestId("repository-review-closes")).toHaveTextContent(REPLACES_TEAM);
    fireEvent.click(within(dialog).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(api.start).toHaveBeenCalledExactlyOnceWith(CLUSTER, expect.objectContaining({ replaces: "7", name: "widgets", task: "Fix the build." }), expect.any(String), expect.objectContaining({ orchestration: "docs" }), true));
  });

  /** Scenario: One agent did not start. On the Dashboard `t` on its focused row, and in its open pane `t` or its button, open New agent filled in with its command, and the review says that the agent is closed. `t` with Ctrl opens nothing. */
  it("desktop/start-again/001: one agent is started again with t, from its row and its pane", async () => {
    const one: FailedStart = { repository: { url: URL }, command: "claude --model haiku" };
    const api = apiOf(one);
    const { unmount } = render(<DeckShell runtime={runtimeOf(api, {})} initialView={{ kind: "overview" }} />);
    const button = await screen.findByTestId("overview-start-again");
    const row = button.closest("tr")!;
    fireEvent.keyDown(row, { key: "t", ctrlKey: true });
    expect(api.failedStart).not.toHaveBeenCalled();
    fireEvent.keyDown(row, { key: "t" });
    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue("claude --model haiku"));
    expect(screen.getByTestId("new-agent-one")).toBeChecked();
    expect(within(await review()).getByTestId("repository-review-closes")).toHaveTextContent(REPLACES_AGENT);
    unmount();

    render(<DeckShell runtime={runtimeOf(api, {})} initialView={{ kind: "agent", deckId: CLUSTER, agentId: "7", from: "overview" }} />);
    expect(await screen.findByTestId("start-again-7")).toHaveAccessibleName("Start again");
    fireEvent.keyDown(screen.getByTestId("start-again-7"), { key: "t" });
    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue("claude --model haiku"));
  });

  /** Scenario: One agent was stopped at its memory limit. Its row on the Dashboard says so, counts as needing the user, and offers Start again larger, as its pane does. The form says at what it was stopped and what it suggests, with that typed in, which the person changes; the review says that the stopped agent is closed and that its sandbox holds nothing, and Start sends which one it replaces and the size as changed. */
  it("desktop/start-again/002: an agent that ran out of memory is started again larger", async () => {
    const api = apiOf({ repository: { url: URL }, command: "claude", size: { cpu: "4", memory: "16Gi" }, stopped_at: "8Gi" });
    const { unmount } = render(<DeckShell runtime={runtimeOf(api, { stopped: true })} initialView={{ kind: "agent", deckId: CLUSTER, agentId: "7", from: "overview" }} />);
    expect(await screen.findByTestId("start-again-7")).toHaveAccessibleName("Start again larger");
    unmount();
    render(<DeckShell runtime={runtimeOf(api, { stopped: true })} initialView={{ kind: "overview" }} />);
    expect(await screen.findByTestId("overview-over-line")).toHaveTextContent(STOPPED);
    expect(screen.getByTestId("overview-needs-you-count")).toHaveTextContent("1");
    fireEvent.click(screen.getByRole("button", { name: "Start again larger" }));
    expect(await screen.findByTestId("new-agent-stopped-note")).toHaveTextContent("It was stopped at 8Gi. Suggested: 16Gi.");
    await waitFor(() => expect(screen.getByTestId("new-agent-memory")).toHaveValue("16Gi"));
    expect(screen.getByTestId("new-agent-cpu")).toHaveValue("4");
    fireEvent.change(screen.getByTestId("new-agent-memory"), { target: { value: "12Gi" } });
    const dialog = await review();
    expect(within(dialog).getByTestId("repository-review-closes")).toHaveTextContent(REPLACES_STOPPED);
    fireEvent.click(within(dialog).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(api.start).toHaveBeenCalledExactlyOnceWith(CLUSTER, expect.objectContaining({ replaces: "7" }), expect.any(String), expect.anything(), true));
    expect(api.resolve).toHaveBeenLastCalledWith(CLUSTER, expect.objectContaining({ size: { cpu: "4", memory: "12Gi" } }));
  });

  /** Scenario: The deck does not say that a failed start can be made again: an agent another agent asked for, a worker, or a team that was given work. Neither its row nor its pane offers Start again, and `t` does nothing. When the deck refuses to say what a start was given, the app shows why and opens no form. */
  it("desktop/start-again/001: it is offered only where the deck offers it, and a refusal is shown", async () => {
    const api = apiOf(TEAM);
    const { unmount } = render(<DeckShell runtime={runtimeOf(api, { startAgain: false })} initialView={{ kind: "agent", deckId: CLUSTER, agentId: "7", from: "overview" }} />);
    await screen.findByTestId("start-failed-line-7");
    fireEvent.keyDown(document.body, { key: "t" });
    expect(screen.queryByRole("button", { name: "Start again" })).toBeNull();
    unmount();
    const ended = render(<DeckShell runtime={runtimeOf(api, { endedRoles: [planner(false)] })} initialView={{ kind: "overview" }} />);
    await screen.findByTestId("overview-ended-role");
    expect(screen.queryByRole("button", { name: "Start again" })).toBeNull();
    ended.unmount();
    expect(api.failedStart).not.toHaveBeenCalled();

    const gone = "that agent cannot be started again: close it, and start it from the New agent form. Nothing was started.";
    api.failedStart = vi.fn(async () => { throw new Error(gone); });
    render(<DeckShell runtime={runtimeOf(api, {})} initialView={{ kind: "overview" }} />);
    fireEvent.click(await screen.findByTestId("overview-start-again"));
    expect(await screen.findByText(gone)).toBeInTheDocument();
    expect(screen.queryByTestId("new-agent-dialog")).toBeNull();
  });
});
