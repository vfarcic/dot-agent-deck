import type { AgentSession } from "../types";
import { displayText, DISPLAY_LIMITS } from "./displayText";

/**
 * PRD #2662 M5b — the work of an agent in Substrate, which its deck brings
 * back into its repository after each turn. The words are the TUI's
 * (`PlacementView::work_line` in `src/agent_pty.rs`, `ui_unsaved.rs`).
 */

/** The line both clients show under an agent's badge, and whether it reports a failure. */
export interface WorkLine {
  text: string;
  failed: boolean;
}

/** The choice that stops an agent whose work is not all saved. */
export const STOP_ANYWAY = "Stop anyway";
/** What the close's button says while the deck brings the work back. */
export const SAVING_WORK = "Saving its work…";

/**
 * Whether a close sent as `action` loses `agentId`'s work: only Stop anyway
 * (`work: "discard"`) whose `discard` names that agent, as the crate's
 * `StopHow::new` reads it. A Stop anyway that names no agent loses nothing,
 * so its stop saves first, and the deck refuses it again if that save still
 * fails.
 */
export function discardsWorkOf(action: { work?: "save" | "discard"; discard?: readonly string[] }, agentId: string): boolean {
  return action.work === "discard" && (action.discard ?? []).includes(agentId);
}

/** A moment (Unix seconds) as a time, with its day when that is not `now`'s. */
function clock(at: number, now: number): string {
  const two = (value: number) => String(value).padStart(2, "0");
  const when = new Date(at * 1000);
  const time = `${two(when.getHours())}:${two(when.getMinutes())}`;
  return when.toDateString() === new Date(now).toDateString()
    ? time
    : `${when.getFullYear()}-${two(when.getMonth() + 1)}-${two(when.getDate())} ${time}`;
}

/** How long ago `last` (Unix seconds) was, as the TUI words it. */
function since(last: number, now: number): string {
  const secs = Math.max(0, Math.floor(now / 1000 - last));
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86_400)}d ago`;
}

/**
 * `agent`'s line at `now` (milliseconds): when its work was last saved, or
 * since when it is not and why. `undefined` for an agent with no project, and
 * until its first work came back.
 */
export function workLine(agent: Pick<AgentSession, "workSavedAt" | "workError">, now: number): WorkLine | undefined {
  const at = agent.workSavedAt;
  if (agent.workError) return { text: `Work not saved${at === undefined ? "" : ` since ${clock(at, now)}`}: ${agent.workError}`, failed: true };
  return at === undefined ? undefined : { text: `Work saved ${since(at, now)}`, failed: false };
}

/** What the deck reported of an agent's work, and nothing it did not. */
export function workFromDto(savedAt: unknown, error: unknown): Pick<AgentSession, "workSavedAt" | "workError"> {
  return {
    ...(typeof savedAt === "number" && Number.isSafeInteger(savedAt) && savedAt >= 0 ? { workSavedAt: savedAt } : {}),
    ...(typeof error === "string" && error.trim() !== "" ? { workError: displayText(error, DISPLAY_LIMITS.detail) } : {}),
  };
}
