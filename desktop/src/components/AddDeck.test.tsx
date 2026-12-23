import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DeckShell } from "../App";
import { createFixtureFleet, FIXTURE_DAEMON_ID, fixtureAgentRegistry } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto } from "../lib/bridge";
import type { DeckDirectoryListing, DeckFleet, DeckRuntimeState, NewAgentOptions } from "../types";
import { fixtureClusterSetupApi } from "../lib/clusterSetup";
import { ADD_DECK_AGENT_NAME, AddDeckDialog } from "./AddDeck";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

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
    testEndpoint: vi.fn(),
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

/** The first step's Start: nothing starts before it is pressed (PRD #2662 M9d). */
const START = { name: "Start the agent" } as const;

/** Add a deck opened, and its first step moved to Another machine (SSH), the choice the tests before PRD #2662 M9d were written for. */
async function openOnSsh() {
  fireEvent.click(addDeck());
  fireEvent.click(await screen.findByRole("radio", { name: "Another machine (SSH)" }));
}

async function chooseAgent(name: string) {
  fireEvent.click(await screen.findByRole("button", { name: new RegExp(name, "i") }));
  fireEvent.click(screen.getByRole("button", START));
}

beforeEach(() => {
  window.history.replaceState({}, "", "/");
  window.localStorage.clear();
  window.sessionStorage.clear();
});

