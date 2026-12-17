// PRD #2662 M9a: New agent on a deck in a cluster.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { fixtureSubstrateApi } from "../lib/substrate";
import type { NewAgentDraft } from "../lib/newAgentDraft";
import type { NewAgentVoiceChannel, VoiceDispatchTarget } from "../lib/voiceActions";
import type { ConnectionView } from "../types";
import { FORM_MOVED_ON, NewAgentDialog, type NewAgentRuntime } from "./NewAgentDialog";
import { NO_COMMAND, NO_REPOSITORY } from "./RepositoryStartFields";

const CLUSTER = "deck-cluster";

function runtimeWith(runAction: NewAgentRuntime["runAction"] = vi.fn(async () => ({ ok: true, agentId: "7" }))) {
  const connection: ConnectionView = { status: "connected", deckId: CLUSTER, socketPath: "dev@cluster", deckKind: "remote", clusterDeck: true };
  return {
    fleet: [{ ...createFixtureSnapshot("connected"), agents: [], connection }],
    runAction,
    clearError: vi.fn(),
    listDirectories: vi.fn<NewAgentRuntime["listDirectories"]>(),
    newAgentOptions: vi.fn<NewAgentRuntime["newAgentOptions"]>(async () => ({ kind: "deck", agents: [{ id: "claude", displayName: "Claude Code", defaultCommand: "claude" }], defaultCommand: "claude", authoringKinds: ["schedule"] })),
    substrate: fixtureSubstrateApi(),
  } satisfies NewAgentRuntime;
}

async function open(runtime: NewAgentRuntime, props: { draft?: NewAgentDraft; voice?: NewAgentVoiceChannel } = {}) {
  const onClose = vi.fn();
  const view = render(<NewAgentDialog runtime={runtime} onClose={onClose} onAppeared={vi.fn()} onNotAppeared={vi.fn()} {...props} />);
  await waitFor(() => expect(screen.getByTestId("new-agent-command")).not.toHaveValue(""));
  return { ...view, onClose };
}

const type = (testId: string, value: string) => fireEvent.change(screen.getByTestId(testId), { target: { value } });
const start = () => fireEvent.click(screen.getByTestId("new-agent-start"));

describe("New agent on a deck in a cluster (PRD #2662 M9a)", () => {
  it("sends the repository and only what was typed beside it", async () => {
    const runtime = runtimeWith();
    await open(runtime);
    type("new-agent-repository", " https://github.com/acme/widgets ");
    type("new-agent-memory", "8Gi");
    start();
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith({
      type: "start_agent",
      deckId: CLUSTER,
      repository: { url: "https://github.com/acme/widgets" },
      size: { memory: "8Gi" },
      command: "claude",
    }));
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
    start();
    expect(screen.getByTestId("new-agent-error")).toHaveTextContent(NO_REPOSITORY);
    type("new-agent-repository", "https://github.com/acme/widgets");
    type("new-agent-command", " ");
    start();
    expect(screen.getByTestId("new-agent-error")).toHaveTextContent(NO_COMMAND);
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  it("shows the deck's refusal beside the values and keeps them", async () => {
    await open(runtimeWith(vi.fn(async () => { throw new Error("the branch is not a name git takes for one. Nothing was started."); })));
    type("new-agent-repository", "https://github.com/acme/widgets");
    type("new-agent-branch", "a..b");
    start();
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
    type("new-agent-repository", "https://github.com/acme/widgets");
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    const draft = onClose.mock.calls[0][0] as NewAgentDraft;
    unmount();
    await open(runtimeWith(), { draft });
    expect(screen.getByTestId("new-agent-repository")).toHaveValue("https://github.com/acme/widgets");
  });

  /** PRD #2662 M9a review 2: "start" said to the form on screen is the same approval as pressing Start. */
  it("lets voice name the agent and start it, as the Start button would", async () => {
    const runtime = runtimeWith();
    const voice: NewAgentVoiceChannel = { current: undefined };
    await open(runtime, { voice });
    const emptyForm = voice.current?.newAgent.form;
    expect(voice.current?.startNewAgent({ declaredForm: emptyForm } as VoiceDispatchTarget)).toMatch(/^Nothing was started: Give the repository/);
    type("new-agent-repository", "https://github.com/acme/widgets");
    const declaredForm = voice.current?.newAgent.form;
    expect(declaredForm).toMatchObject({ deckId: CLUSTER, modes: [], withheldModes: [] });
    expect(voice.current?.nameNewAgent({ text: "widgets fix", declaredForm } as VoiceDispatchTarget)).toBeUndefined();
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).not.toHaveValue(""));
    expect(screen.getByTestId("new-agent-approval")).toBeVisible();
    const formOfAnotherDeck: VoiceDispatchTarget["declaredForm"] = { deckId: "another-deck", path: declaredForm!.path };
    expect(voice.current?.startNewAgent({ declaredForm: formOfAnotherDeck } as VoiceDispatchTarget)).toBe(FORM_MOVED_ON);
    expect(runtime.runAction).not.toHaveBeenCalled();
    expect(voice.current?.startNewAgent({ declaredForm } as VoiceDispatchTarget)).toBeUndefined();
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", deckId: CLUSTER, repository: expect.objectContaining({ url: "https://github.com/acme/widgets" }) })));
  });
});
