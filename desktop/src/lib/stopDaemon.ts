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
 * A deck with no id has nothing the action could name, and a deck in a
 * cluster (PRD #2662 M9b) is never offered.
 */
export function stopDaemonOffer(connection: ConnectionView): { offered: false } | { offered: true; reason?: string } {
  if (connection.deckId === undefined) return { offered: false };
  /* PRD #2662 M9b: a deck in a cluster is kept running by its cluster and
     refuses a stop, so the control is not offered; closing its view is. */
  if (connection.clusterDeck) return { offered: false };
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
 * caller reports as it did.
 */
export function stopRefusalFrom(cause: unknown): ConfirmRefusal | undefined {
  if (!(cause instanceof StopRefusedError)) return undefined;
  return { title: STOP_REFUSED_TITLE, summary: cause.summary, lines: cause.heldBy, hint: cause.hint ?? STOP_ANYWAY_HINT };
}
