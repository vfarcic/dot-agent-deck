import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useMemo, useState } from "react";
import { flushSync } from "react-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { approvedProjectTrust } from "./test/projectTrust";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto } from "./lib/bridge";
import type { UpgradeEvent, UpgradeOutcome } from "./lib/upgrade";
import type { AgentSession, DeckRuntimeState, SendResult } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId, label, inputState, readOnly = false }: {
    agentId: string;
    label: string;
    inputState?: SendResult;
    readOnly?: boolean;
  }) => (
    <div
      data-testid={`terminal-${agentId}`}
      data-input-state={inputState}
      role="group"
      aria-label={`${label} terminal`}
      aria-disabled={readOnly}
    >
      <textarea className="xterm-helper-textarea" aria-label={`${label} terminal input`} disabled={readOnly} />
    </div>
  ),
}));

import { DeckShell } from "./App";
import { SETTINGS_SECTIONS } from "./lib/settingsRegistry";
import { fixtureSubstrateApi } from "./lib/substrate";
import { fixtureClusterSetupApi } from "./lib/clusterSetup";

/**
 * A settings store with the shape the real bridges have: `getSettings` answers
 * with the document AND where it lives, `saveSettings` echoes what it wrote.
 * Backed by a plain object so a remount reads back what an earlier render
 * saved, which is what makes the persistence assertions mean anything.
 */
function settingsStore(initial?: Partial<DesktopSettingsDto>, path?: string, problem?: string) {
  let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS, ...initial };
  return {
    get current() { return document; },
    // `problem` is why the document could not be read (issue #1072); absent for
    // every store but the one test that is about it.
    getSettings: vi.fn(async () => ({ settings: structuredClone(document), path, problem })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => {
      document = structuredClone(next);
      return structuredClone(document);
    }),
  };
}

function runtime(overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const base = createFixtureSnapshot("connected");
  const settings = settingsStore();
  return {
    mode: "fixture",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
    snapshot: base,
    terminalData: {},
    clearError: vi.fn(),
    ...approvedProjectTrust(),
    runAction: vi.fn(async () => ({ ok: true }) as import("./types").DeckActionResult),
    // PRD #1487 M5: Upgrade and Replace daemon. A daemon that restarts with
    // nothing running unless a test says otherwise.
    upgradeDaemon: vi.fn(async () => ({ outcome: "restarted", fromVersion: "0.44.0", toVersion: "0.45.0", stopped: { agents: [], roles: [] } }) as UpgradeOutcome),
    decideUpgrade: vi.fn(async () => undefined),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    // PRD #741 M10: no deck is reachable from a test runtime, and the state that
    // says so is the same one the browser preview reports.
    testEndpoint: vi.fn(async (_settings, selection: string) => ({
      endpointId: selection,
      deck: selection,
      state: "ssh_unavailable" as const,
      ok: false,
      message: "No daemon is reachable from this test runtime.",
      disclosureKnown: false,
      forwards: [],
      knownHosts: [],
      clientProtocolVersion: 0,
      clientBuildVersion: "test",
    })),
    // PRD #802 M4: no OS keychain is reachable from a test runtime, and the
    // state that says so is the same one the browser preview reports.
    getSettings: settings.getSettings,
    saveSettings: settings.saveSettings,
    ...overrides,
    /*
      PRD #742 M4: the fleet, derived from whatever `snapshot` this test asked
      for unless the test states one of its own. Derived rather than required
      so a single-deck case stays one line — and derived from `overrides` so
      `fleet[0]` and `snapshot` cannot silently describe two different decks,
      which is the invariant `DeckRuntimeState` documents.
    */
    fleet: overrides.fleet ?? [overrides.snapshot ?? base],
  };
}

/**
 * PRD #819 Greptile P2(c): a live, connected snapshot carrying exactly the
 * agents a test names, so the daemon's enumeration SEEDS — each pane's `cwd` and
 * each orchestration tab's own `cwd` — are what the test moves. The `"empty"`
 * fixture is the connected-with-no-agents one, so the agent list below is the
 * whole fleet rather than an addition to a fixture's.
 */
function liveSnapshot(agents: AgentSession[]) {
  return { ...createFixtureSnapshot("empty"), agents };
}

/**
 * One pane in `cwd`, built off a real fixture agent so every field the daemon
 * renders is populated and only the seed differs.
 */
function agentIn(id: string, cwd: string): AgentSession {
  const template = createFixtureSnapshot("connected").agents[0];
  return { ...template, id, paneId: `pane-${id}`, cwd, tab: { kind: "dashboard" } };
}

/**
 * Issue #2894 (Qodo's finding on PR #2907) — press `Escape` on `target` with
 * the browser's ordering: a key the user types runs a microtask checkpoint
 * after each listener, so whatever React's own handlers changed is committed
 * BEFORE the listeners bound at `window` run. `fireEvent` runs inside `act`,
 * which commits only after every listener, and so hides that ordering. The
 * listener on `document` stands in for the checkpoint: it runs after React's
 * root listener and before `window`'s, and commits what React has pending.
 */
function pressEscapeAsBrowserDoes(target: Element) {
  const commit = () => flushSync(() => undefined);
  document.addEventListener("keydown", commit);
  try {
    fireEvent.keyDown(target, { key: "Escape" });
  } finally {
    document.removeEventListener("keydown", commit);
  }
}

/** The view that opens `agent`'s pane over the overview, as its row's Open does. */
function paneOf(agent: Pick<AgentSession, "daemonId" | "id">) {
  return { kind: "agent" as const, deckId: agent.daemonId, agentId: agent.id, from: "overview" as const };
}

