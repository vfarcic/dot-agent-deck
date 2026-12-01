/**
 * PRD #1666 part 2 (G-fix5): what both clients say when an action on an agent
 * is refused because the deck restarted since the agent was listed — the
 * agent is gone. The TUI's `AGENT_GONE_AFTER_RESTART`, word for word
 * (CLAUDE.md rule 22).
 */
export const AGENT_GONE_AFTER_RESTART = "that agent is gone (the deck restarted)";

/**
 * PRD #1666 part 2 (G-fix6): what both clients say when an action on an agent
 * was not sent because the deck named no daemon process, so there is no
 * telling its agent from a successor's. The TUI's `AGENT_IDENTITY_UNKNOWN`.
 */
export const AGENT_IDENTITY_UNKNOWN = "the deck did not identify itself, so the action on that agent was not sent";

/**
 * PRD #1666 part 2 (G-fix7c): how both clients open the one notice they show
 * when a deck they were connected to comes back as another daemon process —
 * it restarted, and the agents it ran before are dropped from the screen. The
 * TUI's `AGENTS_STOPPED_BY_RESTART`, word for word (CLAUDE.md rule 22).
 */
export const AGENTS_STOPPED_BY_RESTART = "The deck restarted; these agents were stopped";

/** One agent a deck restart stopped, as {@link agentsStoppedByRestartNotice} names it. */
export interface StoppedAgent {
  label: string;
  role?: string;
  orchestration?: string;
}

/**
 * The notice naming the agents a deck restart stopped: each by its label, with
 * its role and orchestration when it had them, so the user can tell which
 * agent was doing what. The TUI's `agents_stopped_by_restart_notice`.
 */
export function agentsStoppedByRestartNotice(agents: readonly StoppedAgent[]): string {
  const items = agents.map(({ label, role, orchestration }) => {
    if (role && orchestration) return `${label} (${role} in ${orchestration})`;
    if (role) return `${label} (${role})`;
    if (orchestration) return `${label} (in ${orchestration})`;
    return label;
  });
  return `${AGENTS_STOPPED_BY_RESTART}: ${items.join(", ")}.`;
}

/*
 * PRD #1790 — the automatic restore after a deck restart, in the words both
 * clients show: `src/interrupted_work.rs`'s constants, word for word
 * (CLAUDE.md rule 22; `autoRestore.test.ts` holds the two to each other).
 */
/** While the deck is bringing agents back. */
export const AUTO_RESTORE_RUNNING = "Bringing agents back after the restart…";
/** The deck stopped unexpectedly soon after it last restored agents, so it held. */
export const AUTO_RESTORE_HELD = "The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.";
/** The notice's list of agents back in their conversations. */
export const AUTO_RESTORE_CONVERSATIONS = "Back with their conversations, waiting for you";
/** The notice's list of agents started over. */
export const AUTO_RESTORE_STARTED_OVER = "Started over without their conversations";
/** The notice's list of agents not brought back. */
export const AUTO_RESTORE_NOT_RESTORED = "Not brought back";
/** What the notice opens with. */
export const AUTO_RESTORE_DECK_RESTARTED = "The deck restarted.";
/** What the notice's not-brought-back list ends with. */
export const AUTO_RESTORE_SEE_LIST = "see Interrupted work";
/** A restart's forecast for an agent that comes back with its conversation. */
export const FORECAST_CONVERSATION = "back with its conversation, waiting for you";
/** A restart's forecast for an agent that starts over. */
export const FORECAST_START_OVER = "starts over without its conversation; its saved task is not sent";
/** A restart's forecast for an agent that does not come back. */
export const FORECAST_NONE = "will not come back";
/** The card line of a started-over unit whose saved task is held. */
export const SAVED_TASK_HELD = "Started over after the restart without its conversation. Its saved task was not sent.";
/** The action that sends a held saved task. */
export const SEND_SAVED_TASK = "Send saved task";
/** What Send saved task says once the task was sent. */
export const SAVED_TASK_SENT = "Saved task sent.";
/** Send saved task for an agent with no held task. */
export const SAVED_TASK_NONE = "Refused: this agent has no saved task waiting to be sent.";
/** Send saved task that could not be sent. */
export const SAVED_TASK_FAILED = "The deck could not send the saved task. Give it to the agent yourself.";

/** What a restart does to one running agent (the daemon's `comes_back.kind`). */
export type ComesBackKind = "conversation" | "start_over" | "none" | (string & {});

/** The forecast sentence for one agent; an unknown kind reads as not coming back. */
export function forecastSentence(kind: ComesBackKind): string {
  if (kind === "conversation") return FORECAST_CONVERSATION;
  if (kind === "start_over") return FORECAST_START_OVER;
  return FORECAST_NONE;
}

/** One outcome of the daemon's automatic restore, as the notice reads it. */
interface NoticeOutcome { attempt: string; name?: string; outcome: string }

/**
 * The after-restart notice built from the daemon's automatic restore, or
 * `undefined` when it has nothing to say: the TUI's `auto_restore_notice`.
 */
export function autoRestoreNotice(status: { phase: string; outcomes?: readonly NoticeOutcome[] }): string | undefined {
  const outcomes = status.outcomes ?? [];
  if (status.phase === "held") return AUTO_RESTORE_HELD;
  if (status.phase === "running" && outcomes.length === 0) return AUTO_RESTORE_RUNNING;
  if (status.phase !== "running" && status.phase !== "settled") return undefined;
  if (outcomes.length === 0) return undefined;
  const names = (kind: string) => outcomes.filter((one) => one.outcome === kind).map((one) => one.name ?? one.attempt);
  const parts = [AUTO_RESTORE_DECK_RESTARTED];
  const restored = names("restored");
  if (restored.length > 0) parts.push(`${AUTO_RESTORE_CONVERSATIONS}: ${restored.join(", ")}.`);
  const started = names("started_over");
  if (started.length > 0) parts.push(`${AUTO_RESTORE_STARTED_OVER}: ${started.join(", ")}.`);
  const left = names("not_restored");
  if (left.length > 0) parts.push(`${AUTO_RESTORE_NOT_RESTORED}: ${left.join(", ")} — ${AUTO_RESTORE_SEE_LIST}.`);
  if (status.phase === "running") parts.push(AUTO_RESTORE_RUNNING);
  return parts.join(" ");
}
