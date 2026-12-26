import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { blockedHostsFromDto, blockedLineOf, DEFAULT_DESKTOP_SETTINGS, networkNoteFromDto, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "../lib/bridge";
import type { BlockedHost, BlockedHostTarget, DeckRuntimeState, DeckSnapshot } from "../types";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { ALLOW_AGENT, ALLOW_DECK } from "./BlockedHostsDialog";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import type { PlacedCard } from "../lib/agentCards";
import type { AgentCardEntry } from "../types";
import { AgentCardsDeckBody } from "./AgentCardsGrid";
import { AgentOverview, cardBlocked } from "./AgentOverview";

const now = Date.UTC(2026, 11, 12) / 1000;
beforeEach(() => { vi.spyOn(Date, "now").mockReturnValue(now * 1000); });
afterEach(() => { vi.restoreAllMocks(); });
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
  render(<AgentOverview runtime={runtimeOf(deckOf(hosts), allow)} onNavigate={vi.fn()} />);
  await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toBeInTheDocument());
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { allow };
}

const AGENT = { deckId: "deck-a", agentId: "1", incarnation: "process-a" };

describe("substrate/net/005: blocked hosts in the desktop", () => {
  /** Scenario: the deck lists a Substrate agent whose network refused PyPI and a docs site (PRD #2662 M5a, substrate/net/005), at a fixed clock time so the rendered ages do not depend on the machine's load. Its dashboard row shows "Blocked: pypi.org (+1 more)", the TUI card's words; clicking the line opens the list with each host's count and the two allows; Allow on this deck sends a deck-wide allow, and Allow for this agent, with the second host picked, allows that host for the agent alone. */
  it("shows the line, opens the list and allows for the agent or the deck", async () => {
    const { allow } = await shown([PYPI, DOCS]);
    expect(screen.getByTestId("overview-blocked-line")).toHaveTextContent("Blocked: pypi.org (+1 more)");
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    const dialog = screen.getByTestId("blocked-hosts-dialog");
    expect(dialog).toHaveTextContent("pypi.org 3 times, last 40s ago");
    expect(dialog).toHaveTextContent("docs.example.com 1 time, last 5m ago");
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

  /** Scenario: Allow for this agent is refused because the agent's list is full, then answered that the host is still being allowed (PRD #2662 M5a). The list says the host was not allowed and why, then shows the deck's own sentence about the host as it is, as the TUI's list does. */
  it("says why an allow was refused, and shows the deck's own sentence alone", async () => {
    const { allow } = await shown([PYPI]);
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    const press = async () => { await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); }); };
    allow.mockResolvedValueOnce("the agent's network names 257 hosts");
    await press();
    await waitFor(() => expect(screen.getByTestId("blocked-hosts-status").textContent).toBe("pypi.org was not allowed: the agent's network names 257 hosts"));
    allow.mockResolvedValueOnce("pypi.org is still being allowed for agent 1: it is starting.");
    await press();
    await waitFor(() => expect(screen.getByTestId("blocked-hosts-status").textContent).toBe("pypi.org is still being allowed for agent 1: it is starting."));
  });

  /** Scenario: the deck says a Substrate agent's network was not updated and no host is blocked (PRD #2662 M5a, audit A12-1). The app reads the note and the crate's line from the deck; the row shows "Network not updated", and clicking it opens the list with the deck's sentence above "Nothing this agent looked up was blocked." */
  it("shows a network the deck could not update, with its reason in the list", async () => {
    const note = "The deck's network changed (change 3) and this agent's network was not updated (the cluster refused it).";
    expect(networkNoteFromDto(note, "Network not updated")).toEqual({ networkNote: note, blockedLine: "Network not updated" });
    expect(networkNoteFromDto("  ", "Network not updated")).toEqual({});
    expect(networkNoteFromDto(undefined, "Blocked: x")).toEqual({});
    const deck = deckOf([]);
    const { blockedHosts: _hosts, ...agent } = deck.agents[0];
    deck.agents = [{ ...agent, placement: "Substrate", ...networkNoteFromDto(note, "Network not updated") }];
    const allow = vi.fn(async (): Promise<string | undefined> => undefined);
    render(<AgentOverview runtime={runtimeOf(deck, allow)} onNavigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toHaveTextContent("Network not updated"));
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    expect(screen.getByTestId("blocked-hosts-note")).toHaveTextContent(note);
    expect(screen.getByTestId("blocked-hosts-none")).toBeInTheDocument();
  });

  /** Scenario: the deck says a Substrate agent's network was not updated, in a sentence as long as the deck's real ones (more than 160 characters), and no host is blocked (PRD #2662 M5a, review R14-2). The app keeps the whole sentence, and the list shows it to its last words, the recovery the deck suggests included. */
  it("shows the deck's whole sentence, however long", async () => {
    const note = "The deck's network changed (change 2) and this agent's network was not updated (the agent's network names 257 hosts, more than the 256 Substrate takes in one policy). The deck tries again at its next network change, the next agent start and this agent's restart; allow a host for this agent to reach it now.";
    expect(note.length).toBeGreaterThan(250);
    expect(networkNoteFromDto(note, "Network not updated").networkNote).toBe(note);
    const deck = deckOf([]);
    const { blockedHosts: _hosts, ...agent } = deck.agents[0];
    deck.agents = [{ ...agent, placement: "Substrate", ...networkNoteFromDto(note, "Network not updated") }];
    render(<AgentOverview runtime={runtimeOf(deck, vi.fn(async (): Promise<string | undefined> => undefined))} onNavigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toHaveTextContent("Network not updated"));
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    expect(screen.getByTestId("blocked-hosts-note")).toHaveTextContent(note);
  });

  /** Scenario: the deck reports blocked hosts with one name that is not a host name (PRD #2662 M5a, substrate/net/005). The app keeps the host names, drops the other, and words the line as the crate does. */
  it("reads the deck's hosts safely", () => {
    expect(blockedHostsFromDto([{ host: "pypi.org", count: 2, last: 5 }, { host: "evil‮.com", count: 1, last: 1 }, "x"], "Blocked: pypi.org")).toEqual({ blockedHosts: [{ host: "pypi.org", count: 2, last: 5 }], blockedLine: "Blocked: pypi.org" });
    expect(blockedHostsFromDto(undefined, "Blocked: x")).toEqual({});
    expect(blockedLineOf([PYPI])).toBe("Blocked: pypi.org");
    expect(blockedLineOf([PYPI, DOCS])).toBe("Blocked: pypi.org (+1 more)");
  });
});

