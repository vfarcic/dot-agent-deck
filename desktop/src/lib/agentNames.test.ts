import { describe, expect, it } from "vitest";
import { orchestrationTitle } from "./agentNames";
import { groupAgents, toOverviewAgent } from "../components/AgentOverview";
import { createFixtureSnapshot } from "../data/fixture";
import type { AgentSession } from "../types";

const seed = createFixtureSnapshot("connected").agents[0];

function coder(id: string, orchestrationId: string, displayTitle: string | undefined): AgentSession {
  return { ...seed, id, displayName: "Coder", tab: { kind: "orchestration", orchestrationId, name: "mixed", displayTitle, roleName: "coder", roleIndex: 1, isStartRole: false } };
}

/** Issue #1667 — one naming rule for the overview's orchestration heading. */
describe("agent names", () => {

  /** Scenario: the overview's group heading for each run is its run's title, else its orchestration's name. */
  it("heads each run's group with its orchestration title", () => {
    const agents = [coder("1", "run-a", "prd-1401"), coder("2", "run-b", undefined)];
    const headings = groupAgents(agents.map(toOverviewAgent)).map((group) => group.title);
    expect(headings).toEqual(["prd-1401", "mixed"]);
    for (const [index, agent] of agents.entries()) {
      if (agent.tab.kind !== "orchestration") throw new Error("not an orchestration agent");
      expect(orchestrationTitle(agent.tab)).toBe(headings[index]);
    }
  });

});
