/*
 * PRD #2662 e2efix review round 1, findings 1 and 2: what the New agent form
 * does with the deck's options, read again after the Set up Substrate guide
 * closes. The guide itself is a stand-in here, with a Finish and a Leave that
 * close it as the real one does: the real guide's steps are covered by
 * SubstrateSetupGuide.test.tsx and by NewAgentDialog.test.tsx's full run of
 * it, and what this file checks is only the form's answer to each close.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { approvedProjectTrust } from "../test/projectTrust";
import { createFixtureSnapshot } from "../data/fixture";
import type { ConnectionView, DeckDirectoryListing, DeckSnapshot, NewAgentOptions } from "../types";
import { fixtureSubstrateApi } from "../lib/substrate";
import { openSubstrateSetupFromShell } from "../lib/substrateSetup";
import type { NewAgentVoiceChannel } from "../lib/voiceActions";
import { MODE_RUNS_LOCALLY, NewAgentDialog, PLACEMENT_NOT_OFFERED, START_OPTIONS_PENDING, START_OPTIONS_UNREAD, START_PLACEMENT_PENDING, START_PLACEMENT_UNVERIFIED, type NewAgentRuntime } from "./NewAgentDialog";
import type { SubstrateSetupOutcome } from "./SubstrateSetupGuide";

vi.mock("./SubstrateSetupGuide", () => ({
  SubstrateSetupGuide: ({ onClose }: { onClose: (outcome: SubstrateSetupOutcome) => void }) => (
    <div data-testid="substrate-setup">
      <button type="button" onClick={() => onClose("finished")}>Finish</button>
      <button type="button" onClick={() => onClose("left")}>Leave</button>
    </div>
  ),
}));

afterEach(cleanup);

const LOCAL = "deck-000000000000aaaa";
const OTHER = "deck-000000000000cccc";

function deck(deckId: string, patch: Partial<ConnectionView> = {}): DeckSnapshot {
  return { ...createFixtureSnapshot("connected"), agents: [], connection: { status: "connected", deckId, socketPath: `dev@${deckId}`, deckKind: "remote", ...patch } };
}

const LEAF: DeckDirectoryListing = { kind: "listing", path: "/home/dev/leaf", displayPath: "/home/dev/leaf", parent: "/home/dev", entries: [], truncated: false };
const HOME: DeckDirectoryListing = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", entries: [{ path: "/home/dev/leaf", displayName: "leaf", isProject: false }], truncated: false };

const BASE: NewAgentOptions = { kind: "deck", agents: [{ id: "claude", displayName: "ClaudeCode", defaultCommand: "claude" }], authoringKinds: [] };
const NOT_SET_UP: NewAgentOptions = { ...BASE, substrateSetup: { state: "not-set-up" } };
const OFFERED: NewAgentOptions = { ...BASE, substrate: true, defaultRunsIn: "substrate" };

/** A reply the test answers by hand. */
function deferred() {
  let resolve!: (options: NewAgentOptions) => void;
  let reject!: (cause: Error) => void;
  const promise = new Promise<NewAgentOptions>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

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

describe("New agent: the placement read again after the Set up Substrate guide (e2efix review round 1)", () => {
  /** Scenario: Finish the guide while the deck's options, read again, are slow. Run in shows Substrate asked for and checking, Start is disabled and a spoken start is refused; once the deck answers that it offers Substrate, Start starts the agent there. */
  it("waits for the deck to confirm Substrate after Finish, then starts there", async () => {
    const again = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => again.promise);
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));

    expect(await screen.findByTestId("new-agent-placement-check")).toHaveTextContent("Checking");
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent(TARGET); });
    expect(answer).toBe(START_PLACEMENT_PENDING);

    await act(async () => { again.resolve(structuredClone(OFFERED)); });
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.queryByTestId("new-agent-placement-check")).toBeNull();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /** Scenario: Finish the guide and the deck's options cannot be read again. Nothing starts — not by Start, a submit or voice — and the form says why; choosing Substrate checks again and, once the deck confirms it, the agent starts in Substrate. */
  it("starts nothing locally when the read after Finish fails, and Substrate checks again", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(async () => { throw new Error("daemon returned error: busy"); });
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));

    const check = await screen.findByTestId("new-agent-placement-check");
    await waitFor(() => expect(check).toHaveTextContent("could not be read again"));
    expect(check).toHaveTextContent(START_PLACEMENT_UNVERIFIED);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent(TARGET); });
    expect(answer).toBe(START_PLACEMENT_UNVERIFIED);
    expect(runtime.runAction).not.toHaveBeenCalled();

    options.mockImplementationOnce(async () => structuredClone(OFFERED));
    fireEvent.click(screen.getByTestId("new-agent-run-in-substrate"));
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /** Scenario: Finish the guide and the deck answers, but no longer offers Substrate. Start stays disabled and the form says Substrate is not offered yet; saying "run it locally" is the explicit choice, after which Start starts the agent on this machine. */
  it("needs an explicit Local choice when the deck no longer offers Substrate after Finish", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));

    const check = await screen.findByTestId("new-agent-placement-check");
    await waitFor(() => expect(check).toHaveTextContent(PLACEMENT_NOT_OFFERED));
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    expect(runtime.runAction).not.toHaveBeenCalled();

    let answer: string | undefined;
    act(() => { answer = voice.current?.runNewAgentLocally({ ...TARGET, declaredForm: { deckId: LOCAL, path: "/home/dev/leaf" } }); });
    expect(answer).toBeUndefined();
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.queryByTestId("new-agent-placement-check")).toBeNull();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "local" }));
  });

  /** Scenario: Leave the guide (read A goes out), open it again and Finish it (read B goes out). A answers last-but-one with no Substrate, then B is still out: Start stays disabled and A's answer changes nothing; B then confirms Substrate and the agent starts there. The same with A answering after B: A's older answer does not overwrite B's. */
  it.each([["A first", true], ["B first", false]])("lets only the newest read change the form when two overlap (%s)", async (_name, aFirst) => {
    const a = deferred();
    const b = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => a.promise);
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));
    // While A is out, the guide opens again (the voice host can open it over a pending read).
    await waitFor(() => expect(screen.queryByTestId("substrate-setup")).toBeNull());
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => b.promise);
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    expect(await screen.findByTestId("new-agent-placement-check")).toHaveTextContent("Checking");

    if (aFirst) {
      await act(async () => { a.resolve(structuredClone(NOT_SET_UP)); });
      expect(screen.getByTestId("new-agent-placement-check")).toHaveTextContent("Checking");
      expect(screen.getByTestId("new-agent-start")).toBeDisabled();
      await act(async () => { b.resolve(structuredClone(OFFERED)); });
    } else {
      await act(async () => { b.resolve(structuredClone(OFFERED)); });
      await act(async () => { a.resolve(structuredClone(NOT_SET_UP)); });
    }
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /** Scenario: Finish the guide while its read is out, then choose another daemon. The first daemon's late answer changes nothing on the second: the form is not left waiting, and Start starts there. */
  it("drops a read after the guide once another deck is chosen", async () => {
    const again = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options, [deck(LOCAL, { deckKind: "local" }), deck(OTHER)]);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice, LOCAL);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => again.promise);
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    expect(await screen.findByTestId("new-agent-placement-check")).toHaveTextContent("Checking");

    fireEvent.click(screen.getByTestId("new-agent-deck-list").querySelector(`[data-deck-id="${OTHER}"]`)!);
    await waitFor(() => expect(screen.queryByTestId("new-agent-placement-check")).toBeNull());
    await act(async () => { again.reject(new Error("connection reset")); });
    expect(screen.queryByTestId("new-agent-placement-check")).toBeNull();
    expect(screen.queryByTestId("new-agent-error")).toBeNull();
  });

  /** Scenario: a New agent form opens on a deck whose options query fails (as a second form can, opened after a Finish whose first form closed). Its directory is still browsable, but Start, a submit and a spoken start start nothing and the form says why; Read again reads them, and once they answer the agent starts with the placement the form shows. */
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

  /** Scenario: Finish the guide and the deck's options cannot be read again, so Run in shows Substrate asked for and nothing starts. Choosing schedule shows "Runs on this machine…" instead, and its start names Local; choosing No mode again brings back the refusal. */
  it("says so after an unverified Finish, and No mode still refuses", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone({ ...NOT_SET_UP, authoringKinds: ["schedule"] }));
    const runtime = runtimeWith(options);
    await openForm(runtime, { current: undefined });
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    expect(localOnly()).toBeNull();
    options.mockImplementationOnce(async () => { throw new Error("daemon returned error: busy"); });
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    await waitFor(() => expect(screen.getByTestId("new-agent-placement-check")).toHaveTextContent(START_PLACEMENT_UNVERIFIED));

    fireEvent.click(screen.getByTestId("new-agent-mode-schedule"));
    expect(screen.queryByTestId("new-agent-placement-check")).toBeNull();
    expect(localOnly()).toHaveTextContent(MODE_RUNS_LOCALLY);

    fireEvent.click(screen.getByTestId("new-agent-mode-none"));
    expect(screen.getByTestId("new-agent-placement-check")).toHaveTextContent(START_PLACEMENT_UNVERIFIED);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();

    fireEvent.click(screen.getByTestId("new-agent-mode-schedule"));
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ authoringKind: "schedule", runsIn: "local" }));
  });

  /** Scenario: on a deck that does not offer Substrate at all, choosing schedule shows no "Runs on this machine…" line: there is no Substrate placement to give up. */
  it("says nothing on a deck where Substrate is not in play", async () => {
    const runtime = runtimeWith(vi.fn(async () => structuredClone({ ...BASE, authoringKinds: ["schedule"] })));
    await openForm(runtime, { current: undefined });
    fireEvent.click(await screen.findByTestId("new-agent-mode-schedule"));
    expect(localOnly()).toBeNull();
  });
});

