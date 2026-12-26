// PRD #2662 M9a: New agent on a deck in a cluster.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { fixtureSubstrateApi } from "../lib/substrate";
import { APPROVED, APPROVES, fixtureRepositoryStartApi, READING_NOTE, revoked } from "../lib/repositoryStart";
import type { NewAgentDraft } from "../lib/newAgentDraft";
import type { ConnectionView } from "../types";
import { NewAgentDialog, type NewAgentRuntime } from "./NewAgentDialog";
import { NO_COMMAND, NO_REPOSITORY } from "./RepositoryStartFields";

const CLUSTER = "deck-cluster";

function runtimeWith(runAction: NewAgentRuntime["runAction"] = vi.fn(async () => ({ ok: true, agentId: "7" })), api = fixtureRepositoryStartApi()) {
  const connection: ConnectionView = { status: "connected", deckId: CLUSTER, socketPath: "dev@cluster", deckKind: "remote", clusterDeck: true };
  return {
    fleet: [{ ...createFixtureSnapshot("connected"), agents: [], connection }],
    runAction,
    clearError: vi.fn(),
    listDirectories: vi.fn<NewAgentRuntime["listDirectories"]>(),
    newAgentOptions: vi.fn<NewAgentRuntime["newAgentOptions"]>(async () => ({ kind: "deck", agents: [{ id: "claude", displayName: "Claude Code", defaultCommand: "claude" }], defaultCommand: "claude", authoringKinds: ["schedule"] })),
    substrate: fixtureSubstrateApi(),
    repositoryStart: api,
  } satisfies NewAgentRuntime;
}

async function open(runtime: NewAgentRuntime, props: { draft?: NewAgentDraft } = {}) {
  const onClose = vi.fn();
  const view = render(<NewAgentDialog runtime={runtime} onClose={onClose} onAppeared={vi.fn()} onNotAppeared={vi.fn()} {...props} />);
  await waitFor(() => expect(screen.getByTestId("new-agent-command")).not.toHaveValue(""));
  return { ...view, onClose };
}

const type = (testId: string, value: string) => fireEvent.change(screen.getByTestId(testId), { target: { value } });
const review = () => fireEvent.click(screen.getByTestId("new-agent-start"));
/** Press `name` in the review, once it takes answers. */
const press = async (name: string) => {
  await waitFor(() => expect(screen.getByTestId("repository-review")).toHaveAttribute("data-keys-ready", "true"));
  fireEvent.click(within(screen.getByTestId("repository-review")).getByRole("button", { name }));
};
const URL = "https://github.com/acme/widgets";

