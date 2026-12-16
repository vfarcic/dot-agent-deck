import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureStartedAgent, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "../data/fixture";
import type { AgentSession, DeckActionResult, DeckFleet, DeckRuntimeState } from "../types";
import { StopRefusedError } from "../lib/actionError";
import { STOP_ANYWAY_HINT, STOP_REFUSED_TITLE } from "../lib/stopDaemon";
import { AgentOverview, agentKey } from "./AgentOverview";
import { dispatchVoiceAction, VOICE_ACTIONS } from "../lib/voiceActions";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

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
    secretStatus: vi.fn(),
    storeSecret: vi.fn(),
    forgetSecret: vi.fn(),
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

/// Scenario: On a deck whose agents run in Substrate, press Close on a role, then close the whole orchestration. Each question says that closing deletes the sandbox, or the sandboxes, and everything in it, asks the deck about no worktree and offers none to keep. The same question on a deck outside a cluster says nothing of sandboxes and asks about the worktree.
it("substrate/work/003: closing agents in Substrate says their sandboxes are deleted and offers no worktree", async () => {
  const preview = vi.fn(async () => undefined);
  const ask = (placement: string | undefined, open: () => void) => {
    const fleet = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => (agent.tab.kind === "orchestration" && placement ? { ...agent, placement } : agent)) }));
    const view = render(<AgentOverview runtime={{ ...runtime(vi.fn(), fleet), previewWorktreeClose: preview } as unknown as DeckRuntimeState} onNavigate={vi.fn()} />);
    open();
    return view;
  };
  const closeRole = () => fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42")).getByTestId("overview-stop-agent"));
  const closeTeam = () => fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "42").closest<HTMLElement>(".overview-card, .overview-group")!).getByTestId("overview-close-orchestration"));
  const one = "The agent's sandbox and everything in it will be deleted.";
  const team = "The agents' sandboxes and everything in them will be deleted.";

  let view = ask("Substrate", closeRole);
  expect(confirmation()).toHaveTextContent(one);
  expect(within(confirmation()!).queryByRole("checkbox")).toBeNull();
  view.unmount();
  view = ask("Substrate", closeTeam);
  expect(confirmation()).toHaveTextContent(team);
  expect(within(confirmation()!).queryByRole("checkbox")).toBeNull();
  expect(preview).not.toHaveBeenCalled();
  view.unmount();
  ask(undefined, closeRole);
  expect(confirmation()).not.toHaveTextContent("sandbox");
  await waitFor(() => expect(preview).toHaveBeenCalled());
});

