import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DeckShell } from "../App";
import { createFixtureFleet, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto, type VoiceOutcomeDto } from "../lib/bridge";
import { fixtureSubstrateApi } from "../lib/substrate";
import type { DeckDirectoryListing, DeckRuntimeState, NewAgentOptions } from "../types";

/*
 * PRD #2662 M5c — the Set up Substrate guide reached by voice through the
 * real shell: `open_substrate_setup` said while New agent or Settings →
 * Substrate is open drives THAT surface's guide, on the deck it shows.
 */

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>synthetic terminal</pre> }));

// Feed the shell the resolved action the speech pipeline produces.
vi.mock("./VoiceControlPanel", () => ({
  VoiceControlPanel: ({ onDispatch }: { onDispatch: (outcome: Extract<VoiceOutcomeDto, { kind: "dispatch" }>) => void }) => (
    <>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "set up Substrate", action: "open_substrate_setup", invoke: "openSubstrateSetup", params: [], sentence: "Setting up Substrate." })}>Speak set up Substrate</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "run new agents in Substrate by default", action: "set_default_placement", invoke: "setDefaultPlacement", params: [{ name: "placement", kind: "command_text", spoken: "Substrate", label: "Substrate", value: "substrate" }], sentence: "Saving." })}>Speak default placement</button>
      <button onClick={() => onDispatch({ kind: "dispatch", transcript: "sign Claude Code in with my subscription", action: "set_claude_sign_in", invoke: "setClaudeSignIn", params: [{ name: "method", kind: "command_text", spoken: "my subscription", label: "my subscription", value: "my subscription" }], sentence: "Claude Code in Substrate will sign in with my subscription from the next agent start." })}>Speak Claude subscription</button>
    </>
  ),
}));

const HOME: Extract<DeckDirectoryListing, { kind: "listing" }> = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false };
const AGENTS = [{ id: "claude", displayName: "Claude Code", defaultCommand: "claude" }];

/** Two connected decks, the remote one selected; New agent's options come from `options`. */
function runtime(options: (deckId: string) => Promise<NewAgentOptions>): DeckRuntimeState {
  const fleet = createFixtureFleet("fleet").slice(0, 2);
  let settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { selection: "all", remote: [{ id: "remote-one", host: "build.example", port: 22 }] } };
  return {
    mode: "live", desktopFeatures: fixtureDesktopFeatures(""),
    snapshot: fleet.at(-1)!, fleet, terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined), reconnect: vi.fn(async () => undefined),
    listDirectories: vi.fn(async () => structuredClone(HOME)),
    newAgentOptions: vi.fn(options),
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

/** The title of the step the guide `guide` shows. */
const stepTitle = (guide: HTMLElement) => within(guide).getByTestId("substrate-setup-step").textContent?.split(" · ")[1];

/** Press the guide's Next until its last step shows. */
async function toLastStep(guide: HTMLElement) {
  for (let at = 0; at < 7 && stepTitle(guide) !== "Test connection"; at += 1) {
    // Wait for the deck's proposals, which Next saves.
    if (stepTitle(guide) === "Cluster") await waitFor(() => expect(within(guide).getByRole("textbox", { name: "context" })).not.toHaveValue(""));
    if (stepTitle(guide) === "Addresses") await waitFor(() => expect(within(guide).getByRole("textbox", { name: "control_api" })).not.toHaveValue(""));
    fireEvent.click(within(guide).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(within(guide).queryByRole("button", { name: "Saving…" })).toBeNull());
  }
  await waitFor(() => expect(stepTitle(guide)).toBe("Test connection"));
}

beforeEach(() => {
  window.history.replaceState({}, "", "/");
  window.localStorage.clear();
  window.sessionStorage.clear();
});

