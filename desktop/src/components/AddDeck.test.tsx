import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DeckShell } from "../App";
import { createFixtureFleet, FIXTURE_DAEMON_ID, fixtureAgentRegistry } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto, type VoiceOutcomeDto } from "../lib/bridge";
import type { DeckDirectoryListing, DeckFleet, DeckRuntimeState, NewAgentOptions } from "../types";
import { ADD_DECK_AGENT_NAME, ADD_DECK_STARTING, AddDeckDialog } from "./AddDeck";
import { fixtureSubstrateApi } from "../lib/substrate";
import { VOICE_ACTIONS } from "../lib/voiceActions";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

// Feed the shell the same resolved action the speech pipeline produces. This
// keeps the test independent of a microphone, model and platform permission.
vi.mock("./VoiceControlPanel", () => ({
  VoiceControlPanel: ({ onDispatch }: { onDispatch: (outcome: Extract<VoiceOutcomeDto, { kind: "dispatch" }>) => void }) => (
    <>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "add a deck", action: "add_daemon", invoke: "addDaemon", params: [], sentence: "Adding a deck." })}>Speak add a deck</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "add a deck using codex", action: "add_deck_with_agent", invoke: "addDeckWithAgent", params: [{ name: "agent", kind: "command_text", spoken: "codex", label: "codex", value: "codex" }], sentence: "Adding a deck using Codex." })}>Speak named add a deck</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "add a deck using claude", action: "add_deck_with_agent", invoke: "addDeckWithAgent", params: [{ name: "agent", kind: "command_text", spoken: "claude", label: "claude", value: "claude" }], sentence: "Adding a deck using Claude." })}>Speak add a deck using Claude</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "set up Substrate", action: "open_substrate_setup", invoke: "openSubstrateSetup", params: [], sentence: "Setting up Substrate." })}>Speak set up Substrate</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "run new agents in Substrate by default", action: "set_default_placement", invoke: "setDefaultPlacement", params: [{ name: "placement", kind: "command_text", spoken: "Substrate", label: "Substrate", value: "substrate" }], sentence: "New agents will run in Substrate." })}>Speak default placement</button>
    </>
  ),
}));

const HOME: Extract<DeckDirectoryListing, { kind: "listing" }> = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false };
// What a daemon's new-agent-options sends: each agent's display name as prose
// (`AgentSpec.display_name`), not the compact card label (`ClaudeCode`).
const AGENTS = [
  { id: "claude", displayName: "Claude Code", defaultCommand: "claude" },
  { id: "codex", displayName: "Codex", defaultCommand: "codex" },
  { id: "opencode", displayName: "OpenCode", defaultCommand: "opencode" },
  { id: "pi", displayName: "Pi", defaultCommand: "pi" },
];

// installedAgents is the additive desktop projection of installed_agents.
// The intersection permits this RED suite to type-check before it is added.
type Options = Extract<NewAgentOptions, { kind: "deck" }> & { installedAgents: string[] };

function runtime(options: Partial<Options> = {}, count = 3): DeckRuntimeState {
  const fleet = createFixtureFleet("fleet").slice(0, count);
  const answer: Options = { kind: "deck", agents: AGENTS, authoringKinds: ["schedule", "dispatcher", "add-deck"], installedAgents: [], ...options };
  let settings = structuredClone(DEFAULT_DESKTOP_SETTINGS);
  if (count > 1) settings = { ...settings, endpoints: { selection: "all", remote: [
    { id: "remote-one", host: "build.example", port: 22 },
    { id: "remote-two", host: "deploy.example", port: 22 },
  ] } };
  return {
    mode: "live", desktopFeatures: fixtureDesktopFeatures(""),
    // A remote snapshot is selected while the local deck is in the fleet:
    // setup must still run on this machine.
    snapshot: fleet.at(-1)!, fleet, terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined), reconnect: vi.fn(async () => undefined),
   
    listDirectories: vi.fn(async () => structuredClone(HOME)),
    newAgentOptions: vi.fn(async () => structuredClone(answer)),
    getSettings: vi.fn(async () => ({ settings: structuredClone(settings) })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => { settings = structuredClone(next); return structuredClone(settings); }),
    testEndpoint: vi.fn(), secretStatus: vi.fn(), storeSecret: vi.fn(), forgetSecret: vi.fn(),
    setZoom: vi.fn(async (level: number) => level),
  } as DeckRuntimeState;
}

