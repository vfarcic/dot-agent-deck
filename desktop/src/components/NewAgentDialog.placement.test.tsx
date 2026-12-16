/*
 * PRD #2662: what the New agent form does with the deck's options where they
 * decide the agent's placement: a read that failed, and a mode that runs only
 * on the deck's own machine.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { approvedProjectTrust } from "../test/projectTrust";
import { createFixtureSnapshot } from "../data/fixture";
import type { ConnectionView, DeckDirectoryListing, DeckSnapshot, NewAgentOptions } from "../types";
import { fixtureSubstrateApi } from "../lib/substrate";
import type { NewAgentVoiceChannel } from "../lib/voiceActions";
import { MODE_RUNS_LOCALLY, NewAgentDialog, START_OPTIONS_UNREAD, type NewAgentRuntime } from "./NewAgentDialog";

afterEach(cleanup);

const LOCAL = "deck-000000000000aaaa";

function deck(deckId: string, patch: Partial<ConnectionView> = {}): DeckSnapshot {
  return { ...createFixtureSnapshot("connected"), agents: [], connection: { status: "connected", deckId, socketPath: `dev@${deckId}`, deckKind: "remote", ...patch } };
}

const LEAF: DeckDirectoryListing = { kind: "listing", path: "/home/dev/leaf", displayPath: "/home/dev/leaf", parent: "/home/dev", entries: [], truncated: false };
const HOME: DeckDirectoryListing = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", entries: [{ path: "/home/dev/leaf", displayName: "leaf", isProject: false }], truncated: false };

const BASE: NewAgentOptions = { kind: "deck", agents: [{ id: "claude", displayName: "ClaudeCode", defaultCommand: "claude" }], authoringKinds: [] };
const OFFERED: NewAgentOptions = { ...BASE, substrate: true, defaultRunsIn: "substrate" };

function runtimeWith(options: ReturnType<typeof vi.fn>, fleet: DeckSnapshot[] = [deck(LOCAL, { deckKind: "local" })]) {
  return {
    fleet,
    runAction: vi.fn(async () => ({ ok: true, agentId: "7" })),
    clearError: vi.fn(),
    ...approvedProjectTrust(),
    listDirectories: vi.fn(async (_deckId: string, path?: string): Promise<DeckDirectoryListing> => structuredClone(path === "/home/dev/leaf" ? LEAF : HOME)),
    newAgentOptions: options,
    substrate: fixtureSubstrateApi(),
  } as unknown as NewAgentRuntime & { runAction: ReturnType<typeof vi.fn> };
}

const currentPath = (path: string) => waitFor(() => expect(screen.getByTestId("new-agent-current-path").textContent).toBe(path));

async function openForm(runtime: NewAgentRuntime, voice: NewAgentVoiceChannel, initialDeckId?: string) {
  render(<NewAgentDialog runtime={runtime} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} initialDeckId={initialDeckId} />);
  await currentPath("/home/dev");
  const list = screen.getByTestId("new-agent-directory-list");
  fireEvent.keyDown(list, { key: "Enter" });
  await currentPath("/home/dev/leaf");
  fireEvent.keyDown(list, { key: "Enter" });
  await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
}

const TARGET = { deckId: "", agentId: "", from: "overview" as const };

describe("New agent: the deck's options could not be read", () => {
  /** Scenario: a New agent form opens on a deck whose options query fails. Its directory is still browsable, but Start, a submit and a spoken start start nothing and the form says why; Read again reads them, and once they answer the agent starts with the placement the form shows. */
  it("starts nothing while the deck's options could not be read, and Read again reads them", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => { throw new Error("daemon returned error: busy"); });
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    expect(await screen.findByTestId("new-agent-options-unread")).toHaveTextContent(START_OPTIONS_UNREAD);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent(TARGET); });
    expect(answer).toBe(START_OPTIONS_UNREAD);
    expect(runtime.runAction).not.toHaveBeenCalled();

    options.mockImplementationOnce(async () => structuredClone(OFFERED));
    fireEvent.click(screen.getByTestId("new-agent-options-retry"));
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.queryByTestId("new-agent-options-unread")).toBeNull();
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /** Scenario: the same failed read, retried by choosing the same daemon again in the daemon list (the path voice’s choose_new_agent_deck takes): its options are read again and a start the form shows as Local starts there. */
  it("reads the options again when the same daemon is chosen again", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => { throw new Error("daemon returned error: busy"); });
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    await screen.findByTestId("new-agent-options-unread");
    options.mockImplementationOnce(async () => structuredClone(BASE));
    fireEvent.click(screen.getByTestId("new-agent-deck-list").querySelector(`[data-deck-id="${LOCAL}"]`)!);
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "local" }));
  });
});

