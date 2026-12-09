import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import words from "../../../tests/fixtures/inbox-display.json";
import { AgentTile } from "./AgentTile";
import { mapDesktopSnapshot, type DesktopSnapshotDto } from "../lib/bridge";
import { INBOX_ATTENTION_TUI_HINT, INBOX_WORDS } from "../lib/inboxWords";
import type { AgentSession } from "../types";

vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>terminal</pre> }));

// PRD #1666 §6.4–§6.5, §11: the tile's half of the both-client card. The TUI's
// card prints the same words from `src/inbox_display.rs`, and the shared
// fixture pins them to each other.
const first = "m-k3xzq2ab-0f3c9a71d2e4b850";
const second = "m-k3xzq2ab-0f3c9a71d2e4b851";

function item(messageId: string, kind: string, revision = 4) {
  return { messageId, revision, kind, fromLabel: "the orchestrator", subject: `review ${messageId.slice(-3)}` };
}

function snapshot(inbox: Record<string, unknown>): DesktopSnapshotDto {
  const agent = {
    id: "7", paneId: "worker", displayName: "Coder", agentType: "open_code" as const, incarnation: "listed-inbox-process-a",
    rows: 24, cols: 80, status: "working" as const, toolCount: 3,
    lastUserPrompt: "inspect the fixture",
    tab: { kind: "orchestration" as const, name: "test", roleIndex: 1, roleName: "coder", isStartRole: false },
    inbox: { queued: 0, fetched: 1, undeliverable: 0, wake: "native", component: "opencode_plugin", ...inbox },
  };
  return {
    connection: { status: "connected", deckId: "deck-0000000000001666", socketPath: "/tmp/test.sock",
      deckKind: "local", clientProtocolVersion: 11, clientBuildVersion: "test" },
    agents: [agent], protocolVersion: 11, source: "daemon",
  };
}

function tile(agent: AgentSession) {
  render(<AgentTile agent={agent} presentation="tile" mode="live"
    selected={false} tab="terminal" onSelect={vi.fn()}
    onTabChange={vi.fn()} onTerminalInput={vi.fn(async () => {})}
    onTerminalResize={vi.fn(async () => {})} />);
  return within(screen.getByRole("article", { name: "test / Coder" }));
}