describe("substrate/net/005: an allow is for the host and the agent the person sees", () => {
  type Allow = (target: BlockedHostTarget & { host: string }, deck: boolean) => Promise<string | undefined>;
  const EVIL: BlockedHost = { host: "evil.example.com", count: 1, last: now };
  const overview = (deck: DeckSnapshot, allow: Allow) =>
    <AgentOverview runtime={runtimeOf(deck, allow)} onNavigate={vi.fn()} />;
  const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  afterEach(() => { act(() => setDashboardFilter(clearDashboardFilter())); });

  /** Two agents with a blocked host each: the coder (pypi.org) and the reviewer (docs.example.com). */
  const twoAgents = () => {
    const deck = deckOf([PYPI]);
    deck.agents = [...deck.agents, { ...deck.agents[0], id: "2", displayName: "reviewer", blockedHosts: [DOCS], blockedLine: blockedLineOf([DOCS]) }];
    return deck;
  };
  /** An allow whose answers the test gives, one per press, in the order pressed. */
  const answeredByHand = () => {
    const answers: ((refused: string | undefined) => void)[] = [];
    const allow = vi.fn<Allow>(() => new Promise((resolve) => { answers.push(resolve); }));
    return { allow, answer: (press: number, refused: string | undefined) => act(async () => { answers[press]!(refused); await new Promise((resolve) => setTimeout(resolve, 0)); }) };
  };
  const openList = (row: number) => act(async () => { fireEvent.click(screen.getAllByTestId("overview-blocked-line")[row]!); });

  /** Scenario: Allow for this agent is pressed in the coder's Blocked hosts list, the list is closed while the deck has not answered, and the reviewer's list is opened (auditor-4 LOW F1). When the coder's answer arrives, the reviewer's list says nothing about it: no "pypi.org is allowed for this agent" under the reviewer's name. */
  it("does not show a late answer for another agent's list", async () => {
    const { allow, answer } = answeredByHand();
    render(overview(twoAgents(), allow));
    await waitFor(() => expect(screen.getAllByTestId("overview-blocked-line")).toHaveLength(2));
    await openList(0);
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("Allowing pypi.org…");
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-close")); });
    await openList(1);
    expect(screen.getByRole("heading", { name: /reviewer/ })).toBeInTheDocument();

    await answer(0, undefined);
    expect(screen.queryByTestId("blocked-hosts-status")).toBeNull();
    expect(screen.getByTestId("blocked-hosts-dialog")).not.toHaveTextContent("pypi.org");
    expect(allow).toHaveBeenCalledTimes(1);
    expect(allow).toHaveBeenCalledWith({ ...AGENT, host: "pypi.org" }, false);
  });

  /** Scenario: Allow for this agent is pressed in the coder's Blocked hosts list, the list is closed while the deck has not answered, and the coder's list is opened again. When the earlier press's answer arrives, a refusal or a success, the reopened list says nothing about it and its allows can be pressed; an allow pressed in the reopened list is answered there as usual. */
  it("does not show an earlier opening's answer in the same agent's reopened list", async () => {
    const { allow, answer } = answeredByHand();
    render(overview(deckOf([PYPI]), allow));
    await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toBeInTheDocument());
    for (const [press, refused] of ["the agent's list is full", undefined].entries()) {
      await openList(0);
      await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
      await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-close")); });
      await openList(0);
      await answer(press, refused);
      expect(screen.queryByTestId("blocked-hosts-status")).toBeNull();
      expect(screen.getByTestId("blocked-hosts-allow-agent")).toBeEnabled();
      await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-close")); });
    }
    await openList(0);
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    await answer(2, undefined);
    expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("pypi.org is allowed for this agent.");
  });

  /** Scenario: the coder's allow is still waiting when the reviewer's list is opened and its own Allow for this agent pressed (auditor-4 LOW F1). The coder's late refusal neither replaces the reviewer's "Allowing docs.example.com…" nor shows under the reviewer's name; the reviewer's own answer then shows as usual. */
  it("keeps a newer list's own pending allow and answer over a late one", async () => {
    const { allow, answer } = answeredByHand();
    render(overview(twoAgents(), allow));
    await waitFor(() => expect(screen.getAllByTestId("overview-blocked-line")).toHaveLength(2));
    await openList(0);
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-close")); });
    await openList(1);
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("Allowing docs.example.com…");

    await answer(0, "the agent's list is full");
    expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("Allowing docs.example.com…");
    expect(screen.getByTestId("blocked-hosts-dialog")).not.toHaveTextContent("pypi.org");
    expect(screen.getByTestId("blocked-hosts-allow-agent")).toBeDisabled();

    await answer(1, undefined);
    expect(screen.getByTestId("blocked-hosts-status")).toHaveTextContent("docs.example.com is allowed for this agent.");
    expect(allow).toHaveBeenNthCalledWith(2, { deckId: "deck-a", agentId: "2", incarnation: "process-a", host: "docs.example.com" }, false);
  });

  /** Scenario: the Blocked hosts list is open on pypi.org when the agent looks up evil.example.com, which the deck lists first (Qodo 4896924963). pypi.org stays picked and both buttons allow it. When pypi.org leaves the list, nothing is picked and both buttons are off until a host is picked again, rather than allowing the host that took its row. */
  it("keeps the picked host when the list is re-sorted, and picks none when it leaves", async () => {
    const allow = vi.fn<Allow>(async () => undefined);
    const view = render(overview(deckOf([PYPI, DOCS]), allow));
    await waitFor(() => expect(screen.getByTestId("overview-blocked-line")).toBeInTheDocument());
    await act(async () => { fireEvent.click(screen.getByTestId("overview-blocked-line")); });
    expect(screen.getByTestId("blocked-host-pypi.org")).toBeChecked();

    view.rerender(overview(deckOf([EVIL, PYPI, DOCS]), allow));
    expect(screen.getByTestId("blocked-host-pypi.org")).toBeChecked();
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-agent")); });
    expect(allow).toHaveBeenLastCalledWith({ ...AGENT, host: "pypi.org" }, false);

    view.rerender(overview(deckOf([EVIL, DOCS]), allow));
    expect(screen.getByTestId("blocked-host-evil.example.com")).not.toBeChecked();
    expect(screen.getByTestId("blocked-hosts-allow-agent")).toBeDisabled();
    expect(screen.getByTestId("blocked-hosts-allow-deck")).toBeDisabled();
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-host-docs.example.com")); });
    await act(async () => { fireEvent.click(screen.getByTestId("blocked-hosts-allow-deck")); });
    expect(allow).toHaveBeenLastCalledWith({ ...AGENT, host: "docs.example.com" }, true);
  });

});

