import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { PlacedCard } from "../lib/agentCards";
import { createPaneCardsChannel, type PaneCardsView } from "../lib/paneCards";
import type { AgentCardEntry, EndedRole } from "../types";
import { AgentCardPanel } from "./AgentCardPanel";
import { AgentCardsDeckBody } from "./AgentCardsGrid";
import { cardPlacement } from "./AgentOverview";
import { EndedCardPane } from "./EndedCardPane";

/*
 * PRD #2662 (review finding N2, CLAUDE.md rule 22) — the Substrate mark the
 * pane header, the table row and the Cards view show is on the agent pane's
 * Card tab and on the ended pane a kept card opens too, in the same words,
 * and on neither for a local agent.
 */

function card(agentId: string, name: string, overrides: Partial<AgentCardEntry> = {}): PlacedCard {
  const entry = {
    key: `pane-${agentId}/${agentId}`,
    instance_id: "daemon-instance-a",
    pane_id: `pane-${agentId}`,
    agent_id: agentId,
    agent_type: null,
    name,
    status: "stopped",
    needs_you: false,
    needs_you_reasons: [],
    group: { id: "orchestration:o-1", kind: "orchestration", label: "mixed" },
    relations: {},
    report: null,
    fields: [],
    questions: [],
    actions: [],
    primary_action_id: null,
    facts: { source: "deck", pull_request: null },
    revision: 1,
    updated_at: "2026-12-10T00:00:00Z",
    ...overrides,
  } as unknown as AgentCardEntry;
  return { deckId: "deck-a", entry };
}

const CONTROLS = { runCardAction: vi.fn(), openCardReference: vi.fn(), stepAgentCard: vi.fn() };

function paneCards(shown: PlacedCard, ended?: EndedRole) {
  const channel = createPaneCardsChannel();
  const view: PaneCardsView = {
    shownFor: () => true,
    cardFor: (deckId, agentId) => (deckId === shown.deckId && agentId === shown.entry.agent_id ? shown : undefined),
    resultsFor: () => ({}),
    treeFor: () => true,
    endedFor: (asked) => (ended && asked.entry.agent_id === ended.agentId ? ended : undefined),
    notice: undefined,
    controls: CONTROLS,
  };
  channel.set(view);
  return channel;
}

function renderEndedPane(shown: PlacedCard, placementOf?: (card: PlacedCard) => string | undefined, ended?: EndedRole) {
  render(
    <EndedCardPane
      view={{ kind: "agent", deckId: shown.deckId, agentId: shown.entry.agent_id, from: "overview", incarnation: shown.entry.instance_id }}
      paneCards={paneCards(shown, ended)}
      tab="card"
      onTabChange={vi.fn()}
      onClose={vi.fn()}
      placementOf={placementOf}
    />,
  );
}