/*
 * e2efix review round 2: the guide's closes and the reads after them, as one
 * request generation and a requested placement kept apart from what the deck
 * offers.
 */
describe("New agent: every guide close and every read (e2efix review round 2)", () => {
  /** Scenario: Leave the guide (a Substrate default may have been saved), and the read after it fails. Start stays disabled, a submit and a spoken start start nothing, and Read again reads the options; once they answer with a Substrate default, Start starts the agent there. (R2-1) */
  it("starts nothing after a Leave whose read fails, until Read again answers", async () => {
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(async () => { throw new Error("daemon returned error: busy"); });
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));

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
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "substrate" })));
  });

  /** Scenario: Finish the guide while its read is out, open the guide again by voice ("set up Substrate") and Leave it. The newer read answers that the deck is not set up: Substrate stays asked for and nothing starts; the person chooses Local to start here. (R2-2) */
  it("keeps Finish's Substrate request through a reopened guide's Leave", async () => {
    const a = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => a.promise);
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    expect(await screen.findByTestId("new-agent-placement-check")).toHaveTextContent("Checking");

    let opened: string | undefined = "unset";
    act(() => { opened = openSubstrateSetupFromShell(() => "no host"); });
    expect(opened).toBeUndefined();
    fireEvent.click(await screen.findByRole("button", { name: "Leave" }));
    await waitFor(() => expect(screen.getByTestId("new-agent-placement-check")).toHaveTextContent(PLACEMENT_NOT_OFFERED));
    await act(async () => { a.resolve(structuredClone(OFFERED)); });
    expect(screen.getByTestId("new-agent-placement-check")).toHaveTextContent(PLACEMENT_NOT_OFFERED);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    expect(runtime.runAction).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("new-agent-run-in-local"));
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "local" })));
  });

  /** Scenario: the first read fails and Read again goes out slowly; the guide opens by voice and Finish's read confirms Substrate. The older Read again then answers that the deck is not set up: it changes nothing, and Start starts the agent in Substrate. (R2-3) */
  it("lets an older Read again change nothing once Finish's read has confirmed Substrate", async () => {
    const retry = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => { throw new Error("daemon returned error: busy"); });
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    await screen.findByTestId("new-agent-options-unread");
    options.mockImplementationOnce(() => retry.promise);
    fireEvent.click(screen.getByTestId("new-agent-options-retry"));
    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent(TARGET); });
    expect(answer).toBe(START_OPTIONS_PENDING);

    act(() => { openSubstrateSetupFromShell(() => "no host"); });
    options.mockImplementationOnce(async () => structuredClone(OFFERED));
    fireEvent.click(await screen.findByRole("button", { name: "Finish" }));
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");

    await act(async () => { retry.resolve(structuredClone(NOT_SET_UP)); });
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "substrate" }));
  });
});

