import type { ComponentProps } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot, createFixtureStartedAgent } from "../data/fixture";
import { UnsavedWorkError } from "../lib/actionError";
import { SAVING_WORK, STOP_ANYWAY } from "../lib/agentWork";
import type { VoiceDispatchContext, VoiceOverviewContext } from "../lib/voiceActions";
import { dispatchVoiceAction } from "../lib/voiceActions";
import type { AgentSession, DeckRuntimeState, DeckSnapshot } from "../types";
import { AgentTile } from "./AgentTile";
import { AgentOverview, agentKey, WORK_NONE, WORK_SEVERAL } from "./AgentOverview";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>terminal</pre> }));

const now = Date.UTC(2026, 11, 12, 12) / 1000;
beforeEach(() => { vi.spyOn(Date, "now").mockReturnValue(now * 1000); });
afterEach(() => { vi.restoreAllMocks(); });

const LOST = "The agent's work since 11:40 is not saved, and stopping it now loses it.";
const agentOf = (id: string, over: Partial<AgentSession> = {}): AgentSession => ({
  ...createFixtureStartedAgent({ id, daemonId: "deck-a", displayName: `coder-${id}`, command: "claude", cwd: "/project" }),
  incarnation: "process-a",
  ...over,
});
const inSubstrate = (id: string, over: Partial<AgentSession> = {}) => agentOf(id, { placement: "Substrate", onProject: true, workSavedAt: now - 150, ...over });

async function shown(agents: AgentSession[], runAction: DeckRuntimeState["runAction"] = vi.fn(async () => ({ ok: true }))) {
  const snapshot = createFixtureSnapshot("connected");
  const deck: DeckSnapshot = { ...snapshot, connection: { ...snapshot.connection, deckId: "deck-a", incarnation: "process-a" }, agents };
  const fetchAgentWork = vi.fn(async (): Promise<string | undefined> => undefined);
  const channel: { current: Partial<VoiceOverviewContext> | undefined } = { current: undefined };
  const runtime = {
    mode: "live", snapshot: deck, fleet: [deck], terminalData: {}, clearError: vi.fn(), runAction, fetchAgentWork,
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined), setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined), getSettings: vi.fn(), saveSettings: vi.fn(), setZoom: vi.fn(async (level: number) => level),
  } as unknown as DeckRuntimeState;
  render(<AgentOverview runtime={runtime} onNavigate={vi.fn()} voiceChannel={channel as ComponentProps<typeof AgentOverview>["voiceChannel"]} />);
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { channel, fetchAgentWork, runAction };
}
const row = (id: string) => screen.getByTestId(`overview-agent-${agentKey({ daemonId: "deck-a", id })}`);

