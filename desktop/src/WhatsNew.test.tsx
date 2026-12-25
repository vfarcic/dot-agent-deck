import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureSnapshot, createFixtureStartedAgent, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { announceNewAgentStart, NOTICE_KEYS_ARM_MS } from "./lib/antigravityNotice";
import { type ProjectTrust, type ProjectTrustTarget } from "./lib/projectTrust";
import { STAR_KEYS_ARM_MS } from "./lib/starPrompt";
import { WHATS_NEW_AGENT_NAME, WHATS_NEW_ASK_TITLE, WHATS_NEW_TITLE, type WhatsNewAsk, type WhatsNewEntry, type WhatsNewLaunch, type WhatsNewNotes } from "./lib/whatsNew";
import { clickArmed } from "./test/clickArmed";
import { WhatsNewDialog } from "./components/WhatsNewDialog";
import type { DeckDirectoryListing, DeckRuntimeState, NewAgentOptions, NewAgentOrchestrations } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

/**
 * PRD #2905 — the desktop's What's new dialog: after an upgrade, the list of
 * what changed since the version last seen, shown once at startup (never on a
 * first install), dismissed in one click, and reopened from Settings. The list
 * and the record of what was seen are the crate's (`whats_new::launch`), one
 * record shared with the TUI, so the webview only asks and reports.
 */

const CLASSIC: WhatsNewEntry = { kind: "removed", text: "The Classic layout is removed from the desktop app.", page: "desktop/settings", instead: null };
const SCHEDULES: WhatsNewEntry = { kind: "new", text: "Schedules run on any deck.", page: "scheduling", instead: null };
const GROUPS: WhatsNewEntry = { kind: "changed", text: "The dashboard groups agents by deck.", page: "dashboard", instead: null };
const FILTERS: WhatsNewEntry = { kind: "removed", text: "The old filter syntax is removed.", page: "dashboard", instead: "the search box's filter chips" };

/** Two releases, newest first, as the crate answers them: 0.53.0 with a new, a removed and a changed entry (file order), 0.52.0 with one removal that names what to use instead. */
const NOTES: WhatsNewNotes = {
  running: "0.53.0",
  since: "0.51.0",
  range: "since",
  empty: "Nothing new since v0.51.0.",
  releases: [
    { version: "0.53.0", entries: [SCHEDULES, CLASSIC, GROUPS] },
    { version: "0.52.0", entries: [FILTERS] },
  ],
};

const due = (notes: WhatsNewNotes | null = NOTES, problem: string | null = null): WhatsNewLaunch => ({ due: notes && structuredClone(notes), problem });

function runtimeOf(extra: Partial<DeckRuntimeState> & Record<string, unknown>): DeckRuntimeState {
  const deck = createFixtureSnapshot("connected");
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return {
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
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
    snapshot: deck,
    fleet: [deck],
    ...extra,
  } as unknown as DeckRuntimeState;
}

/**
 * The folder the crate names for Ask your agent's form, as this machine's
 * daemon would list it for an ordinary New agent form: inside a git repository (a config folder kept in one),
 * where an ordinary New agent form's Mode defaults to the dispatcher (issue
 * #2895), so the tests show the What's new form never does.
 */
const ASK_LISTING: Extract<DeckDirectoryListing, { kind: "listing" }> = { kind: "listing", path: "/home/dev/.config/dot-agent-deck/whats-new-agent", displayPath: "~/.config/dot-agent-deck/whats-new-agent", parent: "/home/dev/.config/dot-agent-deck", entries: [], truncated: false, inGitRepo: true };

/** What the crate answers about that form; its intro names a command in backticks. */
const ASK: WhatsNewAsk = { intro: "Starts an agent to explain the list. Let it run `dot-agent-deck docs`.", directory: ASK_LISTING.path, problem: null };

/**
 * A runtime with a list due at startup and the New agent flow's queries:
 * this machine's daemon (the fixture's one deck) names `opencode` as its
 * default agent, which is also the crate's choice for Ask your agent, and
 * offers the dispatcher and schedule. The folder is {@link ASK_LISTING}'s.
 */
function askRuntime(extra: Partial<DeckRuntimeState> & Record<string, unknown> = {}): DeckRuntimeState {
  return runtimeOf({
    whatsNewLaunch: vi.fn(async () => due()),
    whatsNewDismiss: vi.fn(async () => undefined),
    whatsNewAsk: vi.fn(async () => structuredClone(ASK)),
    listDirectories: vi.fn(async () => structuredClone(ASK_LISTING)),
    newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ kind: "deck", defaultCommand: "opencode", askCommand: "opencode", agents: [], authoringKinds: ["dispatcher", "schedule"], lastCommand: "vim" })),
    newAgentOrchestrations: vi.fn(async (): Promise<NewAgentOrchestrations> => ({ kind: "not_project" })),
    ...extra,
  });
}

/** The item of the dialog whose text is `text`. */
function itemOf(dialog: HTMLElement, text: string): HTMLElement {
  const item = within(dialog).getAllByRole("listitem").find((li) => li.textContent?.includes(text));
  if (!item) throw new Error(`no What's new item reads ${JSON.stringify(text)}`);
  return item;
}

/** Wait until a reminder's keys choose (`ms` after it is drawn). */
async function keysReady(dialog: HTMLElement, ms: number): Promise<void> {
  await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: ms * 5 });
}

/** A runtime call that answers only when the test says so. */
function heldCall<T>(): { call: ReturnType<typeof vi.fn<() => Promise<T>>>; answer: (value: T) => void } {
  let answer!: (value: T) => void;
  const call = vi.fn(() => new Promise<T>((resolve) => { answer = resolve; }));
  return { call, answer: (value: T) => answer(value) };
}

/** One click on the dialog's Dismiss button, as a mouse makes it once the dialog takes an answer. */
async function dismiss(dialog: HTMLElement): Promise<void> {
  await clickArmed(within(dialog).getByRole("button", { name: "Dismiss" }));
}

