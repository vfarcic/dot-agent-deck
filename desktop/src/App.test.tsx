import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useCallback, useMemo, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { approvedProjectTrust } from "./test/projectTrust";
import { APPROVE_AND_START, REVIEW_DECK_CHANGED, reviewDeckChangedNotice, TRUST_TITLE, type ProjectTrust, type ProjectTrustTarget } from "./lib/projectTrust";
import { deckName } from "./lib/displayText";
import { createFixtureSnapshot, FIXTURE_DAEMON_ID } from "./data/fixture";
import { agentKey } from "./lib/agentKey";
import { DEFAULT_DESKTOP_SETTINGS, DEFAULT_VOICE_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto } from "./lib/bridge";
import { LaunchCleanupError } from "./lib/actionError";
import type { UpgradeEvent, UpgradeOutcome } from "./lib/upgrade";
import type { AgentSession, DaemonOrchestration, DaemonProject, DaemonResolvedProject, DeckRuntimeState, SendResult } from "./types";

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

import { ControlDeck, DeckShell } from "./App";
import { SETTINGS_SECTIONS } from "./lib/settingsRegistry";
import { fixtureSubstrateApi } from "./lib/substrate";

/**
 * A settings store with the shape the real bridges have: `getSettings` answers
 * with the document AND where it lives, `saveSettings` echoes what it wrote.
 * Backed by a plain object so a remount reads back what an earlier render
 * saved, which is what makes the persistence assertions mean anything.
 */
/** What a reader sees without opening any `<details>`: the element's text with every disclosure removed. */
function textOutsideDisclosures(element: HTMLElement): string {
  const copy = element.cloneNode(true) as HTMLElement;
  copy.querySelectorAll("details").forEach((disclosure) => disclosure.remove());
  return copy.textContent ?? "";
}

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
    // PRD #819 M6: the project surface is daemon-sourced, so the runtime fake
    // answers the way a daemon with nothing live does unless a test says
    // otherwise. That default IS the first-run state.
    listProjects: vi.fn(async () => ({ projects: [] })),
    resolveProject: vi.fn(async () => { throw new Error("unresolved: no such project"); }),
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
    secretStatus: vi.fn(async () => ({ stored: false, problem: "No credential store is reachable from this test runtime." })),
    storeSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
    forgetSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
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
 * PRD #819 M6: a live runtime whose daemon knows one project offering the
 * `dot-agent-deck` orchestration with six roles.
 *
 * Every launch test needs this now, and that IS the milestone: a launch is
 * `(daemon, project, workflow)` in that order, so there is no workflow to
 * launch until a project has been picked and resolved. Before this the working
 * directory came from a `localStorage` list seeded by the desktop's own guess,
 * which is what let a launch validate against one machine and run on another.
 */
/** PRD #1885 review — the fixture's selected deck, and a second deck the selection can move to. */
const DECK_A = createFixtureSnapshot("connected").connection.deckId;
const DECK_B = "deck-00000000000000bb";
const WORKFLOW_ROLES = ["orchestrator", "coder", "reviewer", "auditor", "tester", "release"];

/*
 * PRD #819 audit fix (P2, finding 1): every daemon-supplied identity crosses
 * the Tauri boundary byte for byte with an ESCAPED TWIN beside it — `path` and
 * `displayPath`, `name` and `displayName`. These three builders are the only
 * place the fixtures spell that pairing out, so a test cannot quietly go back
 * to a single field that is both the thing rendered and the thing submitted,
 * which is what let an escaped path be displayed and then launched against.
 *
 * The twins are equal here because these fixtures use ordinary names; the
 * cases where they DIFFER are covered where the split is implemented, in the
 * desktop crate's `dto` tests.
 */
function daemonProject(path: string, name: string): DaemonProject {
  return { path, displayPath: path, displayName: name };
}

function daemonOrchestration(name: string, isDefault: boolean, roles: readonly string[], startRole = "orchestrator"): DaemonOrchestration {
  return {
    name,
    displayName: name,
    default: isDefault,
    roles: roles.map((role) => ({ name: role, displayName: role, start: role === startRole })),
  };
}

function daemonResolvedProject(path: string, name: string, orchestrations: DaemonOrchestration[], configRevision: string): DaemonResolvedProject {
  return { path, displayPath: path, displayName: name, orchestrations, configRevision };
}