describe("orchestration/on-demand/010: open instances in the orchestration view", () => {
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

  /// Scenario: Close reviewer-2 using its orchestration row or the existing stop-agent voice action. Both open a confirmation naming that instance, send nothing until Close agent is pressed, and then stop only reviewer-2 on its own daemon.
  it.each(["button", "voice"] as const)("closes only the chosen instance through %s", async (via) => {
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    const channel: { current: Record<string, unknown> | undefined } = { current: undefined };
    render(<AgentOverview runtime={runtime(runAction, instances())} onNavigate={vi.fn()} voiceChannel={channel as never} />);
    if (via === "button") {
      fireEvent.click(within(row(FIXTURE_REMOTE_DAEMON_ID, "second")).getByTestId("overview-stop-agent"));
    } else {
      expect(VOICE_ACTIONS.confirmStopAgent.voice).toBe(true);
      const source = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
      const command = source.split(/^\[\[commands\]\]\s*$/m).find((chunk) => /^id\s*=\s*"stop_agent"/m.test(chunk));
      expect(command).toMatch(/^invoke\s*=\s*"confirmStopAgent"/m);
      expect(command).toMatch(/kind\s*=\s*"agent_ref"/);
      act(() => {
        expect(dispatchVoiceAction("confirmStopAgent", { ...channel.current, navigate: vi.fn(), closeAgentView: vi.fn(), reportRefused: vi.fn() }, { deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "second", from: "overview", incarnation: "listed-process-a" })).toBe(true);
      });
    }
    expect(confirmation()).toHaveTextContent("reviewer-2");
    expect(runAction).not.toHaveBeenCalled();
    await act(async () => fireEvent.click(within(confirmation()!).getByRole("button", { name: "Close agent" })));
    expect(runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "second", incarnation: "listed-process-a" });
    expect(confirmation()).toBeNull();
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

describe("desktop/config-gen/002: generating configuration from an agent", () => {
  type GenerationResult = { outcome: "sent"; message: string; messageId: string } | { outcome: "unsupported" | "failed"; message: string };
  const title = "Generate .dot-agent-deck.toml";
  const sent = "Config request sent to the agent's inbox.";
  const upgrade = "This daemon is too old to generate a config. Upgrade the daemon to use Generate config.";
  const failed = "Failed to send config prompt: daemon refused the target";
  /* Issue #2454 removed the row's Generate config icon: the dashboard reaches
     the same confirmation by voice (and the agent's pane keeps its button), so
     these drive it through the overview's own voice member. */
  const channel: { current: Record<string, unknown> | undefined } = { current: undefined };
  const open = () => act(() => {
    const voice = channel.current as { confirmGenerateConfig: (target: object) => string | undefined };
    expect(voice.confirmGenerateConfig({ deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "41", from: "overview", incarnation: "listed-process-a" })).toBeUndefined();
  });
  const generation = (outcome: GenerationResult["outcome"] = "sent", message = sent) => {
    const generateConfig = vi.fn(async (): Promise<GenerationResult> => outcome === "sent" ? { outcome, message, messageId: "m-config" } : { outcome, message });
    return { generateConfig, rt: { ...runtime(vi.fn()), generateConfig } };
  };

  /// Scenario: Send a config request, dismiss its pending question with No, and send again for the same agent. The second request succeeds before the first fails, and its success notice must stay visible.
  it("keeps the latest overview result when an older request fails late", async () => {
    const pending: Array<(result: GenerationResult) => void> = [];
    const generateConfig = vi.fn(() => new Promise<GenerationResult>((resolve) => { pending.push(resolve); }));
    render(<AgentOverview runtime={{ ...runtime(vi.fn()), generateConfig }} onNavigate={vi.fn()} voiceChannel={channel as never} />);
    open();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Yes" }));
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "No" }));
    open();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Yes" }));
    expect(generateConfig).toHaveBeenCalledTimes(2);

    await act(async () => pending[1]({ outcome: "sent", message: sent, messageId: "m-new" }));
    expect(screen.getByText(sent)).toBeVisible();
    await act(async () => pending[0]({ outcome: "failed", message: failed }));

    expect(screen.queryByText(failed)).not.toBeInTheDocument();
    expect(screen.getByText(sent)).toBeVisible();
  });

  /** Scenario: Ask the remote planner, by voice from the dashboard, to create or update a config, including an unknown file state. Its row has no Generate config icon (issue #2454); the neutral Yes/No confirmation says Update only for an existing file, an unknown state asks to check for the file and create or update it without claiming either, and No sends nothing. */
  it.each([undefined, false, true])("offers a neutral Yes/No confirmation and No sends nothing (existing config: %s)", (exists) => {
    const { rt, generateConfig } = generation();
    rt.fleet = rt.fleet.map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, projectConfigExists: exists })) }));
    const navigate = vi.fn();
    render(<AgentOverview runtime={rt} onNavigate={navigate} voiceChannel={channel as never} />);
    const verb = exists ? "Update" : "Generate";
    expect(within(row(FIXTURE_REMOTE_DAEMON_ID, "41")).queryByRole("button", { name: /config with/i })).toBeNull();
    open();
    const dialog = screen.getByRole("alertdialog", { name: `${verb} .dot-agent-deck.toml` });
    if (exists) {
      expect(dialog).toHaveTextContent(/instruct your agent to analyze the project and update the existing config/i);
      expect(dialog).not.toHaveTextContent("No orchestration config found");
    } else if (exists === false) {
      expect(dialog).toHaveTextContent("No orchestration config found for this project. Want to instruct your agent to analyze the project and create one?");
    } else {
      // PR #2362 review: unknown claims neither a config nor its absence.
      expect(dialog).toHaveTextContent("Want to instruct your agent to check this project for .dot-agent-deck.toml and create it, or propose updates to it if it already exists?");
      expect(dialog).not.toHaveTextContent("No orchestration config found");
      expect(dialog).not.toHaveTextContent("already has an orchestration config");
    }
    expect(within(dialog).getAllByRole("button").map((button) => button.textContent).sort()).toEqual(["No", "Yes"]);
    expect(dialog.querySelector(".danger, .danger-icon")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "No" }));
    expect(confirmation()).toBeNull();
    expect(generateConfig).not.toHaveBeenCalled();
    expect(rt.runAction).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
  });

  /** Scenario: Confirm generation on a remote planner, then refresh its row from a successor daemon before pressing Yes. The command still names the captured daemon, pane, agent and incarnation, opens that agent's pane, and shows the daemon's success sentence. */
  it("sends the captured agent binding, focuses its pane, and shows success", async () => {
    const { rt, generateConfig } = generation();
    const navigate = vi.fn();
    const view = render(<AgentOverview runtime={rt} onNavigate={navigate} voiceChannel={channel as never} />);
    open();
    const successor = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: "successor-process-b" })) }));
    view.rerender(<AgentOverview runtime={{ ...rt, ...runtime(rt.runAction, successor), generateConfig }} onNavigate={navigate} voiceChannel={channel as never} />);
    await act(async () => fireEvent.click(within(screen.getByRole("alertdialog", { name: title })).getByRole("button", { name: "Yes" })));
    expect(generateConfig).toHaveBeenCalledExactlyOnceWith(FIXTURE_REMOTE_DAEMON_ID, "41", "pane-41", "listed-process-a");
    expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ kind: "agent", deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "41", incarnation: "listed-process-a" }));
    expect(screen.getByText(sent)).toBeVisible();
    expect(confirmation()).toBeNull();
  });

  /** Scenario: Confirm generation for planner, dismiss the busy question, and open builder while the request is still pending. A late successful send must leave builder open instead of taking the user back to planner. */
  it("keeps the user's navigation after dismissing a pending generation with No", async () => {
    let settle!: (result: GenerationResult) => void;
    const generateConfig = vi.fn(() => new Promise<GenerationResult>((resolve) => { settle = resolve; }));
    const navigate = vi.fn();
    render(<AgentOverview runtime={{ ...runtime(vi.fn()), generateConfig }} onNavigate={navigate} voiceChannel={channel as never} />);
    open();
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "Yes" }));
    expect(generateConfig).toHaveBeenCalledTimes(1);
    fireEvent.click(within(confirmation()!).getByRole("button", { name: "No" }));
    expect(confirmation()).toBeNull();
    fireEvent.click(row(FIXTURE_REMOTE_DAEMON_ID, "42"));
    expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "agent", agentId: "42" }));
    navigate.mockClear();

    await act(async () => settle({ outcome: "sent", message: sent, messageId: "m-late" }));

    expect(navigate).not.toHaveBeenCalled();
    expect(confirmation()).toBeNull();
  });

  /** Scenario: The daemon answers unsupported or refuses the captured target after Yes. The shared upgrade/failure sentence is visible and the app does not present a successful send or enter the agent pane. */
  it.each([["unsupported", upgrade], ["failed", failed]] as const)("shows the shared %s outcome", async (outcome, message) => {
    const { rt, generateConfig } = generation(outcome, message);
    const navigate = vi.fn();
    render(<AgentOverview runtime={rt} onNavigate={navigate} voiceChannel={channel as never} />);
    open();
    await act(async () => fireEvent.click(within(screen.getByRole("alertdialog", { name: title })).getByRole("button", { name: "Yes" })));
    expect(generateConfig).toHaveBeenCalledTimes(1);
    expect(screen.getByText(message)).toBeVisible();
    expect(screen.queryByText(sent)).toBeNull();
    expect(navigate).not.toHaveBeenCalled();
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
   * Pressing it sends one `stop_orchestration` over both roles — what the
   * group's Close sends.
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
    await act(async () => fireEvent.click(whole));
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

describe("a spoken stop holds to the daemon process it named (PRD #1666 part 2, G-fix7)", () => {
  /**
   * Scenario: voice hands the overview a stop (and a close) for the planner
   * role as daemon process A listed it, but the deck now lists an unrelated
   * agent under that id from process B. No confirmation opens and the answer
   * says the agent is gone with its deck's restart. The same targets naming
   * the process that lists them now (control) open their confirmations.
   */
  it.each([
    ["successor-process-b", false],
    ["listed-process-a", true],
  ] as const)("opens a spoken stop only for the process it named (deck lists %s)", async (listedBy, opens) => {
    const { STOP_TARGET_RESTARTED } = await import("./AgentOverview");
    const channel: { current: Record<string, unknown> | undefined } = { current: undefined };
    const fleet = fleetWithOrchestration().map((deck) => ({ ...deck, agents: deck.agents.map((agent) => ({ ...agent, incarnation: listedBy })) }));
    const runAction = vi.fn(async (): Promise<DeckActionResult> => ({ ok: true }));
    render(<AgentOverview runtime={runtime(runAction, fleet)} onNavigate={vi.fn()} voiceChannel={channel as never} />);
    const voice = channel.current as { confirmStopAgent: (target: object) => string | undefined; confirmCloseOrchestration: (target: object) => string | undefined };
    const target = { deckId: FIXTURE_REMOTE_DAEMON_ID, agentId: "41", from: "overview" };

    let answer: string | undefined;
    act(() => { answer = voice.confirmStopAgent({ ...target, incarnation: "listed-process-a" }); });
    expect(answer).toBe(opens ? undefined : STOP_TARGET_RESTARTED);
    expect(confirmation() !== null).toBe(opens);
    if (opens) fireEvent.click(within(confirmation()!).getByRole("button", { name: "Cancel" }));

    act(() => { answer = voice.confirmCloseOrchestration({ ...target, orchestrationAgentId: "41", orchestrationIncarnation: "listed-process-a" }); });
    expect(answer).toBe(opens ? undefined : STOP_TARGET_RESTARTED);
    expect(confirmation() !== null).toBe(opens);
    expect(runAction).not.toHaveBeenCalled();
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
