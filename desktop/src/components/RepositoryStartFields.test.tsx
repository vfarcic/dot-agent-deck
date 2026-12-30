// PRD #2662 M9a: New agent on a deck in a cluster.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { fixtureSubstrateApi } from "../lib/substrate";
import { APPROVED, APPROVES, FIXTURE_ROLE_IMAGE, fixtureRepositoryStartApi, LOOK_AGAIN, READING_NOTE, READ_ON, revoked, type RepositoryStartApi, type ReviewedRepository } from "../lib/repositoryStart";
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
    const start = vi.spyOn(runtime.repositoryStart, "start");
    await open(runtime);
    type("new-agent-repository", ` ${URL} `);
    type("new-agent-memory", "8Gi");
    review();
    const shown = await screen.findByTestId("repository-review-body");
    for (const text of ["3f1c0e8a5b7d", "New: no person has approved it", "Command: claude", "Secret agent-logins", APPROVES]) expect(shown).toHaveTextContent(text);
    expect(runtime.runAction).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Advanced" })).toBeNull();
    await press("Start");
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith({
      type: "start_agent",
      deckId: CLUSTER,
      repository: { url: URL, prepared: expect.stringMatching(/^[0-9a-f]{32}$/) },
      command: "claude",
    }));
    expect(shown).toHaveTextContent("Size: 2 CPU (the deck's default), 8Gi memory (given for this start)");
    expect(start).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, size: { memory: "8Gi" }, command: "claude" }, expect.stringMatching(/^3f1c/), expect.objectContaining({ revision: 0 }), true);
  });

  /** Scenario: Choose a team from the repository, give its orchestrator a task, and press Review, then Start. Command is not asked for a team, the task goes with the approval, and the team is started from what the deck prepared. */
  it("substrate/trust/013: a team starts with its task", async () => {
    const runtime = runtimeWith();
    const start = vi.spyOn(runtime.repositoryStart, "start");
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    expect(screen.queryByTestId("new-agent-command")).toBeNull();
    type("new-agent-task", "Fix the build.");
    review();
    expect(await screen.findAllByTestId("repository-review-role")).toHaveLength(2);
    await press("Start");
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_repository_team", deckId: CLUSTER, start: expect.objectContaining({ orchestration: "build" }), projectDir: expect.stringContaining("repository-runs") })));
    expect(start).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, task: "Fix the build." }, expect.any(String), expect.objectContaining({ orchestration: "build" }), true);
  });

  /** Scenario: Choose a dispatcher, press Review, then Start. It is asked for a command as one agent is, and the start says that it is a dispatcher, which the deck then instructs. */
  it("substrate/dispatch/006: a dispatcher starts from a repository", async () => {
    const runtime = runtimeWith();
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByLabelText("A dispatcher, which starts work you ask it to"));
    expect(screen.getByTestId("new-agent-memory-source")).not.toHaveTextContent("each agent");
    type("new-agent-command", "claude");
    review();
    await press("Start");
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith({
      type: "start_agent",
      deckId: CLUSTER,
      repository: { url: URL, prepared: expect.stringMatching(/^[0-9a-f]{32}$/) },
      command: "claude",
      authoringKind: "dispatcher",
    }));
  });

  /** Scenario: Choose a team and type a memory. The fields say that a size is each agent's, and where it comes from when none is typed; the review shows the memory for both roles, and Start sends it with what was reviewed. */
  it("substrate/sizes/006: a size for a team is each agent's", async () => {
    const runtime = runtimeWith();
    const start = vi.spyOn(runtime.repositoryStart, "start");
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    expect(screen.getByTestId("new-agent-memory-source")).toHaveTextContent("each agent: the project file's, or ");
    type("new-agent-memory", "16Gi");
    expect(screen.getByTestId("new-agent-memory-source")).toHaveTextContent("for each agent");
    review();
    const roles = await screen.findAllByTestId("repository-review-role");
    for (const role of roles) expect(role).toHaveTextContent("16Gi memory (given for this start)");
    await press("Start");
    await waitFor(() => expect(start).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, size: { memory: "16Gi" } }, expect.any(String), expect.anything(), true));
  });

  /** Scenario: Choose a team and type an image. Until one is typed the field says the deck's own in short; then it is each agent's. The review shows it in full for both roles, and Start sends it with what was reviewed. */
  it("substrate/sizes/013: an image for a team is each agent's", async () => {
    const image = `registry.example.com/acme/tools@sha256:${"1a2b3c4d".repeat(8)}`;
    const runtime = runtimeWith();
    const start = vi.spyOn(runtime.repositoryStart, "start");
    await open(runtime);
    const field = screen.getByTestId("new-agent-image");
    await waitFor(() => expect(field).toHaveAttribute("placeholder", expect.stringMatching(/^the deck's default: agent@sha256:[0-9a-f]{12}…$/)));
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    expect(field).toHaveAttribute("placeholder", "each agent: the project file's, or the deck's default");
    type("new-agent-image", ` ${image} `);
    expect(screen.getByTestId("new-agent-image-source")).toHaveTextContent("for each agent");
    review();
    const roles = await screen.findAllByTestId("repository-review-role");
    expect(roles).toHaveLength(2);
    for (const role of roles) expect(role).toHaveTextContent(`Image: ${image} (given for this start)`);
    await press("Start");
    await waitFor(() => expect(start).toHaveBeenCalledWith(CLUSTER, { repository: { url: URL }, size: { image } }, expect.any(String), expect.anything(), true));
  });

  /** Scenario: Type an image for a team whose coder has another in the project file. The review shows both for the coder, in full: the typed one, and the project file's, which is approved with it. The lead has the typed one alone. */
  it("substrate/trust/022: an approved image that this start does not run is shown", async () => {
    const image = `registry.example.com/acme/mine@sha256:${"1a2b3c4d".repeat(8)}`;
    await open(runtimeWith());
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    type("new-agent-image", image);
    review();
    const [lead, coder] = await screen.findAllByTestId("repository-review-role");
    expect(coder).toHaveTextContent(`Image: ${image} (given for this start)`);
    expect(coder).toHaveTextContent(`Image in the project file: ${FIXTURE_ROLE_IMAGE} (not run by this start, but approved with it: agents may use it)`);
    expect(lead).not.toHaveTextContent("Image in the project file");
  });

  /** Scenario: Review a team, whose base branch and coder's branch are shown. Advanced, opened with b, holds both patterns; Escape leaves them as they are. Enter goes from the first field to the second and uses them there: one without {run} is refused with the rule, and a usable one is what the review shows and Start sends. */
  it("substrate/branches/005: Advanced names the branches of one start", async () => {
    const runtime = runtimeWith();
    const start = vi.spyOn(runtime.repositoryStart, "start");
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    review();
    expect(await screen.findByTestId("repository-review-body")).toHaveTextContent("Base branch: deck/build/{run}/base");
    const dialog = screen.getByTestId("repository-review");
    const armed = () => waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
    await armed();
    fireEvent.keyDown(dialog, { key: "b" });
    expect(screen.getByLabelText("Worker branches")).toHaveValue("deck/{orchestration}/{run}/{role}");
    fireEvent.keyDown(screen.getByLabelText("Base branch"), { key: "Escape" });
    expect(screen.getByTestId("repository-review-body")).toHaveTextContent("Base branch: deck/build/{run}/base");
    await press("Advanced");
    const base = screen.getByLabelText("Base branch");
    fireEvent.keyDown(base, { key: "s" });
    fireEvent.keyUp(base, { key: "s" });
    fireEvent.change(base, { target: { value: "mine" } });
    fireEvent.keyDown(base, { key: "Enter" });
    fireEvent.keyUp(base, { key: "Enter" });
    const workers = screen.getByLabelText("Worker branches");
    expect(workers).toHaveFocus();
    expect(screen.queryByTestId("repository-review-said")).toBeNull();
    fireEvent.keyDown(workers, { key: "Enter" });
    fireEvent.keyUp(workers, { key: "Enter" });
    expect(await screen.findByTestId("repository-review-said")).toHaveTextContent("needs {run}");
    expect(start).not.toHaveBeenCalled();
    fireEvent.change(base, { target: { value: "mine/{run}" } });
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    expect(await screen.findByTestId("repository-review-body")).toHaveTextContent("Base branch: mine/{run}");
    expect(screen.queryByTestId("repository-review-said")).toBeNull();
    await press("Start");
    await waitFor(() => expect(start).toHaveBeenCalledWith(CLUSTER, expect.anything(), expect.any(String), expect.objectContaining({ branches: { base: "mine/{run}", role: "deck/{orchestration}/{run}/{role}" } }), true));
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

  /** Scenario: Start a team that the review calls approved, after its trust was taken back elsewhere. The start says that it approves nothing, and the deck answers with the team as new: the review says to look again, asks for it to be read and starts nothing until Start is pressed on what it shows now, which approves it. */
  it("substrate/trust/013: a start that is not trusted any more is reviewed again", async () => {
    const api = fixtureRepositoryStartApi("trusted");
    const now = await fixtureRepositoryStartApi("new").resolve(CLUSTER, { repository: { url: URL } });
    now.starts[0].start.revision = 5;
    const runtime = runtimeWith(undefined, api);
    const start = vi.spyOn(api, "start").mockResolvedValueOnce({ review: now });
    const height = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(900);
    try {
      await open(runtime);
      type("new-agent-repository", URL);
      fireEvent.click(screen.getByTestId("new-agent-team"));
      review();
      await screen.findByTestId("repository-review-body");
      await press("Start");
      expect(start).toHaveBeenLastCalledWith(CLUSTER, expect.anything(), expect.any(String), expect.anything(), false);
      expect(await screen.findByTestId("repository-review-said")).toHaveTextContent(LOOK_AGAIN);
      expect(screen.getByTestId("repository-review-state")).toHaveTextContent("New: no person has approved it");
      expect(screen.getByTestId("repository-review-read-on")).toHaveTextContent(READ_ON);
      await press("Start");
      expect(start).toHaveBeenCalledTimes(1);
      expect(runtime.runAction).not.toHaveBeenCalled();
      const body = screen.getByTestId("repository-review-body");
      body.scrollTop = 900;
      fireEvent.scroll(body);
      await press("Start");
      await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
      expect(start).toHaveBeenLastCalledWith(CLUSTER, expect.anything(), expect.any(String), expect.objectContaining({ revision: 5 }), true);
    } finally {
      height.mockRestore();
    }
  });

  /** Scenario: Answer the review with the TUI's keys. `s` held since before the review appeared, `s` with Ctrl, and `s` typed in the list of teams start nothing; `r` revokes and `s` pressed by itself starts. A team chosen from the list waits before it takes a key again. */
  it("substrate/trust/013: s and r answer as in the TUI", async () => {
    const api: RepositoryStartApi = fixtureRepositoryStartApi("trusted");
    const resolve = api.resolve;
    api.resolve = async (...asked) => {
      const found = await resolve(...asked);
      const other = { review: { ...found.starts[0].review, team: "docs" }, start: { ...found.starts[0].start, orchestration: "docs" } };
      return { ...found, starts: [...found.starts, other] } satisfies ReviewedRepository;
    };
    const revoke = vi.spyOn(api, "revoke");
    const runtime = runtimeWith(undefined, api);
    await open(runtime);
    type("new-agent-repository", URL);
    fireEvent.click(screen.getByTestId("new-agent-team"));
    review();
    const teams = await screen.findByTestId("repository-review-team");
    const dialog = screen.getByTestId("repository-review");
    const armed = () => waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
    fireEvent.keyDown(dialog, { key: "s" });
    await armed();
    fireEvent.keyDown(dialog, { key: "s", repeat: true });
    fireEvent.keyDown(dialog, { key: "s", ctrlKey: true });
    fireEvent.keyDown(teams, { key: "s" });
    fireEvent.change(teams, { target: { value: "1" } });
    expect(dialog).toHaveAttribute("data-keys-ready", "false");
    fireEvent.keyDown(dialog, { key: "s" });
    await armed();
    expect(runtime.runAction).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog, { key: "r" });
    await waitFor(() => expect(revoke).toHaveBeenCalledWith(CLUSTER, URL));
    await screen.findByText(revoked(URL));
    await armed();
    fireEvent.keyDown(dialog, { key: "s" });
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ start: expect.objectContaining({ orchestration: "docs" }) })));
  });

  /** Scenario: Click Start in the review the moment it is drawn, then with its text not yet scrolled to its end. Neither approves anything. A trusted start is one press, whatever its length. */
  it("substrate/trust/013: nothing is approved before it could be read", async () => {
    const runtime = runtimeWith(undefined, fixtureRepositoryStartApi("changed"));
    const start = vi.spyOn(runtime.repositoryStart, "start");
    const height = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(900);
    try {
      await open(runtime);
      type("new-agent-repository", URL);
      review();
      await screen.findByTestId("repository-review-body");
      fireEvent.click(screen.getByRole("button", { name: "Start" }));
      await press("Start");
      expect(screen.getByTestId("repository-review-read-on")).toBeVisible();
      expect(start).not.toHaveBeenCalled();
      const body = screen.getByTestId("repository-review-body");
      body.scrollTop = 900;
      fireEvent.scroll(body);
      await press("Start");
      await waitFor(() => expect(start).toHaveBeenCalledTimes(1));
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
    for (const [from, to] of [["new-agent-repository", "new-agent-branch"], ["new-agent-memory", "new-agent-image"], ["new-agent-image", "new-agent-name"]]) {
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
