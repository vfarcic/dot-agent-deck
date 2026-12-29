import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureStartedAgent, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "../data/fixture";
import type { AgentSession, DeckActionResult, DeckFleet, DeckRuntimeState, EndedRole } from "../types";
import { actionErrorFrom, StopRefusedError } from "../lib/actionError";
import { STOP_ANYWAY_HINT, STOP_REFUSED_TITLE } from "../lib/stopDaemon";
import { closingDeletes } from "../lib/substrate";
import { AgentOverview, agentKey } from "./AgentOverview";

/**
 * PRD #1223 U4 — closing what the New agent flow creates, from the overview:
 * one agent from its row, and a whole orchestration from its card. Both ask for
 * confirmation first and name the daemon the agent is ON, never the selected one.
 */

/** A role of the `loop` orchestration on `deckId`. */
function role(deckId: string, id: string, roleName: string, roleIndex: number): AgentSession {
  return {
    ...createFixtureStartedAgent({ id, daemonId: deckId, displayName: roleName, command: "claude", cwd: "/home/build/demo-project" }),
    tab: { kind: "orchestration", orchestrationId: "orc-loop", name: "loop", displayTitle: "demo-project-orchestrator-1", roleName, roleIndex, isStartRole: roleIndex === 0, cwd: "/home/build/demo-project" },
    inOrchestration: true,
    incarnation: "listed-process-a",
    paneId: `pane-${id}`,
  };
}