async function mount(current: DeckRuntimeState) {
  const view = render(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
  await act(async () => { await Promise.resolve(); });
  return view;
}

const addDeck = () => screen.getByRole("button", { name: /^Add a deck$/i });

async function expectStart(current: DeckRuntimeState, command: string) {
  await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({
    type: "start_agent", deckId: FIXTURE_DAEMON_ID,
    authoringKind: "add-deck", command, cwd: HOME.path,
  })));
  expect(current.runAction).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("dialog", { name: "Add a daemon" })).not.toBeInTheDocument();
}

async function chooseAgent(name: string) {
  fireEvent.click(await screen.findByRole("button", { name: new RegExp(name, "i") }));
  const start = screen.queryByRole("button", { name: /^Start(?: agent)?$/i });
  if (start) fireEvent.click(start);
}

beforeEach(() => {
  window.history.replaceState({}, "", "/");
  window.localStorage.clear();
  window.sessionStorage.clear();
});

describe("Add a deck from the Dashboard", () => {
  /// Scenario: Add a deck, then let that newly added deck connect for the first time without Substrate settings. The app offers setup once; choosing Not now survives reconnecting and remounting the app.
  it("substrate/setup/002: offers Substrate setup once after the new deck connects", async () => {
    const current = runtime({ defaultCommand: "cat" }, 1);
    current.substrate = fixtureSubstrateApi();
    const options = { kind: "deck" as const, agents: AGENTS, authoringKinds: ["add-deck"], defaultCommand: "cat", substrateSetup: { state: "not-set-up" } };
    current.newAgentOptions = vi.fn(async () => options);
    const view = await mount(current);
    fireEvent.click(addDeck());
    await expectStart(current, "cat");
    const added = structuredClone(createFixtureFleet("fleet")[1]);
    added.connection = { ...added.connection, status: "connected", deckId: "deck-0000000000005c01", name: "setup-new-deck" };
    const connected = { ...current, fleet: [...current.fleet, added] };
    view.rerender(<DeckShell runtime={connected} initialView={{ kind: "overview" }} />);
    const prompt = await screen.findByRole("dialog", { name: /Set up Substrate for/ });
    expect(prompt).toHaveTextContent("setup-new-deck");
    expect(within(prompt).getByRole("button", { name: /Set up Substrate/ })).toBeVisible();
    fireEvent.click(within(prompt).getByRole("button", { name: "Not now" }));
    view.rerender(<DeckShell runtime={current} initialView={{ kind: "overview" }} />);
    await act(async () => { await Promise.resolve(); });
    view.rerender(<DeckShell runtime={connected} initialView={{ kind: "overview" }} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByRole("dialog", { name: /Set up Substrate for/ })).toBeNull();
    view.unmount();
    await mount(connected);
    expect(screen.queryByRole("dialog", { name: /Set up Substrate for/ })).toBeNull();
  });

  /// Scenario: Voice asks to set up Substrate on the selected deck. The action registry opens the same visible guide at Cluster without starting an agent.
  it("substrate/setup/002: voice opens the guide through the registry", async () => {
    const current = runtime({}, 1);
    current.substrate = fixtureSubstrateApi();
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak set up Substrate" }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: Voice chooses Substrate for new agents by default. The shared action saves default_runs_in on the selected deck rather than changing a desktop-only preference.
  it("substrate/setup/002: voice saves the selected deck's default placement", async () => {
    const current = runtime({}, 1);
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    current.substrate = api;
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak default placement" }));
    await waitFor(() => expect(set).toHaveBeenCalledWith(FIXTURE_DAEMON_ID, "default_runs_in", "substrate"));
    const saved = await api.settings(FIXTURE_DAEMON_ID);
    expect(saved.state).toBe("answered");
    if (saved.state === "answered") expect(saved.answer.entries.find((e) => e.key === "default_runs_in")?.value).toBe("substrate");
  });

  /// Scenario: Inspect the shared action registry. Opening setup and choosing either default placement are reachable by voice, including the placement choice inside the guide.
  it("substrate/setup/002: registers all three setup voice actions", () => {
    const actions = VOICE_ACTIONS as unknown as Record<string, { voice?: boolean }>;
    for (const id of ["openSubstrateSetup", "setDefaultPlacement", "chooseDefaultPlacement"]) expect(actions[id], id).toMatchObject({ voice: true });
  });
  /// Scenario: Open the Dashboard with one daemon, then with three configured daemons, with experimental features off. Add a deck is visible without opening a selector or Settings.
  it.each([1, 3])("shows Add a deck with %i daemons", async (count) => {
    await mount(runtime({}, count));
    expect(addDeck()).toBeVisible();
  });

  /// Scenario: The local daemon has a configured launcher and the Dashboard also shows remote daemons. Press Add a deck and start that launcher locally in HOME without a picker, even when default_dir points elsewhere.
  it("starts the local default command directly", async () => {
    const current = runtime({ defaultCommand: "devbox run agent", defaultDir: "/projects/unrelated", installedAgents: ["claude", "codex"] });
    await mount(current);
    fireEvent.click(addDeck());
    await expectStart(current, "devbox run agent");
    expect(screen.queryByRole("button", { name: /Other…/i })).not.toBeInTheDocument();
    expect(current.newAgentOptions).toHaveBeenCalledWith(FIXTURE_DAEMON_ID);
  });

  /// Scenario: No launcher is configured and Codex is the one detected agent. Press Add a deck and start Codex on the local daemon without asking the user to choose.
  it("starts the single installed agent directly", async () => {
    const current = runtime({ installedAgents: ["codex"] });
    await mount(current);
    fireEvent.click(addDeck());
    await expectStart(current, "codex");
    expect(screen.queryByRole("button", { name: /Other…/i })).not.toBeInTheDocument();
  });

  /// Scenario: Claude and Codex are installed, so Add a deck offers both and Other. Choose Codex, remount the app, and open Add a deck again; Codex remains pre-selected and nothing starts before the user chooses.
  it("offers installed agents and remembers the chosen agent on the next opening", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    const first = await mount(current);
    fireEvent.click(addDeck());
    expect(await screen.findByRole("button", { name: "Claude Code" })).toBeVisible();
    expect(screen.getByRole("button", { name: /Codex/i })).toBeVisible();
    expect(screen.getByRole("button", { name: /Other…/i })).toBeVisible();
    expect(current.runAction).not.toHaveBeenCalled();
    await chooseAgent("Codex");
    await expectStart(current, "codex");
    first.unmount();
    vi.mocked(current.runAction).mockClear();
    await mount(current);
    fireEvent.click(addDeck());
    expect(await screen.findByRole("button", { name: /Codex/i })).toHaveAttribute("aria-pressed", "true");
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: No supported agent is installed on this machine. Add a deck explains that, links installation instructions, names the remote add CLI as the manual route, and still offers Other for an undetected launcher.
  it("explains the empty detection result and offers the manual and typed-command routes", async () => {
    const current = runtime();
    await mount(current);
    fireEvent.click(addDeck());
    expect(await screen.findByText(/no supported agent/i)).toBeVisible();
    const install = screen.getByRole("link", { name: /install/i });
    expect(install).toHaveAttribute("href", expect.stringMatching(/installation/));
    expect(screen.getByText(/dot-agent-deck remote add/)).toBeVisible();
    expect(screen.getByRole("button", { name: /Other…/i })).toBeVisible();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: With several agents detected, choose Other, type a project-specific launcher, and start it. The exact typed command starts an add-deck agent in HOME on the local daemon.
  it("starts the command typed through Other", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    await mount(current);
    fireEvent.click(addDeck());
    fireEvent.click(await screen.findByRole("button", { name: /Other…/i }));
    fireEvent.change(screen.getByRole("textbox", { name: /command/i }), { target: { value: "devbox run custom-agent --model small" } });
    fireEvent.click(screen.getByRole("button", { name: /^Start(?: agent)?$/i }));
    await expectStart(current, "devbox run custom-agent --model small");
  });

  /// Scenario: The existing add-daemon speech command reaches the Dashboard shell. It starts the same local briefed agent as Add a deck and leaves the daemon-editing form closed.
  it("starts the same briefed agent through the existing voice action", async () => {
    const current = runtime({ defaultCommand: "devbox run voice-agent" });
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak add a deck" }));
    await expectStart(current, "devbox run voice-agent");
  });

  /// Scenario: Open Add a deck under React StrictMode, choose Codex and start it. The Add a deck dialog closes after the daemon confirms the start, even after development effect replay.
  it("desktop/add-deck/001: closes its own dialog after a successful start under StrictMode", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    render(<StrictMode><DeckShell runtime={current} initialView={{ kind: "overview" }} /></StrictMode>);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    fireEvent.click(await within(dialog).findByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Start(?: agent)?$/i }));
    await expectStart(current, "codex");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
  });

  /// Scenario: Under React StrictMode, choose Codex and receive a rejected start. The dialog shows the daemon's error and lets the user retry, then closes after that retry succeeds.
  it("desktop/add-deck/002: offers a recoverable error and retry after a rejected start under StrictMode", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    vi.mocked(current.runAction).mockRejectedValueOnce(new Error("The daemon is busy; try again."));
    render(<StrictMode><DeckShell runtime={current} initialView={{ kind: "overview" }} /></StrictMode>);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    fireEvent.click(await within(dialog).findByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Start(?: agent)?$/i }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The daemon is busy; try again.");
    const retry = within(dialog).getByRole("button", { name: /^Start(?: agent)?$/i });
    expect(retry).toBeEnabled();
    expect(within(dialog).getByRole("button", { name: /Cancel/i })).toBeEnabled();
    fireEvent.click(retry);
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
    expect(current.runAction).toHaveBeenCalledTimes(2);
  });

  /// Scenario: Add a deck starts at once, with the local daemon's configured launcher or with the one installed agent, and the daemon refuses that start. The dialog shows the refusal over the agent picker, so the user can choose another agent or type a command through Other…, and the agent chosen there starts (Greptile, PR #2676). Opened again, the same start is tried first and refused again, and the picker it falls back to has Codex, the agent that last started, already selected (auditor review R18).
  it.each([
    ["the configured launcher", { defaultCommand: "devbox run agent", installedAgents: ["claude", "codex"] }],
    ["the single installed agent", { installedAgents: ["codex"] }],
  ] as const)("desktop/add-deck/002: a refused start of %s falls back to the picker", async (_, options) => {
    const current = runtime({ ...options, installedAgents: [...options.installedAgents] });
    vi.mocked(current.runAction).mockResolvedValueOnce({ ok: false, message: "The daemon refused the command." });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The daemon refused the command.");
    expect(within(dialog).getByRole("button", { name: /Other…/i })).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Start(?: agent)?$/i }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
    expect(current.runAction).toHaveBeenCalledTimes(2);
    expect(current.runAction).toHaveBeenLastCalledWith(expect.objectContaining({ type: "start_agent", command: "codex", authoringKind: "add-deck" }));

    // Reopened: the configured start is still tried first, and refused again.
    const first = "defaultCommand" in options ? options.defaultCommand : "codex";
    vi.mocked(current.runAction).mockResolvedValueOnce({ ok: false, message: "The daemon refused the command again." });
    fireEvent.click(addDeck());
    const again = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(again).findByRole("alert")).toHaveTextContent("The daemon refused the command again.");
    expect(current.runAction).toHaveBeenCalledTimes(3);
    expect(current.runAction).toHaveBeenLastCalledWith(expect.objectContaining({ type: "start_agent", command: first }));
    expect(within(again).getByRole("button", { name: /Codex/i })).toHaveAttribute("aria-pressed", "true");
  });

  /// Scenario: Several supported agents are installed and no default is configured. Say add a deck using Codex either directly or after add a deck has opened the picker; exactly one briefed Codex starts in HOME on the local daemon without another picker interaction.
  it.each([false, true])("desktop/add-deck/003: starts the named installed agent through voice (picker already open: %s)", async (pickerOpen) => {
    const command = "devbox run codex --model mini";
    const current = runtime({
      installedAgents: ["claude", "codex", "pi"],
      agents: AGENTS.map((agent) => agent.id === "codex" ? { ...agent, defaultCommand: command } : agent),
    });
    await mount(current);
    if (pickerOpen) {
      fireEvent.click(screen.getByRole("button", { name: "Speak add a deck" }));
      const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
      expect(await within(dialog).findByRole("button", { name: /Codex/i })).toBeVisible();
      expect(current.runAction).not.toHaveBeenCalled();
    }
    fireEvent.click(screen.getByRole("button", { name: "Speak named add a deck" }));
    await expectStart(current, command);
    expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument();
  });

  /// Scenario: Voice starts Codex and the daemon has not answered yet. A named request for Claude while the dialog is starting is refused; only the original local add-deck agent starts and the dialog closes when that start succeeds.
  it("desktop/add-deck/003: refuses another named voice request while a start is in progress", async () => {
    const current = runtime({ installedAgents: ["claude", "codex", "pi"] });
    let finishStart!: (result: { ok: boolean }) => void;
    vi.mocked(current.runAction).mockImplementation(() => new Promise((resolve) => { finishStart = resolve; }));
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak named add a deck" }));
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({
      type: "start_agent", deckId: FIXTURE_DAEMON_ID,
      authoringKind: "add-deck", command: "codex", cwd: HOME.path,
    }));
    expect(screen.getByRole("dialog", { name: /Add a deck/i })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Speak add a deck using Claude" }));
    await act(async () => { await Promise.resolve(); });
    expect(current.runAction).toHaveBeenCalledTimes(1);
    await act(async () => { finishStart({ ok: true }); });
    await expectStart(current, "codex");
    expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument();
  });

  /// Scenario: Inspect the command table that the voice resolver uses. It offers add a deck using an agent as an action with an agent parameter, so speech can reach the same named-agent start tested in the shell.
  it("desktop/add-deck/003: advertises the named-agent phrase and parameter to the voice resolver", () => {
    const table = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
    const row = table.split(/^\[\[commands\]\]\s*$/m).find((chunk) => /^id\s*=\s*"add_deck_with_agent"/m.test(chunk));
    expect(row, "voice must offer a named-agent add-deck action").toBeDefined();
    expect(row).toMatch(/invoke\s*=\s*"addDeckWithAgent"/);
    expect(row).toMatch(/name\s*=\s*"agent"/);
    expect(row).toMatch(/kind\s*=\s*"command_text"/);
    expect(row).toMatch(/add a deck (?:using|with)/i);
  });

  /// Scenario: Claude and Codex are installed, so Add a deck opens its picker. The explanation says the agent stops for what only the user can do, and that a password or sudo prompt is a command the user runs in their own terminal rather than typing a secret into the agent's pane.
  it("desktop/add-deck/004: tells the user a password or sudo prompt is run in their own terminal", async () => {
    await mount(runtime({ installedAgents: ["claude", "codex"] }));
    fireEvent.click(addDeck());
    const dialog = await screen.findByTestId("add-deck-dialog");
    expect(dialog).toHaveTextContent("stops for anything only you can do: a password or sudo prompt is a command it gives you to run in your own terminal.");
    expect(dialog).not.toHaveTextContent(/type it into|into the pane|in this pane/i);
  });

  /// Scenario: Claude Code, Codex and OpenCode are installed and no default command is configured. Press Add a deck; the picker's buttons read each agent's name as the user knows it, "Claude Code" with its space, then Codex, OpenCode and Other….
  it("desktop/add-deck/007: names each agent in the picker as the product is written", async () => {
    await mount(runtime({ installedAgents: ["claude", "codex", "opencode"] }));
    fireEvent.click(addDeck());
    const picker = await screen.findByRole("group", { name: "Agent" });
    const names = within(picker).getAllByRole("button").map((button) => button.textContent);
    expect(names).toEqual(["Claude Code", "Codex", "OpenCode", "Other…"]);
    expect(within(picker).getByRole("button", { name: "Claude Code" })).toBeVisible();
  });

  /// Scenario: Read the agent registry the daemon is built from and the desktop fixture's copy of it. Every agent's display name, the text the picker prints, is the same in both, so a fixture capture shows the names a live deck sends.
  it("desktop/add-deck/007: the fixture registry carries the daemon registry's display names", () => {
    const source = readFileSync(resolve("../src/agent_registry.rs"), "utf8");
    const registry = [...source.matchAll(/^\s*display_name: "([^"]+)",\s*\n\s*detect_basenames: &\["([^"]+)"/gm)].map(([, name, id]) => ({ id, name }));
    expect(registry.find((agent) => agent.id === "claude")?.name).toBe("Claude Code");
    expect(fixtureAgentRegistry().map(({ id, displayName }) => ({ id, name: displayName }))).toEqual(registry);
  });

  /// Scenario: Read the name `remote setup` gives the agent, from the Rust source, and press Add a deck with one agent installed. The started agent carries that same name, so its card reads the same whichever client or command started it.
  it("desktop/add-deck/008: names the started agent as remote setup does", async () => {
    const source = readFileSync(resolve("../src/remote_setup.rs"), "utf8");
    const shared = /pub const DISPLAY_NAME: &str = "([^"]+)";/.exec(source)?.[1];
    expect(shared).toBe("add a deck");
    expect(ADD_DECK_AGENT_NAME).toBe(shared);

    const value = runtime({ installedAgents: ["codex"] });
    await mount(value);
    fireEvent.click(addDeck());
    await waitFor(() => expect(value.runAction).toHaveBeenCalledTimes(1));
    expect(value.runAction).toHaveBeenCalledWith(expect.objectContaining({ displayName: shared, authoringKind: "add-deck" }));
  });
});

