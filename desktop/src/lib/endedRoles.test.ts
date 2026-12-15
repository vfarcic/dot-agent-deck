import { describe, expect, it } from "vitest";
import words from "../../../tests/fixtures/ended-role.json";
import { ENDED_ROLE_WORDS, compareRoleSlots, endedRolesOf, roleSlotKey } from "./endedRoles";
import type { EndedRole } from "../types";

function role(roleIndex: number, agentId: string, orchestrationId = "run", roleName = `role${roleIndex}`): EndedRole {
  return { paneId: agentId, agentId, roleIndex, roleName, orchestrationId, orchestrationName: "orch", reason: "its pane ended", headline: "", lastOutput: [] };
}

describe("ended role words (issue #1965)", () => {
  /// Scenario: The desktop's words for an exited role are the ones the TUI prints, both read from the shared fixture.
  it("match the words the TUI prints", () => {
    expect(ENDED_ROLE_WORDS.status).toBe(words.status);
    expect(ENDED_ROLE_WORDS.lastOutput).toBe(words.lastOutput);
  });

  /// Scenario: Exited roles are kept per orchestration, skip roles a live agent holds, keep the newest generation of a role, and come out in role order.
  it("selects one orchestration's exited roles that no live agent covers", () => {
    const ended = [role(2, "5"), role(0, "1", "other"), role(1, "2"), role(1, "7"), role(3, "8")];
    expect(endedRolesOf(ended, "run", new Set([roleSlotKey(3, "role3")])).map((r) => r.agentId)).toEqual(["7", "5"]);
    expect(endedRolesOf(ended, undefined, new Set())).toEqual([]);
    expect(endedRolesOf(undefined, "run", new Set())).toEqual([]);
  });

  /// Scenario: Three on-demand instances of one role share its index; worker-3 and worker-4 crashed while worker-2 is still running. Both crashed instances get a row, in instance-number order, and the live worker-2 gets none.
  it("keeps every crashed instance of a role while a sibling instance is live (#929)", () => {
    const ended = [role(1, "9", "run", "worker-4"), role(1, "3", "run", "worker-3"), role(1, "2", "run", "worker-2")];
    expect(endedRolesOf(ended, "run", new Set([roleSlotKey(0, "orchestrator"), roleSlotKey(1, "worker-2")])).map((r) => r.roleName)).toEqual(["worker-3", "worker-4"]);
  });
});

describe("role slot order (issue #929)", () => {
  /// Scenario: Sibling instances of one role sort by role index and then instance number, so reviewer-2 comes before reviewer-10 and the declared role before its instances.
  it("orders sibling instances by number, not by text", () => {
    const slots = [
      { roleIndex: 1, roleName: "reviewer-10" },
      { roleIndex: 2, roleName: "coder-1" },
      { roleIndex: 1, roleName: "reviewer-2" },
      { roleIndex: 0, roleName: "orchestrator" },
      { roleIndex: 1, roleName: "reviewer" },
    ];
    expect([...slots].sort(compareRoleSlots).map((slot) => slot.roleName)).toEqual(["orchestrator", "reviewer", "reviewer-2", "reviewer-10", "coder-1"]);
  });
});
