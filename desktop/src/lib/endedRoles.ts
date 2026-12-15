import type { EndedRole } from "../types";
import { DISPLAY_LIMITS, displayText } from "./displayText";

/**
 * Issue #1965 — the words both clients use for an orchestration role whose
 * agent exited (CLAUDE.md rule 22). The TUI prints the same strings from
 * `src/ended_role.rs`, and `tests/fixtures/ended-role.json` pins the two to each
 * other: change a word here and there together. The reason itself arrives
 * already worded from the daemon crate (`EndedRole.reason`).
 */
export const ENDED_ROLE_WORDS = {
  /** The status an exited role shows where a live role shows its agent's. */
  status: "Exited",
  /** The label in front of the last lines its pane showed. */
  lastOutput: "Last output",
} as const;

/**
 * The slot an orchestration role fills: its role index and the name it was
 * started under. Issue #929 (review R5): the on-demand instances of one role
 * share its index under names of their own (`reviewer-1`, `reviewer-2`), so
 * the index alone does not tell one instance from another.
 */
export function roleSlotKey(roleIndex: number, roleName: string): string {
  return `${roleIndex}\u0000${roleName}`;
}

/** `N` of an on-demand instance's name `<role>-<N>`, or 0 for any other name. */
function instanceNumber(roleName: string): number {
  const match = /-([1-9][0-9]*)$/.exec(roleName);
  return match ? Number(match[1]) : 0;
}

/**
 * Issue #929 (review R12): the order rows of one orchestration go in, as the
 * TUI's tab orders them: by role index, then a role's on-demand instances by
 * number (`reviewer-2` before `reviewer-10`), then by name.
 */
export function compareRoleSlots(left: { roleIndex: number; roleName: string }, right: { roleIndex: number; roleName: string }): number {
  return left.roleIndex - right.roleIndex || instanceNumber(left.roleName) - instanceNumber(right.roleName) || left.roleName.localeCompare(right.roleName);
}

/**
 * The exited roles of one orchestration that its live agents do not cover, in
 * role order: a role slot ([`roleSlotKey`]) a live agent already holds was
 * restarted, and shows as that agent instead. Each slot shows once, as its
 * newest generation, so every crashed instance of a role has a row of its own
 * even while a sibling instance is live.
 */
export function endedRolesOf(endedRoles: readonly EndedRole[] | undefined, orchestrationId: string | undefined, liveRoleSlots: ReadonlySet<string>): EndedRole[] {
  if (!endedRoles?.length || orchestrationId === undefined) return [];
  const bySlot = new Map<string, EndedRole>();
  for (const role of endedRoles) {
    const slot = roleSlotKey(role.roleIndex, role.roleName);
    if (role.orchestrationId !== orchestrationId || liveRoleSlots.has(slot)) continue;
    // The daemon lists newest generations last; the newest says how it ends now.
    bySlot.set(slot, role);
  }
  return [...bySlot.values()].sort(compareRoleSlots);
}

/**
 * Issue #1965 — the exited role a card is for: the same pane and the same
 * agent generation. A role restarted since then is another agent, so its
 * card matches nothing.
 */
export function endedRoleOfCard(endedRoles: readonly EndedRole[] | undefined, entry: { pane_id: string; agent_id: string }): EndedRole | undefined {
  return endedRoles?.find((role) => role.paneId === entry.pane_id && role.agentId === entry.agent_id);
}

/**
 * Issue #1965 on the compact card (issue #2418): an exited role's reason and
 * last output as one line of text, to sit on the card's status line, which
 * truncates rather than wraps; the Card tab shows them in full.
 */
export function endedRoleLine(role: EndedRole): string {
  const reason = `${ENDED_ROLE_WORDS.status}: ${displayText(role.reason, DISPLAY_LIMITS.title)}`;
  if (role.lastOutput.length === 0) return reason;
  return `${reason} · ${ENDED_ROLE_WORDS.lastOutput}: ${role.lastOutput.map((line) => displayText(line, DISPLAY_LIMITS.title)).join(" ⏎ ")}`;
}
