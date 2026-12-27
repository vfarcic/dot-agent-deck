import { AUTO_RESTORE_HELD, autoOutcomeReason, restoreReasonSentence, type AutoOutcome } from "./interruptedWork";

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
/** The deck stopped unexpectedly soon after it last restored agents, so it held: `interruptedWork`'s copy, the one copy of it here. */
export { AUTO_RESTORE_HELD };
/** The notice's list of agents back in their conversations. */
export const AUTO_RESTORE_CONVERSATIONS = "Back with their conversations, waiting for you";
/** The notice's list of agents started over. */
export const AUTO_RESTORE_STARTED_OVER = "Started over without their conversations";
/** The notice's list of agents that wait for the person's answer (issue #3029). */
export const AUTO_RESTORE_WAITING = "Started, and waiting for your answer in their panes before they continue";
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
/** An unnamed Send saved task (`T`) while several agents hold one. */
export const SAVED_TASK_SEVERAL = "Several agents have a saved task waiting. Send one with the Send saved task button on its row.";
export const SAVED_TASK_NONE = "Refused: this agent has no saved task waiting to be sent.";
/** Send saved task pressed on an agent another daemon process listed: the deck restarted since (review R6). */
export const SAVED_TASK_OTHER_PROCESS = "Refused: the deck restarted since this agent was shown, so its saved task was not sent. Look at the agent again and send it from there.";
/** Send saved task that could not be sent. */
export const SAVED_TASK_FAILED = "The deck could not send the saved task. Give it to the agent yourself.";

/** What a restart does to one running agent (the daemon's `comes_back.kind`). */
export type ComesBackKind = "conversation" | "start_over" | "none" | (string & {});

/** The forecast sentence for one agent; an unknown kind reads as not coming back. */
function forecastSentence(kind: ComesBackKind): string {
  if (kind === "conversation") return FORECAST_CONVERSATION;
  if (kind === "start_over") return FORECAST_START_OVER;
  return FORECAST_NONE;
}

/**
 * `forecast_line`: `label — <forecast>`, and when the agent starts over or
 * does not come back, why (review R12): `label — <forecast>. <reason>`.
 */
export function forecastLine(label: string, comesBack: { kind: ComesBackKind; reason?: string } | undefined): string {
  if (comesBack === undefined) return label;
  const said = forecastSentence(comesBack.kind);
  return comesBack.reason !== undefined && comesBack.kind !== "conversation" ? `${label} — ${said}. ${restoreReasonSentence(comesBack.reason)}` : `${label} — ${said}`;
}

/** `auto_restore_held_sentence`: why a held automatic restore held. */
function autoRestoreHeldSentence(reason: string | undefined): string {
  return reason === "auto-store-unreadable" || reason === "auto-config-unreadable" ? restoreReasonSentence(reason) : AUTO_RESTORE_HELD;
}

/**
 * The after-restart notice built from the daemon's automatic restore, or
 * `undefined` when it has nothing to say: the TUI's `auto_restore_notice`,
 * each kind of outcome followed by why, one sentence per reason (review R12).
 */
export function autoRestoreNotice(status: { phase: string; reason?: string; outcomes?: readonly AutoOutcome[] }): string | undefined {
  const outcomes = status.outcomes ?? [];
  if (status.phase === "held") return autoRestoreHeldSentence(status.reason);
  if (status.phase === "running" && outcomes.length === 0) return AUTO_RESTORE_RUNNING;
  if (status.phase !== "running" && status.phase !== "settled") return undefined;
  if (outcomes.length === 0) return undefined;
  const nameOf = (one: AutoOutcome) => one.name ?? one.attempt;
  const of = (kind: string) => outcomes.filter((one) => one.outcome === kind);
  const parts = [AUTO_RESTORE_DECK_RESTARTED];
  const why = (some: readonly AutoOutcome[]) => {
    const grouped: [string, string[]][] = [];
    for (const one of some) {
      const sentence = autoOutcomeReason(one);
      if (sentence === undefined) continue;
      const found = grouped.find(([said]) => said === sentence);
      if (found) found[1].push(nameOf(one));
      else grouped.push([sentence, [nameOf(one)]]);
    }
    for (const [sentence, who] of grouped) parts.push(`${who.join(", ")}: ${sentence}`);
  };
  const restored = of("restored");
  if (restored.length > 0) parts.push(`${AUTO_RESTORE_CONVERSATIONS}: ${restored.map(nameOf).join(", ")}.`);
  const waiting = of("waiting");
  if (waiting.length > 0) parts.push(`${AUTO_RESTORE_WAITING}: ${waiting.map(nameOf).join(", ")}.`);
  const started = of("started_over");
  if (started.length > 0) {
    parts.push(`${AUTO_RESTORE_STARTED_OVER}: ${started.map(nameOf).join(", ")}.`);
    why(started);
  }
  const left = of("not_restored");
  if (left.length > 0) {
    parts.push(`${AUTO_RESTORE_NOT_RESTORED}: ${left.map(nameOf).join(", ")} — ${AUTO_RESTORE_SEE_LIST}.`);
    why(left);
  }
  if (status.phase === "running") parts.push(AUTO_RESTORE_RUNNING);
  return parts.join(" ");
}