describe("DeckShell", () => {
  describe("starting a disconnected deck (issue #1490)", () => {
    function disconnectedDeck(deckKind: "local" | "remote", kind: "not-running" | "running-not-connected" | "unknown" = "not-running") {
      const snapshot = createFixtureSnapshot("disconnected");
      const host = deckKind === "local" ? "this machine" : "deploy@build-box:2222";
      snapshot.agents = [];
      snapshot.connection = {
        ...snapshot.connection, deckId: deckKind === "local" ? "deck-0000000000001490" : "deck-0000000000001491", deckKind,
        socketPath: deckKind === "local" ? "/tmp/start-daemon-test.sock" : host,
        disconnectedReason: {
          kind, action: kind === "not-running" ? "start-daemon" : "reconnect", host,
          message: kind === "not-running" ? `No daemon is running on ${host}.`
            : kind === "unknown" ? `The app cannot reach ${host}. Check that the host is up and reachable from this machine.`
              : `A daemon is running on ${host}, but the app is not connected to it. Reconnect to try again.`,
        },
      };
      return snapshot;
    }

    /// Scenario: Start a deck from its dashboard card while a different deck is selected.
    /// Cancel sends nothing; confirmation names that deck's host and starts that deck alone.
    it.each(["local", "remote"] as const)("confirms the host and targets the %s overview deck", async (deckKind) => {
      window.history.replaceState({}, "", "/");
      const target = disconnectedDeck(deckKind);
      const selected = createFixtureSnapshot("connected");
      const live = runtime({ mode: "live", snapshot: selected, fleet: [selected, target], desktopFeatures: fixtureDesktopFeatures("") });
      render(<DeckShell runtime={live} />);
      const card = screen.getAllByTestId("daemon-group").find((group) => group.getAttribute("data-daemon-id") === target.connection.deckId)!;
      const start = within(card).getByTestId("start-daemon");
      fireEvent.click(start);
      const dialog = screen.getByRole("alertdialog");
      expect(dialog).toHaveTextContent(target.connection.disconnectedReason!.host);
      expect(dialog).not.toHaveTextContent("local daemon");
      expect(live.runAction).not.toHaveBeenCalled();
      fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(live.runAction).not.toHaveBeenCalled();
      fireEvent.click(start);
      fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Start daemon" }));
      await waitFor(() => expect(live.runAction).toHaveBeenCalledExactlyOnceWith({ type: "start_daemon", deckId: target.connection.deckId }));
      expect(live.reconnect).not.toHaveBeenCalled();
    });

    /// Scenario: A failed start from a local or remote dashboard card displays the runtime's user-facing rejection sentence.
    it.each(["local", "remote"] as const)("shows a rejected start on the %s overview deck", async (deckKind) => {
      window.history.replaceState({}, "", "/");
      const snapshot = disconnectedDeck(deckKind);
      const sentence = `The daemon was started on ${snapshot.connection.disconnectedReason!.host} but did not answer at /tmp/deck.sock within 25s. Check that this deck's daemon socket setting is where the daemon listens.`;
      const live = runtime({ mode: "live", snapshot, desktopFeatures: fixtureDesktopFeatures(""), runAction: vi.fn(async () => { throw new Error(sentence); }) });
      render(<DeckShell runtime={live} />);
      fireEvent.click(screen.getByTestId("start-daemon"));
      fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Start daemon" }));
      expect(await screen.findByText(sentence)).toBeVisible();
      expect(live.runAction).toHaveBeenCalledExactlyOnceWith({ type: "start_daemon", deckId: snapshot.connection.deckId });
    });

    /// Scenario: A failed start on the dashboard card shows its sentence with the technical detail behind a disclosure (PR #1623 review).
    it("shows a failed start's technical detail on the overview deck", async () => {
      window.history.replaceState({}, "", "/");
      const { StartDaemonError } = await import("./lib/actionError");
      const snapshot = disconnectedDeck("local");
      const live = runtime({ mode: "live", snapshot, desktopFeatures: fixtureDesktopFeatures(""), runAction: vi.fn(async () => { throw new StartDaemonError("Could not start the daemon on this machine.", "start-failed", "spawn: No such file or directory"); }) });
      render(<DeckShell runtime={live} />);
      fireEvent.click(screen.getByTestId("start-daemon"));
      fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Start daemon" }));
      const error = await screen.findByTestId("overview-start-error");
      expect(error).toHaveTextContent("Could not start the daemon on this machine.");
      expect(within(error).getByTestId("connection-detail")).toHaveTextContent("spawn: No such file or directory");
    });

  });

  beforeEach(() => {
    window.localStorage.clear();
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })));
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    // The appearance override lives on the document root, which persists
    // across renders in one jsdom, so a test that sets it would otherwise
    // theme every test after it.
    document.documentElement.removeAttribute("data-theme");
  });

  /**
   * Scenario: open the pane of a running agent whose daemon-reported write
   * lease is live. Its terminal remains enabled, carries the applied state, and shows no
   * input-unavailable notice.
   */
  it("keeps a terminal input enabled when delivery is applied", () => {
    const agent: AgentSession = { ...agentIn("input-applied", "/tmp/project"), status: "running", writeLease: "write" };
    render(<DeckShell runtime={runtime({ mode: "live", snapshot: liveSnapshot([agent]) })} initialView={paneOf(agent)} />);

    const terminal = screen.getByTestId("terminal-input-applied");
    expect(terminal).toHaveAttribute("data-input-state", "applied");
    expect(terminal).toHaveAttribute("aria-disabled", "false");
    expect(within(terminal).getByRole("textbox", { name: "Plan / architecture terminal input" })).toBeEnabled();
    expect(screen.queryByTestId("terminal-input-status-input-applied")).toBeNull();
  });

  /**
   * Scenario: open the pane of a running agent that the daemon classifies as
   * history-only or without a live target. Their terminal input is disabled and a named status
   * region explains the exact non-delivery instead of accepting keystrokes.
   */
  it.each([
    ["history-only", "read", "Terminal input unavailable: this agent has no live terminal, only its history"],
    ["no-live-target", "none", "Terminal input unavailable: this agent has no live terminal"],
  ] satisfies [SendResult, AgentSession["writeLease"], string][])(
    "marks and disables terminal input for %s",
    (inputState, writeLease, notice) => {
      const id = `input-${inputState}`;
      const agent: AgentSession = { ...agentIn(id, "/tmp/project"), status: "running", writeLease };
      render(<DeckShell runtime={runtime({ mode: "live", snapshot: liveSnapshot([agent]) })} initialView={paneOf(agent)} />);

      const terminal = screen.getByTestId(`terminal-${id}`);
      expect.soft(terminal).toHaveAttribute("data-input-state", inputState);
      expect.soft(terminal).toHaveAttribute("aria-disabled", "true");
      expect.soft(within(terminal).getByRole("textbox", { name: "Plan / architecture terminal input" })).toBeDisabled();
      const status = screen.queryByTestId(`terminal-input-status-${id}`);
      expect(status, `missing terminal-input-status-${id}`).not.toBeNull();
      expect(status!).toHaveAttribute("role", "status");
      expect(status!).toHaveTextContent(notice);
    },
  );

  /**
   * Scenario (PRD #1223 audit V7): a launch failed with roles its rollback
   * could not confirm stopped, and the dialog that would have shown them is
   * gone — the runtime is the only holder left. The toast must show those
   * roles as their own alert rather than only the sentence that names them
   * last, and must render both through the sanitised presenters: a role name
   * reaches the sentence too, so a bidi override in one could otherwise
   * reorder what the user reads.
   */
  /** Scenario: Shows the runtime's unconfirmed roles on the toast, with the sentence sanitised. */
  it("shows the runtime's unconfirmed roles on the toast, with the sentence sanitised", () => {
    const hostile = "plan\u202Ener";
    render(<DeckShell runtime={runtime({
      error: `failed to start orchestration role ${hostile}: refused; cleanup could not confirm stop for 1 of 1 already-started role(s)`,
      cleanupWarnings: [{ id: 1, stops: [hostile] }],
    })} />);

    const toast = screen.getByTestId("toast");
    const warning = screen.getByTestId("toast-cleanup-warning");
    expect(warning).toHaveTextContent("1 role may still be running on this daemon");
    expect(warning).toHaveTextContent("planner");
    expect(warning.textContent).not.toContain("\u202E");
    expect(toast).toHaveTextContent("failed to start orchestration role");
    expect(toast.textContent).not.toContain("\u202E");
  });

  /**
   * Scenario (issue #1234 review): warnings pile up oldest first, with the
   * message last, in a stack that scrolls once it is taller than its cap. A
   * newly queued warning must not land below the visible part of it, so the
   * stack is scrolled to its bottom when one arrives.
   */
  it("scrolls the message stack to the newest cleanup warning", () => {
    const view = render(<DeckShell runtime={runtime({ cleanupWarnings: [{ id: 1, stops: ["planner"] }] })} />);
    const stack = view.container.querySelector(".toast-stack") as HTMLDivElement;
    let scrolledTo = 0;
    Object.defineProperty(stack, "scrollHeight", { configurable: true, get: () => 900 });
    Object.defineProperty(stack, "scrollTop", { configurable: true, get: () => scrolledTo, set: (value: number) => { scrolledTo = value; } });

    view.rerender(<DeckShell runtime={runtime({ cleanupWarnings: [{ id: 1, stops: ["planner"] }, { id: 2, stops: ["coder"] }] })} />);

    expect(scrolledTo).toBe(900);
  });

  // ── The settings surface (PRD #803 M3) and the appearance override (#743 M4)

  it("opens settings from the rail button, and closes three ways", async () => {
    const { unmount } = render(<DeckShell runtime={runtime()} />);

    expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();
    expect(screen.getByTestId("open-settings")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("dialog", { name: "Settings" })).toHaveAttribute("aria-modal", "true");

    // Escape, through the single handler that closes every overlay.
    fireEvent.keyDown(document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());

    // The backdrop, but not the sheet itself — a mousedown inside must not close.
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.mouseDown(screen.getByTestId("settings-panel"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();
    fireEvent.mouseDown(screen.getByTestId("settings-panel").parentElement as HTMLElement);
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());

    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();

    // The close button.
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());
    unmount();
  });

  // Issue #826: the handler used to compute `editing` eagerly, by asserting
  // `event.target` into an `HTMLElement` and calling `matches` on it. A keydown
  // dispatched on `window` has an `EventTarget` that is not an element, so the
  // call threw before Escape was ever reached and nothing closed. Every other
  // keyboard test here targets `document.body`, which is an element, so none of
  // them could see it. This one dispatches on `window` on purpose.
  it("closes an overlay on Escape dispatched at window, whose target is not an element", async () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());
  });

  /// Scenario: two decks are connected and the second one in the fleet is selected; opening Settings → Substrate reads that deck's settings, not the first deck's.
  it("opens the Substrate section on the selected deck, not the fleet's first", async () => {
    const other = createFixtureSnapshot("connected");
    other.connection = { ...other.connection, deckId: "deck-00000000000000aa", clusterDeck: true };
    const selected = createFixtureSnapshot("connected");
    selected.connection = { ...selected.connection, clusterDeck: true };
    const substrate = fixtureSubstrateApi();
    const settings = vi.spyOn(substrate, "settings");
    render(<DeckShell runtime={runtime({ snapshot: selected, fleet: [other, selected], substrate })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    await act(async () => { fireEvent.click(screen.getByTestId("settings-section-substrate")); });

    expect(settings).toHaveBeenCalledWith(selected.connection.deckId);
    expect(settings).not.toHaveBeenCalledWith("deck-00000000000000aa");
  });

  /// Scenario: two connected decks on the Dashboard, one of them in a cluster and waiting for the Substrate owner's step (PRD #2662 M9d). Only the cluster deck's section says why it is not ready, with the owner's command, and its readiness is asked of that deck alone.
  it("desktop/cluster-setup/003: shows a cluster deck's readiness on its section of the Dashboard", async () => {
    const cluster = createFixtureSnapshot("connected");
    cluster.connection = { ...cluster.connection, deckId: "cluster:k7m2q4xa", clusterDeck: true };
    const local = createFixtureSnapshot("connected");
    const clusterSetup = fixtureClusterSetupApi({ deckReady: false });
    const asked = vi.spyOn(clusterSetup, "deckReadiness");
    render(<DeckShell runtime={runtime({ snapshot: local, fleet: [local, cluster], clusterSetup })} initialView={{ kind: "overview" }} />);
    const readiness = await screen.findByTestId("cluster-deck-readiness");
    expect(readiness).toHaveTextContent("Waiting for the Substrate owner's step");
    expect(readiness).toHaveTextContent("owner-commands");
    expect(screen.getAllByTestId("cluster-deck-readiness")).toHaveLength(1);
    expect(asked).toHaveBeenCalledWith("cluster:k7m2q4xa");
    expect(asked).not.toHaveBeenCalledWith(local.connection.deckId);
  });

  /**
   * Scenario: open Settings over the dashboard, then open an agent's pane
   * over Settings, and press Escape in the pane with the keyboard out of its
   * terminal (where `Ctrl+D` puts it). Only the pane closes and Settings stays
   * open; a second Escape closes Settings (issue #2894).
   */
  it("closes only the agent pane on one Escape when the pane is open over Settings", async () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();
    fireEvent.click(screen.getByRole("row", { name: "Open Plan / architecture agent" }));
    const pane = screen.getByTestId("agent-pane-overlay");
    expect(pane).toBeVisible();

    // The pane's own keys work once the keyboard is out of the terminal: the
    // real terminal keeps Escape for the agent while the user types in it.
    pressEscapeAsBrowserDoes(pane);
    await waitFor(() => expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument());
    expect(screen.getByTestId("settings-panel")).toBeVisible();

    fireEvent.keyDown(document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());
  });

  /**
   * Scenario: open Settings, then the New agent dialog over it with Ctrl+N,
   * and press Escape in the dialog. Only the dialog closes and Settings stays
   * open; a second Escape closes Settings (issue #2894).
   */
  it("closes only the New agent dialog on one Escape when it is open over Settings", async () => {
    const home = { kind: "listing" as const, path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false };
    render(<DeckShell runtime={runtime({
      listDirectories: vi.fn(async () => structuredClone(home)),
      newAgentOptions: vi.fn(async () => ({ kind: "deck" as const, agents: [], authoringKinds: [], lastCommand: "claude" })),
    })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();
    fireEvent.keyDown(document.body, { key: "n", ctrlKey: true });
    const dialog = await screen.findByTestId("new-agent-dialog");

    pressEscapeAsBrowserDoes(dialog);
    await waitFor(() => expect(screen.queryByTestId("new-agent-dialog")).not.toBeInTheDocument());
    expect(screen.getByTestId("settings-panel")).toBeVisible();

    fireEvent.keyDown(document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());
  });

  it("renders the registry's active section, with the column its two sections earn", () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));

    // The registry drives what is rendered. This asserted the COLLAPSED layout
    // until PRD #744's Zoom row made it two, and it flipped with no change to
    // the sheet — inverted rather than deleted, because what matters here is
    // still that the real registry reaches the real sheet. The column's own two
    // states stay pinned with stub sections in
    // `components/SettingsSheet.test.tsx`, so this does not become their only
    // coverage. It holds seven now: Appearance, Daemons, Zoom, Notifications,
    // GitHub, Substrate (PRD #2662) and What's new.
    expect(SETTINGS_SECTIONS).toHaveLength(7);
    expect(screen.getByTestId("settings-layout")).not.toHaveClass("is-single");
    expect(screen.getByRole("navigation", { name: "Settings sections" })).toBeVisible();

    expect(screen.getByTestId(`settings-panel-${SETTINGS_SECTIONS[0].id}`)).toBeVisible();
    // A `radiogroup` rather than a `group`, because the row's label is a
    // `<span>` named through `aria-labelledby` rather than a `<legend>` (issue
    // #1032, and the test below for why). The accessible name is the property
    // being asserted, and it is unchanged.
    expect(screen.getByRole("radiogroup", { name: "Appearance" })).toBeVisible();

    // One row of chrome, then the setting (PRD #803, and the heading rule in
    // `docs/develop/desktop-gui.md`). The sheet carries exactly one heading —
    // its own title — and the panel carries none: the row's label is already
    // its visible label AND its accessible group name, which is what the
    // assertion above rides on, so a heading over it was the word "Appearance"
    // on screen twice. There are no eyebrows left on the surface either.
    const sheet = screen.getByTestId("settings-panel");
    expect(within(sheet).getAllByRole("heading").map((h) => h.textContent)).toEqual(["Settings"]);
    expect(within(screen.getByTestId(`settings-panel-${SETTINGS_SECTIONS[0].id}`)).queryByRole("heading")).not.toBeInTheDocument();
    expect(sheet.querySelectorAll(".eyebrow, .form-heading")).toHaveLength(0);
  });

  it("labels the Appearance row with a span, never a legend (issue 1032)", () => {
    render(<DeckShell runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));

    // WebKit forces a rendered legend's `float` to `none`, so the floated-legend
    // form this row used to take collapsed the 132px label column on the engine
    // the app actually ships on. jsdom computes no layout, so what this tier can
    // pin is the FORM; `e2e/settings-rows.spec.ts` measures the geometry in both
    // engines, which is where the defect was visible at all.
    const panel = screen.getByTestId(`settings-panel-${SETTINGS_SECTIONS[0].id}`);
    expect(panel.querySelector("legend")).toBeNull();
    expect(panel.querySelector("fieldset")).toBeNull();
    // And the accessible group name still comes from somewhere — dropping the
    // legend without `aria-labelledby` would leave an unnamed group that reads
    // as nothing to a screen reader.
    expect(screen.getByRole("radiogroup")).toHaveAccessibleName("Appearance");
    expect(panel.querySelector(".settings-row > .settings-row-label")).toHaveTextContent("Appearance");
  });

  it("applies each appearance choice to the document root, and System CLEARS the attribute", async () => {
    const store = settingsStore();
    render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));

    // System is the default, and it must leave no attribute at all — there is
    // no [data-theme="system"] block, so writing one would match neither dark
    // rule and pin the app to light.
    await waitFor(() => expect(screen.getByRole("radio", { name: /System/ })).toBeChecked());
    expect(document.documentElement.hasAttribute("data-theme")).toBe(false);

    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));
    await waitFor(() => expect(document.documentElement.getAttribute("data-theme")).toBe("dark"));

    fireEvent.click(screen.getByRole("radio", { name: /Light/ }));
    await waitFor(() => expect(document.documentElement.getAttribute("data-theme")).toBe("light"));

    // Back to System: the attribute is REMOVED, not set to "system".
    fireEvent.click(screen.getByRole("radio", { name: /System/ }));
    await waitFor(() => expect(document.documentElement.hasAttribute("data-theme")).toBe(false));
    expect(store.current.appearance.mode).toBe("system");
  });

  it("round-trips the appearance choice through the bridge and restores it on a remount", async () => {
    const store = settingsStore();
    const first = render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));
    await waitFor(() => expect(store.saveSettings).toHaveBeenCalled());

    // The whole document crosses the bridge, so a save can never drop a section
    // this build's UI has not loaded. `zoom` riding along untouched here IS
    // that guarantee — the Appearance panel knows nothing about PRD #744's
    // section and still cannot lose it. The second argument is the document
    // the edit was made against, so the Rust side writes only the edit (#828).
    expect(store.saveSettings).toHaveBeenCalledWith(
      { version: 1, appearance: { mode: "dark" }, zoom: { level: 1 } },
      { version: 1, appearance: { mode: "system" }, zoom: { level: 1 } },
    );
    expect(store.current.appearance.mode).toBe("dark");

    first.unmount();
    document.documentElement.removeAttribute("data-theme");

    // A fresh mount reads the stored choice and applies it without the sheet
    // ever being opened — the "applied on load, not only on change" property.
    render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
    await waitFor(() => expect(document.documentElement.getAttribute("data-theme")).toBe("dark"));
    fireEvent.click(screen.getByTestId("open-settings"));
    await waitFor(() => expect(screen.getByRole("radio", { name: /Dark/ })).toBeChecked());
  });

  // ── The theme on the FIRST painted frame (issue #845)

  /**
   * The stored choice reaches the document root before this bundle runs:
   * `appearance::pre_paint_script` (`desktop/src-tauri/src/appearance.rs`) is
   * injected as a Tauri initialization script, which the webview runs after the
   * global object exists but before it parses the document — so the first
   * painted frame already carries the choice. These assert the frontend half of
   * that: mounting must not undo the write before it has read a document that
   * could replace it.
   *
   * Deliberately SYNCHRONOUS after `render`. The stored value does land a
   * microtask later, so a `waitFor` here would assert the flip rather than its
   * absence — which is the whole complaint.
   *
   * What jsdom cannot assert is the paint itself (#836) or that the injected
   * script ran (#823 — no driver-level tier exists). The ordering seam on the
   * Rust side is asserted in that module's own tests.
   */
  it("leaves a pre-painted theme in place while the stored document is still unread", () => {
    document.documentElement.setAttribute("data-theme", "dark");
    const store = settingsStore({ appearance: { mode: "dark" } });

    render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    // Before the fix this was `null`: the appearance effect applied the unread
    // placeholder — mode "system" — and applying System is a `removeAttribute`,
    // which on a document the injector had already seeded is a clobber.
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
  });

  it("still applies a choice made before the initial read resolves", async () => {
    // The control on the gate, and the reason it is not a bare `loaded` check.
    // Nothing gates the appearance radios on `loaded` (`SettingsSheet` uses it
    // only for the location line), so a user can pick Dark while the read is
    // in flight — and PRD #743 requires that to show with no restart and no
    // round trip. The condition is "somebody chose this mode", not "the disk
    // has answered".
    let answer: (snapshot: { settings: DesktopSettingsDto; path?: string }) => void = () => {};
    const getSettings = vi.fn(() => new Promise<{ settings: DesktopSettingsDto; path?: string }>((resolve) => { answer = resolve; }));

    render(<DeckShell runtime={runtime({ getSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));

    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    // And the document that was on disk all along does not then revert it: the
    // same `edited` guard that keeps the state also keeps the palette.
    await act(async () => { answer({ settings: { ...DEFAULT_DESKTOP_SETTINGS }, path: undefined }); });
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
  });

  it("leaves a pre-painted theme in place when the settings read FAILS", async () => {
    // A failed read is not a choice. The app already applied the stored mode
    // from the same file before this bundle ran, so the palette on the root is
    // better information than the placeholder this mount is holding — and
    // clearing it would let one dropped IPC call throw away a saved Light or
    // Dark. `loaded` cannot tell these apart, because it is true once the read
    // has settled either way; `chosen` is what draws the line.
    document.documentElement.setAttribute("data-theme", "dark");
    const getSettings = vi.fn(async () => { throw new Error("IPC unavailable"); });

    render(<DeckShell runtime={runtime({ getSettings })} />);
    await waitFor(() => expect(getSettings).toHaveBeenCalled());
    // Settled, and still untouched — the effect has had every chance to run.
    await act(async () => { await Promise.resolve(); });
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    // Still usable: a choice made after the failure applies as normal.
    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(screen.getByRole("radio", { name: /Light/ }));
    expect(document.documentElement.getAttribute("data-theme")).toBe("light");
  });

  it("defers the appearance write rather than suppressing it, so a stale root is still cleared", async () => {
    // The gate is about ORDER, not about writing less. A root carrying an
    // attribute the stored document disagrees with must still be cleared —
    // just not before that document has been read.
    document.documentElement.setAttribute("data-theme", "dark");
    const store = settingsStore({ appearance: { mode: "system" } });

    render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    await waitFor(() => expect(document.documentElement.hasAttribute("data-theme")).toBe(false));
  });

  it("names the settings file in live mode and admits there is none in the fixture preview", async () => {
    const live = settingsStore(undefined, "/home/dev/.config/dot-agent-deck/desktop.toml");
    const { unmount } = render(<DeckShell runtime={runtime({ mode: "live", getSettings: live.getSettings, saveSettings: live.saveSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    await waitFor(() => expect(screen.getByTestId("settings-location"))
      .toHaveTextContent("/home/dev/.config/dot-agent-deck/desktop.toml"));
    unmount();

    // The browser preview has no filesystem at all, so it must say so rather
    // than print a plausible-looking path for a file that does not exist.
    const preview = settingsStore();
    render(<DeckShell runtime={runtime({ mode: "fixture", getSettings: preview.getSettings, saveSettings: preview.saveSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    const location = await screen.findByTestId("settings-location");
    expect(location).toHaveTextContent(/local storage/i);
    expect(location.textContent).not.toMatch(/desktop\.toml/);
  });

  it("keeps a failed save visible and applied rather than silently reverting it", async () => {
    const store = settingsStore();
    store.saveSettings.mockRejectedValueOnce(new Error("Permission denied"));
    render(<DeckShell runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    fireEvent.click(screen.getByTestId("open-settings"));
    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Permission denied");
    expect(alert).toHaveTextContent(/will not survive a restart/);
    // Applied anyway: the user asked for it and can see it.
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
    expect(screen.getByRole("radio", { name: /Dark/ })).toBeChecked();
  });

  /**
   * Scenario (issue #1072): the `desktop.toml` on disk cannot be read, so the
   * app came up on defaults. Open Settings and the panel says what is wrong and
   * where in the file, before the user has touched anything — and the footer
   * says the same instead of claiming the settings are stored in that file,
   * which the app is refusing to save to (issue #829).
   *
   * The symptom this replaces is the whole point: the app looked like a fresh
   * install, said nothing anybody would see, and destroyed the document on the
   * next click.
   */
  it("says why the settings look reset when the document on disk cannot be read", async () => {
    const store = settingsStore(
      undefined,
      "/home/dev/.config/dot-agent-deck/desktop.toml",
      "The desktop settings file cannot be read: line 3, column 9 is not valid settings. This session is using default settings, and nothing will be saved over the file until it is fixed or removed.",
    );
    // `live`, because the footer's answer to "where" is the other half of this
    // and the browser preview has no file to name.
    render(<DeckShell runtime={runtime({ mode: "live", getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    fireEvent.click(screen.getByTestId("open-settings"));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("line 3, column 9");
    expect(alert).toHaveTextContent("nothing will be saved over the file");
    // Not a failed save: the user has made no change, and claiming one would
    // send them looking for a click they never made.
    expect(alert).not.toHaveTextContent("saving it failed");
    expect(store.saveSettings).not.toHaveBeenCalled();
    const location = screen.getByTestId("settings-location");
    expect(location).toHaveTextContent("line 3, column 9");
    expect(location).not.toHaveTextContent("Stored in");
    expect(location).not.toHaveTextContent("desktop.toml");
  });

  /**
   * Scenario (issue #829): the app came up with a settings problem, then a
   * save succeeded — which the backend only allows once the document is one it
   * can use. Open Settings, choose Dark, and the footer goes from the problem
   * back to naming the file, because the path is now genuinely the store.
   */
  it("names the settings file again once a save proves the document usable", async () => {
    const store = settingsStore(
      undefined,
      "/home/dev/.config/dot-agent-deck/desktop.toml",
      "The desktop settings file cannot be read: line 3, column 9 is not valid settings. This session is using default settings, and nothing will be saved over the file until it is fixed or removed.",
    );
    render(<DeckShell runtime={runtime({ mode: "live", getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    fireEvent.click(screen.getByTestId("open-settings"));
    await waitFor(() => expect(screen.getByTestId("settings-location")).toHaveTextContent("line 3, column 9"));

    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));
    await waitFor(() => expect(screen.getByTestId("settings-location"))
      .toHaveTextContent("Stored in /home/dev/.config/dot-agent-deck/desktop.toml"));
  });

  /**
   * Scenario: a daemon reports a prompt built to attack the screen — every
   * control and bidi codepoint the render seam strips, then 64 KiB of text,
   * which is the per-prompt ceiling `daemon_client.rs` enforces. The snapshot
   * is mapped by the LIVE path and the agent's pane is opened over the
   * overview, which renders the prompt through `AgentSession.task`. Nothing raw
   * reaches the DOM: no stripped codepoint in any text node or `title`, and no
   * run of prompt text longer than the budget anywhere on the screen.
   *
   * The M8 audit's first finding: the pane was rendering `agent.task` — which
   * M8 had just changed from a hardcoded placeholder into the daemon's
   * free-form prompt — straight into a text node. The overview's own
   * hostile-prompt test covers the dashboard's rows.
   */
  it("puts no raw daemon prompt in the agent pane's DOM, however hostile the prompt", async () => {
    const { mapDesktopSnapshot } = await import("./lib/bridge");
    const { DISPLAY_LIMITS } = await import("./lib/displayText");
    const stripped = [
      "\u001b", "\u0000", "\u0007", "\n", "\r", "\u007f", "\u0085", "\u009b",
      "\u202a", "\u202b", "\u202c", "\u202d", "\u202e",
      "\u2066", "\u2067", "\u2068", "\u2069",
      "\u200e", "\u200f", "\u061c",
    ];
    // 64 KiB, the daemon's own per-prompt ceiling — the whole of which used to
    // become one DOM text node, once per agent, on every refreshed snapshot.
    const hostile = `${stripped.join("")}${"p".repeat(64 * 1024)}`;
    const snapshot = mapDesktopSnapshot({
      connection: { status: "connected", deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
      agents: [{ id: "7", displayName: "Coder", cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status: "working", toolCount: 3, lastUserPrompt: hostile, tab: { kind: "dashboard" } }],
      protocolVersion: 8,
      source: "daemon",
    });

    const { container } = render(<DeckShell runtime={runtime({ mode: "live", snapshot })} initialView={paneOf(snapshot.agents[0])} />);

    const assignment = container.querySelector(".agent-assignment p");
    expect(Array.from(assignment?.textContent ?? "").length).toBe(DISPLAY_LIMITS.prompt + 1);
    // Every rendered surface of the screen, text and hover alike: the `title`
    // half is where a bounded text node has hidden an unbounded copy before.
    const rendered = [container.textContent ?? "", ...Array.from(container.querySelectorAll("[title]")).map((node) => node.getAttribute("title") ?? "")].join(" ~ ");
    for (const codepoint of stripped) expect(rendered).not.toContain(codepoint);
    // A run one longer than the budget can only come from an unclamped copy —
    // the clamp itself can never produce one, wherever on the screen it sits.
    expect(rendered).not.toContain("p".repeat(DISPLAY_LIMITS.prompt + 1));
  });

  /**
   * Scenario: a REMOTE deck answers with a build stamp carrying a
   * right-to-left override, because the two builds differ — which for a
   * remote deck is the ordinary session, not an edge case: a released daemon
   * never matches a branch build. The rail lamp's hover renders
   * `connection.message`, which embeds that stamp; before PRD #741 final audit
   * F5 it rendered it raw. Nothing on the screen, text or hover, carries a
   * stripped codepoint.
   */
  it("puts no raw daemon build stamp on the screen or in the rail lamp", async () => {
    const { mapDesktopSnapshot } = await import("./lib/bridge");
    const stripped = ["\u202e", "\u2066", "\u200f", "\u001b", "\u0000", "\u009b"];
    const hostileStamp = `0.38.0-g5a56361${stripped.join("")}drowssap`;
    const snapshot = mapDesktopSnapshot({
      connection: {
        status: "connected",
        deckId: "deck-000000000000dec1",
        socketPath: "/tmp/deck.sock",
        deckKind: "remote",
        clientProtocolVersion: 8,
        serverProtocolVersion: 8,
        clientBuildVersion: "0.39.0-gabc1234",
        daemonBuildVersion: hostileStamp,
        buildStampMismatchOnly: true,
        error: `deploy@build-box answered; it was built from ${hostileStamp}.`,
      },
      agents: [],
      protocolVersion: 8,
      source: "daemon",
    });

    const { container } = render(<DeckShell runtime={runtime({ mode: "live", snapshot })} />);

    // The lamp carries the message — otherwise this asserts nothing.
    const lamp = container.querySelector(".connection-lamp");
    expect(lamp?.getAttribute("title")).toContain("0.38.0-g5a56361");
    const rendered = [
      container.textContent ?? "",
      ...Array.from(container.querySelectorAll("[title]")).map((node) => node.getAttribute("title") ?? ""),
    ].join(" ~ ");
    for (const codepoint of stripped) expect(rendered).not.toContain(codepoint);
  });

  /**
   * Scenario: the daemon reports no working directory. The agent pane's footer still
   * prints its own legacy stand-in word, exactly as before — the M8 audit's cwd
   * fix moved that substitution off the model and onto this render seam, so
   * that a daemon reporting a directory genuinely NAMED "Unavailable" is no
   * longer indistinguishable from one reporting nothing. Nothing the user sees
   * in the pane changed.
   */
  it("prints the daemon's own stand-in for a working directory the daemon did not report", async () => {
    const { mapDesktopSnapshot } = await import("./lib/bridge");
    const agent = { id: "7", displayName: "Coder", rows: 32, cols: 120, agentType: "claude_code" as const, status: "working" as const, toolCount: 3, tab: { kind: "dashboard" as const } };
    const connection = { status: "connected" as const, deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" };

    const view = { kind: "agent" as const, deckId: connection.deckId, agentId: agent.id, from: "overview" as const };
    const absent = render(<DeckShell runtime={runtime({ mode: "live", snapshot: mapDesktopSnapshot({ connection, agents: [agent], protocolVersion: 8, source: "daemon" }) })} initialView={view} />);
    expect(absent.container.querySelector(".agent-footer span:nth-child(2)")?.textContent).toBe("Unavailable");
    expect(absent.container.querySelector(".agent-footer span:nth-child(2)")).not.toHaveAttribute("title");
    absent.unmount();

    // And the collision case the sentinel used to swallow: a real directory of
    // that name reaches the footer as the reported path it is, hover included.
    const reported = render(<DeckShell runtime={runtime({ mode: "live", snapshot: mapDesktopSnapshot({ connection, agents: [{ ...agent, cwd: "Unavailable" }], protocolVersion: 8, source: "daemon" }) })} initialView={view} />);
    expect(reported.container.querySelector(".agent-footer span:nth-child(2)")).toHaveAttribute("title", "Unavailable");
  });

  /**
   * Issue #1046: a daemon whose `error` is real state, cleared by the same
   * `clearError` the button calls — which is what `useDeckRuntime` gives the
   * app. A fake whose `clearError` were only a spy would let the assertions
   * below pass while the toast stayed on screen for a user, since the toast
   * re-renders from whatever `error` still is.
   */
  function DeckWithClearableError({ message }: { message: string }) {
    const base = useMemo(() => runtime({ mode: "live" }), []);
    const [error, setError] = useState<string | undefined>(message);
    return <DeckShell runtime={{ ...base, error, clearError: () => setError(undefined) }} />;
  }

  /**
   * Scenario: a daemon-side failure fills the toast through `runtime.error`
   * rather than through the daemon's own `notice`, and the user clicks the X. The
   * toast goes. It used to stay: the handler cleared `notice` — which was
   * already undefined — and left the error that was actually on screen, so the
   * button was inoperative for every error-sourced message and the two sources
   * were indistinguishable to whoever clicked.
   */
  it("dismisses a toast that came from the runtime's error, not only one from a notice", async () => {
    const message = "daemon returned error: publish-failed: the project's .dot-agent-deck directory is writable by group or other";
    render(<DeckWithClearableError message={message} />);
    expect(await screen.findByText(message)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(message)).not.toBeInTheDocument());
  });

  /**
   * **PRD #742 M8's F5, carried across the #1046 merge.** Scenario: a failure is
   * dismissed, and a SECOND, distinct failure arrives whose sanitised sentence
   * is identical. It must be shown — the dismissal was aimed at the first one.
   *
   * M8 answered this with an id minted per report, which `App` held instead of
   * the sentence. `clearError` answers it with less: the dismissal empties the
   * error rather than suppressing it, so identity never has to be decided and a
   * later report shows whatever it says. The id machinery was dropped in the
   * merge for exactly that reason; this test is what holds its property.
   *
   * The report has to be a real second `setError`, because that is the
   * distinction under test — a fake holding a constant `error` prop cannot tell
   * two reports of one sentence apart from one report rendered twice, which is
   * the confusion F5 is about.
   */
  function DeckWithReportableError({ message }: { message: string }) {
    const base = useMemo(() => runtime({ mode: "live" }), []);
    const [error, setError] = useState<string | undefined>(message);
    return (
      <>
        <button data-testid="report-again" onClick={() => setError(message)}>report</button>
        <DeckShell runtime={{ ...base, error, clearError: () => setError(undefined) }} />
      </>
    );
  }

  it("shows a second failure whose sentence matches a dismissed one", async () => {
    const same = "The deck stopped answering.";
    render(<DeckWithReportableError message={same} />);
    expect(await screen.findByText(same)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));
    await waitFor(() => expect(screen.queryByText(same)).not.toBeInTheDocument());

    // A different failure that happens to read identically. Suppressed by a
    // dismissal keyed on the text; shown once the dismissal CLEARS instead.
    fireEvent.click(screen.getByTestId("report-again"));

    expect(await screen.findByText(same)).toBeInTheDocument();
  });
});

/**
 * Issue #1636 — the app upgrading the local daemon on its own when it finds it
 * running an older release, as the TUI does at launch: straight away with
 * nothing running on it, asking first with agents running, and once per
 * daemon version while the app runs.
 */
describe("upgrading an older local daemon at launch (issue #1636)", () => {
  const OLDER = { kind: "offered", from: "0.44.0", to: "0.45.0" } as const;
  function olderLocal(runningAgentCount = 0) {
    const snapshot = createFixtureSnapshot("connected");
    snapshot.agents = [];
    snapshot.connection = {
      status: "connected",
      deckId: "deck-local",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "Daemon responding",
      daemonDetected: true,
      runningAgentCount,
      daemonBuildVersion: "0.44.0-gabc1234",
      upgradeOffer: OLDER,
    };
    return snapshot;
  }
  beforeEach(() => window.history.replaceState({}, "", "/"));

  /** Scenario: Launch against an older local daemon with nothing running; the app restarts it onto its own version without being asked and says so. */
  it("restarts an idle older local daemon without asking, and says so", async () => {
    const snapshot = olderLocal();
    const live = runtime({ mode: "live", snapshot, desktopFeatures: fixtureDesktopFeatures("") });
    const view = render(<DeckShell runtime={live} />);

    await waitFor(() => expect(live.upgradeDaemon).toHaveBeenCalledExactlyOnceWith("deck-local", expect.any(Function)));
    expect(screen.queryByTestId("upgrade-start")).not.toBeInTheDocument();
    const outcome = await screen.findByTestId("upgrade-outcome");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Daemon upgraded");
    expect(outcome).toHaveTextContent("The daemon on this machine now runs 0.45.0 (it was 0.44.0).");
    expect(outcome).toHaveTextContent("Nothing was running, so nothing was stopped.");
    fireEvent.click(screen.getByTestId("upgrade-close"));
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();

    // A later snapshot of the same daemon version is not a new reason to restart.
    view.rerender(<DeckShell runtime={{ ...live, snapshot: structuredClone(snapshot), fleet: [structuredClone(snapshot)] }} />);
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
    expect(live.upgradeDaemon).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Launch against an older local daemon with an agent running; the app lists it, Keep current daemon stops nothing, the app does not ask again, and Upgrade on the daemon's section asks on demand. */
  it("asks before stopping agents, keeps the daemon on Keep, and leaves Upgrade for later", async () => {
    const snapshot = olderLocal(1);
    const atStake = { agents: [{ id: "1", label: "coder", paneId: "4", cwd: "/work/app" }], roles: [] };
    let release!: () => void;
    const upgradeDaemon = vi.fn(async (deckId: string, onEvent: (event: UpgradeEvent) => void) => {
      onEvent({ type: "progress", deckId, attemptId: "attempt-1", upgradeId: "upgrade-1", progress: { stage: "restarting" } });
      onEvent({ type: "decision", deckId, attemptId: "attempt-1", upgradeId: "upgrade-1", questionId: 1, atStake, stale: false });
      await new Promise<void>((resolve) => { release = resolve; });
      return { outcome: "installed-not-restarted", fromVersion: "0.44.0", installedVersion: "0.45.0", reason: { kind: "kept-by-user", atStake } } as UpgradeOutcome;
    });
    const live = runtime({ mode: "live", snapshot, upgradeDaemon, desktopFeatures: fixtureDesktopFeatures("") });
    const view = render(<DeckShell runtime={live} />);

    const question = await screen.findByTestId("upgrade-decision");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Restart and stop these?");
    expect(question).toHaveTextContent("Restarting the daemon on this machine stops 1 agent");
    expect(within(question).getByTestId("upgrade-at-stake")).toHaveTextContent("Agent coder (pane 4, in /work/app)");
    expect(within(question).getByTestId("upgrade-restart-now")).toHaveTextContent("Restart now");
    fireEvent.click(within(question).getByTestId("upgrade-keep-current"));
    expect(live.decideUpgrade).toHaveBeenCalledExactlyOnceWith("upgrade-1", 1, "keep-current");
    await act(async () => release());
    const outcome = await screen.findByTestId("upgrade-outcome");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Daemon kept running");
    expect(outcome).toHaveTextContent("The daemon keeps running 0.44.0, as you chose, so these keep running:");
    expect(outcome).toHaveTextContent("Press Upgrade again when they have finished.");
    fireEvent.click(screen.getByTestId("upgrade-close"));

    view.rerender(<DeckShell runtime={{ ...live, snapshot: structuredClone(snapshot), fleet: [structuredClone(snapshot)] }} />);
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
    expect(upgradeDaemon).toHaveBeenCalledTimes(1);

    const upgrade = screen.getByTestId("daemon-upgrade");
    expect(upgrade).toHaveAccessibleName("Upgrade the daemon on this machine");
    fireEvent.click(upgrade);
    expect(screen.getByTestId("upgrade-confirm-body")).toHaveTextContent("The daemon on this machine runs 0.44.0, and this app is 0.45.0.");
    expect(upgradeDaemon).toHaveBeenCalledTimes(1);
  });

  /** Scenario: With another modal open (an agent pane, New agent), the app waits and opens its Upgrade dialog only once that modal has closed, so its buttons are never inert behind it. */
  it("waits for another modal to close before upgrading on its own", async () => {
    const live = runtime({ mode: "live", snapshot: olderLocal(), desktopFeatures: fixtureDesktopFeatures("") });
    const other = document.createElement("div");
    other.setAttribute("aria-modal", "true");
    document.body.appendChild(other);
    try {
      render(<DeckShell runtime={live} />);
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1200)); });
      expect(live.upgradeDaemon).not.toHaveBeenCalled();
      expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
    } finally {
      other.remove();
    }
    await waitFor(() => expect(live.upgradeDaemon).toHaveBeenCalledExactlyOnceWith("deck-local", expect.any(Function)), { timeout: 3000 });
  });

  /** Scenario: The app starts nothing on its own for a local daemon at its own release or newer, for a remote daemon, for a refused local daemon, or in the fixture preview. */
  it("starts nothing on its own unless the connected local daemon is older", () => {
    const cases: [string, Partial<DeckRuntimeState>][] = [];
    for (const upgradeOffer of [{ kind: "current" }, { kind: "daemon-newer", daemon: "0.46.0" }, { kind: "unknown" }] as const) {
      const snapshot = olderLocal();
      snapshot.connection.upgradeOffer = upgradeOffer;
      cases.push([upgradeOffer.kind, { mode: "live", snapshot }]);
    }
    const remote = olderLocal();
    remote.connection = { ...remote.connection, deckId: "deck-remote", socketPath: "dev@build-box", deckKind: "remote" };
    cases.push(["remote", { mode: "live", snapshot: remote }]);
    const refused = olderLocal();
    refused.connection = { ...refused.connection, status: "error", message: "build mismatch" };
    cases.push(["refused", { mode: "live", snapshot: refused }]);
    cases.push(["fixture", { mode: "fixture", snapshot: olderLocal() }]);

    for (const [name, overrides] of cases) {
      const live = runtime({ ...overrides, desktopFeatures: fixtureDesktopFeatures("") });
      const view = render(<DeckShell runtime={live} />);
      expect(live.upgradeDaemon, name).not.toHaveBeenCalled();
      expect(screen.queryByTestId("upgrade-dialog"), name).not.toBeInTheDocument();
      view.unmount();
    }
  });
});