describe("the What's new dialog", () => {
  /** Scenario: the dialog opens on two releases. It is titled What's new, lists v0.53.0 above v0.52.0, and in each release puts the removals first, in a Removed section of their own, a removal naming what to use instead, and then the new and changed items under New and changed. A release with only removals or only new and changed items has that one heading. A screen reader meets the headings in the same order, each group one level below its release. */
  it("lists each release, newest first, with its removals first in their own section", () => {
    const onlyChanged = { version: "0.51.1", entries: [{ ...GROUPS, text: "A change on its own." }] };
    const notes: WhatsNewNotes = { ...structuredClone(NOTES), releases: [...NOTES.releases, onlyChanged] };
    render(<WhatsNewDialog notes={notes} onDismiss={vi.fn()} onAsk={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: WHATS_NEW_TITLE });
    expect(dialog).toHaveAttribute("data-testid", "whats-new-dialog");
    const releases = within(dialog).getAllByTestId("whats-new-release");
    expect(releases.map((release) => within(release).getByRole("heading", { name: /^v\d/ }).textContent)).toEqual(["v0.53.0", "v0.52.0", "v0.51.1"]);

    const [newest, older] = releases;
    const changes = within(newest).getByTestId("whats-new-changes");
    expect(changes).toHaveTextContent("New and changed");
    expect(within(changes).getAllByRole("listitem").map((li) => li.textContent)).toEqual([expect.stringContaining(SCHEDULES.text), expect.stringContaining(GROUPS.text)]);
    const removals = within(newest).getByTestId("whats-new-removals");
    expect(removals).toHaveTextContent("Removed");
    expect(within(removals).getAllByRole("listitem").map((li) => li.textContent)).toEqual([expect.stringContaining(CLASSIC.text)]);
    expect(changes).not.toHaveTextContent(CLASSIC.text);
    expect(removals.compareDocumentPosition(changes) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const headings = (level: number) => within(dialog).getAllByRole("heading", { level }).map((heading) => heading.textContent);
    expect(headings(3)).toEqual(["v0.53.0", "v0.52.0", "v0.51.1"]);
    expect(headings(4)).toEqual(["Removed", "New and changed", "Removed", "New and changed"]);

    expect(within(older).queryByTestId("whats-new-changes")).toBeNull();
    const olderRemovals = within(older).getByTestId("whats-new-removals");
    expect(within(olderRemovals).getByRole("listitem")).toHaveTextContent(FILTERS.text);
    expect(within(olderRemovals).getByRole("listitem")).toHaveTextContent(`Instead: ${FILTERS.instead}`);
    expect(within(removals).getByRole("listitem")).not.toHaveTextContent("Instead:");
  });

  /** Scenario: the user clicks Dismiss once. The dialog reports the dismissal once and asks no agent anything. */
  it("is dismissed in one click", async () => {
    const onDismiss = vi.fn();
    const onAsk = vi.fn();
    render(<WhatsNewDialog notes={structuredClone(NOTES)} onDismiss={onDismiss} onAsk={onAsk} />);
    await dismiss(screen.getByTestId("whats-new-dialog"));
    expect(onDismiss).toHaveBeenCalledOnce();
    expect(onAsk).not.toHaveBeenCalled();
  });

  /** Scenario: the dialog opens on two releases. There is one Ask your agent, in the footer beside Dismiss, and no item has a button of its own; clicking it hands the whole list on (the shell dismisses it), without the dialog calling Dismiss itself. */
  it("offers one Ask your agent for the whole list, and none per item", async () => {
    const onAsk = vi.fn();
    const onDismiss = vi.fn();
    render(<WhatsNewDialog notes={structuredClone(NOTES)} onDismiss={onDismiss} onAsk={onAsk} />);
    const dialog = screen.getByTestId("whats-new-dialog");
    for (const entry of [SCHEDULES, CLASSIC, GROUPS, FILTERS]) expect(within(itemOf(dialog, entry.text)).queryByRole("button")).toBeNull();
    const asks = within(dialog).getAllByRole("button", { name: "Ask your agent" });
    expect(asks).toHaveLength(1);
    expect(asks[0].parentElement).toBe(within(dialog).getByRole("button", { name: "Dismiss" }).parentElement);
    await clickArmed(asks[0]);
    expect(onAsk).toHaveBeenCalledExactlyOnceWith();
    expect(onDismiss).not.toHaveBeenCalled();
  });

  /** Scenario: the list is taller than the dialog (jsdom lays nothing out, so the scroller's heights are given). "More below" shows and the list is a tab stop, so the keyboard can scroll it; scrolled to its end the cue goes and the tab stop stays. A list that fits has neither. The buttons are outside the scroller either way. */
  it("says there is more below only while there is", () => {
    const heights = (scrollHeight: number) => {
      vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(scrollHeight);
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(300);
    };
    try {
      heights(900);
      const { unmount } = render(<WhatsNewDialog notes={structuredClone(NOTES)} onDismiss={vi.fn()} onAsk={vi.fn()} />);
      const list = screen.getByRole("region", { name: "What changed" });
      expect(list).toHaveAttribute("tabindex", "0");
      expect(screen.getByTestId("whats-new-more")).toHaveTextContent("More below");
      for (const name of ["Ask your agent", "Dismiss"]) expect(list).not.toContainElement(screen.getByRole("button", { name }));
      list.scrollTop = 600;
      fireEvent.scroll(list);
      expect(screen.queryByTestId("whats-new-more")).toBeNull();
      expect(list).toHaveAttribute("tabindex", "0");
      list.scrollTop = 100;
      fireEvent.scroll(list);
      expect(screen.getByTestId("whats-new-more")).toBeInTheDocument();
      unmount();

      heights(300);
      render(<WhatsNewDialog notes={structuredClone(NOTES)} onDismiss={vi.fn()} onAsk={vi.fn()} />);
      expect(screen.queryByTestId("whats-new-more")).toBeNull();
      expect(screen.getByTestId("whats-new-releases")).not.toHaveAttribute("tabindex");
    } finally {
      vi.restoreAllMocks();
    }
  });

  /** Scenario: the dialog is opened on a list with no releases (reopened from Settings on a version that changed nothing), for a range after v0.52.0, for the running version only, and for every release. It says the crate's empty line for that range (`Nothing new since v0.52.0.` / `Nothing new in v0.53.0.` / `No What's new entries yet.`), the CLI's and the TUI's words, rather than showing an empty frame. */
  it("says when there is nothing new, in the crate's words", () => {
    for (const [notes, words] of [
      [{ running: "0.53.0", since: "0.52.0", range: "since", empty: "Nothing new since v0.52.0.", releases: [] }, "Nothing new since v0.52.0."],
      [{ running: "0.53.0", since: null, range: "running", empty: "Nothing new in v0.53.0.", releases: [] }, "Nothing new in v0.53.0."],
      [{ running: "0.53.0", since: null, range: "all", empty: "No What's new entries yet.", releases: [] }, "No What's new entries yet."],
    ] as const) {
      const { unmount } = render(<WhatsNewDialog notes={structuredClone(notes) as WhatsNewNotes} onDismiss={vi.fn()} onAsk={vi.fn()} />);
      const dialog = screen.getByTestId("whats-new-dialog");
      expect(dialog).toHaveTextContent(words);
      expect(within(dialog).queryAllByTestId("whats-new-release")).toEqual([]);
      expect(within(dialog).queryByRole("button", { name: "Ask your agent" })).toBeNull();
      unmount();
    }
  });
});

describe("What's new in the app", () => {
  beforeEach(() => window.localStorage.clear());

  /** Scenario: the app starts after an upgrade, and the crate's launch answers a due list. The dialog comes up over the dashboard; one click on Dismiss reports the dismissal to the runtime once and closes it for good. */
  it("shows at startup when due, and Dismiss closes it", async () => {
    const whatsNewLaunch = vi.fn(async () => due());
    const whatsNewDismiss = vi.fn(async () => undefined);
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch, whatsNewDismiss })} initialView={{ kind: "overview" }} />);
    const dialog = await screen.findByTestId("whats-new-dialog");
    expect(dialog).toHaveTextContent(CLASSIC.text);
    await dismiss(dialog);
    await waitFor(() => expect(screen.queryByTestId("whats-new-dialog")).toBeNull());
    expect(whatsNewDismiss).toHaveBeenCalledOnce();
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    expect(whatsNewLaunch).toHaveBeenCalledOnce();
  });

  /** Scenario: a launch with nothing due (a first install, or a list already dismissed), a launch the runtime cannot answer, and a runtime without the call. None shows the dialog. */
  it("shows nothing when nothing is due", async () => {
    for (const extra of [{ whatsNewLaunch: vi.fn(async () => due(null)) }, { whatsNewLaunch: vi.fn(async () => { throw new Error("unreadable"); }) }, {}]) {
      const { unmount } = render(<DeckShell runtime={runtimeOf(extra)} initialView={{ kind: "overview" }} />);
      if ("whatsNewLaunch" in extra) await waitFor(() => expect(extra.whatsNewLaunch).toHaveBeenCalled());
      await act(async () => { await Promise.resolve(); });
      expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
      unmount();
    }
  });

  /** Scenario: the launch could not save the shared record, and says so in its answer. The app shows that sentence to the user once. */
  it("says the launch's problem", async () => {
    const problem = "Failed to write the What's new state at /home/dev/.config/dot-agent-deck/whats-new-state.json: permission denied";
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due(null, problem)) })} initialView={{ kind: "overview" }} />);
    expect(await screen.findByText(problem)).toBeVisible();
  });

  /** Scenario: the user dismisses the dialog and the dismissal cannot be saved. The app says why instead of failing silently. */
  it("says why a dismissal could not be saved", async () => {
    const why = "Failed to write the What's new state: disk full";
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due()), whatsNewDismiss: vi.fn(async () => { throw new Error(why); }) })} initialView={{ kind: "overview" }} />);
    await dismiss(await screen.findByTestId("whats-new-dialog"));
    expect(await screen.findByText(why)).toBeVisible();
  });

  /** Scenario: the user clicks Ask your agent in the startup list. The list closes and is dismissed, as Dismiss does, and the New agent form opens titled "Ask your agent about what's new", with the crate's line saying what it starts, the command in it shown as code rather than between backticks. It shows one field, Command, prefilled with the crate's choice for this machine's daemon and editable: no daemon, directory, Name or Mode (no dispatcher, orchestration or schedule), and neither the folder's listing nor its orchestrations are asked for. */
  it("dismisses the list and opens the New agent form showing only Command", async () => {
    const current = askRuntime();
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    expect(form).toHaveAttribute("data-variant", "whats-new");
    expect(within(form).getByTestId("new-agent-intro")).toHaveTextContent("Starts an agent to explain the list. Let it run dot-agent-deck docs.");
    expect(within(form).getByTestId("new-agent-intro").querySelector("code")).toHaveTextContent("dot-agent-deck docs");
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    expect(current.whatsNewDismiss).toHaveBeenCalledOnce();
    await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
    expect(current.listDirectories).not.toHaveBeenCalled();
    expect(within(form).getByTestId("new-agent-command")).toHaveValue("opencode");
    // The form moves focus in an effect after the commit that enables Create agent, so the wait above can end before it has.
    await waitFor(() => expect(within(form).getByTestId("new-agent-command")).toHaveFocus());
    expect(within(form).getAllByRole("textbox")).toEqual([within(form).getByTestId("new-agent-command")]);
    for (const hidden of ["new-agent-deck-field", "new-agent-directory-panel", "new-agent-dir", "new-agent-name", "new-agent-modes"]) expect(within(form).queryByTestId(hidden)).toBeNull();
    expect(within(form).queryByRole("button", { name: /dispatcher|Orch:|schedule|No mode/i })).toBeNull();
    expect(current.newAgentOrchestrations).not.toHaveBeenCalled();
    fireEvent.change(within(form).getByTestId("new-agent-command"), { target: { value: "claude --model haiku" } });
    expect(within(form).getByTestId("new-agent-command")).toHaveValue("claude --model haiku");
  });

  /** Scenario: the user clicks Ask your agent, changes Command to another agent, then Create agent. The start is a plain agent on this machine's daemon, in the folder the crate names, named `whats-new`, running the command chosen, and carries the whole list it was asked about, every release and every item, for the crate to turn into the seed. Once the daemon lists the agent, its view opens, as after any New agent start. */
  it("starts one agent with the whole list and opens it", async () => {
    const current = askRuntime({ runAction: vi.fn(async () => ({ ok: true, agentId: "9" })) });
    const { rerender } = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.change(within(form).getByTestId("new-agent-command"), { target: { value: "claude" } });
    fireEvent.click(within(form).getByTestId("new-agent-start"));
    await waitFor(() => expect(current.runAction).toHaveBeenCalledWith({
      type: "start_agent",
      deckId: FIXTURE_DAEMON_ID,
      cwd: ASK_LISTING.path,
      command: "claude",
      displayName: WHATS_NEW_AGENT_NAME,
      whatsNew: NOTES.releases,
    }));
    expect(vi.mocked(current.runAction).mock.calls.filter(([action]) => action.type === "start_agent")).toHaveLength(1);
    const listed = { ...current.fleet[0], agents: [...current.fleet[0].agents, createFixtureStartedAgent({ id: "9", daemonId: FIXTURE_DAEMON_ID, cwd: ASK_LISTING.path, displayName: WHATS_NEW_AGENT_NAME, command: "claude" })] };
    rerender(<DeckShell runtime={{ ...current, snapshot: listed, fleet: [listed] }} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(screen.queryByRole("dialog", { name: WHATS_NEW_ASK_TITLE })).toBeNull());
    expect(await screen.findByTestId("terminal-9")).toBeInTheDocument();
  });

  /** Scenario: this machine's daemon cannot list directories, or fails to. Ask your agent needs no listing, so Create agent is enabled, no directory message shows, and the agent starts in the folder the crate names. */
  it("starts on a daemon that cannot list directories", async () => {
    for (const listDirectories of [
      vi.fn(async (): Promise<DeckDirectoryListing> => ({ kind: "unsupported" })),
      vi.fn(async (): Promise<DeckDirectoryListing> => { throw new Error("could not list that directory"); }),
    ]) {
      const current = askRuntime({ listDirectories, runAction: vi.fn(async () => ({ ok: true, agentId: "9" })) });
      const { unmount } = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
      await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
      const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
      await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
      expect(within(form).queryByRole("alert")).toBeNull();
      fireEvent.click(within(form).getByTestId("new-agent-start"));
      await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", deckId: FIXTURE_DAEMON_ID, cwd: ASK_LISTING.path, command: "opencode" })));
      unmount();
    }
  });

  /** Scenario: the user clicks Ask your agent, then Cancel. No agent is started, and the list stays closed: it was dismissed when the form opened, and comes back only from Settings → What's new. */
  it("starts nothing on Cancel, and the list stays dismissed", async () => {
    const current = askRuntime();
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog", { name: WHATS_NEW_ASK_TITLE })).toBeNull();
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    expect(vi.mocked(current.runAction).mock.calls.filter(([action]) => action.type === "start_agent")).toEqual([]);
    expect(current.whatsNewDismiss).toHaveBeenCalledOnce();
  });

  /** Scenario: this machine's daemon has a default command, then only a last command that is an agent, then a last command that is a shell. Each time Command is prefilled with the crate's choice (`askCommand`), never the last command or a blank as an ordinary form has it; a Command the user clears names that same choice in its placeholder and starts it, rather than the daemon's default shell. */
  it("offers and starts the crate's choice of agent", async () => {
    for (const answer of [
      { defaultCommand: "codex --full-auto", lastCommand: "vim", askCommand: "codex --full-auto" },
      { lastCommand: "opencode", askCommand: "opencode" },
      { lastCommand: "zsh", askCommand: "claude" },
    ]) {
      const current = askRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ kind: "deck", agents: [], authoringKinds: ["dispatcher", "schedule"], ...answer })) });
      const { unmount } = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
      await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
      const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
      const command = within(form).getByTestId("new-agent-command");
      await waitFor(() => expect(command).toHaveValue(answer.askCommand));
      fireEvent.change(command, { target: { value: "" } });
      expect(command).toHaveAttribute("placeholder", `Empty starts ${answer.askCommand}`);
      await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
      fireEvent.click(within(form).getByTestId("new-agent-start"));
      await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", command: answer.askCommand })));
      unmount();
    }
  });

  /** Scenario: the app is connected to this machine's daemon and a remote one, both able to take an agent, with the remote one listed first and selected. The form picks this machine's without asking: no daemon field shows, the remote daemon is asked for nothing, and the start goes to this machine's. */
  it("picks this machine's daemon when a remote one is connected too", async () => {
    const [local, remote] = createFixtureFleet("fleet");
    const current = askRuntime({ fleet: [remote, local], snapshot: remote });
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
    expect(within(form).queryByTestId("new-agent-deck-field")).toBeNull();
    expect(within(form).queryByTestId("new-agent-no-deck")).toBeNull();
    expect(vi.mocked(current.listDirectories!).mock.calls.map(([deckId]) => deckId)).not.toContain(FIXTURE_REMOTE_DAEMON_ID);
    expect(vi.mocked(current.newAgentOptions!).mock.calls.map(([deckId]) => deckId)).not.toContain(FIXTURE_REMOTE_DAEMON_ID);
    fireEvent.click(within(form).getByTestId("new-agent-start"));
    await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", deckId: FIXTURE_DAEMON_ID })));
  });

  /** Scenario: this machine's daemon is disconnected while a remote one is connected, and then the app is connected to the remote one only. The form says this machine's daemon cannot take a new agent, its Create agent stays disabled, and the remote daemon is neither offered nor asked. */
  it("says this machine's daemon cannot take an agent and starts nothing", async () => {
    const [local, remote] = createFixtureFleet("fleet");
    const disconnected = { ...local, connection: { ...local.connection, status: "disconnected" as const } };
    for (const fleet of [[disconnected, remote], [remote]]) {
      const current = askRuntime({ fleet, snapshot: remote });
      const { unmount } = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
      await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
      const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
      expect(await within(form).findByTestId("new-agent-no-deck")).toHaveTextContent("Ask your agent starts its agent on the daemon on this machine, which cannot take a new agent now.");
      expect(within(form).getByTestId("new-agent-start")).toBeDisabled();
      fireEvent.submit(within(form).getByTestId("new-agent-form"));
      await act(async () => { await Promise.resolve(); });
      expect(current.listDirectories).not.toHaveBeenCalled();
      expect(vi.mocked(current.runAction).mock.calls.filter(([action]) => action.type === "start_agent")).toEqual([]);
      unmount();
    }
  });

  /** Scenario: the crate has no folder to start the agent in. The form opens and says so in the crate's words under its intro, its Create agent stays disabled, and nothing is listed or started. */
  it("says there is no folder to start in and starts nothing", async () => {
    const noFolder = "Ask your agent did not start: DOT Deck could not create or use the folder it starts the agent in.";
    const current = askRuntime({ whatsNewAsk: vi.fn(async (): Promise<WhatsNewAsk> => ({ ...ASK, directory: null, problem: noFolder })) });
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    expect(await within(form).findByTestId("new-agent-no-directory")).toHaveTextContent(noFolder);
    expect(within(form).getByTestId("new-agent-intro")).toBeVisible();
    await waitFor(() => expect(within(form).getByTestId("new-agent-command")).toHaveValue("opencode"));
    expect(within(form).getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(within(form).getByTestId("new-agent-form"));
    await act(async () => { await Promise.resolve(); });
    expect(current.listDirectories).not.toHaveBeenCalled();
    expect(vi.mocked(current.runAction).mock.calls.filter(([action]) => action.type === "start_agent")).toEqual([]);
  });

  /** Scenario: the list is reopened from Settings on a version that changed nothing. It says so and offers no Ask your agent, since there is nothing to ask about. */
  it("offers no Ask your agent on an empty list", async () => {
    const current = askRuntime({ whatsNewLaunch: vi.fn(async () => due(null)), whatsNewNotes: vi.fn(async (): Promise<WhatsNewNotes> => ({ running: "0.53.0", since: "0.52.0", range: "since", empty: "Nothing new since v0.52.0.", releases: [] })) });
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(current.whatsNewLaunch).toHaveBeenCalled());
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(await screen.findByTestId("settings-section-whats-new"));
    fireEvent.click(within(await screen.findByTestId("settings-panel-whats-new")).getByRole("button", { name: "Show what's new" }), { detail: 1 });
    const dialog = await screen.findByTestId("whats-new-dialog");
    expect(dialog).toHaveTextContent("Nothing new since v0.52.0.");
    expect(within(dialog).queryByRole("button", { name: "Ask your agent" })).toBeNull();
  });
});

