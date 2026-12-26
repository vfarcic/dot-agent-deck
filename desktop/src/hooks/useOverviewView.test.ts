import { expect, it } from "vitest";
import { stepAgentIndex, type SteppedAgent } from "./useOverviewView";

const order = (...needsYou: boolean[]): SteppedAgent[] => needsYou.map((needs, at) => ({ deckId: "deck", agentId: String(at), needsYou: needs, shown: true }));

/// Scenario: from each position, ask for the next, the previous and the next agent that needs you. Moves wrap at both ends, the open agent is never its own answer, and there is no answer when nobody else needs you or nobody else is listed.
it("moves through the dashboard's order, wrapping", () => {
  const agents = order(false, true, false, true);
  expect(stepAgentIndex(agents, 3, "next")).toBe(0);
  expect(stepAgentIndex(agents, 0, "previous")).toBe(3);
  expect(stepAgentIndex(agents, 1, "needs-you")).toBe(3);
  expect(stepAgentIndex(agents, 3, "needs-you")).toBe(1);
  expect(stepAgentIndex(order(false, true), 1, "needs-you")).toBeUndefined();
  expect(stepAgentIndex(order(true), 0, "next")).toBeUndefined();
  expect(stepAgentIndex([], -1, "next")).toBeUndefined();
});

/// Scenario: the open agent is no longer listed. Next starts at the first agent, previous at the last, and next needing you at the first that does.
it("starts from the ends when the open agent is gone", () => {
  const agents = order(false, true, false);
  expect(stepAgentIndex(agents, -1, "next")).toBe(0);
  expect(stepAgentIndex(agents, -1, "previous")).toBe(2);
  expect(stepAgentIndex(agents, -1, "needs-you")).toBe(1);
  expect(stepAgentIndex(order(false, false, true), -1, "needs-you")).toBe(2);
  expect(stepAgentIndex(order(false, false), -1, "needs-you")).toBeUndefined();
});

/// Scenario: the filter hides agents, then Needs you only is on as well. Every move skips what the table does not show, counting from the open agent's place even when that one is hidden, and there is no answer when nothing else is shown.
it("skips the agents the table does not show", () => {
  const agents = order(false, true, false, true).map((agent, at) => ({ ...agent, shown: at !== 1 }));
  expect(stepAgentIndex(agents, 0, "next")).toBe(2);
  expect(stepAgentIndex(agents, 2, "previous")).toBe(0);
  expect(stepAgentIndex(agents, 0, "needs-you")).toBe(3);
  expect(stepAgentIndex(agents, 1, "next")).toBe(2);
  expect(stepAgentIndex(agents, 0, "next", true)).toBe(3);
  expect(stepAgentIndex(agents, 3, "previous", true)).toBeUndefined();
});