/*
 * Reported 2026-12-07 — Add a deck flashed and nothing appeared: the daemon
 * accepted the start, the dialog closed, and the agent exited a moment later,
 * so its row vanished. These drive the dialog itself, with a fleet the test
 * edits and short settle and appearance bounds; `driver/add-deck.test.ts`
 * covers the same in the real window against a real daemon.
 */
describe("Add a deck watches the agent it started", () => {
  const AGENT_ID = "41";
  const SETTLE_MS = 300;

  const INCOMPATIBLE = "This machine's daemon runs 0.51.8, and this app needs 0.52.0.";
  type Reach = "connected" | "disconnected" | "incompatible";

  /** The fixture fleet with the started agent added to, or left out of, the local deck; a local deck that is not `connected` lists nothing, as a failed read does, and an incompatible one carries its sentence as the app shows an incompatible daemon. */
  function fleetWith(base: DeckFleet, listed: boolean, reach: Reach = "connected"): DeckFleet {
    return base.map((deck) => {
      if (deck.connection.deckId !== FIXTURE_DAEMON_ID) return deck;
      if (reach === "disconnected") return { ...deck, connection: { ...deck.connection, status: "disconnected" }, agents: [] };
      if (reach === "incompatible") return { ...deck, connection: { ...deck.connection, status: "error", daemonDetected: true, message: INCOMPATIBLE }, agents: [] };
      if (!listed) return deck;
      return { ...deck, agents: [...deck.agents, { ...deck.agents[0], id: AGENT_ID, incarnation: undefined }] };
    });
  }

  function started(options: Partial<Options>) {
    const current = runtime(options);
    vi.mocked(current.runAction).mockResolvedValue({ ok: true, agentId: AGENT_ID });
    const base = current.fleet;
    const onClose = vi.fn();
    const onStarted = vi.fn();
    const view = render(<AddDeckDialog runtime={current} onClose={onClose} onStarted={onStarted} settleMs={SETTLE_MS} appearTimeoutMs={2_000} />);
    const list = (listed: boolean, reach: Reach = "connected") => view.rerender(<AddDeckDialog runtime={{ ...current, fleet: fleetWith(base, listed, reach) }} onClose={onClose} onStarted={onStarted} settleMs={SETTLE_MS} appearTimeoutMs={2_000} />);
    return { current, onClose, onStarted, list };
  }

  /// Scenario: The local daemon has a default command, so Add a deck starts it at once and the daemon accepts. The dialog stays open saying the agent was started while the daemon lists it, and only once the agent has stayed listed does it hand over to the agent's pane; it never closes without opening one.
  it("desktop/add-deck/010: opens the started agent's pane once it has stayed up", async () => {
    const { current, onClose, onStarted, list } = started({ defaultCommand: "devbox run agent" });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("add-deck-waiting")).toHaveTextContent("devbox run agent");
    list(true);
    expect(onStarted).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: /Add a deck/i })).toBeVisible();
    await waitFor(() => expect(onStarted).toHaveBeenCalledWith({ deckId: FIXTURE_DAEMON_ID, agentId: AGENT_ID }));
    expect(onStarted).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: Add a deck starts the default command at once (several agents are installed too); the daemon accepts and lists the agent, and the agent then disappears from the listing before it has stayed up. The dialog stays open over the picker, says the agent stopped as soon as it started and names the command; it opens no pane and does not close. A named voice request while it waits is refused with the starting sentence.
  it("desktop/add-deck/011: an agent gone right after its start leaves the dialog open saying so", async () => {
    const { current, onClose, onStarted, list } = started({ defaultCommand: "devbox run agent", installedAgents: ["claude", "codex"] });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    await screen.findByTestId("add-deck-waiting");
    list(true);
    // Listed long enough for the watch to see it, not long enough to settle.
    await new Promise((settle) => setTimeout(settle, SETTLE_MS / 2));
    list(false);
    const alert = await screen.findByTestId("add-deck-error", {}, { timeout: 500 });
    expect(alert).toHaveTextContent(/stopped as soon as it started/);
    expect(alert).toHaveTextContent("devbox run agent");
    expect(alert).toHaveTextContent(HOME.path);
    expect(screen.getByTestId("add-deck-picker")).toBeVisible();
    await new Promise((settle) => setTimeout(settle, SETTLE_MS * 2));
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: Add a deck starts the default command at once and the daemon lists the agent; then the window loses the local deck for a moment, so its listing is empty, and gets it back with the agent still there. The dialog does not take the lost connection for the agent stopping: it keeps waiting, and then opens the agent's pane. While it waits, its button reads Close, since the agent runs whether or not the dialog stays.
  it("desktop/add-deck/011: a deck the window briefly cannot read is not the agent stopping", async () => {
    const { current, onClose, onStarted, list } = started({ defaultCommand: "devbox run agent" });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    await screen.findByTestId("add-deck-waiting");
    expect(screen.getByTestId("add-deck-cancel")).toHaveTextContent("Close");
    list(true);
    await new Promise((settle) => setTimeout(settle, SETTLE_MS / 2));
    list(false, "disconnected");
    await new Promise((settle) => setTimeout(settle, SETTLE_MS));
    expect(screen.queryByTestId("add-deck-error")).toBeNull();
    expect(screen.getByTestId("add-deck-waiting")).toBeVisible();
    // Past the settle bound while offline, and still no pane: only a deck the window can read hands over.
    expect(onStarted).not.toHaveBeenCalled();
    list(true);
    await waitFor(() => expect(onStarted).toHaveBeenCalledWith({ deckId: FIXTURE_DAEMON_ID, agentId: AGENT_ID }));
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: Add a deck starts the default command at once and the daemon accepts; then the window loses the local deck and does not get it back. Once the disconnect outlasts the appearance bound, the dialog stops saying the agent is starting: it says the daemon stopped answering, that whether the agent runs is not known, and to look for it on the Dashboard before starting another. It opens no pane, offers no picker and does not close.
  it("desktop/add-deck/011: a deck that stays unreachable ends the wait saying the agent's state is not known", async () => {
    const { current, onClose, onStarted, list } = started({ defaultCommand: "devbox run agent", installedAgents: ["claude", "codex"] });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    await screen.findByTestId("add-deck-waiting");
    list(true);
    list(false, "disconnected");
    const blocked = await screen.findByTestId("add-deck-blocked", {}, { timeout: 4_000 });
    expect(blocked).toHaveTextContent(/stopped answering/);
    expect(blocked).toHaveTextContent("devbox run agent");
    expect(screen.queryByTestId("add-deck-waiting")).toBeNull();
    expect(screen.queryByTestId("add-deck-picker")).toBeNull();
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: Add a deck starts the default command and the daemon lists the agent; then this machine's daemon is replaced by a build the app refuses, and stays so past the appearance bound. The dialog says the daemon is now one the app cannot use, carries the app's own sentence about why, sends the user to the Dashboard to fix it and says the agent's state is not known; it offers no picker and opens no pane.
  it("desktop/add-deck/011: a daemon that turns incompatible while it waits ends the wait saying so", async () => {
    const { current, onClose, onStarted, list } = started({ defaultCommand: "devbox run agent", installedAgents: ["claude", "codex"] });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    await screen.findByTestId("add-deck-waiting");
    list(true);
    list(false, "incompatible");
    const blocked = await screen.findByTestId("add-deck-blocked", {}, { timeout: 4_000 });
    expect(blocked).toHaveTextContent(/cannot use/);
    expect(blocked).toHaveTextContent(INCOMPATIBLE);
    expect(blocked).toHaveTextContent(/Dashboard/);
    expect(blocked).not.toHaveTextContent(/stopped answering/);
    expect(screen.queryByTestId("add-deck-picker")).toBeNull();
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: Add a deck starts the default command and the daemon lists the agent; the window then shows the local deck disconnected, and the clock passes the appearance bound before the dialog's watch gets its next turn (as when the webview holds its timers back). On that first turn the dialog ends the wait saying the daemon stopped answering, rather than starting the wait over.
  it("desktop/add-deck/011: an outage the window already showed is timed from when it showed it", async () => {
    const realNow = performance.now.bind(performance);
    let ahead = 0;
    const now = vi.spyOn(performance, "now").mockImplementation(() => realNow() + ahead);
    try {
      const { current, onStarted, list } = started({ defaultCommand: "devbox run agent" });
      await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
      await screen.findByTestId("add-deck-waiting");
      list(true);
      list(false, "disconnected");
      ahead += 2_100;
      expect(await screen.findByTestId("add-deck-blocked", {}, { timeout: 600 })).toHaveTextContent(/stopped answering/);
      expect(onStarted).not.toHaveBeenCalled();
    } finally {
      now.mockRestore();
    }
  });

  /// Scenario: Add a deck starts the one installed agent at once; the daemon accepts, and the agent is never listed before the appearance bound runs out. The dialog says the agent stopped, instead of closing on an agent nobody can see.
  it("desktop/add-deck/011: an accepted agent that is never listed leaves the dialog open saying so", async () => {
    const { current, onClose, onStarted } = started({ installedAgents: ["codex"] });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("add-deck-error", {}, { timeout: 4_000 })).toHaveTextContent(/stopped as soon as it started/);
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  /// Scenario: While Add a deck waits for the agent it started, voice names another agent. The dialog refuses with the starting sentence and starts nothing else.
  it("desktop/add-deck/011: refuses a named voice request while it waits for the started agent", async () => {
    const current = runtime({ defaultCommand: "devbox run agent", installedAgents: ["codex"] });
    vi.mocked(current.runAction).mockResolvedValue({ ok: true, agentId: AGENT_ID });
    const requests: { current: ((agent: string) => string | undefined) | undefined } = { current: undefined };
    render(<AddDeckDialog runtime={current} onClose={vi.fn()} onStarted={vi.fn()} voiceRequests={requests} settleMs={SETTLE_MS} appearTimeoutMs={60_000} />);
    await screen.findByTestId("add-deck-waiting");
    expect(requests.current?.("codex")).toBe(ADD_DECK_STARTING);
    expect(current.runAction).toHaveBeenCalledTimes(1);
  });
});