describe("What's new among the startup dialogs", () => {
  beforeEach(() => window.localStorage.clear());

  /** A daemon asking for a project's commands to be approved, and the runtime's answers about it. */
  function trustRequest(): Partial<DeckRuntimeState> {
    const deck = createFixtureSnapshot("connected");
    const asking = { ...deck, connection: { ...deck.connection, incarnation: "process-a", trustRequests: [{ id: 3, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch" }] } };
    return {
      snapshot: asking,
      fleet: [asking],
      projectTrustState: vi.fn(async (target: ProjectTrustTarget): Promise<ProjectTrust> => ({ kind: "review", project: target.path, orchestration: target.orchestration, state: "never_approved", roles: [{ name: "coder", command: "claude", start: true, clear: false }], removedRoles: [], digest: "ab12" })),
      approveProjectTrust: vi.fn(async () => { throw new Error("nothing is approved here"); }),
      denyTrustRequest: vi.fn(async () => undefined),
    };
  }

  /** Scenario: the app starts with What's new and the star reminder both due. Only What's new comes up; once the user dismisses it, the star reminder follows. */
  it("comes before the star reminder", async () => {
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due()), whatsNewDismiss: vi.fn(async () => undefined), starPromptLaunch: vi.fn(async () => true), starPromptChoose: vi.fn(async () => undefined) })} initialView={{ kind: "overview" }} />);
    const dialog = await screen.findByTestId("whats-new-dialog");
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, STAR_KEYS_ARM_MS)); });
    expect(screen.queryByTestId("star-prompt-dialog")).toBeNull();
    await dismiss(dialog);
    expect(await screen.findByTestId("star-prompt-dialog")).toBeVisible();
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
  });

  /** Scenario: a daemon is asking for an approval when the app starts, and its review and the due What's new list are answered at the same moment. Only the list opens; once the user dismisses it, the review follows. */
  it("opens one dialog when the list and a trust review arrive together", async () => {
    const launch = heldCall<WhatsNewLaunch>();
    const review = heldCall<ProjectTrust>();
    const asking = trustRequest();
    render(<DeckShell runtime={askRuntime({ ...asking, projectTrustState: review.call, whatsNewLaunch: launch.call })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(review.call).toHaveBeenCalledOnce());
    const answer = await asking.projectTrustState!({ deckId: FIXTURE_DAEMON_ID, path: "/srv/demo", orchestration: "team" });
    await act(async () => { launch.answer(due()); review.answer(answer); });
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    await dismiss(screen.getByTestId("whats-new-dialog"));
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
  });

  /** Scenario: the star reminder, then the Antigravity notice, then a review a daemon asks for, waits behind the What's new list on screen when the user clicks Ask your agent, and the crate's answer about the form takes a moment to arrive. The waiting prompt comes up neither in that moment nor with the form; the form is the one dialog on screen. Once the user cancels the form, the prompt comes up. */
  it("keeps a waiting prompt back from the click on Ask until its form closes", async () => {
    const prompts: { name: string; extra: Partial<DeckRuntimeState> & Record<string, unknown>; arrives?: Partial<DeckRuntimeState>; raise?: () => void; find: () => HTMLElement | null }[] = [
      { name: "star", extra: { starPromptLaunch: vi.fn(async () => true), starPromptChoose: vi.fn(async () => undefined) }, find: () => screen.queryByTestId("star-prompt-dialog") },
      { name: "antigravity", extra: { antigravityNoticeStart: vi.fn(async () => ({ show: true })), antigravityNoticeChoose: vi.fn(async () => undefined) }, raise: () => announceNewAgentStart("agy"), find: () => screen.queryByTestId("antigravity-notice-dialog") },
      { name: "trust", extra: {}, arrives: trustRequest(), find: () => screen.queryByTestId("project-trust-dialog") },
    ];
    for (const { name, extra, arrives, raise, find } of prompts) {
      const ask = heldCall<WhatsNewAsk>();
      const current = askRuntime({ ...extra, whatsNewAsk: ask.call });
      const { rerender, unmount } = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
      const list = await screen.findByTestId("whats-new-dialog");
      if (arrives) rerender(<DeckShell runtime={{ ...current, ...arrives }} initialView={{ kind: "overview" }} />);
      if (raise) await act(async () => { raise(); await Promise.resolve(); });
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
      expect(find(), `${name} behind the list`).toBeNull();
      await clickArmed(within(list).getByRole("button", { name: "Ask your agent" }));
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
      expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
      expect(find(), `${name} before the form`).toBeNull();
      await act(async () => { ask.answer(ASK); });
      const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
      expect(find(), `${name} with the form`).toBeNull();
      fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
      await waitFor(() => expect(find(), `${name} after the form`).not.toBeNull());
      expect(screen.queryByRole("dialog", { name: WHATS_NEW_ASK_TITLE })).toBeNull();
      unmount();
    }
  });

  /** Scenario: the app starts and What's new's launch has not answered yet. The star reminder's launch is not counted until it has, because a star launch counted first makes a first install read as an upgrade; once What's new answers, it is. A What's new launch that fails does not hold the star reminder back. */
  it("counts the star launch only after What's new's launch", async () => {
    let answer!: (launch: WhatsNewLaunch) => void;
    const whatsNewLaunch = vi.fn(() => new Promise<WhatsNewLaunch>((resolve) => { answer = resolve; }));
    const starPromptLaunch = vi.fn(async () => false);
    const { unmount } = render(<DeckShell runtime={runtimeOf({ whatsNewLaunch, starPromptLaunch })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(whatsNewLaunch).toHaveBeenCalled());
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
    expect(starPromptLaunch).not.toHaveBeenCalled();
    await act(async () => { answer(due(null)); });
    await waitFor(() => expect(starPromptLaunch).toHaveBeenCalledOnce());
    unmount();

    const afterFailure = vi.fn(async () => false);
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => { throw new Error("unreadable"); }), starPromptLaunch: afterFailure })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(afterFailure).toHaveBeenCalledOnce());
  });

  /** Scenario: the Antigravity notice is on screen when What's new's launch answers a due list. What's new waits rather than cover it, and comes up once the notice is answered. */
  it("waits behind the Antigravity notice on screen", async () => {
    let answer!: (launch: WhatsNewLaunch) => void;
    const whatsNewLaunch = vi.fn(() => new Promise<WhatsNewLaunch>((resolve) => { answer = resolve; }));
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch, whatsNewDismiss: vi.fn(async () => undefined), antigravityNoticeStart: vi.fn(async () => ({ show: true })), antigravityNoticeChoose: vi.fn(async () => undefined) })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(whatsNewLaunch).toHaveBeenCalled());
    await act(async () => { announceNewAgentStart("agy"); await Promise.resolve(); });
    const notice = await screen.findByTestId("antigravity-notice-dialog");
    await act(async () => { answer(due()); });
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    await keysReady(notice, NOTICE_KEYS_ARM_MS);
    fireEvent.keyDown(notice, { key: "d" });
    expect(await screen.findByTestId("whats-new-dialog")).toBeVisible();
    expect(screen.queryByTestId("antigravity-notice-dialog")).toBeNull();
  });

  /** Scenario: What's new is on screen when a start makes the Antigravity notice due. The notice waits behind it and comes up once What's new is dismissed. */
  it("holds the Antigravity notice back while it is on screen", async () => {
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due()), whatsNewDismiss: vi.fn(async () => undefined), antigravityNoticeStart: vi.fn(async () => ({ show: true })), antigravityNoticeChoose: vi.fn(async () => undefined) })} initialView={{ kind: "overview" }} />);
    const dialog = await screen.findByTestId("whats-new-dialog");
    await act(async () => { announceNewAgentStart("agy"); await Promise.resolve(); });
    expect(screen.queryByTestId("antigravity-notice-dialog")).toBeNull();
    await dismiss(dialog);
    expect(await screen.findByTestId("antigravity-notice-dialog")).toBeVisible();
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
  });

  /** Scenario: the daemon's default agent is Antigravity, and the user asks about What's new and creates the agent. The start counts as an Antigravity start for the experimental notice, as any New agent start does (and as the TUI's does), and the notice comes up once the agent is started. */
  it("counts an Antigravity Ask for the Antigravity notice", async () => {
    const antigravityNoticeStart = vi.fn(async (command: string | undefined) => ({ show: command === "agy" }));
    const current = askRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ kind: "deck", defaultCommand: "agy", askCommand: "agy", agents: [], authoringKinds: [] })), antigravityNoticeStart, antigravityNoticeChoose: vi.fn(async () => undefined) });
    render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("whats-new-dialog")).getByRole("button", { name: "Ask your agent" }));
    const form = await screen.findByRole("dialog", { name: WHATS_NEW_ASK_TITLE });
    await waitFor(() => expect(within(form).getByTestId("new-agent-command")).toHaveValue("agy"));
    await waitFor(() => expect(within(form).getByTestId("new-agent-start")).toBeEnabled());
    fireEvent.click(within(form).getByTestId("new-agent-start"));
    await waitFor(() => expect(antigravityNoticeStart).toHaveBeenCalledExactlyOnceWith("agy"));
  });

  /** Scenario: the app starts after an upgrade while its daemon is disconnected, and again while the previous release's daemon is still running (the build-mismatch banner, which stays up for the session after Connect anyway). What's new needs no daemon, so it comes up over the banner either way; the star reminder, also due, still waits behind it. */
  it("shows while a connection or build-mismatch banner is up", async () => {
    const connected = runtimeOf({});
    for (const connection of [
      { ...connected.snapshot.connection, status: "disconnected" as const },
      { ...connected.snapshot.connection, status: "connected" as const, buildStampMismatchOnly: true },
    ]) {
      const base = runtimeOf({ whatsNewLaunch: vi.fn(async () => due()), whatsNewDismiss: vi.fn(async () => undefined), starPromptLaunch: vi.fn(async () => true), starPromptChoose: vi.fn(async () => undefined) });
      const banner = { ...base, snapshot: { ...base.snapshot, connection } };
      const { unmount } = render(<DeckShell runtime={banner} initialView={{ kind: "overview" }} />);
      expect(await screen.findByTestId("whats-new-dialog")).toBeVisible();
      expect(screen.queryByTestId("star-prompt-dialog")).toBeNull();
      unmount();
    }
  });
});