/** A card the daemon lists for agent `agentId` of process `instance`. */
function cardOf(agentId: string, name: string, instance = "process-a"): PlacedCard {
  const entry = {
    key: `pane-${agentId}/${agentId}`,
    instance_id: instance,
    pane_id: `pane-${agentId}`,
    agent_id: agentId,
    agent_type: null,
    name,
    status: "working",
    needs_you: false,
    needs_you_reasons: [],
    group: null,
    relations: {},
    report: null,
    fields: [],
    questions: [],
    actions: [],
    primary_action_id: null,
    facts: { source: "deck", pull_request: null },
    revision: 1,
    updated_at: "2026-12-10T00:00:00Z",
  } as unknown as AgentCardEntry;
  return { deckId: "deck-a", entry };
}

describe("substrate/net/005: blocked hosts in the Cards view (review R11-2)", () => {
  /** Scenario: the Cards view shows a Substrate coder whose network refused PyPI and a docs site, beside a local reviewer (PRD #2662 M5a review R11-2, CLAUDE.md rule 22). The coder's card carries the table row's "Blocked: pypi.org (+1 more)" and the reviewer's none; clicking the line opens the coder's blocked hosts list with the row's own target. */
  it("shows the Blocked line on the card and opens the same list", () => {
    const agents = [
      { id: "1", daemonId: "deck-a", incarnation: "process-a", blockedLine: blockedLineOf([PYPI, DOCS]) },
      { id: "2", daemonId: "deck-a", incarnation: "process-a" },
    ];
    const openBlockedHosts = vi.fn();
    const controls = { openBlockedHosts };
    render(<AgentCardsDeckBody deckId="deck-a" cards={[cardOf("1", "coder"), cardOf("2", "reviewer")]} needsYouOnly={false} controls={{} as never} blockedOf={(card) => cardBlocked(agents, card.entry, controls)} />);
    const lines = screen.getAllByTestId("agent-card-blocked-line");
    expect(lines).toHaveLength(1);
    expect(lines[0]).toHaveTextContent("Blocked: pypi.org (+1 more)");
    expect(lines[0]!.closest("article")).toHaveTextContent("coder");
    fireEvent.click(lines[0]!);
    expect(openBlockedHosts).toHaveBeenCalledWith(AGENT);
  });

  /** Scenario: the card's Blocked line is looked up as its placement is (PRD #2662 M5a review R11-2): a card of another daemon process's agent under the same id has none, and on a deck that cannot allow hosts the line shows but opens nothing. */
  it("finds the line for the card's own agent and offers no list without allows", () => {
    const agents = [{ id: "1", daemonId: "deck-a", incarnation: "process-a", blockedLine: "Blocked: pypi.org" }];
    expect(cardBlocked(agents, cardOf("1", "coder", "process-b").entry, undefined)).toBeUndefined();
    expect(cardBlocked(agents, cardOf("1", "coder").entry, undefined)).toEqual({ line: "Blocked: pypi.org", target: AGENT });
    render(<AgentCardsDeckBody deckId="deck-a" cards={[cardOf("1", "coder")]} needsYouOnly={false} controls={{} as never} blockedOf={(card) => cardBlocked(agents, card.entry, undefined)} />);
    expect(screen.getByTestId("agent-card-blocked-line").tagName).toBe("SPAN");
  });
});