describe("New agent on a deck in a cluster (PRD #2662 M9a)", () => {
  /** Scenario: On a cluster deck, name a repository, a command and a memory, and press Review. The review shows the commit, that it is new, the agent's command and credential, and what Start approves; nothing starts before Start, which starts one agent from what was approved with only what was typed. */
  it("substrate/trust/013: one agent starts once its review is approved, with only what was typed", async () => {
    const runtime = runtimeWith();
    const approve = vi.spyOn(runtime.repositoryStart, "approve");
    await open(runtime);
    type("new-agent-repository", ` ${URL} `);
    type("new-agent-memory", "8Gi");
    review();
    const shown = await screen.findByTestId("repository-review-body");
    for (const text of ["3f1c0e8a5b7d", "New: no person has approved it", "Command: claude", "Secret agent-logins", APPROVES]) expect(shown).toHaveTextContent(text);
    expect(runtime.runAction).not.toHaveBeenCalled();
    await press("Start");
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith({
      type: "start_agent",
      deckId: CLUSTER,
      repository: { url: URL, prepared: expect.stringMatching(/^[0-9a-f]{32}$/) },
      size: { memory: "8Gi" },
      command: "claude",
    }));
    expect(approve).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, command: "claude" }, expect.stringMatching(/^3f1c/), {});
  });

  /** Scenario: Choose a team from the repository, give its orchestrator a task, and press Review, then Start. Command and the sizes are not asked for a team, the task goes with the approval, and the team is started from what the deck prepared. */
  it("substrate/trust/013: a team starts with its task", async () => {
    const runtime = runtimeWith();
    const approve = vi.spyOn(runtime.repositoryStart, "approve");
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    expect(screen.queryByTestId("new-agent-command")).toBeNull();
    expect(screen.queryByTestId("new-agent-memory")).toBeNull();
    type("new-agent-task", "Fix the build.");
    review();
    expect(await screen.findAllByTestId("repository-review-role")).toHaveLength(2);
    await press("Start");
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_repository_team", deckId: CLUSTER, start: expect.objectContaining({ orchestration: "build" }), projectDir: expect.stringContaining("repository-runs") })));
    expect(approve).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, task: "Fix the build." }, expect.any(String), expect.objectContaining({ orchestration: "build" }));
  });

  /** Scenario: Press Review on a repository the deck is still reading. The dialog says so and Cancel goes back to the form with everything typed, and an answer that comes later opens nothing. */
  it("substrate/trust/013: a reading is shown and can be cancelled", async () => {
    const api = fixtureRepositoryStartApi();
    let answer = () => {};
    const resolve = api.resolve;
    api.resolve = (...asked) => new Promise((done) => { answer = () => { void resolve(...asked).then(done); }; });
    const runtime = runtimeWith(undefined, api);
    await open(runtime);
    type("new-agent-repository", URL);
    review();
    expect(await screen.findByTestId("repository-reading")).toHaveTextContent(READING_NOTE);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    answer();
    await waitFor(() => expect(screen.queryByTestId("repository-review")).toBeNull());
    expect(screen.getByTestId("new-agent-repository")).toHaveValue(URL);
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /** Scenario: Review a trusted team whose prompt changed since the last start. The change is listed with Revoke trust beside Start, and pressing Revoke trust says what it did and leaves the team new, with Start approving it again. */
  it("substrate/trust/013: what changed without asking is shown with Revoke trust", async () => {
    await open(runtimeWith(undefined, fixtureRepositoryStartApi("news")));
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    review();
    expect(await screen.findByTestId("repository-review-changes")).toHaveTextContent("role lead's prompt changed");
    expect(screen.getByTestId("repository-review-approves")).toHaveTextContent(APPROVED);
    await press("Revoke trust");
    expect(await screen.findByTestId("repository-review-said")).toHaveTextContent(revoked(URL));
    expect(screen.getByTestId("repository-review-state")).toHaveTextContent("New: no person has approved it");
    expect(screen.queryByRole("button", { name: "Revoke trust" })).toBeNull();
    expect(screen.getByTestId("repository-review-approves")).toHaveTextContent(APPROVES);
  });

  /** Scenario: Click Start in the review the moment it is drawn, then with its text not yet scrolled to its end. Neither approves anything. A trusted start is one press, whatever its length. */
  it("substrate/trust/013: nothing is approved before it could be read", async () => {
    const runtime = runtimeWith(undefined, fixtureRepositoryStartApi("changed"));
    const approve = vi.spyOn(runtime.repositoryStart, "approve");
    const height = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(900);
    try {
      await open(runtime);
      type("new-agent-repository", URL);
      review();
      await screen.findByTestId("repository-review-body");
      fireEvent.click(screen.getByRole("button", { name: "Start" }));
      await press("Start");
      expect(screen.getByTestId("repository-review-read-on")).toBeVisible();
      expect(approve).not.toHaveBeenCalled();
      const body = screen.getByTestId("repository-review-body");
      body.scrollTop = 900;
      fireEvent.scroll(body);
      await press("Start");
      await waitFor(() => expect(approve).toHaveBeenCalledTimes(1));
      cleanup();
      const trusted = runtimeWith(undefined, fixtureRepositoryStartApi("trusted"));
      await open(trusted);
      type("new-agent-repository", URL);
      review();
      await screen.findByTestId("repository-review-body");
      await press("Start");
      await waitFor(() => expect(trusted.runAction).toHaveBeenCalledTimes(1));
    } finally {
      height.mockRestore();
    }
  });

  it("names the deck's own sizes and focuses the repository", async () => {
    await open(runtimeWith());
    await waitFor(() => expect(screen.getByTestId("new-agent-cpu-source")).toHaveTextContent("2, the deck's default"));
    expect(screen.getByTestId("new-agent-memory-source")).toHaveTextContent("4Gi, the deck's default");
    expect(screen.getByTestId("new-agent-repository")).toHaveFocus();
  });

  it("says what is missing and sends nothing", async () => {
    const runtime = runtimeWith();
    await open(runtime);
    review();
    expect(screen.getByTestId("new-agent-error")).toHaveTextContent(NO_REPOSITORY);
    type("new-agent-repository", URL);
    type("new-agent-command", " ");
    review();
    expect(screen.getByTestId("new-agent-error")).toHaveTextContent(NO_COMMAND);
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  it("shows the deck's refusal beside the values and keeps them", async () => {
    const api = fixtureRepositoryStartApi();
    api.resolve = async () => { throw new Error("the branch is not a name git takes for one. Nothing was started."); };
    await open(runtimeWith(undefined, api));
    type("new-agent-repository", URL);
    type("new-agent-branch", "a..b");
    review();
    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("the branch is not a name git takes for one");
    expect(screen.getByTestId("new-agent-branch")).toHaveValue("a..b");
  });

  it("moves on with Enter and does not start from a field above Command", async () => {
    const runtime = runtimeWith();
    await open(runtime);
    for (const [from, to] of [["new-agent-repository", "new-agent-branch"], ["new-agent-memory", "new-agent-name"]]) {
      fireEvent.keyDown(screen.getByTestId(from), { key: "Enter" });
      expect(screen.getByTestId(to)).toHaveFocus();
    }
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  it("keeps what was typed when it is closed", async () => {
    const { onClose, unmount } = await open(runtimeWith());
    type("new-agent-repository", URL);
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    const draft = onClose.mock.calls[0][0] as NewAgentDraft;
    unmount();
    await open(runtimeWith(), { draft });
    expect(screen.getByTestId("new-agent-repository")).toHaveValue(URL);
  });
});