/*
 * e2efix review round 3, R3-2: after the guide's Finish, while the deck's
 * options are read again, the person may still choose Local — by a click, the
 * keyboard or voice — as in the TUI. Start still withholds the unconfirmed
 * Substrate.
 */
describe("New agent: choosing Local while the read after Finish is out (e2efix review round 3)", () => {
  async function finishWithTheReadOut() {
    const again = deferred();
    const options = vi.fn(async (): Promise<NewAgentOptions> => structuredClone(NOT_SET_UP));
    const runtime = runtimeWith(options);
    const voice: NewAgentVoiceChannel = { current: undefined };
    await openForm(runtime, voice);
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    options.mockImplementationOnce(() => again.promise);
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    expect(await screen.findByTestId("new-agent-placement-check")).toHaveTextContent("Checking");
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    return { again, options, runtime, voice };
  }

  async function startsHere(runtime: ReturnType<typeof runtimeWith>, again: ReturnType<typeof deferred>) {
    expect(screen.getByTestId("new-agent-run-in-local")).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "local" }));
    // The read answering afterwards changes nothing that was started.
    await act(async () => { again.resolve(structuredClone(OFFERED)); });
    expect(runtime.runAction).toHaveBeenCalledTimes(1);
  }

  /** Scenario: Finish the guide while the deck's options, read again, are slow. Clicking Local on Run in chooses it, and Start starts the agent on this machine naming Local while the read is still out. */
  it("lets a click choose Local", async () => {
    const { again, runtime } = await finishWithTheReadOut();
    fireEvent.click(screen.getByTestId("new-agent-run-in-local"));
    await startsHere(runtime, again);
  });

  /** Scenario: the same, with the keyboard: the Local chip takes focus while the read is out, and activating it chooses Local; Start then starts the agent naming Local. */
  it("lets the keyboard choose Local", async () => {
    const { again, runtime } = await finishWithTheReadOut();
    const local = screen.getByTestId("new-agent-run-in-local");
    expect(local).toBeEnabled();
    local.focus();
    expect(document.activeElement).toBe(local);
    // A focused button's Enter or Space is its click; jsdom does not synthesise it.
    fireEvent.click(document.activeElement as HTMLElement);
    await startsHere(runtime, again);
  });

  /** Scenario: the same, by voice: "run it in Substrate" asks the deck again and changes nothing else, and "run it locally" chooses Local; a spoken start then starts the agent naming Local. */
  it("lets voice choose Local", async () => {
    const { again, options, runtime, voice } = await finishWithTheReadOut();
    const spoken = { ...TARGET, declaredForm: { deckId: LOCAL, path: "/home/dev/leaf" } };
    const reads = options.mock.calls.length;
    options.mockImplementationOnce(() => again.promise);
    let answer: string | undefined = "unset";
    act(() => { answer = voice.current?.runNewAgentInSubstrate(spoken); });
    expect(answer).toBeUndefined();
    await waitFor(() => expect(options.mock.calls.length).toBe(reads + 1));
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();

    answer = "unset";
    act(() => { answer = voice.current?.runNewAgentLocally(spoken); });
    expect(answer).toBeUndefined();
    expect(screen.getByTestId("new-agent-run-in-local")).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    act(() => { answer = voice.current?.startNewAgent(TARGET); });
    expect(answer).toBeUndefined();
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "local" }));
    await act(async () => { again.resolve(structuredClone(OFFERED)); });
    expect(runtime.runAction).toHaveBeenCalledTimes(1);
  });
});