function liveWithProject(overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  return runtime({
    mode: "live",
    listProjects: vi.fn(async () => ({ projects: [daemonProject("/home/dev/code/deck", "deck")], primary: "/home/dev/code/deck" })),
    resolveProject: vi.fn(async () => daemonResolvedProject(
      "/home/dev/code/deck",
      "deck",
      [daemonOrchestration("dot-agent-deck", true, WORKFLOW_ROLES)],
      "revision-1",
    )),
    ...overrides,
  });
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

/** Pick the one project the fake daemon offers, and wait for it to resolve. */
async function chooseTheOnlyProject() {
  fireEvent.click(screen.getByTestId("open-projects"));
  // Issue #1798: an agent tile's controls name its orchestration run
  // ("Open deck-orchestrator-1 / orchestrator agent"), so the project is the
  // one `deck` button outside the tiles.
  const project = () => {
    const [only, ...others] = screen.getAllByRole("button", { name: /deck/ }).filter((button) => !button.closest("article"));
    expect(others).toEqual([]);
    return only;
  };
  await waitFor(() => expect(project()).toBeVisible());
  fireEvent.click(project());
  await waitFor(() => expect(screen.getByTestId("selected-project")).toBeVisible());
  fireEvent.click(screen.getByRole("button", { name: "Configure orchestration" }));
}

describe("ControlDeck", () => {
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

    /// Scenario: With experimental features off, start a deck from its dashboard card while a different deck is selected.
    /// Cancel sends nothing; confirmation names that deck's host and starts that deck alone.
    it.each(["local", "remote"] as const)("confirms the host and targets the %s overview deck", async (deckKind) => {
      window.history.replaceState({}, "", "/");
      const target = disconnectedDeck(deckKind);
      const selected = createFixtureSnapshot("connected");
      const live = runtime({ mode: "live", snapshot: selected, fleet: [selected, target], desktopFeatures: fixtureDesktopFeatures("") });
      render(<DeckShell runtime={live} />);
      expect(screen.queryByTestId("open-deck")).not.toBeInTheDocument();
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

    /// Scenario: On the Daemons screen a disconnected deck's banner leads with the reason's sentence and keeps the
    /// connection's own error in its technical details rather than dropping it (PR #1623 review).
    it("keeps the connection error in the Daemons banner's details", () => {
      const snapshot = disconnectedDeck("remote", "running-not-connected");
      snapshot.connection = { ...snapshot.connection, message: "ssh tunnel to deploy@build-box:2222 failed: handshake refused", detail: undefined };
      render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);
      const banner = screen.getByRole("alert");
      expect(within(banner).getByTestId("connection-banner-message")).toHaveTextContent(snapshot.connection.disconnectedReason!.message);
      expect(within(banner).getByTestId("connection-detail")).toHaveTextContent("ssh tunnel to deploy@build-box:2222 failed: handshake refused");
    });

    /// Scenario: The experimental Daemons screen offers one remedy for a local or remote disconnected deck, and its Start confirmation uses that host.
    it.each((["local", "remote"] as const).flatMap((deckKind) =>
      (["not-running", "running-not-connected", "unknown"] as const).map((kind) => ({ deckKind, kind }))))(
      "offers one banner action for $deckKind / $kind", async ({ deckKind, kind }) => {
        const snapshot = disconnectedDeck(deckKind, kind);
        const live = runtime({ mode: "live", snapshot });
        render(<ControlDeck runtime={live} />);
        const banner = screen.getByRole("alert");
        const actions = within(banner).getAllByRole("button");
        expect(actions).toHaveLength(1);
        expect(actions[0]).toHaveAccessibleName(kind === "not-running" ? "Start daemon" : "Reconnect");
        expect(banner).toHaveTextContent(snapshot.connection.disconnectedReason!.message);
        if (kind !== "not-running") {
          expect(within(banner).queryByTestId("start-daemon")).not.toBeInTheDocument();
          // Issue #1994: the banner's Reconnect names its own deck, so the
          // other decks in the fleet are not reconnected with it.
          fireEvent.click(actions[0]);
          expect(live.reconnect).toHaveBeenCalledExactlyOnceWith(snapshot.connection.deckId);
          return;
        }
        fireEvent.click(within(banner).getByTestId("start-daemon"));
        const dialog = screen.getByRole("alertdialog");
        expect(dialog).toHaveTextContent(snapshot.connection.disconnectedReason!.host);
        expect(dialog).not.toHaveTextContent("local daemon");
        fireEvent.click(within(dialog).getByRole("button", { name: "Start daemon" }));
        await waitFor(() => expect(live.runAction).toHaveBeenCalledExactlyOnceWith({ type: "start_daemon", deckId: snapshot.connection.deckId }));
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

  /** Scenario: Renders the deterministic four-agent cockpit with evidence and stable test seams. */
  it("renders the deterministic four-agent cockpit with events and stable test seams", () => {
    render(<ControlDeck runtime={runtime()} />);
    expect(screen.getByText("DEMO DATA")).toBeVisible();
    expect(screen.getByTestId("run-health")).toHaveTextContent("healthy");
    expect(screen.getByTestId("workflow-node-plan")).toBeVisible();
    expect(screen.getByTestId("agent-tile-builder")).toBeVisible();
    expect(screen.getByTestId("terminal-builder")).toBeVisible();
    expect(screen.getByTestId("evidence-drawer")).toBeVisible();
    expect(screen.getByRole("region", { name: "Live delegations" })).toHaveTextContent("DELEGATIONS");
    expect(screen.getByRole("region", { name: "Live delegations" })).toHaveTextContent("delegated → delivered → work-done");
    expect(screen.getByRole("complementary", { name: "Transition events" })).toHaveTextContent("EVENTS");
  });

  /** Scenario (issue #1757): the deck's "active" count includes a Waiting agent, whose work is still under way, alongside a Running one, and leaves out an idle one. */
  it("counts a Waiting agent as active in the deck toolbar", () => {
    const base = createFixtureSnapshot("connected");
    const statuses = ["running", "waiting", "idle", "needs_input"] as const;
    const snapshot = { ...base, agents: base.agents.map((agent, index) => ({ ...agent, status: statuses[index % statuses.length] })) };
    render(<ControlDeck runtime={runtime({ snapshot })} />);
    const tools = within(screen.getByRole("region", { name: "Agent terminals" })).getByText(/agents$/).parentElement!;
    const expected = snapshot.agents.filter((agent) => agent.status === "running" || agent.status === "waiting").length;
    expect(snapshot.agents.some((agent) => agent.status === "waiting")).toBe(true);
    expect(tools).toHaveTextContent(`${expected} active`);
  });

  /**
   * Issue #824. Scenario: an earlier version left a role order under both the
   * orchestration key and the legacy workflow key. Mounting the deck removes
   * both, and the Orchestrations sheet lists the roles in the config's order.
   */
  it("removes the retired role-order keys on startup", async () => {
    window.localStorage.setItem("dot-agent-deck.desktop.workflow-preview.v1.fixture", JSON.stringify({ order: ["release", "coder"] }));
    window.localStorage.setItem("dot-agent-deck.desktop.orchestration-preview.v1.fixture", JSON.stringify({ order: ["release", "coder"] }));
    render(<ControlDeck runtime={runtime()} />);

    await waitFor(() => expect(window.localStorage.getItem("dot-agent-deck.desktop.orchestration-preview.v1.fixture")).toBeNull());
    expect(window.localStorage.getItem("dot-agent-deck.desktop.workflow-preview.v1.fixture")).toBeNull();
  });

  /**
   * Issue #824. Scenario: choose the project and open Orchestrations. Its
   * roles are listed in the order the project's config gives them, with the
   * start role marked, and nothing on the sheet reorders, enables or skips a
   * role.
   */
  it("lists the orchestration's roles in the config's order, with nothing to reorder", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    const editor = await screen.findByTestId("orchestration-editor");
    const rows = Array.from(editor.querySelectorAll(".orchestration-editor-row strong"), (role) => role.firstChild?.textContent?.toLowerCase());
    expect(rows).toEqual(WORKFLOW_ROLES);
    expect(within(editor).queryByRole("button", { name: /^Move / })).toBeNull();
    expect(within(editor).queryByRole("checkbox")).toBeNull();
    expect(screen.getByTestId("orchestration-from-config")).toHaveTextContent("come from the project's .dot-agent-deck.toml");
  });

  /** Scenario: the command palette describes the Projects screen with the canonical project and orchestration names. */
  it("offers projects and orchestrations from the command palette", () => {
    render(<ControlDeck runtime={runtime()} />);
    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    expect(screen.getByRole("button", { name: /Manage projects/ })).toHaveTextContent("Choose projects & orchestrations");
  });

  /**
   * Scenario: two runs of one orchestration each have a Coder, beside a
   * standalone agent. The command palette's Focus entries name each Coder by
   * its run's title and its role (issue #1668) and the standalone agent by its
   * role as before, and the second run's entry selects that run's tile.
   */
  it("names the palette's Focus entries for orchestration agents by run title and role", () => {
    const member = (id: string, run: string, title: string): AgentSession => ({ ...agentIn(id, "/tmp/project"), role: "Coder", displayName: "Coder", tab: { kind: "orchestration", orchestrationId: run, name: "mixed", displayTitle: title, roleName: "coder", roleIndex: 1, isStartRole: false } });
    const standalone = { ...agentIn("solo", "/tmp/project"), role: "Claude code", displayName: "Changelog sweep" };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: liveSnapshot([member("coder-a", "run-a", "prd-1401"), member("coder-b", "run-b", "prd-1500"), standalone]) })} />);
    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    expect(screen.getByRole("button", { name: /Focus prd-1401 Coder/ })).toBeVisible();
    expect(screen.getByRole("button", { name: /Focus Claude code/ })).toBeVisible();
    expect(screen.queryByRole("button", { name: /^Focus Coder/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Focus prd-1500 Coder/ }));
    const [first, second] = screen.getAllByTestId("agent-tile-coder");
    expect(second.className).toContain("is-selected");
    expect(first.className).not.toContain("is-selected");
  });

  /**
   * Scenario: render the daemon and activate Planner's keyboard-reachable open
   * control. The tile navigates with Planner's composite identity and records
   * that closing the resulting agent pane must return to the daemon.
   */
  it("opens a daemon tile as an agent view whose origin is the daemon", () => {
    const onNavigate = vi.fn();
    render(<ControlDeck runtime={runtime()} onNavigate={onNavigate} />);

    const tile = screen.getByTestId("agent-tile-planner");
    const open = within(tile).getByRole("button", { name: "Open Plan / architecture agent" });
    expect(open.tagName).toBe("BUTTON");
    open.focus();
    expect(open).toHaveFocus();

    fireEvent.click(open);
    expect(onNavigate).toHaveBeenCalledOnce();
    expect(onNavigate).toHaveBeenCalledWith({
      kind: "agent",
      deckId: FIXTURE_DAEMON_ID,
      agentId: "planner",
      from: "deck",
    });
  });

  /**
   * Scenario: render the crowded deck, including its coordinator tiles, on the
   * default terminal tab. Each tile must expose just xterm's own input surface;
   * the role-labelled composer, its textarea, and its Send control are absent.
   */
  it("mounts one terminal input per agent and no per-tile message composer", () => {
    const snapshot = createFixtureSnapshot("crowded");
    render(<ControlDeck runtime={runtime({ snapshot })} />);

    const tiles = screen.getAllByTestId(/^agent-tile-/);
    const terminalInputs = tiles.flatMap((tile) => Array.from(tile.querySelectorAll("textarea.xterm-helper-textarea")));
    const secondInputs = tiles.flatMap((tile) => Array.from(tile.querySelectorAll("textarea:not(.xterm-helper-textarea)")));

    expect(tiles).toHaveLength(snapshot.agents.length);
    expect(terminalInputs).toHaveLength(snapshot.agents.length);
    expect.soft(screen.queryAllByTestId(/^composer-/)).toHaveLength(0);
    expect.soft(secondInputs).toHaveLength(0);
    expect.soft(screen.queryAllByText("Message orchestrator", { exact: true })).toHaveLength(0);
    const sendControls = tiles.flatMap((tile) => within(tile).queryAllByRole("button", { name: "Send" }));
    expect.soft(sendControls).toHaveLength(0);
  });

  /**
   * Scenario: render a running agent whose daemon-reported write lease is live.
   * Its terminal remains enabled, carries the applied state, and shows no
   * input-unavailable notice.
   */
  it("keeps a terminal input enabled when delivery is applied", () => {
    const snapshot = liveSnapshot([{ ...agentIn("input-applied", "/tmp/project"), status: "running", writeLease: "write" }]);
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);

    const terminal = screen.getByTestId("terminal-input-applied");
    expect(terminal).toHaveAttribute("data-input-state", "applied");
    expect(terminal).toHaveAttribute("aria-disabled", "false");
    expect(within(terminal).getByRole("textbox", { name: "Plan / architecture terminal input" })).toBeEnabled();
    expect(screen.queryByTestId("terminal-input-status-input-applied")).toBeNull();
  });

  /**
   * Scenario: render running panes that the daemon classifies as history-only or
   * without a live target. Their terminal input is disabled and a named status
   * region explains the exact non-delivery instead of accepting keystrokes.
   */
  it.each([
    ["history-only", "read", "Terminal input unavailable: this agent has no live terminal, only its history"],
    ["no-live-target", "none", "Terminal input unavailable: this agent has no live terminal"],
  ] satisfies [SendResult, AgentSession["writeLease"], string][])(
    "marks and disables terminal input for %s",
    (inputState, writeLease, notice) => {
      const id = `input-${inputState}`;
      const snapshot = liveSnapshot([{ ...agentIn(id, "/tmp/project"), status: "running", writeLease }]);
      render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);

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
   * Scenario: open the Reader over an agent and read what it offers. Issue
   * #1042 took the composer out of this overlay too — it was the Reader's ONLY
   * send path rather than a duplicate of one, and a second input box floating
   * in a reading overlay is the parallel-input surface that issue collapses. So
   * the Reader is what its construction always said it was: read-only.
   */
  it("opens the Reader with no input surface of its own", () => {
    render(<ControlDeck runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("reader-open-planner"));

    const reader = screen.getByTestId("reader-planner");
    expect(within(reader).getByRole("button", { name: /Copy all/ })).toBeVisible();
    expect(reader.querySelectorAll("textarea")).toHaveLength(0);
    expect(within(reader).queryAllByTestId(/^composer-/)).toHaveLength(0);
    expect(within(reader).queryAllByRole("button", { name: "Send" })).toHaveLength(0);
  });

  /**
   * Scenario: run the command palette's "Message orchestrator…" entry. It used
   * to focus a composer that issue #1042 deletes, so it now selects the
   * coordinator and puts its TERMINAL on screen — the input path that carries
   * the agent CLI's own grammar. It still sends nothing.
   */
  it("points the palette's coordinator entry at the orchestrator's terminal", () => {
    const coordinator = { ...agentIn("coordinator", "/tmp/project"), status: "running" as const, isStartRole: true };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: liveSnapshot([coordinator]) })} />);

    // Off the terminal tab first, so switching back is observable rather than
    // the default the tile already opens on.
    const tile = screen.getByTestId("agent-tile-planner");
    fireEvent.click(within(tile).getByRole("tab", { name: "Diff" }));
    expect(screen.queryByTestId("terminal-coordinator")).toBeNull();

    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Message orchestrator/ }));

    expect(screen.getByTestId("terminal-coordinator")).toBeVisible();
    expect(screen.getByTestId("agent-tile-planner").className).toContain("is-selected");
  });

  /**
   * PRD #819 M6 rewrote this test rather than deleting it, because the
   * migration destroyed its premise: the old one added a project entry, typed a
   * directory and a workflow name into it, and asserted the pair reappeared in
   * `localStorage` under `dot-agent-deck.desktop.projects.v1` and then in the
   * launcher. Every step of that is now a defect — the project comes from the
   * daemon, the orchestration list comes from the project, and nothing is stored.
   *
   * What it pins now is the chain that replaced it, plus the one thing the old
   * one could not have said: that the path reaching the launch form is the
   * DAEMON's canonical spelling, not the one that was clicked.
   *
   * The test that followed it — two clicks to remove a local project entry —
   * went with the library it was about. There is nothing to remove from a
   * picker over what the daemon currently knows.
   */
  /** Scenario: Picks a daemon-listed project, resolves it, and carries the daemon's canonical path into the launcher. */
  it("picks a daemon-listed project, resolves it, and carries the daemon's canonical path into the launcher", async () => {
    const resolveProject = vi.fn(async (path: string) => daemonResolvedProject(
      // The daemon answers with a DIFFERENT spelling: `/home/dev/current` is a
      // symlink and its basename is not the canonical one, which is exactly the
      // case that produced PRD #220's empty-orchestration-name bug.
      path === "/home/dev/current" ? "/home/dev/code/clipmaker" : path,
      "clipmaker",
      [
        daemonOrchestration("clipmaker-loop", true, ["orchestrator"]),
        daemonOrchestration("release-only", false, ["orchestrator"]),
      ],
      "revision-1",
    ));
    const live = runtime({
      mode: "live",
      listProjects: vi.fn(async () => ({ projects: [daemonProject("/home/dev/current", "current")], primary: "/home/dev/current" })),
      resolveProject,
    });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("open-projects"));
    expect(screen.getByTestId("projects-panel")).toBeVisible();
    await waitFor(() => expect(screen.getByRole("button", { name: /current/ })).toBeVisible());
    fireEvent.click(screen.getByRole("button", { name: /current/ }));

    await waitFor(() => expect(screen.getByTestId("selected-project")).toBeVisible());
    expect(resolveProject).toHaveBeenCalledWith("/home/dev/current");
    expect(screen.getByLabelText("Resolved project path")).toHaveValue("/home/dev/code/clipmaker");

    fireEvent.click(screen.getByRole("button", { name: "Configure orchestration" }));
    // The workflow list is the PROJECT's, and its default is pre-selected —
    // daemon, then project, then workflow, in that order.
    expect(screen.getByLabelText("Orchestration name")).toHaveValue("clipmaker-loop");
    // Read-only, and carrying the daemon's spelling rather than the clicked one.
    const directory = screen.getByLabelText("Absolute project directory") as HTMLInputElement;
    expect(directory).toHaveValue("/home/dev/code/clipmaker");
    expect(directory.readOnly).toBe(true);

    // Nothing was written anywhere. The key the old test asserted ON is the key
    // this milestone removed, so its absence is the assertion.
    expect(window.localStorage.getItem("dot-agent-deck.desktop.projects.v1.live")).toBeNull();
    expect(window.localStorage.getItem("dot-agent-deck.desktop.projects.v1.fixture")).toBeNull();
    expect(Object.keys(window.localStorage).some((key) => key.includes("projects"))).toBe(false);
  });

  /**
   * State 1: the daemon knows nothing live. It is the ONLY first-run behaviour
   * — there is no remembered list behind it — and it is not an error.
   */
  it("says the daemon knows no projects and offers the path field", async () => {
    const live = runtime({ mode: "live", listProjects: vi.fn(async () => ({ projects: [] })) });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("open-projects"));
    await waitFor(() => expect(screen.getByTestId("projects-nothing-known")).toBeVisible());
    expect(screen.getByTestId("projects-nothing-known")).toHaveTextContent("knows of none to offer");
    expect(screen.getByLabelText("Project directory")).toBeVisible();
    // Not a failure: nothing renders as a refusal for it.
    expect(screen.queryByTestId("project-resolve-error")).toBeNull();
  });

  /**
   * A project the daemon has nothing live in is named by pasting its path, and
   * the daemon resolves it on its own filesystem.
   */
  it("resolves a pasted path through the daemon and adopts the spelling it answers with", async () => {
    const resolveProject = vi.fn(async () => daemonResolvedProject(
      "/srv/projects/api",
      "api",
      [daemonOrchestration("loop", false, ["orchestrator"])],
      "rev-9",
    ));
    const live = runtime({ mode: "live", listProjects: vi.fn(async () => ({ projects: [] })), resolveProject });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("open-projects"));
    await waitFor(() => expect(screen.getByLabelText("Project directory")).toBeVisible());
    fireEvent.change(screen.getByLabelText("Project directory"), { target: { value: "  /srv/projects/api/  " } });
    fireEvent.click(screen.getByTestId("resolve-project"));

    await waitFor(() => expect(screen.getByTestId("selected-project")).toBeVisible());
    expect(resolveProject).toHaveBeenCalledWith("/srv/projects/api/");
    expect(screen.getByLabelText("Resolved project path")).toHaveValue("/srv/projects/api");
  });

  /**
   * A pasted path the daemon refuses is shown as the daemon's own bounded
   * refusal — it deliberately says less about a path it does not already know,
   * and this screen must not embellish it.
   */
  it("shows the daemon's refusal for a pasted path it will not resolve", async () => {
    const live = runtime({
      mode: "live",
      listProjects: vi.fn(async () => ({ projects: [] })),
      resolveProject: vi.fn(async () => { throw new Error("unresolved: that path is not a project this daemon can offer"); }),
    });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("open-projects"));
    await waitFor(() => expect(screen.getByLabelText("Project directory")).toBeVisible());
    fireEvent.change(screen.getByLabelText("Project directory"), { target: { value: "/nope" } });
    fireEvent.click(screen.getByTestId("resolve-project"));

    await waitFor(() => expect(screen.getByTestId("project-resolve-error")).toBeVisible());
    expect(screen.getByTestId("project-resolve-error")).toHaveTextContent("not a project this daemon can offer");
    expect(screen.queryByTestId("selected-project")).toBeNull();
  });

  /**
   * State 2: a project that WAS listed no longer resolves. Enumeration is
   * derived from live state, so this happens when the last agent in a project
   * exits — possibly seconds after the row was drawn. It reads like the empty
   * state rather than an error, and the listing is refreshed so the picker
   * stops offering something that is gone.
   */
  /** Scenario: Presents a project that left the daemon's known set like the empty state. */
  it("presents a project that left the daemon's known set like the empty state", async () => {
    const listProjects = vi.fn(async () => ({ projects: [daemonProject("/home/dev/stale", "stale")] }));
    const live = runtime({
      mode: "live",
      listProjects,
      resolveProject: vi.fn(async () => { throw new Error("daemon returned error: unresolved: that path is not a project this daemon can offer"); }),
    });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("open-projects"));
    await waitFor(() => expect(screen.getByRole("button", { name: /stale/ })).toBeVisible());
    fireEvent.click(screen.getByRole("button", { name: /stale/ }));

    await waitFor(() => expect(screen.getByTestId("projects-nothing-known")).toBeVisible());
    expect(screen.getByTestId("projects-nothing-known")).toHaveTextContent("no longer one this daemon knows");
    // Like the empty state: the daemon's refusal text is NOT shown as a fault.
    expect(screen.queryByTestId("project-resolve-error")).toBeNull();
    // And the listing is re-asked, because it is now known to be out of date.
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(1));
  });

  /**
   * The launcher refuses to launch without a project, and says where to get
   * one. Order matters: workflows come out of the project's own config, so
   * there is nothing to offer before a project is chosen.
   */
  /** Scenario: Blocks a live launch until a project is chosen. */
  it("blocks a live launch until a project is chosen", async () => {
    const live = runtime({ mode: "live", listProjects: vi.fn(async () => ({ projects: [] })) });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByRole("button", { name: "Orchestrations" }));
    await waitFor(() => expect(screen.getByTestId("orchestration-editor")).toBeVisible());
    expect(screen.getByTestId("orchestration-needs-project")).toBeVisible();
    expect(screen.getByTestId("activate-orchestration")).toBeDisabled();
    expect(screen.getByLabelText("Absolute project directory")).toHaveValue("");
  });

  /**
   * Issue #824. Scenario: activate the project's orchestration from the Runs
   * screen. The confirmation says each role runs the command in the
   * project's .dot-agent-deck.toml, and the activation carries no command of
   * its own: the deck runs the configured ones.
   */
  it("activates with the project's configured commands and sends none of its own", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("This starts 6 live CLI agents");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Each role runs the command the project's .dot-agent-deck.toml gives it");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("briefs the orchestrator, which then waits for you to type the task into its pane");
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => {
      const launch = vi.mocked(live.runAction).mock.calls[0]?.[0];
      expect(launch).toMatchObject({ type: "activate_orchestration", name: "dot-agent-deck" });
      expect(launch).not.toHaveProperty("taskPrompt");
      expect(launch).not.toHaveProperty("roles");
      expect(launch).not.toHaveProperty("roleCount");
    });
  });

  /**
   * Issue #824 review. Scenario: in Agent Profiles the user changes the
   * orchestrator's command and saves it, which moves the project's config
   * revision; they review and approve the new commands, then activate the
   * orchestration from the Runs screen. The activation carries the revision
   * the save wrote and is accepted the first time, with no stale refusal.
   */
  it("activates with the revision a role-command save wrote, the first time", async () => {
    let fileRevision = "revision-1";
    let approvedRevision = "revision-1";
    let command = "devbox run agent-orchestrator";
    const view = (): ProjectTrust => ({
      kind: "review",
      project: "/home/dev/code/deck",
      orchestration: "dot-agent-deck",
      state: approvedRevision === fileRevision ? "approved" : "changed",
      roles: [{ name: "orchestrator", command, start: true, clear: true, edit: { name: "orchestrator", command } }],
      removedRoles: [],
      digest: `digest-${fileRevision}`,
      configRevision: fileRevision,
    });
    const resolveProject = vi.fn(async () => daemonResolvedProject("/home/dev/code/deck", "deck", [daemonOrchestration("dot-agent-deck", true, WORKFLOW_ROLES)], fileRevision));
    const setProjectRoleCommands = vi.fn(async (_target: unknown, expected: string, roles: { name: string; command: string }[]) => {
      if (expected !== fileRevision) throw new Error("stale-revision: changed");
      command = roles[0].command;
      fileRevision = "revision-2";
      return view();
    });
    const approveProjectTrust = vi.fn(async () => {
      approvedRevision = fileRevision;
      return view();
    });
    const runAction = vi.fn(async (action: { type: string; configRevision?: string }) => {
      if (action.type === "activate_orchestration" && action.configRevision !== fileRevision) throw new Error("stale-revision: the project config changed since it was read");
      return { ok: true } as import("./types").DeckActionResult;
    });
    const live = liveWithProject({
      resolveProject,
      projectTrustState: vi.fn(async () => view()),
      approveProjectTrust,
      projectRoleCommandsSupport: vi.fn(async () => undefined),
      setProjectRoleCommands,
      runAction: runAction as unknown as DeckRuntimeState["runAction"],
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration editor" }));

    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Open agent profiles/ }));
    const field = await screen.findByLabelText("Command for orchestrator");
    fireEvent.change(field, { target: { value: "devbox run agent-orchestrator --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    fireEvent.click(await screen.findByTestId("role-commands-reapprove"));
    fireEvent.click(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(approveProjectTrust).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Close agent profiles" }));

    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Activate an orchestration/ }));
    await waitFor(() => expect(screen.getByTestId("activate-orchestration")).toBeEnabled());
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => expect(runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration", configRevision: "revision-2" })));
    expect(runAction.mock.calls.filter(([action]) => action.type === "activate_orchestration")).toHaveLength(1);
    expect(screen.queryByText(/changed since it was read/)).toBeNull();
  });

  /**
   * Issue #824 re-review R1. Scenario: as above, the user saves a changed
   * orchestrator command and approves it, but the project refreshes the save
   * and the approval start stay unanswered; they activate from the Runs
   * screen meanwhile. The one activation carries the revision the save wrote,
   * taken from the deck's approved answer, and no stale refusal is shown.
   */
  it("activates with the saved revision while the project refresh is still pending", async () => {
    let fileRevision = "revision-1";
    let approvedRevision = "revision-1";
    let command = "devbox run agent-orchestrator";
    const view = (): ProjectTrust => ({
      kind: "review",
      project: "/home/dev/code/deck",
      orchestration: "dot-agent-deck",
      state: approvedRevision === fileRevision ? "approved" : "changed",
      roles: [{ name: "orchestrator", command, start: true, clear: true, edit: { name: "orchestrator", command } }],
      removedRoles: [],
      digest: `digest-${fileRevision}`,
      configRevision: fileRevision,
    });
    /* The first resolve (choosing the project) answers; every later one, the
       refreshes after the save and after the approval, never does here. */
    const resolveProject = vi.fn()
      .mockImplementationOnce(async () => daemonResolvedProject("/home/dev/code/deck", "deck", [daemonOrchestration("dot-agent-deck", true, WORKFLOW_ROLES)], fileRevision))
      .mockImplementation(() => new Promise<never>(() => {}));
    const setProjectRoleCommands = vi.fn(async (_target: unknown, expected: string, roles: { name: string; command: string }[]) => {
      if (expected !== fileRevision) throw new Error("stale-revision: changed");
      command = roles[0].command;
      fileRevision = "revision-2";
      return view();
    });
    const approveProjectTrust = vi.fn(async () => {
      approvedRevision = fileRevision;
      return view();
    });
    const runAction = vi.fn(async (action: { type: string; configRevision?: string }) => {
      if (action.type === "activate_orchestration" && action.configRevision !== fileRevision) throw new Error("stale-revision: the project config changed since it was read");
      return { ok: true } as import("./types").DeckActionResult;
    });
    const live = liveWithProject({
      resolveProject,
      projectTrustState: vi.fn(async () => view()),
      approveProjectTrust,
      projectRoleCommandsSupport: vi.fn(async () => undefined),
      setProjectRoleCommands,
      runAction: runAction as unknown as DeckRuntimeState["runAction"],
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration editor" }));

    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Open agent profiles/ }));
    const field = await screen.findByLabelText("Command for orchestrator");
    fireEvent.change(field, { target: { value: "devbox run agent-orchestrator --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    fireEvent.click(await screen.findByTestId("role-commands-reapprove"));
    fireEvent.click(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(approveProjectTrust).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    /* Both refreshes were asked for, and neither has answered. */
    expect(resolveProject.mock.calls.length).toBeGreaterThanOrEqual(3);
    fireEvent.click(screen.getByRole("button", { name: "Close agent profiles" }));

    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Activate an orchestration/ }));
    await waitFor(() => expect(screen.getByTestId("activate-orchestration")).toBeEnabled());
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => expect(runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration", configRevision: "revision-2" })));
    expect(runAction.mock.calls.filter(([action]) => action.type === "activate_orchestration")).toHaveLength(1);
    expect(screen.queryByText(/changed since it was read/)).toBeNull();
  });

  /** Scenario: Confirmation-gates live orchestration activation and keeps orchestrator as the start role. */
  it("confirmation-gates live orchestration activation and keeps orchestrator as the start role", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(live.runAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);
    await waitFor(() => expect(live.runAction).toHaveBeenCalledWith(expect.objectContaining({
      type: "activate_orchestration",
      // The workflow name is now the ORCHESTRATION the daemon offered for the
      // chosen project, selected from a list rather than typed — and the cwd
      // and revision come from the same resolve, so the launch carries the
      // daemon's own spelling and the bytes it read the roles from.
      name: "dot-agent-deck",
      cwd: "/home/dev/code/deck",
      configRevision: "revision-1",
    })));
  });

  /**
   * PRD #1885. Scenario: on the Runs screen, activate an orchestration whose
   * project commands nobody approved. After the activation confirmation the
   * deck is asked first, and `Review project commands` shows its roles while
   * nothing is activated; Approve and start sends the shown digest, and only
   * then does the activation go out. Cancel on a second attempt activates
   * nothing and approves nothing.
   */
  it("reviews an unapproved orchestration's commands before the Runs activation", async () => {
    const review: ProjectTrust = {
      kind: "review",
      project: "/home/dev/code/deck",
      orchestration: "dot-agent-deck",
      state: "never_approved",
      roles: [{ name: "orchestrator", command: "devbox run agent-orchestrator", start: true, clear: true, prompt: ["Coordinate the team."] }],
      removedRoles: [],
      digest: "runs-digest",
    };
    const projectTrustState = vi.fn(async () => structuredClone(review));
    const approveProjectTrust = vi.fn(async (): Promise<ProjectTrust> => ({ ...review, state: "approved" }));
    const live = liveWithProject({ projectTrustState, approveProjectTrust });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(projectTrustState).toHaveBeenCalledWith({ deckId: DECK_A, path: "/home/dev/code/deck", orchestration: "dot-agent-deck" });
    expect(dialog).toHaveTextContent(TRUST_TITLE);
    expect(dialog).toHaveTextContent("devbox run agent-orchestrator");
    expect(live.runAction).not.toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration" }));

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(approveProjectTrust).not.toHaveBeenCalled();
    expect(live.runAction).not.toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration" }));

    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);
    fireEvent.click(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: APPROVE_AND_START }));

    await waitFor(() => expect(live.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration", deckId: DECK_A, name: "dot-agent-deck", cwd: "/home/dev/code/deck" })));
    expect(approveProjectTrust).toHaveBeenCalledWith({ deckId: DECK_A, path: "/home/dev/code/deck", orchestration: "dot-agent-deck" }, "runs-digest");
  });

  /**
   * PRD #1885 review (auditor 4, reviewer 5). Scenario: two decks serve the
   * same project path with byte-identical config text and keep separate
   * approvals. The Runs review is opened on deck A and names it; the user
   * presses Approve and start, and while that approval is on its way the
   * selected deck changes to B. The review closes saying why — that nothing
   * started, that the approval already sent may still be recorded on A, and
   * how to revoke it there — the approval went to A alone, and nothing is
   * activated on either deck. A review opened
   * on A and approved while A is still selected approves and activates on A,
   * never on whatever is selected at the approval.
   */
  it("binds the Runs review to its deck and closes it when the selected deck changes", async () => {
    const review: ProjectTrust = {
      kind: "review",
      project: "/home/dev/code/deck",
      orchestration: "dot-agent-deck",
      state: "never_approved",
      roles: [{ name: "orchestrator", command: "sh ./agent.sh", start: true, clear: true }],
      removedRoles: [],
      digest: "same-text-on-both-decks",
    };
    const approvedOn: (string | undefined)[] = [];
    let release: (answer: ProjectTrust) => void = () => {};
    const projectTrustState = vi.fn(async (_target: ProjectTrustTarget) => structuredClone(review));
    const approveProjectTrust = vi.fn((target: ProjectTrustTarget) => {
      approvedOn.push(target.deckId);
      return new Promise<ProjectTrust>((resolve) => { release = resolve; });
    });
    const live = liveWithProject({ projectTrustState, approveProjectTrust });
    const deckB = { ...live.snapshot, connection: { ...live.snapshot.connection, deckId: DECK_B, socketPath: "/run/user/1000/deck-b.sock" } };
    const { rerender } = render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(within(dialog).getByTestId("project-trust-deck")).toHaveTextContent(deckName(live.snapshot.connection));
    expect(projectTrustState).toHaveBeenCalledWith(expect.objectContaining({ deckId: DECK_A }));
    fireEvent.click(within(dialog).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(approveProjectTrust).toHaveBeenCalledTimes(1));

    rerender(<ControlDeck runtime={{ ...live, snapshot: deckB, fleet: [live.snapshot, deckB] }} />);
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    /* NEW-1: the approval was already sent, so the notice must not say nothing was approved. */
    const deck = deckName(live.snapshot.connection);
    const notice = reviewDeckChangedNotice({ busy: true, deckName: deck, view: { project: "/home/dev/code/deck", orchestration: "dot-agent-deck" } });
    expect(notice.message).not.toBe(REVIEW_DECK_CHANGED);
    expect(notice.message).not.toContain("Nothing was approved");
    const toast = screen.getByTestId("toast");
    expect(toast).toHaveTextContent("Nothing was started");
    expect(toast).toHaveTextContent(`the approval already sent may still be recorded on daemon ${deck}`);
    expect(toast).toHaveTextContent("dot-agent-deck trust revoke /home/dev/code/deck --orchestration dot-agent-deck on that daemon's host");
    expect(toast).not.toHaveTextContent("Nothing was approved");
    expect(screen.queryByText(REVIEW_DECK_CHANGED)).toBeNull();
    await act(async () => { release({ ...review, state: "approved" }); await Promise.resolve(); });

    expect(approvedOn).toEqual([DECK_A]);
    expect(live.runAction).not.toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration" }));
  });

  /**
   * PRD #1885 re-check NEW-1. Scenario: the Runs review is opened on deck A
   * and, before Approve and start is pressed, the selected deck changes to B.
   * The review closes saying that nothing was approved or started, and no
   * approval or activation reached either deck.
   */
  it("says nothing was approved when the selected deck changes before the review is approved", async () => {
    const review: ProjectTrust = {
      kind: "review",
      project: "/home/dev/code/deck",
      orchestration: "dot-agent-deck",
      state: "never_approved",
      roles: [{ name: "orchestrator", command: "sh ./agent.sh", start: true, clear: true }],
      removedRoles: [],
      digest: "same-text-on-both-decks",
    };
    const projectTrustState = vi.fn(async (_target: ProjectTrustTarget) => structuredClone(review));
    const approveProjectTrust = vi.fn(async (_target: ProjectTrustTarget) => ({ ...review, state: "approved" as const }));
    const live = liveWithProject({ projectTrustState, approveProjectTrust });
    const deckB = { ...live.snapshot, connection: { ...live.snapshot.connection, deckId: DECK_B, socketPath: "/run/user/1000/deck-b.sock" } };
    const { rerender } = render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);
    await screen.findByTestId("project-trust-dialog");

    rerender(<ControlDeck runtime={{ ...live, snapshot: deckB, fleet: [live.snapshot, deckB] }} />);
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(screen.getByTestId("toast")).toHaveTextContent(REVIEW_DECK_CHANGED);
    expect(screen.getByTestId("toast")).not.toHaveTextContent("may still be recorded");
    expect(reviewDeckChangedNotice({ busy: false, deckName: "any", view: { project: "/p", orchestration: "o" } })).toEqual({ message: REVIEW_DECK_CHANGED });
    expect(approveProjectTrust).not.toHaveBeenCalled();
    expect(live.runAction).not.toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration" }));
  });

  /**
   * Scenario: choose the project and press Activate. The editor has no task
   * field: the sheet says the orchestrator will wait for the task in its pane,
   * the confirmation says so too, and the activation carries no task, so the
   * daemon composes the context without one, as under the TUI.
   */
  it("activates with no task, saying the orchestrator will wait for one", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    expect(screen.getByTestId("orchestration-no-task")).toHaveTextContent("type the task into its pane");
    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("briefs the orchestrator, which then waits for you to type the task into its pane");
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => {
      const launch = vi.mocked(live.runAction).mock.calls[0]?.[0];
      if (launch?.type !== "activate_orchestration") throw new Error("expected orchestration activation");
      expect(launch).not.toHaveProperty("taskPrompt");
    });
  });

  /**
   * Issue #1044. Scenario: the selected daemon already runs this project's
   * orchestration as `deck-orchestrator-1`, in another directory. Opening the sheet
   * suggests `deck-orchestrator-2` in Run name — the TUI's
   * `<basename>-orchestrator-N` past the live titles — and the confirmation
   * names it; the activation sends it as the run's title. Typing a different name
   * sends that one, and a Name emptied by the user sends no title at all, so
   * the run takes the orchestration's own name as a TUI run with an empty Name does.
   */
  it("suggests a run name past the daemon's live orchestrations and sends what the user leaves there", async () => {
    const running = { ...agentIn("running", "/srv/other"), tab: { kind: "orchestration" as const, orchestrationId: "o-1", name: "dot-agent-deck", displayTitle: "deck-orchestrator-1", roleName: "orchestrator", roleIndex: 0, isStartRole: true, cwd: "/srv/other" } };
    const launched = async (live: DeckRuntimeState, index: number) => {
      fireEvent.click(screen.getByTestId("activate-orchestration"));
      fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);
      let launch: import("./types").DeckAction | undefined;
      await waitFor(() => {
        launch = vi.mocked(live.runAction).mock.calls.filter(([action]) => action.type === "activate_orchestration")[index]?.[0];
        expect(launch).toBeDefined();
      });
      if (launch?.type !== "activate_orchestration") throw new Error("expected orchestration activation");
      return launch;
    };

    const live = liveWithProject({ snapshot: liveSnapshot([running]) });
    const { unmount } = render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-2");
    expect(screen.queryByTestId("orchestration-same-directory")).toBeNull();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("The run is named deck-orchestrator-2.");
    fireEvent.click(screen.getAllByRole("button", { name: "Cancel" }).at(-1)!);
    expect((await launched(live, 0)).displayTitle).toBe("deck-orchestrator-2");
    unmount();

    const typed = liveWithProject({ snapshot: liveSnapshot([running]) });
    const second = render(<ControlDeck runtime={typed} />);
    await chooseTheOnlyProject();
    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "release-review" } });
    expect((await launched(typed, 0)).displayTitle).toBe("release-review");
    second.unmount();

    const cleared = liveWithProject({ snapshot: liveSnapshot([running]) });
    render(<ControlDeck runtime={cleared} />);
    await chooseTheOnlyProject();
    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "" } });
    expect(screen.getByLabelText("Run name")).toHaveAttribute("placeholder", "dot-agent-deck");
    expect(await launched(cleared, 0)).not.toHaveProperty("displayTitle");
  });

  /**
   * PR #1333 review. Scenario: type a Run name, close the Orchestrations sheet and
   * open it again. The sheet is a fresh activation, as a TUI `Ctrl+n` form is, so
   * the typed name is gone and the suggestion is back — otherwise a name typed
   * for one activation comes back as a collision with the run it named.
   */
  it("offers a fresh suggestion each time the sheet opens, not the last typed name", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-1");
    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "my-run" } });
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration editor" }));
    fireEvent.click(screen.getByRole("button", { name: "Orchestrations" }));
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-1");
  });

  /**
   * PR #1333 review. Scenario: type a Run name the desktop crate would refuse
   * — a terminal escape, or more than 128 bytes. The sheet says why and keeps
   * Activate disabled, instead of offering a confirmation for an activation the crate
   * then refuses; a usable name brings Activate back.
   */
  it("refuses an unusable run name in the sheet, before any confirmation", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    for (const bad of ["run\u001b[2J", "x".repeat(129)]) {
      fireEvent.change(screen.getByLabelText("Run name"), { target: { value: bad } });
      expect(screen.getByTestId("orchestration-run-name-unusable")).toHaveTextContent("at most 128 bytes and contain no control or text-direction characters");
      expect(screen.getByTestId("activate-orchestration")).toBeDisabled();
    }
    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "fine" } });
    expect(screen.queryByTestId("orchestration-run-name-unusable")).toBeNull();
    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();
  });

  /**
   * PR #1333 review. Scenario: press Activate with the suggested name, and while
   * the confirmation is open another orchestration on the daemon takes that very
   * title. Confirming re-checks against the titles live NOW: nothing is sent,
   * and the notice gives the collision refusal.
   */
  it("re-checks the run name for a collision when the activation is confirmed", async () => {
    const live = liveWithProject();
    const { rerender } = render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-1");
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(screen.getByRole("alertdialog")).toBeVisible();

    const rival = { ...agentIn("rival", "/srv/elsewhere"), tab: { kind: "orchestration" as const, orchestrationId: "o-rival", name: "dot-agent-deck", displayTitle: "deck-orchestrator-1", roleName: "orchestrator", roleIndex: 0, isStartRole: true, cwd: "/srv/elsewhere" } };
    const snapshot = { ...live.snapshot, agents: [...live.snapshot.agents, rival] };
    rerender(<ControlDeck runtime={{ ...live, snapshot, fleet: [snapshot] }} />);
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => expect(screen.getByTestId("toast")).toHaveTextContent("Nothing was started: This name is already in use by a live orchestration on this daemon."));
    expect(vi.mocked(live.runAction).mock.calls.some(([action]) => action.type === "activate_orchestration")).toBe(false);
  });

  /**
   * Issue #1044. Scenario: the selected daemon already runs an orchestration
   * titled `busy` in this very project directory. The sheet warns that the
   * two would share the directory and still lets Activate through — the TUI's
   * same-directory warning never blocks. Typing `busy` as the Run name
   * replaces the warning with the TUI's collision refusal and disables Activate;
   * clearing the name makes the run's title the orchestration's name, which is not
   * taken, so Activate comes back.
   */
  it("warns about a shared directory without blocking, and refuses a run name a live orchestration holds", async () => {
    const busy = { ...agentIn("busy", "/home/dev/code/deck"), tab: { kind: "orchestration" as const, orchestrationId: "o-busy", name: "other-workflow", displayTitle: "busy", roleName: "orchestrator", roleIndex: 0, isStartRole: true, cwd: "/home/dev/code/deck" } };
    const live = liveWithProject({ snapshot: liveSnapshot([busy]) });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    expect(screen.getByTestId("orchestration-same-directory")).toHaveTextContent("This directory already runs an orchestration on this daemon.");
    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();

    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "busy" } });
    expect(screen.getByTestId("orchestration-title-taken")).toHaveTextContent("This name is already in use by a live orchestration on this daemon.");
    expect(screen.queryByTestId("orchestration-same-directory")).toBeNull();
    expect(screen.getByTestId("activate-orchestration")).toBeDisabled();

    fireEvent.change(screen.getByLabelText("Run name"), { target: { value: "" } });
    expect(screen.queryByTestId("orchestration-title-taken")).toBeNull();
    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();
    expect(live.runAction).not.toHaveBeenCalled();
  });

  /**
   * PRD #819 audit fix (P2, finding 1) at the UI seam.
   *
   * Scenario: the daemon offers a project whose canonical path carries an
   * escape byte and whose orchestration name carries one too. The picker and
   * the launcher must render only the ESCAPED twins, and the launch must
   * submit the daemon's own spelling of both — byte for byte, control
   * character included. Rendering the identity would put a control byte in a
   * DOM text node; submitting the display value would launch in a different
   * directory under a workflow name the daemon cannot find.
   */
  it("renders the escaped twins and submits the daemon's own spelling", async () => {
    const rawPath = "/home/dev/co\u0001de/deck";
    const rawWorkflow = "dot-agent\u0001-deck";
    const live = liveWithProject({
      listProjects: vi.fn(async () => ({
        projects: [{ path: rawPath, displayPath: "/home/dev/code/deck", displayName: "deck" }],
        primary: rawPath,
      })),
      resolveProject: vi.fn(async () => ({
        path: rawPath,
        displayPath: "/home/dev/code/deck",
        displayName: "deck",
        orchestrations: [{
          name: rawWorkflow,
          displayName: "dot-agent-deck",
          default: true,
          roles: WORKFLOW_ROLES.map((role) => ({ name: role, displayName: role, start: role === "orchestrator" })),
        }],
        configRevision: "revision-1",
      })),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    // Rendered: the escaped twin, and nowhere the raw byte.
    const projectPath = screen.getByTestId("orchestration-project-path") as HTMLInputElement;
    expect(projectPath.value).toBe("/home/dev/code/deck");
    expect(screen.getByLabelText("Orchestration name")).toHaveTextContent("dot-agent-deck (default)");
    expect(document.body.textContent).not.toContain("\u0001");

    fireEvent.click(screen.getByTestId("activate-orchestration"));
    // The confirmation dialog names both values, and it is a text node too.
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Activate dot-agent-deck?");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("in /home/dev/code/deck and briefs");
    expect(document.body.textContent).not.toContain("\u0001");
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    // Submitted: the daemon's own spelling of the path AND of the orchestration
    // name — and neither display twin rides along to the daemon.
    await waitFor(() => {
      const launch = vi.mocked(live.runAction).mock.calls[0]?.[0];
      if (launch?.type !== "activate_orchestration") throw new Error("expected orchestration activation");
      expect(launch.cwd).toBe(rawPath);
      expect(launch.name).toBe(rawWorkflow);
      expect(launch).not.toHaveProperty("displayName");
      expect(launch).not.toHaveProperty("displayPath");
    });
    // And the success notice is the escaped twin as well.
    //
    // Addressed by test id rather than by `getByRole("status")`: issue #1042
    // put a `role="status"` line under every terminal whose pane cannot take
    // input, so the daemon now has several live regions and a bare role query is
    // ambiguous. The assertion itself is unchanged.
    await waitFor(() => expect(screen.getByTestId("toast")).toHaveTextContent("dot-agent-deck activated with 6 configured roles."));
    // The test id only disambiguates the query; the toast is still expected to
    // be a live region, which is what `getByRole("status")` used to prove.
    expect(screen.getByTestId("toast")).toHaveAttribute("role", "status");
    expect(document.body.textContent).not.toContain("\u0001");
  });

  /**
   * PRD #819 audit fix: `stale-preparation` is the refusal an ORDINARY second
   * launch in the same project produces, because the orchestrator context is
   * published at a path fixed per project and the later preparation is the one
   * that survives. Nothing was started, and the remedy is a real one — prepare
   * again — so the screen must say that rather than showing the daemon's raw
   * refusal, and must re-read the project so the next attempt is fresh.
   */
  /** Scenario: Presents a stale preparation as a re-launchable outcome and re-reads the project. */
  it("presents a stale preparation as a re-launchable outcome and re-reads the project", async () => {
    const live = liveWithProject({
      runAction: vi.fn(async () => {
        throw new Error("failed to activate orchestration role coder: stale-preparation: that preparation no longer describes what it approved; prepare the orchestration again; rolled back 1 role");
      }),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    const resolvesAfterPick = vi.mocked(live.resolveProject).mock.calls.length;
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    // By test id for the reason given on the launch test above: the terminals
    // carry `role="status"` notices of their own since issue #1042.
    await waitFor(() => {
      expect(screen.getByTestId("toast")).toHaveTextContent("no longer matches what the daemon approved");
    });
    expect(screen.getByTestId("toast")).toHaveTextContent("Nothing was started");
    expect(screen.getByTestId("toast")).toHaveTextContent("activate again");
    expect(screen.getByTestId("toast")).toHaveAttribute("role", "status");
    // Re-read, so the next attempt carries the project's current revision.
    expect(vi.mocked(live.resolveProject).mock.calls.length).toBeGreaterThan(resolvesAfterPick);
  });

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
    render(<ControlDeck runtime={runtime({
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
   * Scenario (issue #1234): a cleanup warning is queued and the deck then
   * raises a notice of its own — here, a local deck the user starts. The
   * notice takes the message slot, as it always has, and the warning must
   * STAY on screen beside it: it used to be tied to whichever sentence the
   * toast showed, so a notice hid it until the notice was dismissed. Dismissing
   * the notice leaves the warning; only the warning's own dismiss ends it.
   */
  it("keeps a cleanup warning on screen while a deck notice holds the toast", async () => {
    const started = "Local daemon started and control channel reconnected.";
    const dismissCleanupWarning = vi.fn();
    render(<ControlDeck runtime={runtime({
      mode: "live",
      snapshot: disconnectedLive(),
      cleanupWarnings: [{ id: 7, stops: ["orchestrator"] }],
      dismissCleanupWarning,
    })} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText(started)).toBeInTheDocument();
    expect(screen.getByTestId("toast-cleanup-warning")).toHaveTextContent("orchestrator");

    fireEvent.click(screen.getByLabelText("Dismiss message"));
    await waitFor(() => expect(screen.queryByText(started)).not.toBeInTheDocument());
    expect(screen.getByTestId("toast-cleanup-warning")).toHaveTextContent("orchestrator");
    expect(dismissCleanupWarning).not.toHaveBeenCalled();

    fireEvent.click(screen.getByLabelText("Dismiss cleanup warning"));
    expect(dismissCleanupWarning).toHaveBeenCalledWith(7);
  });

  /**
   * Scenario (issue #1234 review): warnings pile up oldest first, with the
   * message last, in a stack that scrolls once it is taller than its cap. A
   * newly queued warning must not land below the visible part of it, so the
   * stack is scrolled to its bottom when one arrives.
   */
  it("scrolls the message stack to the newest cleanup warning", () => {
    const view = render(<ControlDeck runtime={runtime({ cleanupWarnings: [{ id: 1, stops: ["planner"] }] })} />);
    const stack = view.container.querySelector(".toast-stack") as HTMLDivElement;
    let scrolledTo = 0;
    Object.defineProperty(stack, "scrollHeight", { configurable: true, get: () => 900 });
    Object.defineProperty(stack, "scrollTop", { configurable: true, get: () => scrolledTo, set: (value: number) => { scrolledTo = value; } });

    view.rerender(<ControlDeck runtime={runtime({ cleanupWarnings: [{ id: 1, stops: ["planner"] }, { id: 2, stops: ["coder"] }] })} />);

    expect(scrolledTo).toBe(900);
  });

  /**
   * PRD #1223 audit V2: a stale-preparation refusal of a LATER role, after an
   * earlier one had started, whose rollback stop the daemon then refused. The
   * sentence carries `stale-preparation:`, which the case above translates
   * into "Nothing was started" — false here, since the first role may still be
   * running. The structured rejection is checked first, so the toast keeps the
   * deck's own sentence, which names that role. (The role list itself is the
   * runtime's queued warning since issue #1234 — this fake runtime queues
   * nothing; `OverviewRuntimeFailure.test.tsx` drives the real one.)
   */
  /** Scenario: Warns about a role the rollback could not stop before translating a refusal code. */
  it("warns about a role the rollback could not stop before translating a refusal code", async () => {
    const live = liveWithProject({
      runAction: vi.fn(async () => {
        throw new LaunchCleanupError(
          "failed to activate orchestration role coder: stale-preparation: that preparation no longer describes what it approved; prepare the orchestration again; cleanup could not confirm stop for 1 of 1 already-started role(s): orchestrator (agent-0: stop refused)",
          ["orchestrator"],
        );
      }),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    await waitFor(() => {
      expect(screen.getByTestId("toast")).toHaveTextContent("cleanup could not confirm stop");
    });
    expect(screen.getByTestId("toast")).toHaveTextContent("orchestrator");
    expect(screen.getByTestId("toast")).not.toHaveTextContent("Nothing was started");
  });

  /**
   * PRD #819 audit fix: the other new code, and the one outcome here that is
   * NOT retryable. A daemon whose platform cannot give the published
   * coordinator context an owner-only guarantee withholds the verb rather than
   * publishing without one, so the screen passes the daemon's own sentence
   * through — it already names what to do instead — and closes the launcher
   * instead of inviting another attempt.
   */
  /** Scenario: Presents an unsupported-platform refusal without inviting a retry. */
  it("presents an unsupported-platform refusal without inviting a retry", async () => {
    const live = liveWithProject({
      runAction: vi.fn(async () => {
        throw new Error("unsupported-platform: this daemon offers the project verbs but withholds `prepare-orchestration`. Nothing was started. Activate this orchestration from the TUI on that daemon's own host, or point the app at a daemon on a Unix host.");
      }),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    const resolvesAfterPick = vi.mocked(live.resolveProject).mock.calls.length;
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    // By test id for the reason given on the launch test above.
    await waitFor(() => {
      expect(screen.getByTestId("toast")).toHaveTextContent("Activate this orchestration from the TUI on that daemon's own host");
    });
    expect(screen.getByTestId("toast")).toHaveAttribute("role", "status");
    expect(screen.queryByTestId("orchestration-editor")).toBeNull();
    // No re-resolve: nothing about the project changed, and trying again cannot
    // help until the daemon does.
    expect(vi.mocked(live.resolveProject).mock.calls.length).toBe(resolvesAfterPick);
  });

  /**
   * PRD #819, Greptile P1(b): THE START ROLE IS THE ORCHESTRATION'S TO DECLARE.
   *
   * This screen assumed the role named `orchestrator` always starts, so an
   * orchestration that marks any other role as its start role was mislabelled.
   * The projection has carried `start` per role all along (`event::ProjectRole`)
   * precisely so a client need not guess. Here the daemon says `coder` starts
   * and `orchestrator` does not, and the START badge has to say the same.
   * Since issue #824 the launch names no roles at all: the deck starts the
   * role its config marks.
   */
  /** Scenario: Marks the start role the orchestration declares rather than assuming `orchestrator`, and activates it. */
  it("marks the start role the orchestration declares rather than assuming `orchestrator`", async () => {
    const live = liveWithProject({
      resolveProject: vi.fn(async () => daemonResolvedProject(
        "/home/dev/code/deck",
        "deck",
        [daemonOrchestration("dot-agent-deck", true, WORKFLOW_ROLES, "coder")],
        "revision-1",
      )),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    const startBadges = [...document.querySelectorAll(".start-role")];
    expect(startBadges).toHaveLength(1);
    expect(startBadges[0].parentElement?.textContent).toContain("coder");

    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    fireEvent.click(screen.getAllByRole("button", { name: "Activate orchestration" }).at(-1)!);

    // The deck starts the role its config marks: the launch names no roles.
    await waitFor(() => expect(live.runAction).toHaveBeenCalledWith(expect.objectContaining({ type: "activate_orchestration", name: "dot-agent-deck" })));
  });

  /**
   * PRD #819, Greptile P1(b), the other half: an orchestration that marks NO
   * role as its start role cannot be launched from this app at all — the deck
   * has no orchestrator to start.
   * Refuse it here, naming the orchestration, rather than enabling a button whose
   * only outcome is a bridge error after the confirmation dialog.
   */
  /** Scenario: Refuses an orchestration that declares no start role, before the launch button. */
  it("refuses an orchestration that declares no start role, before the launch button", async () => {
    const live = liveWithProject({
      resolveProject: vi.fn(async () => daemonResolvedProject(
        "/home/dev/code/deck",
        "deck",
        // No role matches, so every projected `start` is false — which is what a
        // config with no `start = true` anywhere produces.
        [daemonOrchestration("dot-agent-deck", true, WORKFLOW_ROLES, "nobody")],
        "revision-1",
      )),
    });
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();

    expect(screen.getByTestId("orchestration-no-start-role")).toHaveTextContent("marks no role as its start role");
    expect(document.querySelectorAll(".start-role")).toHaveLength(0);
    expect(screen.getByTestId("activate-orchestration")).toBeDisabled();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(live.runAction).not.toHaveBeenCalled();
  });

  /**
   * PRD #819, Greptile P2(c): the automatic re-list has to be keyed on what
   * actually determines the daemon's answer.
   *
   * It was keyed on `${connection.status}:${agents.length}`, and a count does
   * not determine the project list: the daemon enumerates from its startup cwd,
   * every live agent's `cwd`, every orchestration role's `orchestration_cwd` and
   * every registered schedule's working directory. So replacing an agent with
   * one in a different project — or moving an orchestration tab — left the key
   * identical and the picker kept offering a project nothing runs in any more.
   *
   * The third rerender is the control that makes the first two mean something:
   * a new snapshot object carrying the SAME seeds must not re-list, or this test
   * would pass against a key that simply changes on every render.
   */
  it("re-lists projects when the daemon's seeds move without the agent count changing", async () => {
    const listProjects = vi.fn(async () => ({ projects: [daemonProject("/home/dev/code/deck", "deck")] }));
    const base = liveWithProject({ listProjects, snapshot: liveSnapshot([agentIn("1", "/home/dev/code/deck")]) });
    const { rerender } = render(<ControlDeck runtime={base} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(0));

    // One agent out, one agent in, in another project. Same count.
    const afterFirst = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: liveSnapshot([agentIn("2", "/home/dev/code/other")]) }} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(afterFirst));

    // Same per-pane cwds, a different ORCHESTRATION cwd — the strongest of the
    // daemon's seeds, since an orchestration cwd is a project by construction.
    const afterSecond = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: liveSnapshot([{ ...agentIn("2", "/home/dev/code/other"), tab: { kind: "orchestration", name: "loop", roleIndex: 0, roleName: "planner", isStartRole: true, cwd: "/home/dev/code/third" } }]) }} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(afterSecond));

    // The control: a fresh snapshot naming the same seeds is not a change.
    const afterThird = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: liveSnapshot([{ ...agentIn("2", "/home/dev/code/other"), tab: { kind: "orchestration", name: "loop", roleIndex: 0, roleName: "planner", isStartRole: true, cwd: "/home/dev/code/third" } }]) }} />);
    await new Promise((settle) => setTimeout(settle, 0));
    expect(listProjects.mock.calls.length).toBe(afterThird);
  });

  /**
   * Issue #887: the fourth of the daemon's four project seeds is every
   * registered schedule's working directory, and no schedule reaches this app
   * at all — so registering one in a directory the daemon has nothing else
   * running in added a project the picker could not re-list in response to.
   *
   * The daemon now reports a monotonic `scheduleRevision` and the key carries
   * it. The agent set is deliberately held IDENTICAL across every rerender
   * here, so the revision is the only thing that moves and nothing else in the
   * key could account for a re-list.
   *
   * The last two rerenders are the controls. Re-sending the same revision must
   * not re-list, or the test would pass against a key that changes on every
   * render; and dropping the field entirely (a daemon that reports none) must
   * not re-list either, or a peer that cannot answer the question would make
   * the picker churn on every snapshot.
   */
  it("re-lists projects when the daemon's schedule revision moves, with the agent set unchanged", async () => {
    const listProjects = vi.fn(async () => ({ projects: [daemonProject("/home/dev/code/deck", "deck")] }));
    const agents = [agentIn("1", "/home/dev/code/deck")];
    const withRevision = (scheduleRevision?: number) => ({ ...liveSnapshot(agents), scheduleRevision });
    const base = liveWithProject({ listProjects, snapshot: withRevision(0) });
    const { rerender } = render(<ControlDeck runtime={base} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(0));

    // A schedule was registered: same agents, same cwds, next revision.
    const afterFirst = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: withRevision(1) }} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(afterFirst));

    // Control: the same revision again is not a change.
    const afterSecond = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: withRevision(1) }} />);
    await new Promise((settle) => setTimeout(settle, 0));
    expect(listProjects.mock.calls.length).toBe(afterSecond);

    // Control: an unreported revision is stable too — it must not alternate
    // with the reported one and re-list on every other snapshot.
    rerender(<ControlDeck runtime={{ ...base, snapshot: withRevision(undefined) }} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(afterSecond));
    const afterThird = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: withRevision(undefined) }} />);
    await new Promise((settle) => setTimeout(settle, 0));
    expect(listProjects.mock.calls.length).toBe(afterThird);
  });

  /**
   * Issue #887, Greptile P1: every other component of the re-list key is a fact
   * about ONE daemon's world — `scheduleRevision` most sharply, since it counts
   * from 0 on each daemon start — so the key has to carry which daemon it is
   * about or those comparisons are being made across decks.
   *
   * Two decks agreeing on status, agent count, working directories AND schedule
   * revision is not exotic: it is what a second deck running the same project
   * looks like. Before the socket path led the key, switching to it left the
   * key identical and the picker kept offering the projects of the daemon the
   * user had just switched away from.
   *
   * The second rerender is the control: the same deck again must not re-list,
   * or this would pass against a key that changes on every render.
   */
  it("re-lists projects when the daemon changes, even when everything else about it matches", async () => {
    const listProjects = vi.fn(async () => ({ projects: [daemonProject("/home/dev/code/deck", "deck")] }));
    const agents = [agentIn("1", "/home/dev/code/deck")];
    const onDeck = (socketPath: string) => {
      const base = liveSnapshot(agents);
      return { ...base, scheduleRevision: 3, connection: { ...base.connection, socketPath } };
    };
    const base = liveWithProject({ listProjects, snapshot: onDeck("/run/deck-a.sock") });
    const { rerender } = render(<ControlDeck runtime={base} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(0));

    const afterFirst = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: onDeck("/run/deck-b.sock") }} />);
    await waitFor(() => expect(listProjects.mock.calls.length).toBeGreaterThan(afterFirst));

    const afterSecond = listProjects.mock.calls.length;
    rerender(<ControlDeck runtime={{ ...base, snapshot: onDeck("/run/deck-b.sock") }} />);
    await new Promise((settle) => setTimeout(settle, 0));
    expect(listProjects.mock.calls.length).toBe(afterSecond);
  });

  /**
   * Scenario: the connected deck does not advertise the verbs a launch needs, so
   * the orchestration panel says which ones and the Launch button is disabled.
   *
   * PRD #741 M8. This is the mechanism the build stamp is demoted in favour of:
   * the daemon is COMPATIBLE — the wire agreed and the app is connected — and it
   * still cannot do this particular thing, which no version digit or git stamp
   * can express. The reason is the daemon's own, derived from its advertised
   * capability set, so the surface and `DaemonClient`'s refusal cannot disagree.
   */
  it("explains and disables a launch against a daemon that withholds the project verbs", () => {
    const live = runtime({ mode: "live" });
    const withheld = {
      ...live,
      snapshot: {
        ...live.snapshot,
        connection: {
          ...live.snapshot.connection,
          projectActionsReason: "This daemon cannot offer projects or activate orchestrations from here. Agents already running on it stay visible and usable.",
        },
      },
    };
    render(<ControlDeck runtime={withheld} />);
    fireEvent.click(screen.getByRole("button", { name: "Orchestrations" }));

    expect(screen.getByTestId("orchestration-capability-issue")).toHaveTextContent("cannot offer projects or activate orchestrations");
    expect(screen.getByTestId("orchestration-capability-issue")).not.toHaveTextContent("prepare-orchestration");
    // A degraded deck is not a broken one, and the sentence says so.
    expect(screen.getByTestId("orchestration-capability-issue")).toHaveTextContent("stay visible and usable");
    expect(screen.getByTestId("activate-orchestration")).toBeDisabled();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(withheld.runAction).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the stored selection names a daemon that is no longer configured,
   * so the app is on the local deck and connected. The banner appears anyway
   * and says which of the two reasons it was.
   *
   * PRD #741 M7. A `NoRemoteSocket` or `UnknownDeck` fallback leaves the app
   * CONNECTED, so a banner keyed on `status` alone would hide the one thing the
   * user needs to know — and acting on the wrong machine's agents is what a
   * silent substitution costs.
   */
  it("says why it is on the local deck when the stored selection could not be honoured", () => {
    const fellBack = createFixtureSnapshot("connected");
    fellBack.connection = {
      ...fellBack.connection,
      status: "connected",
      deckKind: "local",
      selectionFallback: "the selected deck deck0000000000aa has no remote socket path yet; using the local deck",
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: fellBack })} />);

    expect(screen.getByTestId("selection-fallback")).toHaveTextContent("has no remote socket path yet");
    expect(screen.getByRole("alert")).toHaveTextContent("Using the daemon on this machine");
    // Still a local deck, so the lifecycle controls are still the user's.
    expect(screen.queryByTestId("remote-deck-notice")).not.toBeInTheDocument();
  });

  /**
   * Scenario: the app is talking to a daemon on another machine. Start and
   * Replace are gone and the banner says why Replace is; Stop is disabled while
   * that daemon is not answering. Connected, the same deck's Stop is enabled and
   * names it (issue #1073), and a daemon too old to be stopped from the app
   * leaves Stop disabled with that reason.
   *
   * PRD #741 M7. The Replace refusal already exists: `Endpoint::require_local`
   * makes the operation unreachable by type, and the sentence is its own. Stop
   * on a remote deck goes over the wire verb instead of the pid stop, whose
   * peer-credential lookup would name the local `ssh` client.
   */
  it("disables the daemon lifecycle controls for a remote deck and says why", () => {
    const remote = createFixtureSnapshot("disconnected");
    remote.agents = [];
    remote.connection = {
      ...remote.connection,
      status: "disconnected",
      deckId: "deck-00000000000b0x01",
      deckKind: "remote",
      daemonDetected: true,
      runningAgentCount: 0,
      localOnlyReason:
        "Replace daemon is not available for the remote daemon deploy@build-box: it acts on a process on this machine, which is not the machine that daemon runs on",
    };
    const view = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: remote })} />);

    expect(screen.queryByTestId("start-daemon")).not.toBeInTheDocument();
    expect(screen.queryByTestId("replace-daemon")).not.toBeInTheDocument();
    expect(screen.getByTestId("stop-run")).toBeDisabled();
    expect(screen.getByTestId("stop-run")).toHaveAttribute("title", "Daemon is not connected");
    expect(screen.getByTestId("remote-deck-notice")).toHaveTextContent("acts on a process on this machine");
    view.unmount();

    const answering = { ...remote, connection: { ...remote.connection, status: "connected" as const, socketPath: "deploy@build-box" } };
    const second = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: answering })} />);
    expect(screen.getByTestId("stop-run")).toBeEnabled();
    expect(screen.getByTestId("stop-run")).toHaveAttribute("title", "Stop the daemon on deploy@build-box");
    second.unmount();

    const tooOld = "This daemon is too old to be stopped from this app.";
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: { ...answering, connection: { ...answering.connection, stopDaemonReason: tooOld } } })} />);
    expect(screen.getByTestId("stop-run")).toBeDisabled();
    expect(screen.getByTestId("stop-run")).toHaveAttribute("title", tooOld);
  });

  /// Scenario: Confirm starting a disconnected local daemon on this machine, without a second reconnect action.
  /// While the start is in flight, its confirmation is disabled and the request names that deck.
  it("confirmation-gates an explicit daemon start from the disconnected state", async () => {
    const disconnected = createFixtureSnapshot("disconnected");
    disconnected.agents = [];
    disconnected.connection.disconnectedReason = { kind: "not-running", action: "start-daemon", host: "this machine", message: "No daemon is running on this machine." };
    let releaseStart!: () => void;
    const runAction = vi.fn(() => new Promise<import("./types").DeckActionResult>((resolve) => { releaseStart = () => resolve({ ok: true }); }));
    const live = runtime({ mode: "live", snapshot: disconnected, runAction });
    render(<ControlDeck runtime={live} />);
    fireEvent.click(screen.getByTestId("start-daemon"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("this machine");
    expect(screen.getByRole("alertdialog")).not.toHaveTextContent("local daemon");
    expect(live.runAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(screen.getByRole("button", { name: "Starting…" })).toBeDisabled();
    expect(screen.queryByText("Stopping…")).not.toBeInTheDocument();
    releaseStart();
    await waitFor(() => expect(live.runAction).toHaveBeenCalledWith({ type: "start_daemon", deckId: disconnected.connection.deckId }));
    expect(live.reconnect).not.toHaveBeenCalled();
  });

  /** Scenario: Stops the daemon from the topbar when no agent is selected. */
  it("stops the daemon from the topbar when no agent is selected", async () => {
    const connectedNoAgents = createFixtureSnapshot("connected");
    connectedNoAgents.agents = [];
    connectedNoAgents.stages = [];
    connectedNoAgents.evidence = [];
    const runAction = vi.fn(async () => ({ ok: true }) as import("./types").DeckActionResult);
    const live = runtime({ mode: "live", snapshot: connectedNoAgents, runAction });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByRole("button", { name: "Stop daemon" }));
    expect(live.runAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Stop daemon" }).at(-1)!);

    await waitFor(() => expect(live.runAction).toHaveBeenCalledWith({ type: "stop_daemon", deckId: connectedNoAgents.connection.deckId }));
    expect(screen.getByText("Daemon stopped.")).toBeVisible();
  });

  /** Scenario: Stop daemon from the topbar is refused because an agent would start over after the restart. The dialog turns into "Stop refused" with the daemon's sentence, the agent's line with its reason, and the CLI's way to stop anyway, as the TUI's Stop shows it; no toast repeats it, and OK closes it. */
  it("shows a refused topbar stop in the dialog, in the TUI's words (PRD #1790 R10)", async () => {
    const { StopRefusedError } = await import("./lib/actionError");
    const { STOP_ANYWAY_HINT, STOP_REFUSED_TITLE } = await import("./lib/stopDaemon");
    const connectedNoAgents = createFixtureSnapshot("connected");
    connectedNoAgents.agents = [];
    connectedNoAgents.stages = [];
    connectedNoAgents.evidence = [];
    const summary = "daemon has 1 managed agent(s) running; pass --force to terminate them";
    const line = "coder — starts over without its conversation. The deck cannot resume this agent.";
    const runAction = vi.fn(async (): Promise<import("./types").DeckActionResult> => {
      throw new StopRefusedError([summary, line, STOP_ANYWAY_HINT].join("\n"), summary, [line]);
    });
    const live = runtime({ mode: "live", snapshot: connectedNoAgents, runAction });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByRole("button", { name: "Stop daemon" }));
    fireEvent.click(screen.getAllByRole("button", { name: "Stop daemon" }).at(-1)!);

    const refused = await screen.findByTestId("confirm-refusal");
    expect(within(refused).getByRole("heading")).toHaveTextContent(STOP_REFUSED_TITLE);
    expect(refused).toHaveTextContent(summary);
    expect(within(refused).getByRole("listitem")).toHaveTextContent(line);
    expect(refused).toHaveTextContent(STOP_ANYWAY_HINT);
    expect(screen.getAllByText(summary)).toHaveLength(1);
    fireEvent.click(within(refused).getByRole("button", { name: "OK" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(live.runAction).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Replaces an incompatible zero-agent daemon through an explicit confirmation, on the shared upgrade path. */
  it("replaces an incompatible zero-agent daemon through an explicit confirmation", async () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.stages = [];
    incompatible.evidence = [];
    incompatible.connection = {
      status: "error",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "build mismatch",
      daemonDetected: true,
      runningAgentCount: 0,
    };
    incompatible.connection.deckId = "deck-local";
    const live = runtime({ mode: "live", snapshot: incompatible });
    render(<ControlDeck runtime={live} />);

    expect(screen.getByRole("button", { name: "Stop daemon" })).toBeEnabled();
    fireEvent.click(screen.getByTestId("replace-daemon"));
    expect(live.upgradeDaemon).not.toHaveBeenCalled();
    expect(screen.getByRole("alertdialog")).toHaveTextContent("starts the one that came with this app");
    fireEvent.click(screen.getByTestId("upgrade-start"));

    // PRD #1487 D10: the local deck, through the shared procedure — no
    // `restart_daemon` action exists any more.
    await waitFor(() => expect(live.upgradeDaemon).toHaveBeenCalledWith("deck-local", expect.any(Function)));
    expect(live.runAction).not.toHaveBeenCalled();
    expect(await screen.findByTestId("upgrade-outcome")).toHaveTextContent("now runs 0.45.0");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Daemon replaced");
  });

  /**
   * PRD #1487 D10: Replace daemon is no longer withheld while agents run. The
   * daemon names each one and the dialog asks; Keep current daemon stops
   * nothing and says so.
   */
  /** Scenario: Offers Replace daemon while agents run, names them in the question, and keeps the daemon when told to. */
  it("offers Replace daemon while agents run and asks before stopping them", async () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.connection = {
      status: "error",
      deckId: "deck-local",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "build mismatch",
      daemonDetected: true,
      runningAgentCount: 2,
    };
    const atStake = { agents: [{ id: "1", label: "coder", paneId: "4", cwd: "/work/app" }], roles: [{ paneId: "4", role: "coder", orchestration: "tdd", isOrchestrator: false }] };
    const upgradeDaemon = vi.fn(async (deckId: string, onEvent: (event: UpgradeEvent) => void) => {
      onEvent({ type: "progress", deckId, attemptId: "attempt-1", upgradeId: "upgrade-1", progress: { stage: "installing" } });
      onEvent({ type: "progress", deckId, attemptId: "attempt-1", upgradeId: "upgrade-1", progress: { stage: "restarting" } });
      onEvent({ type: "decision", deckId, attemptId: "attempt-1", upgradeId: "upgrade-1", questionId: 1, atStake, stale: false });
      await new Promise<void>((resolve) => { release = resolve; });
      return { outcome: "installed-not-restarted", fromVersion: "0.44.0", installedVersion: "0.45.0", reason: { kind: "kept-by-user", atStake } } as UpgradeOutcome;
    });
    let release!: () => void;
    const live = runtime({ mode: "live", snapshot: incompatible, upgradeDaemon });
    render(<ControlDeck runtime={live} />);

    expect(textOutsideDisclosures(screen.getByRole("alert"))).toMatch(/2 agents are running on it, and you are shown which before any is stopped/);
    fireEvent.click(screen.getByTestId("replace-daemon"));
    fireEvent.click(screen.getByTestId("upgrade-start"));

    const question = await screen.findByTestId("upgrade-decision");
    expect(question).toHaveTextContent("stops 1 agent and 1 orchestration role");
    expect(within(question).getByTestId("upgrade-at-stake")).toHaveTextContent("Agent coder (pane 4, in /work/app)");
    expect(within(question).getByTestId("upgrade-at-stake")).toHaveTextContent("Role coder of tdd, pane 4");
    fireEvent.click(screen.getByTestId("upgrade-keep-current"));
    expect(live.decideUpgrade).toHaveBeenCalledWith("upgrade-1", 1, "keep-current");
    release();

    const outcome = await screen.findByTestId("upgrade-outcome");
    expect(outcome).toHaveAttribute("data-tone", "neutral");
    expect(outcome).toHaveTextContent("as you chose");
    expect(outcome).toHaveTextContent("Press Replace daemon again when they have finished.");
    fireEvent.click(screen.getByTestId("upgrade-close"));
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
  });

  /** Scenario: Offers Upgrade in the Daemons-screen banner for an older refused remote daemon, and runs it against that deck. */
  it("offers Upgrade in the banner for an older refused remote daemon", async () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.connection = {
      status: "error",
      deckId: "deck-remote",
      socketPath: "dev@build-box",
      deckKind: "remote",
      localOnlyReason: "Replace daemon acts on a process on this machine.",
      message: "This daemon is older than this app.",
      daemonDetected: true,
      runningAgentCount: 0,
      buildStampMismatchOnly: true,
      upgradeOffer: { kind: "offered", from: "0.44.0", to: "0.45.0" },
    };
    const live = runtime({ mode: "live", snapshot: incompatible });
    render(<ControlDeck runtime={live} />);

    const banner = screen.getByRole("alert");
    const buttons = within(banner).getAllByRole("button").map((button) => button.textContent?.trim() ?? "");
    expect(buttons).toEqual(["Upgrade", "Connect anyway", "Reconnect"]);
    expect(textOutsideDisclosures(banner)).toMatch(/Upgrade installs this app's version on that machine/);
    // In the banner, so not on the top bar as well.
    expect(screen.queryByTestId("upgrade-daemon")).not.toBeInTheDocument();
    expect(screen.queryByTestId("replace-daemon")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("upgrade-daemon-banner"));
    expect(screen.getByTestId("upgrade-confirm-body")).toHaveTextContent("installs 0.45.0 on dev@build-box (its daemon runs 0.44.0 now)");
    fireEvent.click(screen.getByTestId("upgrade-start"));
    await waitFor(() => expect(live.upgradeDaemon).toHaveBeenCalledWith("deck-remote", expect.any(Function)));
    expect(await screen.findByTestId("upgrade-outcome")).toHaveTextContent("The daemon on dev@build-box now runs 0.45.0 (it was 0.44.0).");
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Daemon upgraded");
  });

  /** Scenario: Offers Upgrade on the top bar for a connected remote daemon on an older release, and never for one at the app's release. */
  it("offers Upgrade on the top bar only when the crate offers it", () => {
    const connected = createFixtureSnapshot("connected");
    connected.connection = {
      status: "connected",
      deckId: "deck-remote",
      socketPath: "dev@build-box",
      deckKind: "remote",
      message: "Daemon responding",
      daemonDetected: true,
      runningAgentCount: 4,
      upgradeOffer: { kind: "offered", from: "0.44.0", to: "0.45.0" },
    };
    const { unmount } = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: connected })} />);
    expect(screen.getByTestId("upgrade-daemon")).toBeVisible();
    unmount();

    for (const upgradeOffer of [{ kind: "current" }, { kind: "daemon-newer", daemon: "0.46.0" }, { kind: "unknown" }] as const) {
      const current = structuredClone(connected);
      current.connection.upgradeOffer = upgradeOffer;
      const view = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: current })} />);
      expect(screen.queryByTestId("upgrade-daemon"), upgradeOffer.kind).not.toBeInTheDocument();
      view.unmount();
    }
  });

  /**
   * Issue #801. The scenario the app had no answer for: a daemon that agrees on
   * the wire, differs only in its build stamp, and owns live agents — so
   * Replace daemon is correctly refused and used to be the only thing offered.
   */
  /** Scenario: Offers Connect anyway for a stamp-only mismatch even while agents are live. */
  it("offers Connect anyway for a stamp-only mismatch even while agents are live", async () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.stages = [];
    incompatible.evidence = [];
    incompatible.connection = {
      status: "error",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "This daemon is older than this app. The app has not connected, because it could misread some of what this daemon reports. Update the daemon to this app's version.",
      detail: "The daemon lacks these declared compatibility breaks: 505-unsolicited-work-done-label-reworded. Both sides speak protocol 10. Builds: app 0.43.0, daemon 0.42.0.",
      daemonDetected: true,
      runningAgentCount: 9,
      buildStampMismatchOnly: true,
    };
    const runAction = vi.fn(async () => ({ ok: true }) as import("./types").DeckActionResult);
    const reconnect = vi.fn(async () => undefined);
    const live = runtime({ mode: "live", snapshot: incompatible, runAction, reconnect });
    render(<ControlDeck runtime={live} />);

    // PRD #1487 D10: Replace is offered beside it now, and says it will ask
    // before stopping the nine agents rather than being withheld.
    expect(screen.getByTestId("replace-daemon")).toBeVisible();
    const banner = screen.getByRole("alert");
    expect(banner).toHaveTextContent("Incompatible daemon");
    expect(textOutsideDisclosures(banner)).toMatch(/9 agents are running on it, and you are shown which before any is stopped/);

    fireEvent.click(screen.getByTestId("connect-anyway"));
    expect(runAction).not.toHaveBeenCalled();
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("may show some of this daemon's information wrongly");
    expect(dialog.textContent).not.toMatch(/contract|protocol|mismatch|declared|wire|stamp/i);
    fireEvent.click(screen.getAllByRole("button", { name: "Connect anyway" }).at(-1)!);

    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "allow_build_mismatch" }));
    // The crate connects and emits the deck's snapshot itself (issue #1472),
    // so nothing re-establishes the fleet behind it.
    expect(await screen.findByText("Connected anyway. The warning stays at the top of this screen until you quit the app.")).toBeVisible();
    expect(reconnect).not.toHaveBeenCalled();
  });

  /*
   * Found by hand on 2026-10-01 (PR #1451): the banner read `contract mismatch:
   * the daemon is behind this app across 505-…. Protocol 10 matched on both
   * sides, so the frames decode — …` under the title "Desktop bridge error".
   * The banner now titles an incompatible daemon as one, says which side is
   * older in the crate's plain sentence, names every button it renders with
   * what that button does, and keeps the slug and protocol number behind a
   * Technical details disclosure.
   */
  /** Scenario: Explains an incompatible daemon in plain words, names each of its buttons, and keeps the technical detail behind a disclosure. */
  it("explains an incompatible daemon in plain words and names each button it offers", () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.stages = [];
    incompatible.evidence = [];
    incompatible.connection = {
      status: "error",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "This daemon is older than this app. The app has not connected, because it could misread some of what this daemon reports. Update the daemon to this app's version.",
      detail: "The daemon lacks these declared compatibility breaks: 505-unsolicited-work-done-label-reworded. Both sides speak protocol 10. Builds: app 0.43.0, daemon 0.42.0.",
      daemonDetected: true,
      runningAgentCount: 0,
      buildStampMismatchOnly: true,
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: incompatible })} />);

    const banner = screen.getByRole("alert");
    expect(banner).toHaveTextContent("Incompatible daemon");
    expect(banner).not.toHaveTextContent("Desktop bridge error");
    const visible = textOutsideDisclosures(banner);
    expect(visible).toContain("This daemon is older than this app");
    expect(visible).not.toMatch(/contract|protocol|mismatch|handshake|declared|wire|build stamp/i);
    expect(visible).not.toContain("505-unsolicited-work-done-label-reworded");
    const buttons = within(banner).getAllByRole("button").map((button) => button.textContent?.trim() ?? "");
    expect(buttons).toEqual(["Replace daemon", "Connect anyway", "Reconnect"]);
    for (const label of buttons) {
      expect(visible, `the banner explains its "${label}" button`).toMatch(new RegExp(`${label} (uses|tries|goes|stops) `));
    }
    const detail = within(banner).getByTestId("connection-detail");
    expect(detail.tagName).toBe("DETAILS");
    expect(within(detail).getByText("Technical details")).toBeInTheDocument();
    expect(detail).toHaveTextContent("505-unsolicited-work-done-label-reworded");
    expect(detail).toHaveTextContent("Both sides speak protocol 10");
  });

  /**
   * Issue #1472: a click never silently does nothing. When the crate cannot
   * connect after all, its reason is what the user reads, not the success line.
   */
  /** Scenario: Confirms Connect anyway against a daemon that then fails to connect, and shows why instead of announcing a connection. */
  it("says why when Connect anyway does not connect", async () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.connection = {
      status: "error",
      deckId: "local:/tmp/dot-agent-deck.sock",
      socketPath: "/tmp/dot-agent-deck.sock",
      deckKind: "local",
      message: "contract mismatch: the daemon is behind this app across 505-unsolicited-work-done-label-reworded.",
      daemonDetected: true,
      runningAgentCount: 0,
      buildStampMismatchOnly: true,
    };
    const runAction = vi.fn(async () => {
      throw new Error("Could not connect to this daemon: it did not respond as expected, and its card shows what went wrong. The app keeps trying and connects to it as soon as it responds.");
    });
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: incompatible, runAction })} />);

    fireEvent.click(screen.getByTestId("connect-anyway"));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Connect anyway" }));

    await waitFor(() => expect(runAction).toHaveBeenCalledWith({ type: "allow_build_mismatch", deckId: "local:/tmp/dot-agent-deck.sock" }));
    expect(await screen.findByText(/it did not respond as expected/)).toBeVisible();
    expect(screen.queryByText(/Connected anyway\./)).not.toBeInTheDocument();
  });

  /**
   * The load-bearing negative. The protocol check runs first in the desktop
   * crate and is never overridable, so a screen must not put a button on it —
   * pressing one would be refused again and would teach the user that the wire
   * check is negotiable.
   */
  it("never offers Connect anyway for a protocol mismatch", () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.connection = {
      status: "error",
      message: "protocol mismatch: desktop expects 8, deck reports 7",
      daemonDetected: true,
      runningAgentCount: 0,
      buildStampMismatchOnly: false,
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: incompatible })} />);

    expect(screen.queryByTestId("connect-anyway")).not.toBeInTheDocument();
    expect(screen.getByTestId("replace-daemon")).toBeVisible();
  });

  /**
   * The caveat is the price of the override, so it stays on screen: the crate
   * keeps the mismatch in the connection message after connecting, and the
   * banner renders whatever that message says.
   */
  /** Scenario: Keeps the build-mismatch caveat in the banner after connecting anyway. */
  it("keeps the build-mismatch caveat in the banner after connecting anyway", () => {
    const connected = createFixtureSnapshot("connected");
    connected.connection = {
      status: "connected",
      message: "build mismatch: desktop is v0.38.0-50-gf118e99, daemon is v0.39.0. Connected anyway for this session; protocol 8 matched on both sides.",
      daemonDetected: true,
      runningAgentCount: 9,
      buildStampMismatchOnly: true,
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: connected })} />);

    const banner = screen.getByRole("alert");
    expect(banner).toHaveTextContent("Connected to a daemon from a different version");
    expect(banner).toHaveTextContent("Connected anyway for this session");
    // Accepted, not re-offered: the override is already in force.
    expect(screen.queryByTestId("connect-anyway")).not.toBeInTheDocument();
  });

  /**
   * The complement, and the reason the banner cannot simply key on
   * `buildStampMismatchOnly` being defined: an ordinary healthy connection
   * still shows no banner at all.
   */
  /** Scenario: Shows no connection banner for a healthy matching daemon. */
  it("shows no connection banner for a healthy matching daemon", () => {
    const connected = createFixtureSnapshot("connected");
    connected.connection = { status: "connected", message: "Daemon responding", daemonDetected: true, runningAgentCount: 4, buildStampMismatchOnly: false };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: connected })} />);

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  /**
   * Issue #801, the case that used to prompt every day. The stamps differ but
   * name the same release, so the crate connected silently — and the daemon must
   * stay silent too: no banner, and no Connect anyway to press. The complement
   * of the differing-minor test above, which still gets both.
   */
  /** Scenario: Shows no banner when the differing stamps name the same release. */
  it("shows no banner when the differing stamps name the same release", () => {
    const connected = createFixtureSnapshot("connected");
    connected.connection = {
      status: "connected",
      message: "Daemon responding",
      daemonDetected: true,
      runningAgentCount: 9,
      buildStampMismatchOnly: false,
      clientBuildVersion: "0.39.0-49-ga0165f8",
      daemonBuildVersion: "0.39.0-g1ea0fe7",
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: connected })} />);

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByTestId("connect-anyway")).not.toBeInTheDocument();
  });

  /** Scenario: Offers daemon replacement while an incompatible daemon reports live agents, since the replacement now asks first (PRD #1487 D10). */
  it("offers daemon replacement while an incompatible daemon reports live agents", () => {
    const incompatible = createFixtureSnapshot("error");
    incompatible.agents = [];
    incompatible.connection = {
      status: "error",
      deckId: "deck-000000000000dec1",
      message: "build mismatch",
      daemonDetected: true,
      runningAgentCount: 2,
    };
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: incompatible })} />);

    expect(screen.getByTestId("replace-daemon")).toBeVisible();
    expect(screen.getByRole("button", { name: "Stop daemon" })).toBeEnabled();
  });

  /** Scenario: Never reports daemon-start success when the start action fails. */
  it("never reports daemon-start success when the start action fails", async () => {
    const disconnected = createFixtureSnapshot("disconnected");
    disconnected.agents = [];
    const live = runtime({
      mode: "live",
      snapshot: disconnected,
      runAction: vi.fn(async () => { throw new Error("daemon start timed out"); }),
    });
    render(<ControlDeck runtime={live} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);

    await waitFor(() => expect(screen.getByText("daemon start timed out")).toBeVisible());
    expect(live.reconnect).not.toHaveBeenCalled();
    expect(screen.queryByText("Local daemon started and control channel reconnected.")).not.toBeInTheDocument();
  });

  /** Scenario: close the selected agent from the deck toolbar. Its kept-worktree hint appears before confirmation, but a successful stop alone does not claim the directory was kept: that waits for the cleanup broadcast. */
  it("previews a toolbar close without turning its prediction into a kept-worktree notice", async () => {
    const snapshot = createFixtureSnapshot("connected");
    snapshot.agents[0].paneId = "pane-toolbar";
    snapshot.agents[0].incarnation = "process-toolbar";
    const previewWorktreeClose = vi.fn(async () => ({ kept: { path: "/remote/dispatch-toolbar", confirmed_dirty: true }, keepWorktree: null }));
    const rt = runtime({ snapshot, previewWorktreeClose });
    render(<ControlDeck runtime={rt} />);
    fireEvent.click(screen.getByRole("button", { name: "Close Planner" }));
    const dialog = screen.getByRole("alertdialog");
    await waitFor(() => expect(dialog).toHaveTextContent("/remote/dispatch-toolbar"));
    expect(previewWorktreeClose).toHaveBeenCalledWith(FIXTURE_DAEMON_ID, ["pane-toolbar"], "process-toolbar");
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Close agent" })));
    expect(rt.runAction).toHaveBeenCalledWith({ type: "stop_agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-toolbar" });
    expect(screen.queryByTestId("worktree-kept-toast")).toBeNull();
  });

  /** Scenario (issues #1958 and #2436): close the selected dispatched agent from the deck toolbar with "Keep the worktree" ticked; the stop carries the keep. */
  it("closes from the toolbar keeping the worktree", async () => {
    const snapshot = createFixtureSnapshot("connected");
    snapshot.agents[0].paneId = "pane-toolbar";
    snapshot.agents[0].incarnation = "process-toolbar";
    const previewWorktreeClose = vi.fn(async () => ({ kept: null, keepWorktree: "/remote/dispatch-toolbar" }));
    const rt = runtime({ snapshot, previewWorktreeClose });
    render(<ControlDeck runtime={rt} />);
    fireEvent.click(screen.getByRole("button", { name: "Close Planner" }));
    const dialog = screen.getByRole("alertdialog");
    fireEvent.click(await within(dialog).findByRole("checkbox", { name: "Keep the worktree" }));
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Close agent" })));
    expect(rt.runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_agent", deckId: FIXTURE_DAEMON_ID, agentId: "planner", incarnation: "process-toolbar", keepWorktree: true });
  });

  /**
   * Scenario (issue #2436): on the Daemons screen, with a worker (planner, selected) of
   * a two-role orchestration led by builder, and press its toolbar Close. The confirmation
   * leads with Close agent and also offers Close orchestration; pressing
   * Close orchestration sends one `stop_orchestration` over both roles and the
   * screen's notice names the orchestration.
   */
  it("closes the selected role's whole orchestration from the toolbar", async () => {
    const snapshot = createFixtureSnapshot("connected");
    const tab = (roleName: string, roleIndex: number, isStartRole: boolean) => ({ kind: "orchestration" as const, orchestrationId: "orc-2436", name: "review", roleName, roleIndex, isStartRole });
    snapshot.agents = snapshot.agents.filter((agent) => agent.id === "planner" || agent.id === "builder").map((agent) => ({ ...agent, incarnation: "process-a", tab: agent.id === "planner" ? tab("planner", 1, false) : tab("builder", 0, true) }));
    const rt = runtime({ snapshot });
    render(<ControlDeck runtime={rt} />);
    fireEvent.click(screen.getByRole("button", { name: "Close Planner" }));
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("Close agent stops only planner, leaving review one role short; its other roles keep running.");
    expect(within(dialog).getByRole("button", { name: "Close agent" })).toHaveClass("leads");
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Close orchestration" })));
    expect(rt.runAction).toHaveBeenCalledExactlyOnceWith({ type: "stop_orchestration", deckId: FIXTURE_DAEMON_ID, roles: [{ agentId: "builder", name: "builder", incarnation: "process-a" }, { agentId: "planner", name: "planner", incarnation: "process-a" }] });
    expect(await screen.findByText("review close requested.")).toBeInTheDocument();
  });

  /** Scenario: The narrow layout keeps its agent summary visible, then opens the Events drawer on demand. */
  it("keeps the mobile summary visible on first load and opens Events on demand", () => {
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })));

    render(<ControlDeck runtime={runtime()} />);
    expect(screen.queryByTestId("evidence-drawer")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-tile-planner")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Close Planner" })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Events" }));
    expect(screen.getByTestId("evidence-drawer")).toBeVisible();
  });

  // ── The settings surface (PRD #803 M3) and the appearance override (#743 M4)

  it("opens settings from the rail button and from the command palette, and closes three ways", async () => {
    const { unmount } = render(<ControlDeck runtime={runtime()} />);

    // The rail button was a toast stub with no `active` and no test seam; it is
    // a real overlay now, and the sixth one.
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

    // And the command palette.
    fireEvent.keyDown(document.body, { key: "k", metaKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Open settings/ }));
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
    render(<ControlDeck runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    expect(screen.getByTestId("settings-panel")).toBeVisible();

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("settings-panel")).not.toBeInTheDocument());
  });

  /// Scenario: two decks are connected and the second one in the fleet is selected; opening Settings → Substrate reads that deck's settings, not the first deck's.
  it("opens the Substrate section on the selected deck, not the fleet's first", async () => {
    const other = createFixtureSnapshot("connected");
    other.connection = { ...other.connection, deckId: "deck-00000000000000aa" };
    const selected = createFixtureSnapshot("connected");
    const substrate = fixtureSubstrateApi();
    const settings = vi.spyOn(substrate, "settings");
    render(<ControlDeck runtime={runtime({ snapshot: selected, fleet: [other, selected], substrate })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    await act(async () => { fireEvent.click(screen.getByTestId("settings-section-substrate")); });

    expect(settings).toHaveBeenCalledWith(selected.connection.deckId);
    expect(settings).not.toHaveBeenCalledWith("deck-00000000000000aa");
  });

  it("renders the registry's active section, with the column its two sections earn", () => {
    render(<ControlDeck runtime={runtime()} />);
    fireEvent.click(screen.getByTestId("open-settings"));

    // The registry drives what is rendered. This asserted the COLLAPSED layout
    // until PRD #744's Zoom row made it two, and it flipped with no change to
    // the sheet — inverted rather than deleted, because what matters here is
    // still that the real registry reaches the real sheet. The column's own two
    // states stay pinned with stub sections in
    // `components/SettingsSheet.test.tsx`, so this does not become their only
    // coverage. PRD #741's Daemons row took it to three and PRD #802 M4's Voice
    // row to four, PRD #1401's GitHub row to five, and issue #2075's
    // Notifications row to six, and PRD #2662's Substrate row to seven.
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
    render(<ControlDeck runtime={runtime()} />);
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
    render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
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
    const first = render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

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
    render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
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

    render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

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

    render(<ControlDeck runtime={runtime({ getSettings })} />);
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

    render(<ControlDeck runtime={runtime({ getSettings })} />);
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

    render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    await waitFor(() => expect(document.documentElement.hasAttribute("data-theme")).toBe(false));
  });

  it("names the settings file in live mode and admits there is none in the fixture preview", async () => {
    const live = settingsStore(undefined, "/home/dev/.config/dot-agent-deck/desktop.toml");
    const { unmount } = render(<ControlDeck runtime={runtime({ mode: "live", getSettings: live.getSettings, saveSettings: live.saveSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    await waitFor(() => expect(screen.getByTestId("settings-location"))
      .toHaveTextContent("/home/dev/.config/dot-agent-deck/desktop.toml"));
    unmount();

    // The browser preview has no filesystem at all, so it must say so rather
    // than print a plausible-looking path for a file that does not exist.
    const preview = settingsStore();
    render(<ControlDeck runtime={runtime({ mode: "fixture", getSettings: preview.getSettings, saveSettings: preview.saveSettings })} />);
    fireEvent.click(screen.getByTestId("open-settings"));
    const location = await screen.findByTestId("settings-location");
    expect(location).toHaveTextContent(/local storage/i);
    expect(location.textContent).not.toMatch(/desktop\.toml/);
  });

  it("keeps a failed save visible and applied rather than silently reverting it", async () => {
    const store = settingsStore();
    store.saveSettings.mockRejectedValueOnce(new Error("Permission denied"));
    render(<ControlDeck runtime={runtime({ getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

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
    render(<ControlDeck runtime={runtime({ mode: "live", getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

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
    render(<ControlDeck runtime={runtime({ mode: "live", getSettings: store.getSettings, saveSettings: store.saveSettings })} />);

    fireEvent.click(screen.getByTestId("open-settings"));
    await waitFor(() => expect(screen.getByTestId("settings-location")).toHaveTextContent("line 3, column 9"));

    fireEvent.click(screen.getByRole("radio", { name: /Dark/ }));
    await waitFor(() => expect(screen.getByTestId("settings-location"))
      .toHaveTextContent("Stored in /home/dev/.config/dot-agent-deck/desktop.toml"));
  });

  /**
   * Scenario: render the four-agent deck with every tile on its default
   * terminal tab and watch what the daemon tells the bridge. It must declare all
   * four ids in ONE call, because `setShownTerminals` is declarative: four
   * single-id calls would leave three of the four in the bridge's warm set and
   * the bound would start evicting visible panes (PRD #745 M7).
   *
   * `TerminalViewport` is mocked in this file, so nothing here can be asserted
   * from mounted terminals — the bridge call IS the observable.
   */
  /**
   * The `?` overlay is where this app's bindings are listed, so a shortcut it
   * binds and does not list makes the list wrong rather than shorter. The zoom
   * keys need no teaching — that is not what the row is for.
   *
   * Note this overlay is not today a complete list of everything the app binds:
   * the `⌘ K` row below has the same pre-existing gap. That predates PRD #744
   * and is recorded as its Open Question 5 rather than fixed here. The
   * `AgentComposer` Enter/Shift+Enter binding this note used to cite went with
   * the widget in issue #1042; the terminal's own input is the agent CLI's, and
   * the app binds nothing in it.
   */
  it("lists the zoom keys in the shortcut overlay", () => {
    render(<ControlDeck runtime={runtime()} />);
    fireEvent.click(screen.getByRole("button", { name: "Keyboard shortcuts" }));
    const dialog = screen.getByRole("dialog", { name: "Control keys" });
    expect(within(dialog).getByText("Zoom in, out, reset")).toBeVisible();
    // Neutral wording rather than a platform-detected glyph, because either
    // modifier works on either platform (`zoomIntentFromKey` accepts both) so
    // there is nothing to detect. Note the `⌘ K` row above it has the same
    // pre-existing problem and is deliberately left alone — see Open Question
    // 5 in `https://github.com/vfarcic/dot-agent-deck/blob/764d6c144994d546936d879e2fdd624b0e202ec0/prds/done/744-desktop-zoom-text-size.md`.
    expect(within(dialog).getByText("⌘/Ctrl + / − / 0")).toBeVisible();
  });

  it("declares every terminal-tab tile to the bridge in a single call", () => {
    const setShownTerminals = vi.fn(async () => undefined);
    render(<ControlDeck runtime={runtime({ setShownTerminals })} />);

    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenCalledWith([{ deckId: FIXTURE_DAEMON_ID, agentId: "planner" }, { deckId: FIXTURE_DAEMON_ID, agentId: "builder" }, { deckId: FIXTURE_DAEMON_ID, agentId: "reviewer" }, { deckId: FIXTURE_DAEMON_ID, agentId: "tester" }]);
  });

  /**
   * Scenario: switch one tile off its terminal tab and leave the other three
   * alone. Exactly that agent leaves the shown set, and the surviving three are
   * re-declared together in one call — a tile showing a diff is not showing a
   * terminal, and that is the whole signal the bridge has for letting the PTY
   * go warm.
   */
  it("drops exactly the tile switched away from its terminal tab", () => {
    const setShownTerminals = vi.fn(async () => undefined);
    render(<ControlDeck runtime={runtime({ setShownTerminals })} />);

    const tile = screen.getByTestId("agent-tile-builder");
    fireEvent.click(within(tile).getByRole("tab", { name: "Diff" }));

    expect(setShownTerminals).toHaveBeenCalledTimes(2);
    expect(setShownTerminals).toHaveBeenLastCalledWith([{ deckId: FIXTURE_DAEMON_ID, agentId: "planner" }, { deckId: FIXTURE_DAEMON_ID, agentId: "reviewer" }, { deckId: FIXTURE_DAEMON_ID, agentId: "tester" }]);
  });

  /**
   * Scenario: an empty deck. The deck still has to state that it shows no
   * terminal — omitting the call would leave whatever the previous screen
   * declared attached, which is exactly the leak M7 exists to close.
   */
  /**
   * Scenario: the daemon reports one agent whose id contains a newline and the
   * deck renders its tile on the default terminal tab. Agent ids are raw daemon
   * identities, so the id has to reach the bridge whole, as ONE shown terminal.
   * The effect keys on the ids joined by "\n"; reconstructing the array by
   * splitting that key back apart turns one tile into two attach paths, and
   * turns one identity `validate_agent_id` rejects for its control character
   * into two it accepts (PRD #745 M7).
   */
  it("declares an agent id containing a newline as one shown terminal", () => {
    const hostile = createFixtureSnapshot("connected");
    hostile.agents = [{ ...hostile.agents[0], id: "agent-a\nagent-b" }];
    const setShownTerminals = vi.fn(async () => undefined);
    render(<ControlDeck runtime={runtime({ snapshot: hostile, setShownTerminals })} />);

    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenCalledWith([{ deckId: FIXTURE_DAEMON_ID, agentId: "agent-a\nagent-b" }]);
  });

  it("declares an empty shown set when the daemon owns no agents", () => {
    const empty = createFixtureSnapshot("empty");
    const setShownTerminals = vi.fn(async () => undefined);
    render(<ControlDeck runtime={runtime({ snapshot: empty, setShownTerminals })} />);

    expect(setShownTerminals).toHaveBeenCalledTimes(1);
    expect(setShownTerminals).toHaveBeenCalledWith([]);
  });

  /**
   * Scenario: render the daemon against a snapshot mapped from a real daemon DTO
   * — the live path, not the fixture. No attempt count is shown anywhere: the
   * topbar has no ATTEMPT reading, the tile no ATT, and the run-graph node no
   * "att". The branch chip is gone rather than printing the literal
   * "Unavailable" where a branch name belongs (PRD #745 M8).
   */
  it("asserts no attempt count and no branch in live mode", async () => {
    const { mapDesktopSnapshot } = await import("./lib/bridge");
    const snapshot = mapDesktopSnapshot({
      connection: { status: "connected", deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
      agents: [{ id: "7", displayName: "Coder", cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status: "working", toolCount: 3, tab: { kind: "dashboard" } }],
      protocolVersion: 8,
      source: "daemon",
    });
    const { container } = render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);

    // The topbar instrument, the run-graph node and the tile — the three places
    // the fabricated `1` used to surface.
    expect(screen.queryByText("ATTEMPT")).not.toBeInTheDocument();
    expect(screen.getByTestId("workflow-node-agent-7")).not.toHaveTextContent("att");
    expect(screen.queryByText("ATT")).not.toBeInTheDocument();

    // No branch chip at all, and nothing standing in for one.
    expect(container.querySelector(".branch-line svg")).toBeNull();
    expect(container.querySelector(".branch-line")?.textContent).toBe("/tmp/project");
    // Scoped to the branch line on purpose: the daemon still prints its own
    // "Unavailable" for `model` and for the lease footer, which have no daemon
    // source and are not M8's to change. The branch is the one that used to.
    expect(container.querySelector(".repo-context")?.textContent ?? "").not.toContain("Unavailable");
  });

  /**
   * Scenario: a daemon reports a prompt built to attack the screen — every
   * control and bidi codepoint the render seam strips, then 64 KiB of text,
   * which is the per-prompt ceiling `daemon_client.rs` enforces. The snapshot
   * is mapped by the LIVE path and rendered on the daemon, which is the screen
   * the app opens on and the one that renders the prompt through
   * `AgentSession.task`. Nothing raw reaches the DOM: no stripped codepoint in
   * any text node or `title`, and no run of prompt text longer than the budget
   * anywhere on the screen.
   *
   * The M8 audit's first finding. The overview's own hostile-prompt test covers
   * only the overview; this is the default screen, and it was rendering
   * `agent.task` — which M8 had just changed from a hardcoded placeholder into
   * the daemon's free-form prompt — straight into a text node.
   */
  it("puts no raw daemon prompt in the daemon's DOM, however hostile the prompt", async () => {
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

    const { container } = render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);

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
   * right-to-left override, and the connection banner is up because the two
   * builds differ — which for a remote deck is the ordinary session, not an
   * edge case: a released daemon never matches a branch build. The banner's
   * sentence and the rail lamp's hover both render `connection.message`, which
   * embeds that stamp; before PRD #741 final audit F5 both rendered it raw
   * while the two siblings inside the same JSX element did not.
   *
   * The neighbouring prompt test covers this class for a `connected` snapshot
   * with no error, where the banner does not render at all — so this path was
   * uncovered rather than covered elsewhere.
   */
  it("puts no raw daemon build stamp in the connection banner or the rail lamp", async () => {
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

    const { container } = render(<ControlDeck runtime={runtime({ mode: "live", snapshot })} />);

    // The banner is up — otherwise this asserts nothing.
    expect(screen.getByTestId("connection-banner-message")).toBeInTheDocument();
    const rendered = [
      container.textContent ?? "",
      ...Array.from(container.querySelectorAll("[title]")).map((node) => node.getAttribute("title") ?? ""),
    ].join(" ~ ");
    for (const codepoint of stripped) expect(rendered).not.toContain(codepoint);
    // The stamp itself still reaches the user; it is the controls that do not.
    expect(screen.getByTestId("connection-banner-message")).toHaveTextContent("0.38.0-g5a56361");
  });

  /**
   * Scenario: the daemon reports no working directory. The deck's footer still
   * prints its own legacy stand-in word, exactly as before — the M8 audit's cwd
   * fix moved that substitution off the model and onto this render seam, so
   * that a daemon reporting a directory genuinely NAMED "Unavailable" is no
   * longer indistinguishable from one reporting nothing. Nothing the user sees
   * on the daemon changed.
   */
  it("prints the daemon's own stand-in for a working directory the daemon did not report", async () => {
    const { mapDesktopSnapshot } = await import("./lib/bridge");
    const agent = { id: "7", displayName: "Coder", rows: 32, cols: 120, agentType: "claude_code" as const, status: "working" as const, toolCount: 3, tab: { kind: "dashboard" as const } };
    const connection = { status: "connected" as const, deckId: "deck-000000000000dec1", socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" };

    const absent = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: mapDesktopSnapshot({ connection, agents: [agent], protocolVersion: 8, source: "daemon" }) })} />);
    expect(absent.container.querySelector(".agent-footer span:nth-child(2)")?.textContent).toBe("Unavailable");
    expect(absent.container.querySelector(".agent-footer span:nth-child(2)")).not.toHaveAttribute("title");
    absent.unmount();

    // And the collision case the sentinel used to swallow: a real directory of
    // that name reaches the footer as the reported path it is, hover included.
    const reported = render(<ControlDeck runtime={runtime({ mode: "live", snapshot: mapDesktopSnapshot({ connection, agents: [{ ...agent, cwd: "Unavailable" }], protocolVersion: 8, source: "daemon" }) })} />);
    expect(reported.container.querySelector(".agent-footer span:nth-child(2)")).toHaveAttribute("title", "Unavailable");
  });

  /**
   * Issue #1046: a daemon whose `error` is real state, cleared by the same
   * `clearError` the button calls — which is what `useDeckRuntime` gives the
   * app. A fake whose `clearError` were only a spy would let the assertions
   * below pass while the toast stayed on screen for a user, since the toast
   * renders on `notice || error` and re-renders from whatever `error` still is.
   *
   * `overrides` seeds the state a case is about directly rather than driving
   * the flow that produces it: what the dismiss handler decides is a function of
   * the two strings it holds, and the interesting pairs take a project pick or a
   * second action to reach honestly.
   */
  function DeckWithClearableError({ message, overrides }: { message: string; overrides?: Partial<DeckRuntimeState> }) {
    const base = useMemo(() => runtime({ mode: "live", ...overrides }), []);
    const [error, setError] = useState<string | undefined>(message);
    return <ControlDeck runtime={{ ...base, error, clearError: () => setError(undefined) }} />;
  }

  /** A live deck with no daemon, which is what puts the Start daemon button up. */
  function disconnectedLive() {
    const snapshot = createFixtureSnapshot("disconnected");
    snapshot.agents = [];
    return snapshot;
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
   * Scenario: an error is on screen and a notice saying something ELSE arrives
   * over it — a handler translating what it caught, or a failure landing while
   * an older notice is still up. Clicking the X dismisses the notice the user
   * was actually reading and the error takes the toast's place rather than
   * being dropped unread; a second click clears that too. Greptile P1 on PR
   * #1064: the first fix cleared both unconditionally, which silently discarded
   * the half nobody had seen.
   */
  it("reveals an error hiding behind a different notice instead of discarding it", async () => {
    const hidden = "daemon returned error: publish-failed";
    render(<DeckWithClearableError message={hidden} overrides={{
      snapshot: disconnectedLive(),
      runAction: vi.fn(async () => { throw new Error("daemon start timed out"); }),
    }} />);
    expect(await screen.findByText(hidden)).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText("daemon start timed out")).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    expect(await screen.findByText(hidden)).toBeInTheDocument();
    expect(screen.queryByText("daemon start timed out")).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(hidden)).not.toBeInTheDocument());
  });

  /**
   * Scenario: the ordinary failed action, where the notice and the error carry
   * the same string because the handler reported the very cause `runAction`
   * recorded. One click clears the toast for good — clearing the notice alone
   * would leave an identical toast behind, and a click that appears to do
   * nothing is the bug this closes wearing a different hat.
   */
  it("takes an error that says the same thing as the notice with it", async () => {
    const message = "daemon start timed out";
    render(<DeckWithClearableError message={message} overrides={{
      snapshot: disconnectedLive(),
      runAction: vi.fn(async () => { throw new Error(message); }),
    }} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText(message)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(message)).not.toBeInTheDocument());
  });

  /**
   * Scenario: a start fails on the Daemons screen with technical detail, so the
   * toast reads the sentence with the detail appended while `runAction` recorded
   * the sentence alone, and the user clicks the X. The toast stays closed. It
   * used to come straight back as the bare sentence (PR #1623 review): the two
   * strings differed, so dismissing cleared the notice and kept the error.
   *
   * The fake records the error the way `useDeckRuntime`'s `runAction` does —
   * the sentence alone, set before the rejection reaches the handler — since
   * that recording is what the toast fell back to.
   */
  function DeckWithFailingStart({ failure }: { failure: Error }) {
    const base = useMemo(() => runtime({ mode: "live", snapshot: disconnectedLive() }), []);
    const [error, setError] = useState<string | undefined>();
    const runAction = useCallback(async () => {
      setError(failure.message);
      throw failure;
    }, [failure]);
    return <ControlDeck runtime={{ ...base, error, clearError: () => setError(undefined), runAction }} />;
  }

  it("keeps a dismissed start failure with technical detail closed", async () => {
    const { StartDaemonError } = await import("./lib/actionError");
    const sentence = "Could not start the daemon on this machine.";
    const detail = "spawn: No such file or directory";
    render(<DeckWithFailingStart failure={new StartDaemonError(sentence, "start-failed", detail)} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText(`${sentence} (${detail})`)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(`${sentence} (${detail})`)).not.toBeInTheDocument());
    expect(screen.queryByText(sentence)).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Dismiss message")).not.toBeInTheDocument();
  });

  /**
   * Scenario: a start fails with technical detail, but before its rejection
   * reaches the handler a different failure — a reconnect, another action — is
   * recorded in the runtime's one error slot. The toast reports the start; once
   * the user dismisses it, the newer failure is still there and takes its place
   * instead of having been wiped by the start's handler (PR #1623 review: it
   * cleared the shared error unconditionally to keep its own toast closed).
   */
  function DeckWithOvertakenStart({ failure, newer }: { failure: Error; newer: string }) {
    const base = useMemo(() => runtime({ mode: "live", snapshot: disconnectedLive() }), []);
    const [error, setError] = useState<string | undefined>();
    const runAction = useCallback(async () => {
      setError(failure.message);
      setError(newer);
      throw failure;
    }, [failure, newer]);
    return <ControlDeck runtime={{ ...base, error, clearError: () => setError(undefined), runAction }} />;
  }

  it("keeps a newer error recorded while a start failed instead of clearing it", async () => {
    const { StartDaemonError } = await import("./lib/actionError");
    const sentence = "Could not start the daemon on this machine.";
    const detail = "spawn: No such file or directory";
    const newer = "daemon returned error: reconnect-failed";
    render(<DeckWithOvertakenStart failure={new StartDaemonError(sentence, "start-failed", detail)} newer={newer} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText(`${sentence} (${detail})`)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    expect(await screen.findByText(newer)).toBeInTheDocument();
    expect(screen.queryByText(`${sentence} (${detail})`)).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(newer)).not.toBeInTheDocument());
  });

  /**
   * The other half of the same click: the daemon's own notices still clear, and
   * they clear through `setNotice` rather than through the runtime — so a
   * runtime that never errored is not asked to do anything on its behalf.
   */
  /** Scenario: Still dismisses a notice the daemon raised itself. */
  it("still dismisses a notice the daemon raised itself", async () => {
    const started = "Local daemon started and control channel reconnected.";
    render(<ControlDeck runtime={runtime({ mode: "live", snapshot: disconnectedLive() })} />);

    fireEvent.click(screen.getByTestId("start-daemon"));
    fireEvent.click(screen.getAllByRole("button", { name: "Start daemon" }).at(-1)!);
    expect(await screen.findByText(started)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Dismiss message"));

    await waitFor(() => expect(screen.queryByText(started)).not.toBeInTheDocument());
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
        <ControlDeck runtime={{ ...base, error, clearError: () => setError(undefined) }} />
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
  /**
   * The fixture's run graph keeps its own attempt counts: they are legitimate
   * fixture data, and M8's claim is about what LIVE mode presents as fact.
   */
  it("still shows the fixture's own attempt counts on the run graph", () => {
    const { container } = render(<ControlDeck runtime={runtime()} />);

    expect(screen.getByTestId("workflow-node-build")).toHaveTextContent("att 2");
    expect(container.querySelector(".branch-line")).toHaveTextContent("codex/visual-control-deck");
  });

  /**
   * Scenario (#1083): the stored selection is All daemons and the deck under it
   * is the local one, running its fixture agents. The Runs screen shows "Select
   * a daemon to see its runs" — as a note, not an alert — and no tile, terminal
   * or run instrument of the local deck, and the last shown-terminal
   * declaration is empty. Choosing the local deck in the Daemon selector, which
   * stays live, brings the tiles back and stores the choice.
   */
  it("shows Select a daemon on the Runs screen under All daemons, and the selector still switches", async () => {
    const store = settingsStore({ endpoints: { remote: [], selection: "all" } });
    const live = runtime({ mode: "live", getSettings: store.getSettings, saveSettings: store.saveSettings });
    render(<ControlDeck runtime={live} />);

    const note = await screen.findByTestId("deck-select-deck");
    expect(note).toHaveTextContent("Select a daemon to see its runs");
    expect(note.closest("[role='alert']")).toBeNull();
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("All daemons");
    expect(screen.queryByTestId("agent-tile-builder")).toBeNull();
    expect(screen.queryByTestId("terminal-builder")).toBeNull();
    expect(screen.queryByTestId("run-health")).toBeNull();
    expect(screen.queryByTestId("evidence-drawer")).toBeNull();
    await waitFor(() => expect(vi.mocked(live.setShownTerminals).mock.calls.at(-1)?.[0]).toEqual([]));

    fireEvent.click(screen.getByTestId("deck-selector-toggle"));
    fireEvent.click(screen.getByTestId("deck-selector-option-local"));

    await waitFor(() => expect(screen.getByTestId("agent-tile-builder")).toBeVisible());
    expect(screen.queryByTestId("deck-select-deck")).toBeNull();
    expect(store.current.endpoints?.selection).toBe("local");
  });

  /**
   * Scenario (#1083): All daemons is stored and the settings read has not come
   * back, so the webview still holds the defaults, which select the local
   * deck. The crate's snapshot of the local deck arrives marked `allDecks`.
   * The Runs screen shows "Select a daemon" from the first render, and no local
   * tile or terminal is ever declared shown — there is no startup flash.
   */
  it("shows Select a daemon from the first render when the snapshot says All daemons before settings load", () => {
    const live = runtime({
      mode: "live",
      snapshot: { ...createFixtureSnapshot("connected"), allDecks: true },
      getSettings: vi.fn(() => new Promise<never>(() => undefined)),
    });
    render(<ControlDeck runtime={live} />);

    expect(screen.getByTestId("deck-select-deck")).toHaveTextContent("Select a daemon to see its runs");
    expect(screen.queryByTestId("agent-tile-builder")).toBeNull();
    expect(screen.queryByTestId("evidence-drawer")).toBeNull();
    expect(vi.mocked(live.setShownTerminals).mock.calls.every(([targets]) => targets.length === 0)).toBe(true);
  });

  /**
   * Scenario (#1083): on the local deck, pick the daemon's one project and
   * write a task, so the Orchestrations sheet's Activate is enabled (the control).
   * Then select All daemons and reopen it: the sheet says "Select a daemon to
   * activate an orchestration", Activate is disabled and pressing it sends
   * nothing, and the Projects sheet says "Select a daemon to see its projects" without asking
   * any deck for its projects.
   */
  it("never activates an orchestration once All daemons is selected, even with a project already chosen", async () => {
    const live = liveWithProject();
    render(<ControlDeck runtime={live} />);
    await chooseTheOnlyProject();
    expect(screen.getByTestId("activate-orchestration")).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration editor" }));

    fireEvent.click(screen.getByTestId("deck-selector-toggle"));
    fireEvent.click(screen.getByTestId("deck-selector-option-all"));
    await screen.findByTestId("deck-select-deck");
    const listings = vi.mocked(live.listProjects).mock.calls.length;

    fireEvent.click(screen.getByRole("button", { name: "Orchestrations" }));
    expect(screen.getByTestId("orchestration-select-deck")).toHaveTextContent("Select a daemon to activate an orchestration");
    expect(screen.queryByLabelText("Run name")).toBeNull();
    expect(screen.getByTestId("activate-orchestration")).toBeDisabled();
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(vi.mocked(live.runAction).mock.calls.some(([action]) => action.type === "activate_orchestration")).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration editor" }));

    fireEvent.click(screen.getByTestId("open-projects"));
    expect(screen.getByTestId("projects-select-deck")).toHaveTextContent("Select a daemon to see its projects");
    expect(screen.queryByTestId("selected-project")).toBeNull();
    expect(vi.mocked(live.listProjects).mock.calls.length).toBe(listings);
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

/**
 * Issue #1667 — what Reading is told to call each agent: an orchestration
 * agent by its run's title (the overview's group heading) and its name, a
 * standalone agent by its name.
 */
describe("Reading's agent labels", () => {
  beforeEach(() => window.history.replaceState({}, "", "/"));

  /** Scenario: Reading is on with a titled run's coder, an untitled run's coder and a standalone agent on the deck; Reading names the first "prd-1401 Coder", the second by its orchestration's name and "Coder", and the standalone agent by its own name — the same titles the overview shows as the group headings. */
  it("names an orchestration agent by the run title and its name", async () => {
    const coder = (id: string, orchestrationId: string, displayTitle: string | undefined): AgentSession => ({
      ...agentIn(id, "/work/app"),
      displayName: "Coder",
      tab: { kind: "orchestration", orchestrationId, name: "mixed", displayTitle, roleName: "coder", roleIndex: 1, isStartRole: false },
    });
    const solo = { ...agentIn("3", "/work/app"), displayName: "Reviewer" };
    const snapshot = liveSnapshot([coder("1", "run-a", "prd-1401"), coder("2", "run-b", undefined), solo]);
    const settings = settingsStore({ voice: { ...DEFAULT_VOICE_SETTINGS, reading: "on", reading_notice: "shown" } });
    const voiceReadingStart = vi.fn(async (_target: { deckId: string; agentId: string; label: string }) => ({ kind: "started" as const, session: 1 }));
    const live = runtime({
      snapshot,
      ...settings,
      voiceSpeechPlan: vi.fn(async () => ({ kind: "system" as const })),
      voiceReadingStart,
      voiceReadingStop: vi.fn(async () => undefined),
      onVoiceReadingConsentOff: vi.fn(async () => () => undefined),
      onVoiceReadingConsentOn: vi.fn(async () => () => undefined),
    });
    render(<DeckShell runtime={live} />);

    await waitFor(() => expect(voiceReadingStart).toHaveBeenCalledTimes(3));
    const labels = Object.fromEntries(voiceReadingStart.mock.calls.map(([target]) => [target.agentId, target.label]));
    expect(labels).toEqual({ "1": "prd-1401 Coder", "2": "mixed Coder", "3": "Reviewer" });
  });
});