describe("Add a deck from the Dashboard", () => {
  /// Scenario: Open the Dashboard with one daemon, then with three configured daemons, with experimental features off. Add a deck is visible without opening a selector or Settings.
  it.each([1, 3])("shows Add a deck with %i daemons", async (count) => {
    await mount(runtime({}, count));
    expect(addDeck()).toBeVisible();
  });

  /// Scenario: The local daemon has a configured launcher and the Dashboard also shows remote daemons. Press Add a deck: the launcher is listed first and chosen, nothing starts until Start the agent, which starts it locally in HOME even when default_dir points elsewhere.
  it("chooses the local default command first and starts it on Start the agent", async () => {
    const current = runtime({ defaultCommand: "devbox run agent", defaultDir: "/projects/unrelated", installedAgents: ["claude", "codex"] });
    await mount(current);
    await openOnSsh();
    const picker = await screen.findByRole("group", { name: "Agent" });
    expect(within(picker).getAllByRole("button")[0]).toHaveAttribute("aria-pressed", "true");
    expect(current.runAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", START));
    await expectStart(current, "devbox run agent");
    expect(current.newAgentOptions).toHaveBeenCalledWith(FIXTURE_DAEMON_ID);
  });

  /// Scenario: No launcher is configured and Codex is the one detected agent. Press Add a deck: Codex is already chosen, and Start the agent starts it on the local daemon.
  it("chooses the single installed agent", async () => {
    const current = runtime({ installedAgents: ["codex"] });
    await mount(current);
    await openOnSsh();
    expect(await screen.findByRole("button", { name: "Codex" })).toHaveAttribute("aria-pressed", "true");
    expect(current.runAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", START));
    await expectStart(current, "codex");
  });

  /// Scenario: Claude and Codex are installed, so Add a deck offers both and Other. Choose Codex, remount the app, and open Add a deck again; Codex remains pre-selected and nothing starts before the user chooses.
  it("offers installed agents and remembers the chosen agent on the next opening", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    const first = await mount(current);
    await openOnSsh();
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

  /// Scenario: No supported agent is installed on this machine. Add a deck explains that, links installation instructions, names the remote add CLI as the manual route on Another machine (SSH), and still offers Other for an undetected launcher.
  it("explains the empty detection result and offers the manual and typed-command routes", async () => {
    const current = runtime();
    await mount(current);
    await openOnSsh();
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
    await openOnSsh();
    fireEvent.click(await screen.findByRole("button", { name: /Other…/i }));
    fireEvent.change(screen.getByRole("textbox", { name: /command/i }), { target: { value: "devbox run custom-agent --model small" } });
    fireEvent.click(screen.getByRole("button", START));
    await expectStart(current, "devbox run custom-agent --model small");
  });

  /// Scenario: Open Add a deck under React StrictMode, choose Codex and start it. The Add a deck dialog closes after the daemon confirms the start, even after development effect replay.
  it("desktop/add-deck/001: closes its own dialog after a successful start under StrictMode", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    render(<StrictMode><DeckShell runtime={current} initialView={{ kind: "overview" }} /></StrictMode>);
    await openOnSsh();
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    fireEvent.click(await within(dialog).findByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", START));
    await expectStart(current, "codex");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
  });

  /// Scenario: Under React StrictMode, choose Codex and receive a rejected start. The dialog shows the daemon's error and lets the user retry, then closes after that retry succeeds.
  it("desktop/add-deck/002: offers a recoverable error and retry after a rejected start under StrictMode", async () => {
    const current = runtime({ installedAgents: ["claude", "codex"] });
    vi.mocked(current.runAction).mockRejectedValueOnce(new Error("The daemon is busy; try again."));
    render(<StrictMode><DeckShell runtime={current} initialView={{ kind: "overview" }} /></StrictMode>);
    await openOnSsh();
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    fireEvent.click(await within(dialog).findByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", START));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The daemon is busy; try again.");
    const retry = within(dialog).getByRole("button", START);
    expect(retry).toBeEnabled();
    expect(within(dialog).getByRole("button", { name: /Cancel/i })).toBeEnabled();
    fireEvent.click(retry);
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
    expect(current.runAction).toHaveBeenCalledTimes(2);
  });

  /// Scenario: The daemon refuses the start of the configured launcher, or of the one installed agent, each chosen for the user. The dialog shows the refusal over the agent picker, so the user can choose another agent or type a command through Other…, and the agent chosen there starts (Greptile, PR #2676). Opened again, the first choice is chosen again: the configured launcher, or Codex, the agent that last started (auditor review R18).
  it.each([
    ["the configured launcher", { defaultCommand: "devbox run agent", installedAgents: ["claude", "codex"] }],
    ["the single installed agent", { installedAgents: ["codex"] }],
  ] as const)("desktop/add-deck/002: a refused start of %s falls back to the picker", async (_, options) => {
    const current = runtime({ ...options, installedAgents: [...options.installedAgents], authoringKinds: ["schedule", "dispatcher", "add-deck", "add-cluster-deck"] });
    vi.mocked(current.runAction).mockResolvedValueOnce({ ok: false, message: "The daemon refused the command." });
    await mount(current);
    await openOnSsh();
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    fireEvent.click(await within(dialog).findByRole("button", START));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The daemon refused the command.");
    expect(within(dialog).getByRole("button", { name: /Other…/i })).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: /Codex/i }));
    fireEvent.click(within(dialog).getByRole("button", START));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Add a deck/i })).not.toBeInTheDocument());
    expect(current.runAction).toHaveBeenCalledTimes(2);
    expect(current.runAction).toHaveBeenLastCalledWith(expect.objectContaining({ type: "start_agent", command: "codex", authoringKind: "add-deck" }));
    // Reopened: the first choice is chosen again, and nothing starts by itself.
    fireEvent.click(addDeck());
    const again = await screen.findByRole("dialog", { name: /Add a deck/i });
    const picker = await within(again).findByRole("group", { name: "Agent" });
    expect(within(picker).getAllByRole("button")[0]).toHaveAttribute("aria-pressed", "true");
    if (!("defaultCommand" in options)) expect(within(again).getByRole("button", { name: /Codex/i })).toHaveAttribute("aria-pressed", "true");
    expect(current.runAction).toHaveBeenCalledTimes(2);
  });

  /// Scenario: Claude and Codex are installed, so Add a deck opens its picker; choose Another machine (SSH). The explanation says the agent stops for what only the user can do, and that a password or sudo prompt is a command the user runs in their own terminal rather than typing a secret into the agent's pane.
  it("desktop/add-deck/004: tells the user a password or sudo prompt is run in their own terminal", async () => {
    await mount(runtime({ installedAgents: ["claude", "codex"] }));
    await openOnSsh();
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
    await openOnSsh();
    fireEvent.click(await screen.findByRole("button", START));
    await waitFor(() => expect(value.runAction).toHaveBeenCalledTimes(1));
    expect(value.runAction).toHaveBeenCalledWith(expect.objectContaining({ displayName: shared, authoringKind: "add-deck" }));
  });
});

/*
 * PRD #2662 M9d — the first step asks where the deck runs, as the TUI's
 * Add a deck does: Another machine (SSH) or a Kubernetes cluster
 * (Substrate), the agent that installs it, and Set it up by hand.
 */
