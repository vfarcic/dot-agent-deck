import { commandsOnDeck } from "./cliProgram";
import type { ConfirmRefusal } from "../components/ConfirmDialog";
import type { ConnectionView } from "../types";
import { StopRefusedError } from "./actionError";
import { deckName } from "./displayText";

/**
 * Issue #1073 — Stop daemon on one deck, which need not be the selected one:
 * whether the control is offered on it, and if it is offered but cannot act,
 * the crate's sentence for why.
 *
 * The local deck is offered whenever a daemon answers, compatible or not —
 * the crate falls back to a stop that reaches a daemon of any version. A
 * remote deck is offered only while it is connected, and carries
 * `stopDaemonReason` when its daemon is too old to be stopped from the app.
 * A deck with no id has nothing the action could name.
 */
export function stopDaemonOffer(connection: ConnectionView): { offered: false } | { offered: true; reason?: string } {
  if (connection.deckId === undefined) return { offered: false };
  if (connection.deckKind === "remote") {
    return connection.status === "connected" ? { offered: true, reason: connection.stopDaemonReason } : { offered: false };
  }
  return connection.status === "connected" || connection.daemonDetected === true ? { offered: true } : { offered: false };
}

/**
 * PRD #1790 review R10 — the title of a refused Stop daemon, the TUI's
 * `STOP_REFUSED_TITLE` in `src/daemon_stop.rs` (CLAUDE.md rule 22).
 */
export const STOP_REFUSED_TITLE = "Stop refused";

/**
 * PRD #1790 review R10 — how both clients say to stop anyway: the CLI's
 * `--force`, the TUI's `STOP_ANYWAY_HINT` in `src/daemon_stop.rs`. Neither
 * client offers an in-app force.
 */
export const STOP_ANYWAY_HINT = "To stop anyway, run: dot-agent-deck daemon stop --force";

/** {@link STOP_ANYWAY_HINT} for a daemon on another machine, named by its deck. */
function stopAnywayHintOn(deck: string): string {
  return `This daemon is not on this machine, so run the command on ${deck}. ${STOP_ANYWAY_HINT}`;
}

/** Where a Stop daemon confirmation says the daemon runs: this machine, or the deck's name. */
function where(connection: ConnectionView): string {
  return connection.deckKind === "remote" ? deckName(connection) : "this machine";
}

/** The confirmation's title and body for stopping `connection`'s daemon. */
export function stopDaemonConfirmCopy(connection: ConnectionView): { title: string; body: string } {
  const liveAgents = connection.runningAgentCount;
  return {
    title: `Stop the daemon on ${where(connection)}?`,
    body: liveAgents && liveAgents > 0
      ? `The daemon reports ${liveAgents} live agent${liveAgents === 1 ? "" : "s"}. The stop is refused while ${liveAgents === 1 ? "that agent" : "any of them"} would start over or not come back after the restart.`
      : `This stops the daemon on ${where(connection)}. No live agents are reported, so this only shuts down the daemon.`,
  };
}

/**
 * PRD #1790 review R10 — a refused Stop daemon as its dialog shows it, the
 * TUI's Stop refusal line for line: {@link STOP_REFUSED_TITLE}, the daemon's
 * summary, one line per agent that holds the stop up, and
 * {@link STOP_ANYWAY_HINT} or the crate's own hint. `undefined` for any other failure, which the
 * caller reports as it did. For `deckId`'s own machine the hint's command is
 * spelled so that it runs there (`cliProgram.ts`). For a deck on another machine,
 * called `remote`, it says where to run it (PRD #2829): run here, it would stop
 * this machine's daemon.
 */
export function stopRefusalFrom(cause: unknown, deckId?: string, remote?: string): ConfirmRefusal | undefined {
  if (!(cause instanceof StopRefusedError)) return undefined;
  const hint = cause.hint ?? (remote === undefined ? STOP_ANYWAY_HINT : stopAnywayHintOn(remote));
  return { title: STOP_REFUSED_TITLE, summary: cause.summary, lines: cause.heldBy, hint: commandsOnDeck(hint, deckId) };
}