describe("deck messages that need a decision (PRD #1666 §6)", () => {
  /// Scenario: The daemon's snapshot lists one uncertain delivery; the tile says delivery uncertain and what it means, and lists the message with its sender and subject.
  it("shows one uncertain delivery with its reason, sender and subject", () => {
    const agent = mapDesktopSnapshot(snapshot({ attention: [item(first, "uncertain")] })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-badge-7")).toHaveTextContent(`${words.glyph} ${words.uncertain}`);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.uncertainReason);
    const row = card.getByTestId(`inbox-attention-${first}`);
    expect(row).toHaveTextContent("the orchestrator");
    expect(row).toHaveTextContent(`review ${first.slice(-3)}`);
  });

  /// Scenario: Two deliveries on one card are uncertain and one is out of attempts; the tile counts them together and marks the exhausted one out of attempts.
  it("counts several on one card and marks a message out of attempts", () => {
    const agent = mapDesktopSnapshot(snapshot({
      attention: [item(first, "uncertain"), item(second, "out_of_attempts")],
    })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-badge-7")).toHaveTextContent(`${words.glyph} 2 ${words.uncertainMany}`);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.uncertainReason);
    const exhausted = card.getByTestId(`inbox-attention-${second}`);
    expect(exhausted).toHaveTextContent(words.outOfAttempts);
  });

  /// Scenario: The only uncertain delivery on a card is out of attempts; the tile still says delivery uncertain, and its notice says what running out of attempts means instead of offering Retry, as the TUI's card does.
  it("explains a delivery out of attempts without offering Retry", () => {
    const agent = mapDesktopSnapshot(snapshot({ attention: [item(first, "out_of_attempts")] })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-badge-7")).toHaveTextContent(`${words.glyph} ${words.uncertain}`);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.outOfAttempts);
    expect(card.getByTestId("inbox-notice-7")).not.toHaveTextContent(words.retry);
  });

  /// Scenario: A message held for an hour shows the attention sentence and lists the message, without marking the agent failed.
  it("shows held_long as attention", () => {
    const agent = mapDesktopSnapshot(snapshot({ attention: [item(first, "held_long")] })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.heldLong);
    expect(card.getByTestId(`inbox-attention-${first}`)).toHaveTextContent("the orchestrator");
    expect(card.queryByText(/^error$/i)).toBeNull();
  });

  /// Scenario: The daemon's snapshot lists a deck message a Pi agent may not have received; the tile says so instead of calling it uncertain, explains that Retry may make the agent get it twice, and lists the message, without marking the agent failed.
  it("shows a message that may not have reached the agent with its duplicate warning", () => {
    const agent = mapDesktopSnapshot(snapshot({ attention: [item(first, "not_started")] })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-badge-7")).toHaveTextContent(`${words.glyph} ${words.notStarted}`);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.notStartedReason);
    const row = card.getByTestId(`inbox-attention-${first}`);
    expect(row).toHaveTextContent(words.notStartedReason);
    expect(card.queryByText(/^error$/i)).toBeNull();
  });

  /// Scenario: Two messages on one card may not have reached the agent; the tile counts them, as the TUI's card does.
  it("counts several messages that may not have reached the agent", () => {
    const agent = mapDesktopSnapshot(snapshot({
      attention: [item(first, "not_started"), item(second, "not_started")],
    })).agents[0];
    expect(tile(agent).getByTestId("inbox-badge-7")).toHaveTextContent(`${words.glyph} 2 ${words.notStarted}`);
  });

  /// Scenario: One card lists an uncertain delivery, a message that may not have reached the agent and one held for an hour; the uncertain delivery leads the badge and the notice, and each row keeps its own reason.
  it("leads with the uncertain delivery on a card that lists all three kinds", () => {
    const third = "m-k3xzq2ab-0f3c9a71d2e4b852";
    const agent = mapDesktopSnapshot(snapshot({
      attention: [item(first, "uncertain"), item(second, "not_started"), item(third, "held_long")],
    })).agents[0];
    const card = tile(agent);
    expect(card.getByTestId("inbox-badge-7")).toHaveTextContent(new RegExp(`^${words.glyph} ${words.uncertain}$`));
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.uncertainReason);
    expect(card.getByTestId(`inbox-attention-${second}`)).toHaveTextContent(words.notStartedReason);
    expect(card.getByTestId(`inbox-attention-${third}`)).toHaveTextContent(words.heldLong);
  });

  /// Scenario: A message that may not have reached the agent and one held for an hour are on one card; the notice explains the first, not the held-for-an-hour words.
  it("explains the not-started message ahead of held_long", () => {
    const agent = mapDesktopSnapshot(snapshot({
      attention: [item(first, "held_long"), item(second, "not_started")],
    })).agents[0];
    expect(tile(agent).getByTestId("inbox-notice-7")).toHaveTextContent(words.notStartedReason);
  });

  /// Scenario: A message whose delivery is uncertain is listed on the agent; under the list the tile says to retry or cancel it from the TUI, since the desktop app has no Retry or Cancel. An agent with nothing listed shows no such line.
  it("says where to retry or cancel a listed message", () => {
    const listed = tile(mapDesktopSnapshot(snapshot({ attention: [item(first, "uncertain")] })).agents[0]);
    expect(listed.getByTestId("inbox-attention-tui-7")).toHaveTextContent(INBOX_ATTENTION_TUI_HINT);
    expect(listed.queryByRole("button", { name: /retry|cancel/i })).toBeNull();
    document.body.innerHTML = "";
    const quiet = tile(mapDesktopSnapshot(snapshot({})).agents[0]);
    expect(quiet.queryByTestId("inbox-attention-tui-7")).toBeNull();
  });

  /// Scenario: The desktop's copy of the words is the shared fixture, the copy the TUI's words are checked against too.
  it("uses exactly the shared words", () => {
    expect(INBOX_WORDS).toEqual(words);
  });

  /// Scenario: Nine deliveries on one card are uncertain. Each is listed in one list that scrolls in place, as the TUI's picker lists them.
  it("lists every one of many deliveries", () => {
    const ids = Array.from({ length: 9 }, (_, n) => `m-k3xzq2ab-0f3c9a71d2e4b8${String(n).padStart(2, "0")}`);
    const agent = mapDesktopSnapshot(snapshot({
      attention: ids.map((id, n) => item(id, "uncertain", 10 + n)),
    })).agents[0];
    const card = tile(agent);
    const list = card.getByTestId("inbox-attention-list-7");
    expect(list).toHaveClass("agent-inbox-attention");
    for (const id of ids) {
      expect(within(list).getByTestId(`inbox-attention-${id}`)).toHaveTextContent(`review ${id.slice(-3)}`);
    }
  });

  /// Scenario: The agent's integration is out of date, its CLI too old, or it has not connected yet; the tile shows that notice in the words the TUI uses.
  it.each([
    ["adapter_too_old", words.adapterTooOld],
    ["cli_too_old", words.cliTooOld],
    ["not_armed", words.notArmed],
  ])("shows the %s integration notice", (code, text) => {
    const card = tile(mapDesktopSnapshot(snapshot({ integration: code })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(text);
  });

  /// Scenario: The agent's deck hooks run a dot-agent-deck too old for its messages; the tile names the command the deck gives to update them, or says to upgrade when it gives none, in the words the TUI uses.
  it("shows the hooks_too_old notice with its fix", () => {
    const command = "/opt/deck/bin/dot-agent-deck hooks install --agent claude-code";
    let card = tile(mapDesktopSnapshot(snapshot({ integration: "hooks_too_old", integrationCommand: command })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(`${words.hooksTooOld}: run ${command}, then restart the agent`);
    document.body.innerHTML = "";
    card = tile(mapDesktopSnapshot(snapshot({ integration: "hooks_too_old" })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(`${words.hooksTooOld}: ${words.hooksTooOldUpgrade}`);
  });

  /// Scenario: The deck refused the agent's own request for its waiting messages; the tile's notice row says messages can't reach this agent, the cause and to restart it from the deck, in the words the TUI's card and Deck messages picker use, ahead of an out-of-date hooks notice. A cause code this build does not know still says what to do.
  it("shows a refused connection with its cause and remedy first", () => {
    const code = "inbox_peer_unidentified";
    const notice = `${words.admissionRefused}: its connection to the deck was refused (${words.admissionCauses[code]}). ${words.admissionRefusedRemedy}`;
    let card = tile(mapDesktopSnapshot(snapshot({ queued: 1, admissionRefused: code, integration: "hooks_too_old" })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(notice);
    expect(card.getByTestId("inbox-notice-7")).not.toHaveTextContent(words.hooksTooOld);
    document.body.innerHTML = "";
    card = tile(mapDesktopSnapshot(snapshot({ queued: 1, admissionRefused: "inbox_from_a_later_release" })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(
      `${words.admissionRefused}: its connection to the deck was refused. ${words.admissionRefusedRemedy}`,
    );
  });

  /// Scenario: Hand-outs are paused for room in the evidence store, or receipts cannot be recorded; the tile says so in the words the TUI uses.
  it("shows paused hand-outs and failed receipts", () => {
    let card = tile(mapDesktopSnapshot(snapshot({ evidencePaused: 3 })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(words.evidencePaused.replace("{n}", "3"));
    document.body.innerHTML = "";
    card = tile(mapDesktopSnapshot(snapshot({ receiptsDegraded: "disk full" })).agents[0]);
    expect(card.getByTestId("inbox-notice-7")).toHaveTextContent(`${words.receiptsDegraded} (disk full)`);
  });
});