/*
 * e2efix round 3, A1: a mode whose agent runs only on this machine
 * (`schedule`, `dispatcher`, `add a deck`), chosen on a deck where Substrate
 * is in play, says so where Run in would be, and its start names Local.
 */
describe("New agent: a mode that runs only on this machine, on a deck where Substrate is in play (e2efix round 3, A1)", () => {
  const AUTHORING: NewAgentOptions = { ...OFFERED, authoringKinds: ["schedule", "dispatcher"] };
  const DECLARED = { ...TARGET, declaredForm: { deckId: LOCAL, path: "/home/dev/leaf" } };
  const localOnly = () => screen.queryByTestId("new-agent-mode-runs-locally");

  /** Scenario: on a deck whose default is Substrate, Run in shows Substrate chosen; clicking the schedule mode replaces Run in with "Runs on this machine…", and Start starts the schedule agent with Local named. Clicking No mode again brings Run in back with Substrate still chosen. */
  it("says a schedule agent runs on this machine when schedule is clicked on a Substrate-default deck", async () => {
    const runtime = runtimeWith(vi.fn(async () => structuredClone(AUTHORING)));
    await openForm(runtime, { current: undefined });
    expect(await screen.findByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    expect(localOnly()).toBeNull();

    fireEvent.click(screen.getByTestId("new-agent-mode-schedule"));
    expect(screen.queryByTestId("new-agent-run-in")).toBeNull();
    expect(localOnly()).toHaveTextContent(MODE_RUNS_LOCALLY);

    fireEvent.click(screen.getByTestId("new-agent-mode-none"));
    expect(localOnly()).toBeNull();
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByTestId("new-agent-mode-schedule"));
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", authoringKind: "schedule", runsIn: "local" }));
  });

  /** Scenario: on the same deck, the arrow keys on the Mode row move to schedule and then dispatcher; each shows "Runs on this machine…" in place of Run in, and moving back to No mode shows Run in again. */
  it("says so when the arrow keys reach a mode that runs here", async () => {
    const runtime = runtimeWith(vi.fn(async () => structuredClone(AUTHORING)));
    await openForm(runtime, { current: undefined });
    await screen.findByTestId("new-agent-run-in-substrate");
    const row = screen.getByTestId("new-agent-modes");

    fireEvent.keyDown(row, { key: "ArrowRight" });
    expect(screen.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
    expect(localOnly()).toHaveTextContent(MODE_RUNS_LOCALLY);
    fireEvent.keyDown(row, { key: "ArrowRight" });
    expect(screen.getByTestId("new-agent-mode-dispatcher")).toHaveAttribute("aria-pressed", "true");
    expect(localOnly()).toHaveTextContent(MODE_RUNS_LOCALLY);
    fireEvent.keyDown(row, { key: "ArrowRight" });
    expect(localOnly()).toBeNull();
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
  });

  /** Scenario: on the same deck, saying "dispatcher mode" shows "Runs on this machine…" in place of Run in, and saying "start it" starts the dispatcher agent with Local named. */
  it("says so when a mode that runs here is chosen by voice, and the spoken start names Local", async () => {
    const runtime = runtimeWith(vi.fn(async () => structuredClone(AUTHORING)));
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    await screen.findByTestId("new-agent-run-in-substrate");

    let answer: string | undefined = "unset";
    act(() => { answer = voice.current?.chooseNewAgentMode({ ...DECLARED, modeId: "dispatcher" }); });
    expect(answer).toBeUndefined();
    expect(localOnly()).toHaveTextContent(MODE_RUNS_LOCALLY);
    expect(screen.queryByTestId("new-agent-run-in")).toBeNull();

    act(() => { answer = voice.current?.startNewAgent(DECLARED); });
    expect(answer).toBeUndefined();
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ authoringKind: "dispatcher", runsIn: "local" }));
  });

  /** Scenario: on a deck that does not offer Substrate at all, choosing schedule shows no "Runs on this machine…" line: there is no Substrate placement to give up. */
  it("says nothing on a deck where Substrate is not in play", async () => {
    const runtime = runtimeWith(vi.fn(async () => structuredClone({ ...BASE, authoringKinds: ["schedule"] })));
    await openForm(runtime, { current: undefined });
    fireEvent.click(await screen.findByTestId("new-agent-mode-schedule"));
    expect(localOnly()).toBeNull();
  });
});