describe("Add a deck's first step", () => {
  const BOTH = ["schedule", "dispatcher", "add-deck", "add-cluster-deck"];

  function withSetup(options: Partial<Options>, setup = fixtureClusterSetupApi()): DeckRuntimeState {
    return { ...runtime(options), clusterSetup: setup };
  }

  /// Scenario: Press Add a deck with Codex installed on a deck that can brief both setup agents. The first step asks where the deck runs, with Kubernetes cluster (Substrate) chosen, explains what the cluster agent asks, offers Set it up by hand, and Start the agent starts Codex with the cluster agent's kind in HOME.
  it("desktop/cluster-setup/001: opens on the cluster and starts the cluster agent with its kind", async () => {
    const current = withSetup({ installedAgents: ["codex"], authoringKinds: BOTH });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(within(dialog).getByRole("group", { name: "Where should the new deck run?" })).toBeVisible();
    expect(within(dialog).getByRole("radio", { name: "Kubernetes cluster (Substrate)" })).toBeChecked();
    expect(within(dialog).getByRole("radio", { name: "Another machine (SSH)" })).not.toBeChecked();
    expect(within(dialog).getByTestId("add-deck-explains")).toHaveTextContent(/^The agent asks which cluster/);
    expect(within(dialog).getByRole("button", { name: /Set it up by hand/ })).toBeEnabled();
    const start = await within(dialog).findByRole("button", START);
    await waitFor(() => expect(start).toBeEnabled());
    fireEvent.click(start);
    await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({
      type: "start_agent", deckId: FIXTURE_DAEMON_ID, authoringKind: "add-cluster-deck", command: "codex", cwd: HOME.path, displayName: ADD_DECK_AGENT_NAME,
    })));
  });

  /// Scenario: The local daemon is from before the cluster agent, so it does not list add-cluster-deck. On Kubernetes cluster (Substrate) Start the agent is off and the dialog says to upgrade the daemon or set it up by hand; Another machine (SSH) still starts the add-deck agent.
  it("desktop/cluster-setup/001: a daemon that cannot brief the cluster agent leaves Start off on the cluster", async () => {
    const current = withSetup({ installedAgents: ["codex"] });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(dialog).findByTestId("add-deck-kind-missing")).toHaveTextContent(/too old.*Set it up by hand/);
    expect(within(dialog).getByRole("button", START)).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Another machine (SSH)" }));
    expect(within(dialog).queryByTestId("add-deck-kind-missing")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: /Set it up by hand/ })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", START));
    await waitFor(() => expect(current.runAction).toHaveBeenCalledWith(expect.objectContaining({ authoringKind: "add-deck", command: "codex" })));
  });

  /// Scenario: The daemon's configured command carries Claude Code's option that skips its questions. On Kubernetes cluster (Substrate) Start the agent is off before anything is asked, with the deck's sentence naming the option; choosing an installed agent without it turns Start back on, and Another machine (SSH) is not checked at all.
  it("desktop/cluster-setup/001: a command that would skip the agent's questions is refused before the start", async () => {
    const current = withSetup({ defaultCommand: "claude --dangerously-skip-permissions", installedAgents: ["codex"], authoringKinds: BOTH });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    expect(await within(dialog).findByTestId("add-deck-blanket")).toHaveTextContent(/^The agent that sets up a deck in a cluster .*without --dangerously-skip-permissions\.$/);
    expect(within(dialog).getByRole("button", START)).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Codex" }));
    await waitFor(() => expect(within(dialog).getByRole("button", START)).toBeEnabled());
    expect(within(dialog).queryByTestId("add-deck-blanket")).toBeNull();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Another machine (SSH)" }));
    fireEvent.click(within(dialog).getByTestId("add-deck-agent-default"));
    expect(within(dialog).queryByTestId("add-deck-blanket")).toBeNull();
    expect(within(dialog).getByRole("button", START)).toBeEnabled();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: The deck refuses a cluster agent's start anyway (a launcher that adds the option itself). The dialog shows the daemon's sentence over the picker, and nothing else is started.
  it("desktop/cluster-setup/001: the daemon's refusal of the start is shown", async () => {
    const current = withSetup({ installedAgents: ["codex"], authoringKinds: BOTH });
    vi.mocked(current.runAction).mockResolvedValueOnce({ ok: false, message: "the agent that sets up a deck in a cluster starts without the options that let it run commands without asking" });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    const start = await within(dialog).findByRole("button", START);
    await waitFor(() => expect(start).toBeEnabled());
    fireEvent.click(start);
    expect(await within(dialog).findByTestId("add-deck-error")).toHaveTextContent(/run commands without asking/);
    expect(within(dialog).getByTestId("add-deck-picker")).toBeVisible();
    expect(current.runAction).toHaveBeenCalledTimes(1);
  });

  /// Scenario: The daemon's configured command starts a program that is no agent the deck knows. On Kubernetes cluster (Substrate) Start the agent is off with the deck's sentence, which does not repeat the command; choosing an installed agent turns Start back on.
  it("desktop/cluster-setup/001: a command that starts no agent the deck knows is refused before the start", async () => {
    const current = withSetup({ defaultCommand: "devbox run my-agent", installedAgents: ["codex"], authoringKinds: BOTH });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    const refusal = await within(dialog).findByTestId("add-deck-blanket");
    expect(refusal).toHaveTextContent(/starts a program that is not an agent DOT Deck knows/);
    expect(refusal).not.toHaveTextContent("my-agent");
    expect(within(dialog).getByRole("button", START)).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Codex" }));
    await waitFor(() => expect(within(dialog).getByRole("button", START)).toBeEnabled());
    expect(within(dialog).queryByTestId("add-deck-blanket")).toBeNull();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: Ask the fixture's check about commands. One that starts an agent the deck knows passes, directly or behind a launcher; any other program is refused, given options or not, and so is an agent's option that skips its questions.
  it("desktop/cluster-setup/001: the fixture's check refuses a program that is no known agent", async () => {
    const { blanketApproval } = fixtureClusterSetupApi();
    for (const command of ["claude", "/usr/local/bin/codex --model x", "devbox run claude", "env pi", "sudo nohup agy"]) {
      expect(await blanketApproval(command), command).toBeUndefined();
    }
    for (const command of ["", "cat", "my-agent", "my-agent --yolo", "devbox run agent", "my-launcher \"claude\"", "awk 'BEGIN{system(\"claude\")}'", "devbox run --env-file .env devin"]) {
      expect(await blanketApproval(command), command).toMatch(/not an agent DOT Deck knows/);
    }
    expect(await blanketApproval("codex --yolo")).toMatch(/without --yolo$/);
  });

  /// Scenario: Ask the fixture's check about commands that set a variable, before the program or through a launcher. Each is refused: the app refuses some of them, by the variable, and the fixture does not tell which.
  it("desktop/cluster-setup/001: the fixture's check refuses a command that sets a variable", async () => {
    const { blanketApproval } = fixtureClusterSetupApi();
    for (const command of ["DEVBOX_CONFIG=./x devbox run claude", "env DEVBOX_CONFIG=./x devbox run claude", "env A=1 pi", "A=1 claude", "devbox run -e A=1 claude"]) {
      expect(await blanketApproval(command), command).toMatch(/not an agent DOT Deck knows/);
    }
  });

  /// Scenario: Press Add a deck, then m: the dialog becomes Add a deck in a Kubernetes cluster, the settings screen; Escape goes back to the first step with the cluster still chosen, and Set it up by hand opens it again.
  it("desktop/cluster-setup/001: m opens Set it up by hand and Escape comes back", async () => {
    const current = withSetup({ installedAgents: ["codex"], authoringKinds: BOTH });
    await mount(current);
    fireEvent.click(addDeck());
    const dialog = await screen.findByRole("dialog", { name: /Add a deck/i });
    await within(dialog).findByTestId("add-deck-picker");
    fireEvent.keyDown(dialog, { key: "m" });
    expect(await screen.findByRole("dialog", { name: "Add a deck in a Kubernetes cluster" })).toBeVisible();
    expect(screen.getByTestId("cluster-setup")).toBeVisible();
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(await screen.findByRole("dialog", { name: /^Add a deck$/ })).toBeVisible();
    expect(screen.getByRole("radio", { name: "Kubernetes cluster (Substrate)" })).toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: /Set it up by hand/ }));
    expect(await screen.findByTestId("cluster-setup")).toBeVisible();
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: On Set it up by hand, press Install and click outside the dialog while it runs. The dialog stays, with the install's progress, and closes on a click outside once the install has finished.
  it("desktop/cluster-setup/008: a click outside does not close the dialog while an install runs", async () => {
    const base = fixtureClusterSetupApi();
    let finish: (() => void) | undefined;
    const setup = {
      ...base,
      install: (...args: Parameters<typeof base.install>) => new Promise<Awaited<ReturnType<typeof base.install>>>((resolve, reject) => { finish = () => void base.install(...args).then(resolve, reject); }),
    };
    const onClose = vi.fn();
    render(<AddDeckDialog runtime={withSetup({ installedAgents: ["codex"], authoringKinds: BOTH }, setup)} onClose={onClose} />);
    fireEvent.click(await screen.findByRole("button", { name: /Set it up by hand/ }));
    await screen.findByTestId("cluster-setup-found-r3v13wdk");
    fireEvent.change(screen.getByLabelText("Deck name"), { target: { value: "team-deck" } });
    fireEvent.change(screen.getByLabelText("Agent CPU"), { target: { value: "2" } });
    fireEvent.change(screen.getByLabelText("Agent memory"), { target: { value: "8Gi" } });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    expect(await screen.findByTestId("cluster-setup-progress")).toBeVisible();
    fireEvent.mouseDown(screen.getByTestId("add-deck-backdrop"));
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByTestId("cluster-setup-progress")).toBeVisible();
    await act(async () => { finish?.(); await Promise.resolve(); await Promise.resolve(); });
    expect(await screen.findByTestId("cluster-setup-added")).toBeVisible();
    fireEvent.mouseDown(screen.getByTestId("add-deck-backdrop"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  /// Scenario: Change install settings' Ask an agent opens Add a deck on the cluster with the sentence that says what to tell the agent.
  it("desktop/cluster-setup/001: opened from Ask an agent, it leads with what to tell the agent", async () => {
    const current = withSetup({ installedAgents: ["codex"], authoringKinds: BOTH });
    render(<AddDeckDialog runtime={current} onClose={vi.fn()} opening={{ where: "cluster", intro: "Start the agent that adds a deck in a cluster on this computer, then tell it the deck and the size." }} />);
    expect(await screen.findByTestId("add-deck-intro")).toHaveTextContent(/tell it the deck and the size/);
    expect(screen.getByRole("radio", { name: "Kubernetes cluster (Substrate)" })).toBeChecked();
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
    const view = render(<AddDeckDialog runtime={current} onClose={onClose} onStarted={onStarted} opening={{ where: "ssh" }} settleMs={SETTLE_MS} appearTimeoutMs={2_000} />);
    // Nothing starts by itself (PRD #2662 M9d): press Start the agent once the first choice is chosen.
    void screen.findByRole("button", START).then((start) => waitFor(() => expect(start).toBeEnabled()).then(() => fireEvent.click(start)));
    const list = (listed: boolean, reach: Reach = "connected") => view.rerender(<AddDeckDialog runtime={{ ...current, fleet: fleetWith(base, listed, reach) }} onClose={onClose} onStarted={onStarted} opening={{ where: "ssh" }} settleMs={SETTLE_MS} appearTimeoutMs={2_000} />);
    return { current, onClose, onStarted, list };
  }

  /// Scenario: The local daemon has a default command, and Start the agent starts it; the daemon accepts. The dialog stays open saying the agent was started while the daemon lists it, and only once the agent has stayed listed does it hand over to the agent's pane; it never closes without opening one.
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

  /// Scenario: Add a deck starts the default command (several agents are installed too); the daemon accepts and lists the agent, and the agent then disappears from the listing before it has stayed up. The dialog stays open over the picker, says the agent stopped as soon as it started and names the command; it opens no pane and does not close.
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

  /// Scenario: Add a deck starts the default command and the daemon lists the agent; then the window loses the local deck for a moment, so its listing is empty, and gets it back with the agent still there. The dialog does not take the lost connection for the agent stopping: it keeps waiting, and then opens the agent's pane. While it waits, its button reads Close, since the agent runs whether or not the dialog stays.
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

  /// Scenario: Add a deck starts the default command and the daemon accepts; then the window loses the local deck and does not get it back. Once the disconnect outlasts the appearance bound, the dialog stops saying the agent is starting: it says the daemon stopped answering, that whether the agent runs is not known, and to look for it on the Dashboard before starting another. It opens no pane, offers no picker and does not close.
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

  /// Scenario: Add a deck starts the one installed agent; the daemon accepts, and the agent is never listed before the appearance bound runs out. The dialog says the agent stopped, instead of closing on an agent nobody can see.
  it("desktop/add-deck/011: an accepted agent that is never listed leaves the dialog open saying so", async () => {
    const { current, onClose, onStarted } = started({ installedAgents: ["codex"] });
    await waitFor(() => expect(current.runAction).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("add-deck-error", {}, { timeout: 4_000 })).toHaveTextContent(/stopped as soon as it started/);
    expect(onStarted).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

});