/** The fleet preview, with the remote deck also running a two-role orchestration and a plain agent that shares an id with the local deck's. */
function fleetWithOrchestration(): DeckFleet {
  return createFixtureFleet("fleet").map((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID
    ? { ...deck, agents: [...deck.agents, role(FIXTURE_REMOTE_DAEMON_ID, "41", "planner", 0), role(FIXTURE_REMOTE_DAEMON_ID, "42", "builder", 1)] }
    : deck);
}

function runtime(runAction: DeckRuntimeState["runAction"], fleet: DeckFleet = fleetWithOrchestration()): DeckRuntimeState {
  return {
    mode: "fixture",
    snapshot: fleet[0],
    fleet,
    terminalData: {},
    clearError: vi.fn(),
    runAction,
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    getSettings: vi.fn(),
    saveSettings: vi.fn(),
    testEndpoint: vi.fn(),
    setZoom: vi.fn(async (level: number) => level),
  } as DeckRuntimeState;
}

const row = (deckId: string, agentId: string) => screen.getByTestId(`overview-agent-${agentKey({ daemonId: deckId, id: agentId })}`);
const confirmation = () => screen.queryByRole("alertdialog");

/// Scenario: A cluster deck's orchestration shows Substrate beside its orchestrator and its worker in the table. After a clear replaces the worker, the replacement keeps the same mark.
it("substrate/pane/001: an orchestration in Substrate keeps each role's mark after clear", () => {
  const placed = (workerId: string): DeckFleet => createFixtureFleet("fleet").map((deck) => ({
    ...deck,
    agents: deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID
      ? [{ ...role(FIXTURE_REMOTE_DAEMON_ID, "41", "orchestrator", 0), placement: "Substrate" }, { ...role(FIXTURE_REMOTE_DAEMON_ID, workerId, "worker", 1), placement: "Substrate" }]
      : [],
  }));
  const view = render(<AgentOverview runtime={runtime(vi.fn(), placed("42"))} onNavigate={vi.fn()} />);
  const check = (workerId: string) => {
    expect(within(row(FIXTURE_REMOTE_DAEMON_ID, workerId)).getByText("Substrate")).toBeVisible();
    expect(within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).getByText("Substrate")).toBeVisible();
    expect(screen.getAllByText("Substrate")).toHaveLength(2);
  };
  check("42");
  view.rerender(<AgentOverview runtime={runtime(vi.fn(), placed("43"))} onNavigate={vi.fn()} />);
  expect(screen.queryByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_REMOTE_DAEMON_ID, id: "42" })}`)).toBeNull();
  check("43");
});

/// Scenario: On a deck whose agents run in Substrate, press Close on a role, then close the whole orchestration. Each question says that closing deletes the sandbox, or the sandboxes, and everything in it, and offers no worktree to keep. What the deck says of the branches the team leaves is shown where the question closes the whole team, and not where it closes one role, the orchestrator included; Close orchestration in a role's question opens the team's. The same question on a deck outside a cluster says nothing of sandboxes and asks about the worktree.
it("substrate/work/003: closing agents in Substrate says their sandboxes are deleted and offers no worktree", async () => {
  // As the deck answers: only a close of the whole team leaves its branches.
  const preview = vi.fn(async (_deckId: string, panes: { paneId: string }[]) => ({ kept: null, keepWorktree: null, leftBranches: panes.length > 1 ? { note: "The team's branches stay.", command: "git push" } : null }));
  const ask = (placement: string | undefined, open: () => void) => {
    const fleet = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => (agent.tab.kind === "orchestration" && placement ? { ...agent, placement } : agent)) }));
    const view = render(<AgentOverview runtime={{ ...runtime(vi.fn(), fleet), previewWorktreeClose: preview } as unknown as DeckRuntimeState} onNavigate={vi.fn()} />);
    open();
    return view;
  };
  const closeRole = () => fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42")).getByTestId("overview-stop-agent"));
  const closeLead = () => fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).getByTestId("overview-stop-agent"));
  const closeTeam = () => fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42").closest<HTMLElement>(".overview-card, .overview-group")!).getByTestId("overview-close-orchestration"));
  const one = "The agent's sandbox and everything in it will be deleted.";
  const team = "The agents' sandboxes and everything in them will be deleted.";

  let view = ask("Substrate", closeRole);
  expect(confirmation()).toHaveTextContent(one);
  expect(within(confirmation()!).queryByRole("checkbox")).toBeNull();
  await waitFor(() => expect(confirmation()).not.toHaveTextContent("Checking"));
  expect(preview).toHaveBeenCalledTimes(1);
  expect(screen.queryByTestId("left-branches")).toBeNull();
  view.unmount();
  // Either role's question is about that role; Close orchestration asks the team's own.
  for (const open of [closeLead, closeRole]) {
    view = ask("Substrate", open);
    await waitFor(() => expect(within(confirmation()!).getByRole("button", { name: "Close agent" })).toBeEnabled());
    expect(confirmation()).toHaveTextContent(one);
    expect(confirmation()).not.toHaveTextContent(team);
    expect(screen.queryByTestId("left-branches")).toBeNull();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close orchestration" }));
    expect(confirmation()).toHaveTextContent(team);
    expect(await screen.findByTestId("left-branches")).toHaveTextContent("The team's branches stay.");
    expect(within(confirmation()!).getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close all 2 roles"]);
    view.unmount();
  }
  view = ask("Substrate", closeTeam);
  expect(confirmation()).toHaveTextContent(team);
  expect(within(confirmation()!).queryByRole("checkbox")).toBeNull();
  expect(await screen.findByTestId("left-branches")).toHaveTextContent("The team's branches stay.");
  expect(preview).toHaveBeenCalled();
  view.unmount();
  preview.mockClear();
  ask(undefined, closeRole);
  expect(confirmation()).not.toHaveTextContent("sandbox");
  await waitFor(() => expect(preview).toHaveBeenCalled());
});

function instances(): DeckFleet {
  return createFixtureFleet("fleet").filter((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID).map((deck) => ({
    ...deck,
    agents: [
      role(FIXTURE_REMOTE_DAEMON_ID, "orch", "orchestrator", 0),
      { ...role(FIXTURE_REMOTE_DAEMON_ID, "first", "reviewer-1", 1), status: "idle" as const, daemonStatus: "idle" as const },
      role(FIXTURE_REMOTE_DAEMON_ID, "second", "reviewer-2", 1),
    ],
  }));
}

describe("orchestration/on-demand/010: open instances in the orchestration view", () => {
  /// Scenario: The daemon lists the orchestrator and two reviewer instances sharing the declared reviewer's role index. The orchestration view shows both by name, including the first's Idle status, and a later listing without reviewer-1 removes only its row.
  it("shows both instance names and removes a closed instance without a declared-role slot", () => {
    const fleet = instances();
    const runAction = vi.fn();
    const view = render(<AgentOverview runtime={runtime(runAction, fleet)} onNavigate={vi.fn()} />);
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "orch")).toHaveTextContent("orchestrator");
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "first")).toHaveTextContent("reviewer-1");
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "first")).toHaveTextContent(/idle/i);
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "second")).toHaveTextContent("reviewer-2");
    expect(screen.queryByText("reviewer", { exact: true })).toBeNull();
    expect(screen.queryByText("coder", { exact: true })).toBeNull();
    const remaining = fleet.map((deck) => ({ ...deck, agents: deck.agents.filter((agent) => agent.id !== "first") }));
    view.rerender(<AgentOverview runtime={runtime(runAction, remaining)} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId(`overview-agent-${agentKey({ daemonId: FIXTURE_REMOTE_DAEMON_ID, id: "first" })}`)).toBeNull();
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "second")).toHaveTextContent("reviewer-2");
    expect(row(FIXTURE_REMOTE_DAEMON_ID, "orch")).toHaveTextContent("orchestrator");
  });

  /// Scenario: The daemon lists reviewer-10 before reviewer-2 and reports that reviewer-3 and reviewer-4 crashed while reviewer-2 still runs. The view orders the live instances by number and shows a crashed row for each of reviewer-3 and reviewer-4, though they share reviewer-2's role index.
  it("orders sibling instances by number and shows every crashed instance beside a live one", () => {
    const fleet = instances().map((deck) => ({
      ...deck,
      agents: [deck.agents[0], role(FIXTURE_REMOTE_DAEMON_ID, "tenth", "reviewer-10", 1), deck.agents[2]],
      endedRoles: ["reviewer-4", "reviewer-3"].map((roleName, n) => ({ paneId: `pane-dead-${n}`, agentId: `dead-${n}`, roleIndex: 1, roleName, orchestrationId: "orc-loop", orchestrationName: "loop", reason: "exited with status 1", headline: "", lastOutput: [] })),
    }));
    render(<AgentOverview runtime={runtime(vi.fn(), fleet)} onNavigate={vi.fn()} />);
    const names = screen.getAllByRole("row").map((r) => r.textContent ?? "").filter((text) => /reviewer-\d+/.test(text)).map((text) => /reviewer-\d+/.exec(text)![0]);
    expect(names).toEqual(["reviewer-2", "reviewer-10", "reviewer-3", "reviewer-4"]);
    expect(screen.getAllByTestId("overview-ended-role")).toHaveLength(2);
  });

  /// Scenario: Close reviewer-2 using its orchestration row. A confirmation naming that instance opens, nothing is sent until Close agent is pressed, and then only reviewer-2 is stopped on its own daemon.
  it("closes only the chosen instance through its button", async () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    render(<AgentOverview runtime={runtime(runAction, instances())} onNavigate={vi.fn()} />);
    fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "second")).getByTestId("overview-stop-agent"));
    expect(confirmation()).toHaveTextContent("reviewer-2");
    expect(runAction).not.toHaveBeenCalled();
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close agent" })));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "second", incarnation: "listed-process-a" });
    expect(confirmation()).toBeNull();
  });

});

describe("closing roles that ended or did not start (PRD #2662)", () => {
  const ended = (roleIndex: number, roleName: string, placement?: string): EndedRole => ({ paneId: `pane-ended-${roleIndex}`, agentId: `ended-${roleIndex}`, roleIndex, roleName, orchestrationId: "orc-loop", orchestrationName: "loop", reason: "Did not start", headline: "", lastOutput: [], ...(placement ? { placement } : {}) });
  const close = async (live: string[], endedRoles: EndedRole[]) => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const fleet = instances().map((deck) => ({ ...deck, connection: { ...deck.connection, incarnation: "listed-process-a" }, agents: deck.agents.filter((agent) => live.includes(agent.id)), endedRoles }));
    render(<AgentOverview runtime={runtime(runAction, fleet)} onNavigate={vi.fn()} />);
    fireEvent.click(screen.getByTestId("overview-close-orchestration"));
    const said = confirmation()!.textContent!;
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: /^Close (all|1)/ })));
    return { runAction, said };
  };
  const stopped = (agentId: string, name: string) => ({ agentId, name, incarnation: "listed-process-a" });

  /// Scenario: A team in a cluster has a live orchestrator and a coder that did not start. Close on its group names both roles, says their sandboxes are deleted, and stops both.
  it("closes a role that did not start beside a live one", async () => {
    const { runAction, said } = await close(["orch"], [ended(1, "coder", "Substrate · start failed")]);
    expect(said).toContain("all 2 of its roles: orchestrator, coder");
    expect(said).toContain(closingDeletes(true));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, roles: [stopped("orch", "orchestrator"), stopped("ended-1", "coder")] });
  });

  /// Scenario: No role of a team started. Its group still has Close, which stops every one of them on the deck that lists them.
  it("closes a team with no live role", async () => {
    const { runAction, said } = await close([], [ended(0, "planner", "Substrate · start failed"), ended(1, "coder", "Substrate · start failed")]);
    expect(said).toContain(closingDeletes(true));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, roles: [stopped("ended-0", "planner"), stopped("ended-1", "coder")] });
  });
});

describe("closing an on-demand instance asks the TUI's question (issue #929)", () => {
  /** An orchestrator, an instance and a DECLARED role named like one, on the remote deck. */
  function onDemandFleet(): DeckFleet {
    const tabOf = (agent: AgentSession, onDemandInstance?: boolean): AgentSession => ({ ...agent, tab: { ...agent.tab, ...(onDemandInstance ? { onDemandInstance } : {}) } as AgentSession["tab"] });
    return createFixtureFleet("fleet").filter((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID).map((deck) => ({
      ...deck,
      agents: [
        tabOf(role(FIXTURE_REMOTE_DAEMON_ID, "orch", "orchestrator", 0)),
        tabOf(role(FIXTURE_REMOTE_DAEMON_ID, "instance", "reviewer-2", 1), true),
        tabOf(role(FIXTURE_REMOTE_DAEMON_ID, "declared", "tester-1", 2)),
      ],
    }));
  }
  const askToClose = (id: string, fleet = onDemandFleet()) => {
    render(<AgentOverview runtime={runtime(vi.fn(), fleet)} onNavigate={vi.fn()} />);
    fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, id)).getByTestId("overview-stop-agent"));
    return confirmation()!;
  };

  /// Scenario: Press Close on reviewer-2, which the daemon lists as an on-demand instance. The dialog asks "Close this instance only?", names reviewer-2, says the rest of the orchestration keeps running, and does not say a role goes missing.
  it("asks to close this instance only and says the rest keeps running", () => {
    const dialog = askToClose("instance");
    expect(within(dialog).getByRole("heading")).toHaveTextContent(/^Close this instance only\?$/);
    expect(dialog).toHaveTextContent("Close agent stops only reviewer-2; the rest of demo-project-orchestrator-1 keeps running.");
    expect(dialog).not.toHaveTextContent("one role short");
    expect(within(dialog).getByRole("button", { name: "Close agent" })).toHaveClass("leads");
  });

  /// Scenario: Press Close on tester-1, a declared role whose name only looks like an instance's. The dialog keeps the declared role's words: its own name in the title, and the orchestration left one role short.
  it("still says one role short for a declared role named like an instance", () => {
    const dialog = askToClose("declared");
    expect(within(dialog).getByRole("heading")).toHaveTextContent(/^Close tester-1\?$/);
    expect(dialog).toHaveTextContent("Close agent stops only tester-1, leaving demo-project-orchestrator-1 one role short; its other roles keep running.");
  });

  /// Scenario: The deck reports no orchestration id, so only Close agent is offered. The instance's dialog still asks the instance question and says the rest keeps running.
  it("says the same when the deck reports no orchestration id", () => {
    const fleet = onDemandFleet().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, tab: { ...agent.tab, orchestrationId: undefined } as AgentSession["tab"] })) }));
    const dialog = askToClose("instance", fleet);
    expect(within(dialog).getByRole("heading")).toHaveTextContent(/^Close this instance only\?$/);
    expect(dialog).toHaveTextContent("This closes only this instance; the rest of the orchestration keeps running.");
    expect(dialog).not.toHaveTextContent("one role short");
  });
});

describe("stopping from the overview (PRD #1223 U4)", () => {
  /** Scenario: close a remote dispatched agent or its whole team. The confirmation names the worktree the daemon predicts will be kept; an ordinary close has no warning, and an inconclusive probe does not claim confirmed uncommitted changes. */
  it.each(["agent", "orchestration"] as const)("previews the kept worktree before closing a remote %s", async (kind) => {
    const path = "/home/build/project-dispatch-1674";
    const preview = vi.fn<NonNullable<DeckRuntimeState["previewWorktreeClose"]>>(async () => ({ kept: { path, confirmed_dirty: true }, keepWorktree: null }));
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const rt = { ...runtime(runAction), previewWorktreeClose: preview };
    render(<AgentOverview runtime={rt} onNavigate={vi.fn()} />);
    const open = () => fireEvent.click(kind === "agent"
      ? within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).getByTestId("overview-stop-agent")
      : screen.getByRole("button", { name: "Close demo-project-orchestrator-1 orchestration" }));
    open();
    await waitFor(() => expect(confirmation()).toHaveTextContent(path));
    expect(confirmation()).toHaveTextContent("Uncommitted work here is KEPT, not deleted:");
    expect(preview).toHaveBeenCalledWith(FIXTURE_REMOTE_DAEMON_ID, kind === "agent" ? ["pane-41"] : ["pane-41", "pane-42"], "listed-process-a");
    expect(runAction).not.toHaveBeenCalled();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Cancel" }));

    preview.mockResolvedValueOnce({ kept: { path, confirmed_dirty: false }, keepWorktree: null });
    open();
    await waitFor(() => expect(confirmation()).toHaveTextContent("Uncommitted work here, if any, is KEPT:"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Cancel" }));

    preview.mockResolvedValueOnce({ kept: null, keepWorktree: null });
    open();
    await waitFor(() => expect(within(confirmation()!).getByRole("button", { name: kind === "agent" ? "Close agent" : "Close all 2 roles" })).toBeEnabled());
    expect(confirmation()).not.toHaveTextContent("KEPT");
    expect(within(confirmation()!).queryByRole("checkbox")).toBeNull();
  });

  /**
   * Scenario (issues #1958 and #2436): close a remote dispatched agent, or its
   * whole team, whose deck can keep the worktree. The confirmation shows an
   * unticked "Keep the worktree" checkbox and no extra keep button; ticking it
   * and pressing the close sends the stop with `keepWorktree: true` — for an
   * orchestration, one `stop_orchestration` the crate fans out to every role
   * with the keep.
   */
  it.each(["agent", "orchestration"] as const)("offers a close that keeps the worktree of a remote %s and sends the keep", async (kind) => {
    const path = "/home/build/project-dispatch-1958";
    const preview = vi.fn<NonNullable<DeckRuntimeState["previewWorktreeClose"]>>(async () => ({ kept: null, keepWorktree: path }));
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    render(<AgentOverview runtime={{ ...runtime(runAction), previewWorktreeClose: preview }} onNavigate={vi.fn()} />);
    fireEvent.click(kind === "agent"
      ? within(row(FIXTURE_REMOTE_DAEMON_ID, "42")).getByTestId("overview-stop-agent")
      : screen.getByRole("button", { name: "Close demo-project-orchestrator-1 orchestration" }));
    const close = kind === "agent" ? "Close agent" : "Close all 2 roles";
    const keep = await within(confirmation()!).findByRole("checkbox", { name: "Keep the worktree" });
    expect(keep).not.toBeChecked();
    expect(within(confirmation()!).getAllByRole("button").map((button) => button.textContent)).toEqual(kind === "agent" ? ["Cancel", close, "Close orchestration"] : ["Cancel", close]);
    expect(runAction).not.toHaveBeenCalled();
    fireEvent.click(keep);
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: close })));
    expect(runAction).toHaveBeenCalledExactlyOnceWith(kind === "agent"
      ? { type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "42", incarnation: "listed-process-a", keepWorktree: true }
      : { type: "stop_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, roles: [{ agentId: "41", name: "planner", incarnation: "listed-process-a" }, { agentId: "42", name: "builder", incarnation: "listed-process-a" }], keepWorktree: true });
    expect(confirmation()).toBeNull();
  });

  /**
   * Scenario (issue #2436): press Close on the orchestrator's row (planner).
   * The confirmation names the orchestration and both its roles, and offers
   * Close agent and Close orchestration, leading with Close orchestration.
   * Pressing it asks the group's own question, and confirming that sends one
   * `stop_orchestration` over both roles.
   */
  it("leads the orchestrator's close with closing the whole orchestration", async () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    render(<AgentOverview runtime={runtime(runAction)} onNavigate={vi.fn()} />);
    fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).getByTestId("overview-stop-agent"));
    expect(confirmation()).toHaveTextContent("Close orchestration stops every role of demo-project-orchestrator-1 on dev@build-box — all 2 of its roles: planner, builder.");
    expect(confirmation()).toHaveTextContent("Close agent stops only planner, the orchestrator, leaving the other roles with nothing coordinating them.");
    const whole = within(confirmation()!).getByRole("button", { name: "Close orchestration" });
    expect(whole).toHaveClass("leads");
    expect(within(confirmation()!).getByRole("button", { name: "Close agent" })).not.toHaveClass("leads");
    fireEvent.click(whole);
    expect(runAction).not.toHaveBeenCalled();
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close all 2 roles" })));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_orchestration", deckId: FIXTURE_REMOTE_DAEMON_ID, roles: [{ agentId: "41", name: "planner", incarnation: "listed-process-a" }, { agentId: "42", name: "builder", incarnation: "listed-process-a" }] });
    expect(confirmation()).toBeNull();
  });

  /**
   * Scenario (Qodo, PR #2437): the deck reports two orchestration roles with no
   * orchestration id, so the app cannot tell which roles belong together.
   * Pressing Close on one row offers only Close agent, with the warning that
   * the other roles keep running, and never a Close orchestration that would
   * stop that one role alone.
   */
  it("offers no whole-orchestration close when the deck reports no orchestration id", () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const idless = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => agent.tab.kind === "orchestration" ? { ...agent, tab: { ...agent.tab, orchestrationId: undefined } } : agent) }));
    render(<AgentOverview runtime={runtime(runAction, idless)} onNavigate={vi.fn()} />);
    fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42")).getByTestId("overview-stop-agent"));
    expect(confirmation()).toHaveTextContent("This closes only this role, leaving the orchestration one role short. Other roles keep running.");
    expect(within(confirmation()!).getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close agent"]);
  });

  /**
   * Scenario (issue #2436): press Close on a worker's row (builder). The
   * confirmation says Close agent leaves the orchestration one role short and
   * leads with it; Close orchestration is offered beside it. Pressing Close
   * agent stops the builder alone.
   */
  it("leads a worker's close with closing only that agent", async () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    render(<AgentOverview runtime={runtime(runAction)} onNavigate={vi.fn()} />);
    fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42")).getByTestId("overview-stop-agent"));
    expect(confirmation()).toHaveTextContent("Close agent stops only builder, leaving demo-project-orchestrator-1 one role short; its other roles keep running.");
    expect(confirmation()).toHaveTextContent("Close orchestration stops every role of demo-project-orchestrator-1 on dev@build-box — all 2 of its roles: planner, builder.");
    const one = within(confirmation()!).getByRole("button", { name: "Close agent" });
    expect(one).toHaveClass("leads");
    expect(within(confirmation()!).getByRole("button", { name: "Close orchestration" })).not.toHaveClass("leads");
    await act(async () => fireEvent.click(one));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "42", incarnation: "listed-process-a" });
  });

  /**
   * Scenario: on the fleet, press the stop control on the planner role's row —
   * an agent on the REMOTE deck. A confirmation names the agent and that daemon;
   * Cancel sends nothing. Pressed again and confirmed, it sends one
   * `stop_agent` naming the remote deck, agent id and the process captured when the confirmation opened, even if a refreshed row belongs to a successor.
   */
  it("confirms a stop and sends it to the daemon the agent is on", async () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const { rerender } = render(<AgentOverview runtime={runtime(runAction)} onNavigate={vi.fn()} />);

    const stop = within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).getByTestId("overview-stop-agent");
    expect(stop).toHaveAccessibleName("Close planner agent");
    expect(stop).toHaveAttribute("title", "Close planner");
    fireEvent.click(stop);
    expect(confirmation()).toHaveTextContent("Close planner?");
    expect(confirmation()).toHaveTextContent("dev@build-box");
    expect(confirmation()).toHaveTextContent("Close agent stops only planner, the orchestrator, leaving the other roles with nothing coordinating them.");
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Cancel" }));
    expect(confirmation()).toBeNull();
    expect(runAction).not.toHaveBeenCalled();

    fireEvent.click(stop);
    const successor = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: "successor-process-b" })) }));
    rerender(<AgentOverview runtime={runtime(runAction, successor)} onNavigate={vi.fn()} />);
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close agent" })));

    expect(runAction).toHaveBeenCalledTimes(1);
    expect(runAction).toHaveBeenCalledWith({ type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "41", incarnation: "listed-process-a" });
    expect(confirmation()).toBeNull();
  });

  /**
   * Scenario: press Close on the orchestration's card. The confirmation says
   * plainly that it stops EVERY role and names both; confirmed, one
   * `stop_orchestration` names the remote deck and both roles with their
   * names. Every orchestration card offers a Close; a plain agent's group
   * offers none. A refresh after opening the confirmation must preserve each captured role's incarnation.
   */
  it("confirms closing an orchestration, naming every role, and stops them all on its deck", async () => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const { rerender } = render(<AgentOverview runtime={runtime(runAction)} onNavigate={vi.fn()} />);

    const remoteGroup = screen.getAllByTestId("daemon-group").find((group) => group.getAttribute("data-daemon-id") === FIXTURE_REMOTE_DAEMON_ID)!;
    const orchestrationCards = [...remoteGroup.querySelectorAll("[data-group-kind='orchestration']")];
    expect(within(remoteGroup).getAllByTestId("overview-close-orchestration")).toHaveLength(orchestrationCards.length);
    const closes = [within(remoteGroup).getByRole("button", { name: "Close demo-project-orchestrator-1 orchestration" })];
    const plainCards = [...remoteGroup.querySelectorAll("[data-group-kind]")].filter((card) => card.getAttribute("data-group-kind") !== "orchestration");
    expect(plainCards.length).toBeGreaterThan(0);
    for (const card of plainCards) expect(within(card as HTMLElement).queryByTestId("overview-close-orchestration")).toBeNull();
    expect(closes[0]).toHaveAccessibleName("Close demo-project-orchestrator-1 orchestration");
    fireEvent.click(closes[0]);
    const dialog = confirmation()!;
    expect(dialog).toHaveTextContent("Close demo-project-orchestrator-1?");
    expect(dialog).toHaveTextContent("This stops every role of this orchestration on dev@build-box — all 2 of its roles: planner, builder.");
    const successor = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: "successor-process-b" })) }));
    rerender(<AgentOverview runtime={runtime(runAction, successor)} onNavigate={vi.fn()} />);
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Close all 2 roles" })));

    expect(runAction).toHaveBeenCalledWith({
      type: "stop_orchestration",
      deckId: FIXTURE_REMOTE_DAEMON_ID,
      roles: [{ agentId: "41", name: "planner", incarnation: "listed-process-a" }, { agentId: "42", name: "builder", incarnation: "listed-process-a" }],
    });
  });

  /**
   * Scenario: confirm a stop the daemon takes its time over. While it is in
   * flight the confirmation's button is disabled and reads Stopping…, so a
   * second press sends nothing; once the daemon answers the dialog closes. A
   * refusal closes it too — the runtime files it under its global error — and
   * nothing is thrown out of the screen.
   */
  it("disables the confirmation while the stop is in flight, and survives a refusal", async () => {
    let settle!: (outcome: "ok" | "refused") => void;
    const runAction = vi.fn(() => new Promise<DeckActionResult>((resolve, reject) => {
      settle = (outcome) => (outcome === "ok" ? resolve({ ok: true }) : reject(new Error("daemon returned error: no such agent")));
    }));
    render(<AgentOverview runtime={runtime(runAction)} onNavigate={vi.fn()} />);

    fireEvent.click(within(row(FIXTURE_DAEMON_ID, "planner")).getByTestId("overview-stop-agent"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close agent" }));
    const busy = within(confirmation()!).getByRole("button", { name: "Stopping…" });
    expect(busy).toBeDisabled();
    fireEvent.click(busy);
    expect(runAction).toHaveBeenCalledTimes(1);
    expect(runAction).toHaveBeenCalledWith({ type: "stop_agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner" });

    await act(async () => settle("refused"));
    expect(confirmation()).toBeNull();
  });
});

describe("stopping a whole daemon from its card (issue #1073)", () => {
  /** A deck's card, by the name its header shows: "Local daemon" for this machine's, the address for a remote one. */
  const card = (deckId: string) => {
    const name = deckId === FIXTURE_DAEMON_ID ? "Local daemon" : deckId;
    const found = screen.getAllByTestId("daemon-group").find((section) => within(section).getByTestId("daemon-identity").textContent === name);
    if (!found) throw new Error(`no card for ${name}`);
    return found;
  };
  const live = (runAction: DeckRuntimeState["runAction"], fleet: DeckFleet = createFixtureFleet("fleet")) => ({ ...runtime(runAction, fleet), mode: "live" as const });

  /** Scenario: With the local daemon selected, Stop daemon on a remote daemon's card asks first, naming that daemon, and then stops THAT daemon rather than the selected one. */
  it("stops the daemon whose card it was pressed on, not the selected one", async () => {
    const runAction = vi.fn(async () => ({ ok: true, message: "Daemon stopped." }) as DeckActionResult);
    const deck = live(runAction);
    expect(deck.snapshot.connection.deckId).toBe(FIXTURE_DAEMON_ID);
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-stop"));
    expect(confirmation()).toHaveTextContent(`Stop the daemon on ${FIXTURE_REMOTE_DAEMON_ID}?`);
    expect(runAction).not.toHaveBeenCalled();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));

    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "stop_daemon", deckId: FIXTURE_REMOTE_DAEMON_ID }));
    expect(runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: A remote daemon accepts the stop but has not gone yet when the app stops waiting; the Dashboard shows the daemon's own "still shutting down" sentence, naming the daemon, until it is dismissed. */
  it("says what the stop did, naming the daemon", async () => {
    const still = "The daemon accepted the stop and is still shutting down; its agents are being closed.";
    const runAction = vi.fn(async () => ({ ok: true, message: still }) as DeckActionResult);
    render(<AgentOverview runtime={live(runAction)} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-stop"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));

    const notice = await screen.findByTestId("overview-daemon-notice");
    expect(notice).toHaveTextContent(`${FIXTURE_REMOTE_DAEMON_ID}: ${still}`);
    fireEvent.click(within(notice).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByTestId("overview-daemon-notice")).not.toBeInTheDocument();
  });

  /** Scenario: Two stops are confirmed one after the other and the FIRST one settles last; the notice keeps the result of the stop pressed most recently. */
  it("keeps the latest stop's result when an older stop settles later", async () => {
    let settleFirst: ((result: DeckActionResult) => void) | undefined;
    const runAction = vi.fn(async (action: { type: string; deckId?: string }) => action.deckId === FIXTURE_REMOTE_DAEMON_ID
      ? new Promise<DeckActionResult>((resolve) => { settleFirst = resolve; })
      : ({ ok: true, message: "Daemon stopped gracefully." }) as DeckActionResult);
    render(<AgentOverview runtime={live(runAction as DeckRuntimeState["runAction"])} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-stop"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));
    await waitFor(() => expect(settleFirst).toBeDefined());
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(card(FIXTURE_DAEMON_ID)).getByTestId("daemon-stop"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));
    expect(await screen.findByTestId("overview-daemon-notice")).toHaveTextContent("Local daemon: Daemon stopped gracefully.");

    await act(async () => { settleFirst?.({ ok: true, message: "The daemon accepted the stop and is still shutting down." }); });
    expect(screen.getByTestId("overview-daemon-notice")).toHaveTextContent("Local daemon: Daemon stopped gracefully.");
  });

  /** Scenario: Stop daemon on a remote daemon's card is refused because an agent there would not come back. The dialog stays open as "Stop refused" with the daemon's sentence, the agent's line and the CLI's way to stop anyway, as the TUI's Stop shows it; OK closes it and nothing else is sent. */
  it("shows a refused stop in the dialog, in the TUI's words (PRD #1790 R10)", async () => {
    const summary = "daemon has 1 managed agent(s) running; pass --force to terminate them";
    const runAction = vi.fn(async (): Promise<DeckActionResult> => {
      throw new StopRefusedError(`${summary}\ncoder — will not come back\n${STOP_ANYWAY_HINT}`, summary, ["coder — will not come back"]);
    });
    render(<AgentOverview runtime={live(runAction)} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-stop"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));

    const refused = await screen.findByTestId("confirm-refusal");
    expect(within(refused).getByRole("heading")).toHaveTextContent(STOP_REFUSED_TITLE);
    expect(refused).toHaveTextContent(summary);
    expect(within(refused).getAllByRole("listitem").map((item) => item.textContent)).toEqual(["coder — will not come back"]);
    expect(refused).toHaveTextContent(STOP_ANYWAY_HINT);
    expect(within(refused).queryByRole("button", { name: "Stop daemon" })).toBeNull();
    expect(screen.queryByTestId("overview-daemon-notice")).not.toBeInTheDocument();
    fireEvent.click(within(refused).getByRole("button", { name: "OK" }));
    expect(confirmation()).toBeNull();
    expect(runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Stop daemon on the local daemon's card finds the daemon stuck: it does not answer whether a stop is safe, so nothing is sent to it. The dialog shows the crate's sentence for that and, in full, the command that ends such a daemon, as the TUI's Stop dialog shows it, and not the stop-anyway line of a refusal. */
  it("says in the dialog how to end a daemon that does not answer (PRD #2828)", async () => {
    const rust = readFileSync(resolve("../src/daemon_stop.rs"), "utf8");
    const words = (name: string) => rust.match(new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`))![1];
    const [summary, hint] = [words("STOP_UNCHECKED"), words("STOP_UNCHECKED_HINT")];
    expect(hint).toContain("dot-agent-deck daemon stop --force prints the command that ends it");
    const runAction = vi.fn(async (): Promise<DeckActionResult> => {
      throw actionErrorFrom({ message: `${summary} ${hint}`, summary, stopHeldBy: [], hint });
    });
    render(<AgentOverview runtime={live(runAction)} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_DAEMON_ID)).getByTestId("daemon-stop"));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));

    const refused = await screen.findByTestId("confirm-refusal");
    expect(within(refused).getByText(summary)).toBeVisible();
    expect(within(refused).getByText(hint)).toBeVisible();
    expect(refused).not.toHaveTextContent(STOP_ANYWAY_HINT);
    fireEvent.click(within(refused).getByRole("button", { name: "OK" }));
    expect(confirmation()).toBeNull();
    expect(runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: The local daemon's card offers Stop daemon too, and it stops the local daemon by its own id. */
  it("stops the local daemon from its own card", async () => {
    const runAction = vi.fn(async () => ({ ok: true }) as DeckActionResult);
    render(<AgentOverview runtime={live(runAction)} onNavigate={vi.fn()} />);

    fireEvent.click(within(card(FIXTURE_DAEMON_ID)).getByTestId("daemon-stop"));
    expect(confirmation()).toHaveTextContent("Stop the daemon on this machine?");
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Stop daemon" }));
    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "stop_daemon", deckId: FIXTURE_DAEMON_ID }));
  });

  /** Scenario: A remote daemon too old to be stopped from the app shows Stop daemon disabled with the reason; daemons that are not answering show no Stop at all, and neither does the fixture preview. */
  it("offers Stop only where it can act", () => {
    const reason = "This daemon is too old to be stopped from this app.";
    const fleet = createFixtureFleet("fleet").map((deck) => deck.connection.deckId === FIXTURE_REMOTE_DAEMON_ID ? { ...deck, connection: { ...deck.connection, stopDaemonReason: reason } } : deck);
    const view = render(<AgentOverview runtime={live(vi.fn(), fleet)} onNavigate={vi.fn()} />);

    const old = within(card(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-stop");
    expect(old).toBeDisabled();
    expect(old).toHaveAttribute("title", reason);
    for (const section of screen.getAllByTestId("daemon-group").filter((section) => section.getAttribute("data-deck-connected") === "no")) {
      expect(within(section).queryByTestId("daemon-stop")).not.toBeInTheDocument();
    }

    view.unmount();
    render(<AgentOverview runtime={runtime(vi.fn())} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("daemon-stop")).not.toBeInTheDocument();
  });
});
