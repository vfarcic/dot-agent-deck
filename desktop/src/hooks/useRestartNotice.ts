import { useCallback, useEffect, useRef, useState } from "react";
import type { DeckFleet } from "../types";
import { agentsStoppedByRestartNotice, type StoppedAgent } from "../lib/agentIdentity";
import { DISPLAY_LIMITS, displayText } from "../lib/displayText";
import { observeRestarts, type HeldListings } from "../lib/restartDrop";

/** `agent` with each name clamped as a name, since the toast clamps none of the sentence. */
function clampNames({ label, role, orchestration }: StoppedAgent): StoppedAgent {
  const name = (value: string) => displayText(value, DISPLAY_LIMITS.name);
  return { label: name(label), role: role === undefined ? undefined : name(role), orchestration: orchestration === undefined ? undefined : name(orchestration) };
}

/** Which restart stopped an agent: its deck, and the daemon process that deck restarted into. */
export interface RestartOf {
  deckId: string;
  /** The new process's id, `undefined` when the deck named none. */
  process: string | undefined;
}

/**
 * PRD #1666 part 2 (G-fix7c) — the one notice the app shows when a deck it
 * observes restarts: the agents the restart stopped, by label, role and
 * orchestration ({@link agentsStoppedByRestartNotice}). Their rows are already
 * gone from the fleet, and an open pane of one closes on its own; this says
 * why. Held until dismissed (G-fix7d): the agents a later restart stops join
 * the notice rather than replace the ones the user has not acknowledged, as
 * in the TUI (CLAUDE.md rule 22). Each agent is held with the restart that
 * stopped it ({@link RestartOf}): `without` leaves out the restarts whose new
 * daemon says what it brought back, and `dismiss` drops the named restarts'
 * agents only (PR #2646 review G2, audit B6), so a later restart's stopped
 * agents are neither hidden nor dismissed by an earlier process's notice.
 */
export function useRestartNotice(fleet: DeckFleet): { notice: (without: (restart: RestartOf) => boolean) => string | undefined; dismiss: (which: (restart: RestartOf) => boolean) => void } {
  const held = useRef<HeldListings>(new Map());
  // voice-registry-exempt: the agents the restart notice names, reporting what deck restarts stopped
  const [stopped, setStopped] = useState<readonly { restart: RestartOf; agent: StoppedAgent }[]>([]);
  useEffect(() => {
    const next = observeRestarts(held.current, fleet).held;
    const more = fleet.flatMap((deck) => {
      const deckId = deck.connection.deckId;
      const restart = { deckId: deckId ?? "", process: deck.connection.incarnation };
      return deckId === undefined ? [] : observeRestarts(held.current, [deck]).stopped.map((agent) => ({ restart, agent: clampNames(agent) }));
    });
    held.current = next;
    if (more.length > 0) setStopped((shown) => [...shown, ...more]);
  }, [fleet]);
  const notice = useCallback((without: (restart: RestartOf) => boolean) => {
    const named = stopped.filter(({ restart }) => !without(restart)).map(({ agent }) => agent);
    return named.length > 0 ? agentsStoppedByRestartNotice(named) : undefined;
  }, [stopped]);
  const dismiss = useCallback((which: (restart: RestartOf) => boolean) => setStopped((shown) => shown.filter(({ restart }) => !which(restart))), []);
  return { notice, dismiss };
}