describe("What's new in Settings", () => {
  beforeEach(() => window.localStorage.clear());

  /** Open Settings from the rail, choose the What's new section, and press Show what's new. */
  async function reopenFromSettings(): Promise<void> {
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(await screen.findByTestId("settings-section-whats-new"));
    fireEvent.click(within(await screen.findByTestId("settings-panel-whats-new")).getByRole("button", { name: "Show what's new" }), { detail: 1 });
  }

  /** Scenario: the user dismisses What's new at startup, then opens Settings → What's new and presses Show what's new. The list, which the runtime reads without the launch, comes up again even though it was dismissed, and Dismiss closes it and reports the dismissal again, as closing any What's new list does in both clients. */
  it("reopens the list after it was dismissed, and closing it dismisses", async () => {
    const whatsNewNotes = vi.fn(async () => structuredClone(NOTES));
    const whatsNewDismiss = vi.fn(async () => undefined);
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due()), whatsNewDismiss, whatsNewNotes })} initialView={{ kind: "overview" }} />);
    await dismiss(await screen.findByTestId("whats-new-dialog"));
    await waitFor(() => expect(screen.queryByTestId("whats-new-dialog")).toBeNull());
    await reopenFromSettings();
    const dialog = await screen.findByTestId("whats-new-dialog");
    expect(whatsNewNotes).toHaveBeenCalledOnce();
    expect(dialog).toHaveTextContent(CLASSIC.text);
    expect(within(dialog).getAllByTestId("whats-new-release")).toHaveLength(2);
    expect(whatsNewDismiss).toHaveBeenCalledOnce();
    await dismiss(dialog);
    await waitFor(() => expect(screen.queryByTestId("whats-new-dialog")).toBeNull());
    expect(whatsNewDismiss).toHaveBeenCalledTimes(2);
  });

  /** Scenario: the user opens Settings → What's new. Its hint says when the list shows by itself and that one Ask your agent, in the list, starts one agent for all of it; it no longer says each item can. */
  it("says what Show what's new's list offers", async () => {
    render(<DeckShell runtime={askRuntime({ whatsNewLaunch: vi.fn(async () => due(null)) })} initialView={{ kind: "overview" }} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(await screen.findByTestId("settings-section-whats-new"));
    const panel = await screen.findByTestId("settings-panel-whats-new");
    expect(panel).toHaveTextContent("The list shows by itself after each upgrade, until you dismiss it. The list's Ask your agent button starts one agent that explains everything in it.");
    expect(panel).not.toHaveTextContent(/each item/i);
  });

  /** The list Settings reads in the test that races it with the startup check: only v0.53.0, so it can be told apart from the startup list, which also lists v0.52.0's removal. */
  const REOPENED: WhatsNewNotes = { running: "0.53.0", since: "0.52.0", range: "since", empty: "Nothing new since v0.52.0.", releases: [{ version: "0.53.0", entries: [SCHEDULES, CLASSIC, GROUPS] }] };

  /** Scenario: the user presses Show what's new before the startup check has answered, and the startup check answers a due list after the reopened list is on screen (and, in a second run, while the reopened list is still loading). One What's new dialog is on screen throughout, showing the list Settings asked for; dismissing it leaves none, and the startup list does not come up after it. */
  it("shows one dialog when the startup list arrives after a reopen", async () => {
    for (const startupFirst of [false, true]) {
      const launch = heldCall<WhatsNewLaunch>();
      const notes = heldCall<WhatsNewNotes>();
      const whatsNewDismiss = vi.fn(async () => undefined);
      const { unmount } = render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: launch.call, whatsNewNotes: notes.call, whatsNewDismiss })} initialView={{ kind: "overview" }} />);
      await waitFor(() => expect(launch.call).toHaveBeenCalled());
      await reopenFromSettings();
      await waitFor(() => expect(notes.call).toHaveBeenCalledOnce());
      if (startupFirst) {
        await act(async () => { launch.answer(due()); });
        expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0);
        await act(async () => { notes.answer(structuredClone(REOPENED)); });
      } else {
        await act(async () => { notes.answer(structuredClone(REOPENED)); });
        await screen.findByTestId("whats-new-dialog");
        await act(async () => { launch.answer(due()); });
      }
      const dialogs = screen.getAllByTestId("whats-new-dialog");
      expect(dialogs).toHaveLength(1);
      expect(dialogs[0]).toHaveTextContent(SCHEDULES.text);
      expect(dialogs[0]).not.toHaveTextContent(FILTERS.text);
      await dismiss(dialogs[0]);
      await waitFor(() => expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0));
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
      expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0);
      expect(whatsNewDismiss).toHaveBeenCalledOnce();
      unmount();
    }
  });

  /** Scenario: the user presses Show what's new and dismisses the list before the startup check has answered. The startup check then answers a due list, and no What's new dialog comes up: the user has already dismissed everything it lists. The other startup prompts, which wait for that answer, still go on. */
  it("does not reopen a dismissed list when the startup check answers late", async () => {
    const launch = heldCall<WhatsNewLaunch>();
    const whatsNewDismiss = vi.fn(async () => undefined);
    const starPromptLaunch = vi.fn(async () => false);
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: launch.call, whatsNewNotes: vi.fn(async () => structuredClone(NOTES)), whatsNewDismiss, starPromptLaunch })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(launch.call).toHaveBeenCalled());
    await reopenFromSettings();
    await dismiss(await screen.findByTestId("whats-new-dialog"));
    await waitFor(() => expect(screen.queryByTestId("whats-new-dialog")).toBeNull());
    expect(starPromptLaunch).not.toHaveBeenCalled();
    await act(async () => { launch.answer(due()); });
    await waitFor(() => expect(starPromptLaunch).toHaveBeenCalledOnce());
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    expect(whatsNewDismiss).toHaveBeenCalledOnce();
  });

  /** Scenario: the startup list is due while Settings is open, so it waits; the user presses Show what's new there and the list, which the crate answers with the one still due, takes a moment to load. The startup list does not come up in that moment, and once the asked-for list loads, it is the one dialog on screen, with every release that is due, the older one's removal included; dismissing it leaves none. */
  it("shows one dialog when the user reopens while the startup list is due", async () => {
    const launch = heldCall<WhatsNewLaunch>();
    const notes = heldCall<WhatsNewNotes>();
    const whatsNewDismiss = vi.fn(async () => undefined);
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: launch.call, whatsNewNotes: notes.call, whatsNewDismiss })} initialView={{ kind: "overview" }} />);
    await waitFor(() => expect(launch.call).toHaveBeenCalled());
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(await screen.findByTestId("settings-section-whats-new"));
    const panel = await screen.findByTestId("settings-panel-whats-new");
    await act(async () => { launch.answer(due()); });
    expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0);
    fireEvent.click(within(panel).getByRole("button", { name: "Show what's new" }), { detail: 1 });
    await waitFor(() => expect(notes.call).toHaveBeenCalledOnce());
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
    expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0);
    await act(async () => { notes.answer(structuredClone(NOTES)); });
    const dialogs = await screen.findAllByTestId("whats-new-dialog");
    expect(dialogs).toHaveLength(1);
    expect(within(dialogs[0]).getAllByTestId("whats-new-release")).toHaveLength(2);
    expect(dialogs[0]).toHaveTextContent(FILTERS.text);
    await dismiss(dialogs[0]);
    await waitFor(() => expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
    expect(screen.queryAllByTestId("whats-new-dialog")).toHaveLength(0);
  });

  /** Scenario: nothing was due at startup; the user presses Show what's new, and while the list is loading a start makes the Antigravity notice due. The notice waits rather than come up under the list about to open; the list comes up, and the notice follows once it is dismissed. */
  it("holds the other startup prompts while a reopened list is loading or open", async () => {
    const notes = heldCall<WhatsNewNotes>();
    render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due(null)), whatsNewNotes: notes.call, whatsNewDismiss: vi.fn(async () => undefined), antigravityNoticeStart: vi.fn(async () => ({ show: true })), antigravityNoticeChoose: vi.fn(async () => undefined) })} initialView={{ kind: "overview" }} />);
    await reopenFromSettings();
    await waitFor(() => expect(notes.call).toHaveBeenCalledOnce());
    await act(async () => { announceNewAgentStart("agy"); await new Promise((resolve) => setTimeout(resolve, 20)); });
    expect(screen.queryByTestId("antigravity-notice-dialog")).toBeNull();
    await act(async () => { notes.answer(structuredClone(REOPENED)); });
    const dialog = await screen.findByTestId("whats-new-dialog");
    expect(screen.queryByTestId("antigravity-notice-dialog")).toBeNull();
    await dismiss(dialog);
    expect(await screen.findByTestId("antigravity-notice-dialog")).toBeVisible();
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
  });

  /** Scenario: nothing was due at startup (no dialog), and the user reopens What's new from Settings on a build whose list is empty or that does not know its version. The dialog opens and says there is nothing new. */
  it("says nothing is new when there is nothing to list", async () => {
    for (const notes of [{ running: "0.53.0", since: null, range: "running", empty: "Nothing new in v0.53.0.", releases: [] } satisfies WhatsNewNotes, null]) {
      const { unmount } = render(<DeckShell runtime={runtimeOf({ whatsNewLaunch: vi.fn(async () => due(null)), whatsNewNotes: vi.fn(async () => notes) })} initialView={{ kind: "overview" }} />);
      await reopenFromSettings();
      expect(await screen.findByTestId("whats-new-dialog")).toHaveTextContent(notes ? "Nothing new in v0.53.0." : "Nothing new");
      unmount();
    }
  });
});