describe("the work of an agent in Substrate", () => {
  /** Scenario: a dashboard lists an agent whose work was saved 2 minutes ago, one whose work could not be saved, and one here. The first two rows say so in the TUI card's words, and the pane of the first says it too; the local agent's row says nothing. */
  it("substrate/work/002: the row and the pane say when it was saved, or why it is not", async () => {
    await shown([inSubstrate("1"), inSubstrate("2", { workSavedAt: undefined, workError: "the checkout is broken" }), agentOf("3")]);
    expect(within(row("1")).getByTestId("overview-work-line")).toHaveTextContent("Work saved 2m ago");
    expect(within(row("2")).getByTestId("overview-work-line")).toHaveTextContent("Work not saved: the checkout is broken");
    expect(within(row("2")).getByTestId("overview-work-line")).toHaveClass("failed");
    expect(within(row("3")).queryByTestId("overview-work-line")).toBeNull();
    render(<AgentTile agent={inSubstrate("9")} mode="live" tab="terminal" onTabChange={vi.fn()} onTerminalInput={vi.fn(async () => {})} onTerminalResize={vi.fn(async () => {})} />);
    expect(screen.getByTestId("work-line-9")).toHaveTextContent("Work saved 2m ago");
  });

  /** Scenario: close an agent in Substrate whose work does not come back. The confirmation says it is saving the work, and then asks again with what the close loses and Stop anyway; Cancel sends nothing more. Closing again and choosing Stop anyway stops the agent, naming it as the one whose work may be lost. */
  it("substrate/work/003: a close that would lose work asks again before it stops the agent", async () => {
    let refuse!: () => void;
    const runAction = vi.fn<DeckRuntimeState["runAction"]>(async (action) => {
      if (action.type === "stop_agent" && action.work === "save") {
        await new Promise<void>((resolve) => { refuse = resolve; });
        throw new UnsavedWorkError([LOST], ["1"]);
      }
      return { ok: true };
    });
    await shown([inSubstrate("1")], runAction);
    const close = async () => {
      fireEvent.click(within(row("1")).getByTestId("overview-stop-agent"));
      await act(async () => { fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" })); });
      expect(screen.getByRole("alertdialog")).toHaveTextContent(SAVING_WORK);
      await act(async () => { refuse(); });
      expect(screen.getByRole("alertdialog")).toHaveTextContent(LOST);
    };
    await close();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(runAction).toHaveBeenCalledOnce();

    await close();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: STOP_ANYWAY })); });
    expect(runAction).toHaveBeenLastCalledWith({ type: "stop_agent", deckId: "deck-a", agentId: "1", incarnation: "process-a", work: "discard", discard: ["1"] });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  });

  /** Scenario: a close is asked about one agent's work, and Stop anyway is refused in its turn with work another agent would lose. The second question's Stop anyway names only the agent that question asked about, so an agent asked about in an earlier round is not discarded unasked, as in the TUI. */
  it("substrate/work/003: a second Stop anyway names only the agents its own question asked about", async () => {
    const LATER = "The agent's work since 11:52 is not saved, and stopping it now loses it.";
    const runAction = vi.fn<DeckRuntimeState["runAction"]>(async (action) => {
      if (action.type !== "stop_agent") return { ok: true };
      if (action.work === "save") throw new UnsavedWorkError([LOST], ["1"]);
      if (runAction.mock.calls.length === 2) throw new UnsavedWorkError([LATER], ["9"]);
      return { ok: true };
    });
    await shown([inSubstrate("1")], runAction);
    fireEvent.click(within(row("1")).getByTestId("overview-stop-agent"));
    await act(async () => { fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Close agent" })); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: STOP_ANYWAY })); });
    expect(runAction).toHaveBeenLastCalledWith(expect.objectContaining({ work: "discard", discard: ["1"] }));
    expect(screen.getByRole("alertdialog")).toHaveTextContent(LATER);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: STOP_ANYWAY })); });
    expect(runAction).toHaveBeenLastCalledWith(expect.objectContaining({ work: "discard", discard: ["9"] }));
  });

  /** Scenario: close an agent that runs here. Its stop says nothing about work, as before. */
  it("substrate/work/003: a local agent's close does not ask for its work", async () => {
    const { runAction } = await shown([agentOf("3")]);
    fireEvent.click(within(row("3")).getByTestId("overview-stop-agent"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close agent" })); });
    expect(runAction).toHaveBeenCalledWith({ type: "stop_agent", deckId: "deck-a", agentId: "3", incarnation: "process-a" });
  });

  /** Scenario: say "save the agent's work" with one agent on screen that works on a project in Substrate, beside a local one: its work is fetched from the process that listed it. The same works before its first save, beside an agent in Substrate that has no project. With none, or with two, nothing is fetched and the app says why; naming one of the two fetches that one, and a save the deck refuses is said. */
  it("substrate/work/002: voice saves the work of the one agent it can mean", async () => {
    const say = async (view: Awaited<ReturnType<typeof shown>>, agentId?: string) => {
      const reportRefused = vi.fn();
      const target = { deckId: "deck-a", agentId: agentId ?? "" } as Parameters<typeof dispatchVoiceAction>[2];
      await act(async () => { dispatchVoiceAction("fetchAgentWork", { ...view.channel.current, reportRefused } as unknown as VoiceDispatchContext, target); });
      return reportRefused;
    };
    const one = await shown([inSubstrate("1"), agentOf("3")]);
    expect(await say(one)).not.toHaveBeenCalled();
    expect(one.fetchAgentWork).toHaveBeenCalledWith({ deckId: "deck-a", agentId: "1", incarnation: "process-a" });
    cleanup();
    const first = await shown([inSubstrate("1", { workSavedAt: undefined }), inSubstrate("2", { onProject: undefined, workSavedAt: undefined })]);
    expect(await say(first)).not.toHaveBeenCalled();
    expect(first.fetchAgentWork).toHaveBeenCalledWith({ deckId: "deck-a", agentId: "1", incarnation: "process-a" });
    cleanup();
    const none = await shown([agentOf("3")]);
    expect(await say(none)).toHaveBeenCalledWith(WORK_NONE);
    expect(none.fetchAgentWork).not.toHaveBeenCalled();
    cleanup();
    const two = await shown([inSubstrate("1"), inSubstrate("2")]);
    expect(await say(two)).toHaveBeenCalledWith(WORK_SEVERAL);
    expect(two.fetchAgentWork).not.toHaveBeenCalled();
    two.fetchAgentWork.mockResolvedValueOnce("the work was not saved: the link is down");
    expect(await say(two, "2")).toHaveBeenCalledWith("the work was not saved: the link is down");
    expect(two.fetchAgentWork).toHaveBeenCalledWith({ deckId: "deck-a", agentId: "2", incarnation: "process-a" });
  });
});