describe("Set up Substrate by voice over an open surface (PRD #2662 M5c)", () => {
  /// Scenario: Two decks, the remote one selected. Open New agent, choose the local deck and use its home directory, then say "set up Substrate". New agent's own guide opens on the local deck (not the shell's on the selected one); after a passing check, Finish returns to New agent with its options read again and Substrate chosen in Run in.
  it("substrate/setup/002: voice opens New agent's own guide on its deck and Finish chooses Substrate", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const options = async (deckId: string): Promise<NewAgentOptions> => {
      const shown = await api.settings(deckId);
      const ready = shown.state === "answered" && shown.answer.entries.some((entry) => entry.key === "control_api" && entry.source === "set");
      return ready
        ? { kind: "deck", agents: AGENTS, authoringKinds: [], substrate: true }
        : { kind: "deck", agents: AGENTS, authoringKinds: [], substrateSetup: { state: "not-set-up" } };
    };
    const newAgentOptions = vi.fn(options);
    const current = runtime(newAgentOptions);
    current.substrate = api;
    await mount(current);
    fireEvent.click(screen.getByTestId("overview-new-agent"));
    const dialog = await screen.findByTestId("new-agent-dialog");
    // Choose the local deck, which is not the one selected in the shell.
    const localRow = await waitFor(() => {
      const row = within(screen.getByTestId("new-agent-deck-list")).getAllByRole("option").find((option) => option.getAttribute("data-deck-id") === FIXTURE_DAEMON_ID || option.textContent?.includes("this machine"));
      expect(row).toBeDefined();
      return row!;
    });
    fireEvent.click(localRow);
    await waitFor(() => expect(screen.getByTestId("new-agent-current-path").textContent).toBe(HOME.path));
    fireEvent.keyDown(screen.getByTestId("new-agent-directory-list"), { key: " " });
    await within(dialog).findByRole("button", { name: "Set up Substrate…" });
    const before = newAgentOptions.mock.calls.length;

    fireEvent.click(screen.getByRole("button", { name: "Speak set up Substrate" }));

    const guide = await screen.findByTestId("substrate-setup");
    await within(guide).findByText("Cluster", { exact: true });
    // One guide, New agent's: the shell opened none of its own.
    expect(screen.getAllByTestId("substrate-setup")).toHaveLength(1);
    const set = vi.spyOn(api, "set");
    await toLastStep(guide);
    expect(set.mock.calls.every(([deckId]) => deckId === FIXTURE_DAEMON_ID), "every step saved on New agent's deck").toBe(true);
    expect(set).toHaveBeenCalled();
    expect(set.mock.calls.some(([deckId]) => deckId === FIXTURE_REMOTE_DAEMON_ID)).toBe(false);
    fireEvent.click(within(guide).getByRole("button", { name: "Test connection" }));
    await waitFor(() => expect(within(guide).getByRole("button", { name: "Finish" })).toBeEnabled());
    fireEvent.click(within(guide).getByRole("button", { name: "Finish" }));

    await waitFor(() => expect(screen.queryByTestId("substrate-setup")).toBeNull());
    expect(newAgentOptions.mock.calls.length).toBeGreaterThan(before);
    await waitFor(() => expect(screen.getByTestId("new-agent-run-in-substrate")).toHaveAttribute("aria-pressed", "true"));
    expect(current.runAction).not.toHaveBeenCalled();
  });

  /// Scenario: Two decks, the remote one selected. Open Settings → Substrate, choose the local deck in its Deck selector, then say "set up Substrate". The guide opens on the local deck the section shows, not the selected one.
  it("substrate/setup/002: voice opens the Substrate section's guide on the deck it shows", async () => {
    const api = fixtureSubstrateApi();
    const current = runtime(async () => ({ kind: "deck", agents: AGENTS, authoringKinds: [] }));
    current.substrate = api;
    await mount(current);
    fireEvent.click(screen.getByTestId("open-settings"));
    await act(async () => { fireEvent.click(screen.getByTestId("settings-section-substrate")); });
    await act(async () => {
      fireEvent.change(await screen.findByRole("combobox", { name: /Deck/ }), { target: { value: FIXTURE_DAEMON_ID } });
    });
    await screen.findByRole("button", { name: "Set up Substrate…" });
    const settings = vi.spyOn(api, "settings");

    fireEvent.click(screen.getByRole("button", { name: "Speak set up Substrate" }));

    const guide = await screen.findByTestId("substrate-setup");
    await within(guide).findByText("Cluster", { exact: true });
    expect(screen.getAllByTestId("substrate-setup")).toHaveLength(1);
    expect(settings.mock.calls.map(([deckId]) => deckId)).toContain(FIXTURE_DAEMON_ID);
    expect(settings.mock.calls.map(([deckId]) => deckId)).not.toContain(FIXTURE_REMOTE_DAEMON_ID);
  });

  /// Scenario: Say "set up Substrate" on the dashboard, so the guide opens on Cluster, then say "run new agents in Substrate by default". The guide moves to Where agents run and shows Substrate pressed, saved on the selected deck.
  it("substrate/setup/002: set_default_placement with the guide open moves it to Where agents run", async () => {
    const api = fixtureSubstrateApi();
    const current = runtime(async () => ({ kind: "deck", agents: AGENTS, authoringKinds: [] }));
    current.substrate = api;
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak set up Substrate" }));
    const guide = await screen.findByTestId("substrate-setup");
    await within(guide).findByText("Cluster", { exact: true });

    fireEvent.click(screen.getByRole("button", { name: "Speak default placement" }));

    await waitFor(() => expect(stepTitle(guide)).toBe("Where agents run"));
    await waitFor(() => expect(within(guide).getByRole("button", { name: "Substrate" })).toHaveAttribute("aria-pressed", "true"));
    const shown = await api.settings(FIXTURE_REMOTE_DAEMON_ID);
    expect(shown.state === "answered" && shown.answer.entries.find((entry) => entry.key === "default_runs_in")?.value).toBe("substrate");
  });

  /// Scenario: With no guide open, say "sign Claude Code in with my subscription" on the dashboard. The selected deck's claude_sign_in is saved as subscription; no guide opens.
  it("substrate/setup/002: set_claude_sign_in with no guide open saves the selected deck's sign-in", async () => {
    const api = fixtureSubstrateApi();
    const current = runtime(async () => ({ kind: "deck", agents: AGENTS, authoringKinds: [] }));
    current.substrate = api;
    await mount(current);

    fireEvent.click(screen.getByRole("button", { name: "Speak Claude subscription" }));

    await waitFor(async () => {
      const shown = await api.settings(FIXTURE_REMOTE_DAEMON_ID);
      expect(shown.state === "answered" && shown.answer.entries.find((entry) => entry.key === "claude_sign_in")?.value).toBe("subscription");
    });
    const other = await api.settings(FIXTURE_DAEMON_ID);
    expect(other.state === "answered" && other.answer.entries.find((entry) => entry.key === "claude_sign_in")?.source).toBe("default");
    expect(screen.queryByTestId("substrate-setup")).toBeNull();
  });

  /// Scenario: Say "set up Substrate" on the dashboard, so the guide opens on Cluster, then say "sign Claude Code in with my subscription". The guide moves to Credentials, shows Subscription pressed with the claude_token_secret field, and the selected deck's claude_sign_in is saved.
  it("substrate/setup/002: set_claude_sign_in with the guide open moves it to Credentials", async () => {
    const api = fixtureSubstrateApi();
    const current = runtime(async () => ({ kind: "deck", agents: AGENTS, authoringKinds: [] }));
    current.substrate = api;
    await mount(current);
    fireEvent.click(screen.getByRole("button", { name: "Speak set up Substrate" }));
    const guide = await screen.findByTestId("substrate-setup");
    await within(guide).findByText("Cluster", { exact: true });

    fireEvent.click(screen.getByRole("button", { name: "Speak Claude subscription" }));

    await waitFor(() => expect(stepTitle(guide)).toBe("Credentials"));
    await waitFor(() => expect(within(guide).getByRole("button", { name: "Subscription" })).toHaveAttribute("aria-pressed", "true"));
    expect(within(guide).getByRole("textbox", { name: "claude_token_secret" })).toBeVisible();
    const shown = await api.settings(FIXTURE_REMOTE_DAEMON_ID);
    expect(shown.state === "answered" && shown.answer.entries.find((entry) => entry.key === "claude_sign_in")?.value).toBe("subscription");
  });

  /// Scenario: Open Settings → Substrate, press Set up Substrate…, and press Escape in the guide. The guide closes and Settings stays open under it.
  it("substrate/setup/002: Escape in the guide opened from Settings closes only the guide", async () => {
    const current = runtime(async () => ({ kind: "deck", agents: AGENTS, authoringKinds: [] }));
    current.substrate = fixtureSubstrateApi();
    await mount(current);
    fireEvent.click(screen.getByTestId("open-settings"));
    await act(async () => { fireEvent.click(screen.getByTestId("settings-section-substrate")); });
    fireEvent.click(await screen.findByRole("button", { name: "Set up Substrate…" }));
    const guide = await screen.findByTestId("substrate-setup");
    await within(guide).findByText("Cluster", { exact: true });

    // Focus can be on the page rather than in the guide (a Next that disabled itself while saving drops it).
    fireEvent.keyDown(document.body, { key: "Escape" });

    await waitFor(() => expect(screen.queryByTestId("substrate-setup")).toBeNull());
    expect(screen.getByTestId("settings-panel")).toBeVisible();
  });
});
