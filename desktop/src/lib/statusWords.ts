import type { AgentStatus, DaemonAgentStatus } from "../types";
import { statusFromDaemon } from "./bridge";

/**
 * Issue #2411: a status as the user reads it. `AgentStatus` merges the daemon's
 * words into columns the deck reasons with (`running` for Thinking, Working and
 * Compacting, `failed` for Error); everything that SHOWS a status shows this
 * word instead — the daemon's own, which is also the TUI's (`status_style` in
 * `src/ui.rs`, CLAUDE.md rule 22). Merging states for display is the daemon's
 * call, so a client never does it.
 *
 * `no_agent` is the TUI's No agent: the pane runs nothing the deck knows as an
 * agent (`map_agent` in the crate's dto). `queued`, `passed` and `stopped` are
 * the desktop's own states, which no daemon word names.
 */
export type StatusWord = "thinking" | "working" | "compacting" | "no_agent" | "needs_input" | "error" | "blocked" | "waiting" | "idle" | "queued" | "passed" | "stopped";

/** The word for each daemon status: its own, except the two the TUI also renames (`waiting_for_input` reads Needs Input, `unknown` reads Idle). */
const DAEMON_WORD: Record<DaemonAgentStatus, StatusWord> = {
  no_agent: "no_agent",
  thinking: "thinking",
  working: "working",
  compacting: "compacting",
  waiting_for_input: "needs_input",
  waiting: "waiting",
  idle: "idle",
  error: "error",
  blocked: "blocked",
  unknown: "idle",
};

/**
 * The word a column stands for when the agent carries no daemon word, which
 * only a fixture's agent does: `running` stands for Working there, as the
 * fixture's `turn` and the dashboard filter's facts already read it.
 */
const COLUMN_WORD: Record<AgentStatus, StatusWord> = {
  queued: "queued",
  running: "working",
  needs_input: "needs_input",
  waiting: "waiting",
  idle: "idle",
  passed: "passed",
  failed: "error",
  stopped: "stopped",
  blocked: "blocked",
};

/**
 * The word an agent's status is shown as. The daemon's word, unless the deck
 * has since moved the agent to a column that word does not belong to (a
 * desktop-only state), in which case that column's word.
 */
export function statusWord(agent: { status: AgentStatus; daemonStatus?: DaemonAgentStatus | string }): StatusWord {
  const daemon = agent.daemonStatus?.toLowerCase();
  const word = daemon !== undefined && statusFromDaemon(daemon) === agent.status ? DAEMON_WORD[daemon as DaemonAgentStatus] : undefined;
  return word ?? COLUMN_WORD[agent.status];
}

/**
 * The words a status is shown as. Each is its own id except Needs input and No
 * agent, whose ids cannot carry a space; the TUI's cards say Needs Input and
 * No agent for the same two states.
 */
export function statusWordLabel(word: StatusWord): string {
  return word.replace("_", " ");
}

/** Whether an agent waits for an answer in its terminal, by its status alone: what the pane's Terminal tab marks (PRD #3014). */
export function statusNeedsYou(status: AgentStatus): boolean {
  return status === "needs_input" || status === "blocked";
}

/**
 * Whether an agent is waiting on the user: it needs input or is blocked, or
 * it runs in Substrate and did not start, or ended with its sandbox kept. What
 * Needs you only shows, and where Next needing you goes. An ordinary Error is
 * none of these: the agent is still there to go on.
 */
export function agentNeedsYou(agent: { status: AgentStatus; startFailedLine?: string; keptLine?: string }): boolean {
  return statusNeedsYou(agent.status) || Boolean(agent.startFailedLine || agent.keptLine);
}

/** The same, for a team role whose agent is gone: only one that ran in Substrate, which stays there until a person closes it. */
export function endedRoleNeedsYou(role: { placement?: string }): boolean {
  return Boolean(role.placement);
}

/**
 * Statuses in the order an operator scans them: the working ones in the TUI
 * stats bar's order, then what needs attention, then Waiting (issue #1757: its
 * work is not done, but nothing needs the user), then Idle (issue #1676), then
 * the desktop's own states. `no_agent` is left out, so no count includes it:
 * the TUI's stats bar counts agents, and a shell is none.
 */
export const STATUS_WORD_ORDER: readonly StatusWord[] = ["working", "thinking", "compacting", "needs_input", "error", "blocked", "waiting", "idle", "queued", "passed", "stopped"];

/**
 * Issue #2418 — the word a listed agent's status is shown as. A Fleet row
 * carries the daemon's status (`waiting_for_input`, `unknown`, …) or
 * `stopped`; each reads as the table and the
 * TUI read it. `undefined` for a status a newer daemon names that this build
 * does not know, which is then shown as it came.
 */
function cardStatusWord(status: string): StatusWord | undefined {
  const daemon = status.toLowerCase();
  if (daemon === "stopped") return "stopped";
  return Object.prototype.hasOwnProperty.call(DAEMON_WORD, daemon) ? DAEMON_WORD[daemon as DaemonAgentStatus] : undefined;
}

/**
 * The words for a deck-checked status: the daemon's own, as the table and the
 * TUI show them (`statusWords.ts`, issue #2411) — `waiting_for_input` reads
 * "needs input" and `unknown` reads "idle". A status this build does not know
 * is shown as it came.
 */
export function cardStatusLabel(status: string): string {
  const word = cardStatusWord(status);
  return word ? statusWordLabel(word) : status.replace(/_/g, " ").trim() || "unknown";
}

/** The CSS status class of a deck-checked status: its word's, so a Fleet row shares the table's palette. */
export function cardStatusClass(status: string): string {
  return `status-${cardStatusWord(status) ?? "unknown"}`;
}