describe("the Substrate mark on the Card tab and the ended pane (PRD #2662, finding N2)", () => {
  /// Scenario: The Card tab of an agent running in Substrate is open. Its status line shows the violet Substrate mark beside
  /// the status, in the words the card and the pane header use, and its hover says where the agent runs.
  it("marks a Substrate agent on the Card tab's status line", () => {
    render(<AgentCardPanel card={card("4", "reviewer", { status: "working" })} name="reviewer" results={{}} tree controls={CONTROLS} placement="Substrate · reconnecting" />);
    const status = screen.getByTestId("agent-card-panel-status").parentElement!;
    const badge = within(status).getByTestId("agent-card-panel-placement");
    expect(badge).toHaveClass("placement-badge");
    expect(badge).toHaveTextContent("Substrate · reconnecting");
    expect(badge).toHaveAttribute("title", "Runs in Substrate · reconnecting");
  });

  /// Scenario: The Card tab of a local agent is open. Its status line shows the status and no placement mark.
  it("shows no mark on the Card tab of a local agent", () => {
    render(<AgentCardPanel card={card("4", "reviewer", { status: "working" })} name="reviewer" results={{}} tree controls={CONTROLS} />);
    expect(screen.getByTestId("agent-card-panel-status")).toBeInTheDocument();
    expect(screen.queryByTestId("agent-card-panel-placement")).toBeNull();
    expect(document.querySelector(".placement-badge")).toBeNull();
  });

  /// Scenario: The ended pane of a kept card whose agent ran in Substrate is open on its Card tab. Its header carries the same
  /// Substrate mark as a live pane's header, and the Card tab's status line carries it too; both hovers say where it ran, in the
  /// past tense the ended row's mark uses (badge review N-1).
  it("marks a Substrate agent's ended pane in its header and its Card tab", () => {
    const reviewer = card("4", "reviewer");
    const placementOf = vi.fn((shown: PlacedCard) => (shown.entry.agent_id === "4" ? "Substrate" : undefined));
    renderEndedPane(reviewer, placementOf);
    const pane = screen.getByTestId("ended-card-pane");
    const header = pane.querySelector("header")!;
    const badge = within(header).getByTestId("placement-badge-4");
    expect(badge).toHaveClass("placement-badge");
    expect(badge).toHaveTextContent("Substrate");
    expect(badge).toHaveAttribute("title", "Ran in Substrate");
    const panelBadge = within(pane).getByTestId("agent-card-panel-placement");
    expect(panelBadge).toHaveTextContent("Substrate");
    expect(panelBadge).toHaveAttribute("title", "Ran in Substrate");
    expect(placementOf).toHaveBeenCalledWith(reviewer);
  });

  /// Scenario: The ended pane of a kept card whose agent ran locally is open. Neither its header nor its Card tab shows a
  /// placement mark.
  it("shows no mark on a local agent's ended pane", () => {
    renderEndedPane(card("4", "reviewer"), () => undefined);
    const pane = screen.getByTestId("ended-card-pane");
    expect(within(pane).queryByTestId("placement-badge-4")).toBeNull();
    expect(within(pane).queryByTestId("agent-card-panel-placement")).toBeNull();
    expect(pane.querySelector(".placement-badge")).toBeNull();
  });

  /// Scenario: The Cards view and the ended pane look up a card's placement the same way: a card of a listed Substrate agent
  /// gets its badge, a local agent's card none, and a card of another daemon process's agent with the same id none.
  it("finds a card's placement from the deck's listing, as the Cards view does", () => {
    const agents = [
      { id: "4", incarnation: "daemon-instance-a", placement: "Substrate" },
      { id: "5", incarnation: "daemon-instance-a" },
    ];
    expect(cardPlacement(agents, card("4", "reviewer").entry)).toBe("Substrate");
    expect(cardPlacement(agents, card("5", "coder").entry)).toBeUndefined();
    expect(cardPlacement(agents, card("4", "reviewer", { instance_id: "daemon-instance-b" }).entry)).toBeUndefined();
    expect(cardPlacement(agents, card("6", "gone").entry)).toBeUndefined();
  });
});

/** PRD #2662 M3 — the coder role, which ran in Substrate and ended when the deck lost its link for good. */
const LOST_CODER: EndedRole = {
  paneId: "pane-7",
  agentId: "7",
  roleIndex: 1,
  roleName: "coder",
  orchestrationId: "o-1",
  orchestrationName: "mixed",
  reason: "its command exited (code 1)",
  headline: "coder exited: its command exited (code 1)",
  lastOutput: ["[dot-agent-deck] the agent host could not be reached within 120s: Service Unavailable"],
  placement: "Substrate · link lost",
};

describe("an ended Substrate role keeps its mark (PRD #2662 M3)", () => {
  /// Scenario: The Cards view shows the stopped card of a coder that ran in Substrate and ended when the deck lost its link;
  /// the deck no longer lists the agent, so only the ended role says where it ran. The card's status line carries
  /// Substrate · link lost beside its Exited reason, and a local ended role's card carries no mark.
  it("marks the card of an ended Substrate role link lost on the Cards view", () => {
    const local: EndedRole = { ...LOST_CODER, paneId: "pane-8", agentId: "8", roleName: "reviewer", placement: undefined };
    const cards = [card("7", "coder"), card("8", "reviewer")];
    render(<AgentCardsDeckBody deckId="deck-a" cards={cards} needsYouOnly={false} controls={{} as never} endedRoles={[LOST_CODER, local]} placementOf={() => undefined} />);
    const badges = screen.getAllByTestId("agent-card-placement");
    expect(badges).toHaveLength(1);
    expect(badges[0]).toHaveTextContent("Substrate · link lost");
    expect(badges[0]!.closest("article")).toHaveTextContent("coder");
    expect(screen.getAllByTestId("agent-card-details")[0]).toHaveAttribute("aria-label", expect.stringContaining("ran in Substrate · link lost"));
  });

  /// Scenario: The ended pane of that coder's kept card is open on its Card tab. The deck no longer lists the agent, so the
  /// ended role says where it ran: its header and its Card tab both carry Substrate · link lost.
  it("marks an ended Substrate role's pane link lost in its header and its Card tab", () => {
    renderEndedPane(card("7", "coder"), () => undefined, LOST_CODER);
    const pane = screen.getByTestId("ended-card-pane");
    expect(within(pane.querySelector("header")!).getByTestId("placement-badge-7")).toHaveTextContent("Substrate · link lost");
    expect(within(pane).getByTestId("agent-card-panel-placement")).toHaveTextContent("Substrate · link lost");
  });
});
