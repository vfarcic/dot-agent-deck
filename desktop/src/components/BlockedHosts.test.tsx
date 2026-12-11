import type { ComponentProps } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { blockedHostsFromDto, blockedLineOf, DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "../lib/bridge";
import { dispatchVoiceAction, VOICE_ACTIONS, type VoiceDispatchContext, type VoiceOverviewContext } from "../lib/voiceActions";
import type { BlockedHost, BlockedHostTarget, DeckRuntimeState, DeckSnapshot } from "../types";
import { ALLOW_AGENT, ALLOW_DECK, ROLE_HINT } from "./BlockedHostsDialog";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { AgentOverview, BLOCKED_SEVERAL } from "./AgentOverview";

const now = Math.floor(Date.now() / 1000);
const PYPI: BlockedHost = { host: "pypi.org", count: 3, last: now - 40 };
const DOCS: BlockedHost = { host: "docs.example.com", count: 1, last: now - 300 };

/** A deck whose agent `1` runs in Substrate with `hosts` blocked. */
function deckOf(hosts: BlockedHost[]): DeckSnapshot {
  const snapshot = createFixtureSnapshot("connected");
  const [first] = snapshot.agents;
  return {
    ...snapshot,
    connection: { ...snapshot.connection, deckId: "deck-a", incarnation: "process-a" },
    agents: [{ ...first, id: "1", daemonId: "deck-a", displayName: "coder", incarnation: "process-a", placement: "Substrate · blocked", blockedHosts: hosts, blockedLine: blockedLineOf(hosts) }],
  };
}

function runtimeOf(deck: DeckSnapshot, allow: (target: BlockedHostTarget & { host: string }, deck: boolean) => Promise<string | undefined>): DeckRuntimeState {
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return {
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures(""),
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
    allowSubstrateHost: allow,
  } as unknown as DeckRuntimeState;
}

async function shown(hosts: BlockedHost[]) {
  const allow = vi.fn(async (_target: BlockedHostTarget & { host: string }, _deck: boolean): Promise<string | undefined> => undefined);
  const channel: { current: Partial<VoiceOverviewContext> | undefined } = { current: undefined };
  render(<AgentOverview runtime={runtimeOf(deckOf(hosts), allow)} onNavigate={vi.fn()} voiceChannel={channel as ComponentProps<typeof AgentOverview>["voiceChannel"]} />);
  await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toBeInTheDocument());
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { allow, channel };
}

const AGENT = { deckId: "deck-a", agentId: "1", incarnation: "process-a" };

describe("substrate/net/005: blocked hosts in the desktop", () => {
  /** Scenario: the deck lists a Substrate agent whose network refused PyPI and a docs site (PRD #2662 M5a, substrate/net/005). Its dashboard row shows "Blocked: pypi.org (+1 more)", the TUI card's words; clicking the line opens the list with each host's count, the role hint and the two allows; Allow on this deck sends a deck-wide allow, and Allow for this agent, with the second host picked, allows that host for the agent alone. */
  it("shows the line, opens the list and allows for the agent or the deck", async () => {
    const { allow } = await shown([PYPI, DOCS]);
    expect(screen.getByTestId("overview-blocked-line")).toHaveTextContent("Blocked: pypi.org (+1 more)");
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    const dialog = screen.getByTestId("blocked-hosts-dialog");
    expect(dialog).toHaveTextContent("pypi.org 3 times, last 40s ago");
    expect(dialog).toHaveTextContent("docs.example.com 1 time, last 5m ago");
    expect(dialog).toHaveTextContent(ROLE_HINT);
    expect(screen.getByTestId("blocked-hosts-allow-agent")).toHaveTextContent(ALLOW_AGENT);
    expect(screen.getByTestId("blocked-hosts-allow-deck")).toHaveTextContent(ALLOW_DECK);
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-deck")); });
    expect(allow).toHaveBeenLastCalledWith({ ...AGENT, host: "pypi.org" }, true);
    await waitFor(() => expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("pypi.org is allowed on this deck."));
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-host-docs.example.com")); });
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    expect(allow).toHaveBeenLastCalledWith({ ...AGENT, host: "docs.example.com" }, false);
    await waitFor(() => expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("docs.example.com is allowed for this agent."));
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-close")); });
    expect(screen.queryByTestId("blocked-hosts-dialog")).toBeNull();
  });

  /** Scenario: "allow the blocked site" is said for an agent with one blocked host (PRD #2662 M5a, substrate/net/005): that host is allowed for the agent alone, never the deck. Said for an agent with two, it allows nothing and opens the list to pick one, since host names are not dictated. */
  it("allows the only host by voice, for the agent alone", async () => {
    const one = await shown([PYPI]);
    const reportRefused = vi.fn();
    await act(async () => { dispatchVoiceAction("allowBlockedHost", { ...one.channel.current, reportRefused } as unknown as VoiceDispatchContext, {} as Parameters<typeof dispatchVoiceAction>[2]); });
    expect(one.allow).toHaveBeenCalledWith({ ...AGENT, host: "pypi.org" }, false);
    expect(reportRefused).not.toHaveBeenCalled();
  });

  it("opens the list when the agent has several blocked hosts", async () => {
    const several = await shown([PYPI, DOCS]);
    await act(async () => { dispatchVoiceAction("allowBlockedHost", { ...several.channel.current } as unknown as VoiceDispatchContext, {} as Parameters<typeof dispatchVoiceAction>[2]); });
    expect(several.allow).not.toHaveBeenCalled();
    expect(screen.getByTestId("blocked-hosts-dialog")).toBeInTheDocument();
    expect(BLOCKED_SEVERAL).toContain("say which agent");
  });

  /** Scenario: the deck reports blocked hosts with one name that is not a host name (PRD #2662 M5a, substrate/net/005). The app keeps the host names, drops the other, and words the line as the crate does. The registry's allow for this agent speaks; the deck-wide allow and the list's open and close carry written reasons instead. */
  it("reads the deck's hosts safely and keeps the registry honest", () => {
    expect(blockedHostsFromDto([{ host: "pypi.org", count: 2, last: 5 }, { host: "evil‮.com", count: 1, last: 1 }, "x"], "Blocked: pypi.org")).toEqual({ blockedHosts: [{ host: "pypi.org", count: 2, last: 5 }], blockedLine: "Blocked: pypi.org" });
    expect(blockedHostsFromDto(undefined, "Blocked: x")).toEqual({});
    expect(blockedLineOf([PYPI])).toBe("Blocked: pypi.org");
    expect(blockedLineOf([PYPI, DOCS])).toBe("Blocked: pypi.org (+1 more)");
    expect(VOICE_ACTIONS.allowBlockedHost.voice).toBe(true);
    for (const id of ["allowBlockedHostOnDeck", "openBlockedHosts", "closeBlockedHosts"] as const) expect(VOICE_ACTIONS[id].no_voice.length).toBeGreaterThan(40);
  });
});
