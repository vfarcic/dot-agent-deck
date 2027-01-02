import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const POST = "desktop_question_notification_post";
const { invoke, listeners, early } = vi.hoisted(() => ({
  /** The agent of a click from before the page listened. */
  early: { agent: null as unknown },
  // Everything but the notification is a command this test does not serve.
  invoke: vi.fn(async (command: string, _args?: unknown): Promise<unknown> => {
    if (command === "desktop_question_notification_early_click") return early.agent;
    if (command !== "desktop_question_notification_post") throw new Error(`not served: ${command}`);
    return undefined;
  }),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, listener: (event: { payload: unknown }) => void) => {
    listeners.set(name, listener);
    return () => listeners.delete(name);
  }),
}));
vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId, deckId }: { agentId: string; deckId?: string }) => <pre data-testid={`terminal-${deckId}-${agentId}`} />,
}));

import { DeckShell } from "./App";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS } from "./lib/bridge";
import type { AgentSession, DeckRuntimeState, DeckSnapshot, DeckView } from "./types";

const FAR = "deck-00000000000000b2";
const CLICKED = "desktop://question-notification-clicked";

/** Two decks whose agents share ids; the far deck's second agent has waited an hour on a question. */
function decks(change: (asker: AgentSession) => AgentSession | undefined = (asker) => asker): [DeckSnapshot, DeckSnapshot] {
  const local = createFixtureSnapshot("connected");
  const quiet = local.agents.map((agent) => ({ ...agent, pendingQuestion: undefined, incarnation: "process-1" }));
  const far = quiet.flatMap((agent, index) => {
    const there = { ...agent, daemonId: FAR, displayName: `${agent.displayName} far` };
    if (index !== 1) return [there];
    const asker = change({
      ...there,
      pendingQuestion: {
        id: "q-1", kind: "permission", channel: "held", raisedAtMs: Date.now() - 60 * 60_000,
        questions: [{ prompt: "Run touch probe?", multiSelect: false, options: [] }],
      },
    } as unknown as AgentSession);
    return asker ? [asker] : [];
  });
  return [
    { ...local, agents: quiet },
    { ...local, connection: { ...local.connection, deckId: FAR, socketPath: "dev@build-box", deckKind: "remote" }, agents: far },
  ];
}

function runtimeOf(fleet: [DeckSnapshot, DeckSnapshot]): DeckRuntimeState {
  return {
    mode: "live", terminalData: {}, clearError: vi.fn(), runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals, reconnect: vi.fn(async () => undefined), setZoom: vi.fn(async (level: number) => level),
    getSettings, saveSettings,
    snapshot: fleet[0], fleet,
  } as unknown as DeckRuntimeState;
}
const setShownTerminals = vi.fn(async () => undefined);
const getSettings = vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/tmp/desktop.toml" }));
const saveSettings = vi.fn(async (next: unknown) => next);

/** Open the app, wait for the question's notification, and return a click on it. */
async function notified(initialView: DeckView = { kind: "overview" }) {
  const fleet = decks();
  const view = render(<DeckShell runtime={runtimeOf(fleet)} initialView={initialView} />);
  const posts = () => invoke.mock.calls.filter(([command]) => command === POST);
  await waitFor(() => expect(posts()).toHaveLength(1));
  const posted = posts()[0][1] as { title: string; agent?: unknown };
  expect(posted.title).toBe("Question waiting 1h");
  /** The system hands back what the notification was posted with, and the crate emits its agent. */
  const click = () => act(async () => { listeners.get(CLICKED)?.({ payload: structuredClone(posted.agent) }); });
  return { view, click, asker: fleet[1].agents[1] };
}

describe("a click on a question's notification (issue #3099)", () => {
  beforeEach(() => { window.__TAURI_INTERNALS__ = {}; });
  afterEach(() => {
    delete window.__TAURI_INTERNALS__;
    invoke.mockClear();
    listeners.clear();
    early.agent = null;
  });

  /**
   * Scenario (question/desktop/039): two decks run agents with the same ids and
   * one agent on the second has left a question waiting; the app posts its
   * notification on the dashboard, and clicking it opens that agent's pane, not
   * its namesake's on the first deck.
   */
  it("question/desktop/039: opens the agent that asked, on its own deck", async () => {
    const { click, asker } = await notified();
    expect(document.querySelector(".agent-pane-overlay")).toBeNull();
    await click();
    expect(await screen.findByTestId(`terminal-${FAR}-${asker.id}`)).toBeTruthy();
    expect(document.querySelectorAll(".agent-pane-overlay")).toHaveLength(1);
  });

  /**
   * Scenario (question/desktop/039): with another agent's pane open, the agent
   * that asked is gone by the time its notification is clicked, or its deck
   * restarted and gave its id to another agent; the click leaves the open pane
   * as it was.
   */
  it.each([
    ["has gone", () => undefined],
    ["was replaced under the same id", (asker: AgentSession) => ({ ...asker, incarnation: "process-2" })],
  ])("question/desktop/039: leaves the open pane alone for an agent that %s", async (_what, change) => {
    const [local] = decks();
    const open = { kind: "agent", deckId: local.agents[0].daemonId, agentId: local.agents[0].id, from: "overview" } as const;
    const { view, click } = await notified(open);
    await act(async () => { view.rerender(<DeckShell runtime={runtimeOf(decks(change))} initialView={{ kind: "overview" }} />); });
    await click();
    expect(screen.getByTestId(`terminal-${open.deckId}-${open.agentId}`)).toBeTruthy();
    expect(document.querySelectorAll(".agent-pane-overlay")).toHaveLength(1);
  });

  /**
   * Scenario (question/desktop/040): the app was closed and a click on a
   * question's notification started it. The page shows before any deck has
   * answered, and the click is reported before or after the page listens; once
   * the deck of the agent that asked connects, that agent's pane opens. An agent
   * that is gone by then leaves the dashboard as it is, also when a later update
   * lists it.
   */
  it.each([
    { does: "opens the agent that asked", there: true, reported: "before" },
    { does: "leaves the view alone when that agent has gone", there: false, reported: "before" },
    { does: "opens the agent that asked", there: true, reported: "after" },
    { does: "leaves the view alone when that agent has gone", there: false, reported: "after" },
  ])("question/desktop/040: a click that started the app, reported $reported the page listens, $does", async ({ there, reported }) => {
    const listed = decks((asker) => ({ ...asker, pendingQuestion: undefined }));
    const asker = listed[1].agents[1];
    const agent = { deckId: FAR, agentId: asker.id, incarnation: asker.incarnation };
    if (reported === "before") early.agent = agent;
    const starting = decks();
    starting[1] = { ...starting[1], agents: [], connection: { ...starting[1].connection, status: "disconnected" } };
    const view = render(<DeckShell runtime={runtimeOf(starting)} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("desktop_question_notification_early_click"));
    await act(async () => { if (reported === "after") listeners.get(CLICKED)?.({ payload: agent }); });
    expect(document.querySelector(".agent-pane-overlay")).toBeNull();

    const rerender = (fleet: [DeckSnapshot, DeckSnapshot]) =>
      act(async () => { view.rerender(<DeckShell runtime={runtimeOf(fleet)} initialView={{ kind: "overview" }} />); });
    if (!there) await rerender(decks(() => undefined));
    await rerender(listed);
    if (there) expect(await screen.findByTestId(`terminal-${FAR}-${asker.id}`)).toBeTruthy();
    else expect(document.querySelector(".agent-pane-overlay")).toBeNull();
  });
});
