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

/**
 * PRD #1666 part 2 (G-fix7c) — the one notice the app shows when a deck it
 * observes restarts: the agents the restart stopped, by label, role and
 * orchestration ({@link agentsStoppedByRestartNotice}). Their rows are already
 * gone from the fleet, and an open pane of one closes on its own; this says
 * why. Held until dismissed (G-fix7d): the agents a later restart stops join
 * the notice rather than replace the ones the user has not acknowledged, as
 * in the TUI (CLAUDE.md rule 22). `without` leaves out the decks whose own
 * daemon says what it brought back, and `dismiss` drops the named decks'
 * agents only (PR #2646 review G2).
 */
export function useRestartNotice(fleet: DeckFleet): { notice: (without: ReadonlySet<string>) => string | undefined; dismiss: (which: (deckId: string) => boolean) => void } {
  const held = useRef<HeldListings>(new Map());
  // voice-registry-exempt: the agents the restart notice names, reporting what deck restarts stopped
  const [stopped, setStopped] = useState<readonly { deckId: string; agent: StoppedAgent }[]>([]);
  useEffect(() => {
    const next = observeRestarts(held.current, fleet).held;
    const more = fleet.flatMap((deck) => {
      const deckId = deck.connection.deckId;
      return deckId === undefined ? [] : observeRestarts(held.current, [deck]).stopped.map((agent) => ({ deckId, agent: clampNames(agent) }));
    });
    held.current = next;
    if (more.length > 0) setStopped((shown) => [...shown, ...more]);
  }, [fleet]);
  const notice = useCallback((without: ReadonlySet<string>) => {
    const named = stopped.filter(({ deckId }) => !without.has(deckId)).map(({ agent }) => agent);
    return named.length > 0 ? agentsStoppedByRestartNotice(named) : undefined;
  }, [stopped]);
  const dismiss = useCallback((which: (deckId: string) => boolean) => setStopped((shown) => shown.filter(({ deckId }) => !which(deckId))), []);
  return { notice, dismiss };
}
