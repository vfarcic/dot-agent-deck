import { useCallback, useMemo, useRef, useState } from "react";

import type { AppControls } from "../lib/appControls";
import { readOverviewMode, writeOverviewMode, type OverviewMode } from "../lib/overviewMode";

/** Which agent the open pane moves to: the next or previous in the dashboard's order, or the next that needs the user. */
export type AgentStep = "next" | "previous" | "needs-you";

/** One agent the pane can move to, in the dashboard's order. */
export interface SteppedAgent {
  deckId: string;
  agentId: string;
  incarnation?: string;
  /** Whether its status asks for the user (`statusNeedsYou`). */
  needsYou: boolean;
}

const FLEET_HIDDEN = "The Fleet view is not on in this app, so the dashboard stays as it is.";
const NO_OTHER_AGENT = "There is no other agent to move to.";
const NO_AGENT_NEEDS_YOU = "No other agent needs you.";

/**
 * The agent a step lands on, from the one at `from` in `order` (wrapping);
 * `undefined` when there is nowhere else to go. `from` is `-1` when the open
 * agent is no longer listed: a step then starts from the beginning.
 */
export function stepAgentIndex(order: readonly SteppedAgent[], from: number, step: AgentStep): number | undefined {
  const count = order.length;
  if (count === 0 || (count === 1 && from === 0)) return undefined;
  if (step === "next") return from < 0 ? 0 : (from + 1) % count;
  if (step === "previous") return from < 0 ? count - 1 : (from - 1 + count) % count;
  for (let offset = 1; offset <= count; offset += 1) {
    const at = (from + offset) % count;
    if (at !== from && order[at].needsYou) return at;
  }
  return undefined;
}

/** What {@link useOverviewView} hands the overview. */
export interface OverviewViewState {
  /** The view on screen: `table` while Fleet is not offered, whatever is remembered. */
  mode: OverviewMode;
  needsYouOnly: boolean;
  /** Why the last move or view change did not happen, until it is dismissed or one does. */
  notice: string | undefined;
  dismissNotice: () => void;
  controls: Pick<AppControls, "setOverviewMode" | "setNeedsYouFilter" | "stepAgent" | "reportRefused">;
}

/**
 * How the dashboard is looked at: the Table or Fleet view (remembered per
 * window), Needs you only, and the open pane's moves between agents.
 */
export function useOverviewView({ order, openAgent, pane, fleetShown }: {
  /** Every agent of the decks that answer, in the Table's order. */
  order: readonly SteppedAgent[];
  openAgent: (agent: SteppedAgent) => void;
  /** The agent whose pane is open over the dashboard, if any: where a move starts from. */
  pane?: { deckId: string; agentId: string; incarnation?: string };
  /**
   * PRD #2557 — whether the switch offers Fleet: the experimental flag is on
   * and a daemon on screen has fleet views. Without it a remembered Fleet
   * shows the table, and is kept for when Fleet is offered again.
   */
  fleetShown: boolean;
}): OverviewViewState {
  const [storedMode, setStoredMode] = useState<OverviewMode>(readOverviewMode);
  const [needsYouOnly, setNeedsYouOnly] = useState(false);
  const [notice, setNotice] = useState<string>();
  /* The latest committed state, for members a dispatch calls after a render. */
  const latest = useRef({ order, openAgent, pane, fleetShown });
  latest.current = { order, openAgent, pane, fleetShown };
  const controls = useMemo<OverviewViewState["controls"]>(() => ({
    setOverviewMode: (next) => {
      if (next === "fleet" && !latest.current.fleetShown) return FLEET_HIDDEN;
      setStoredMode(next);
      writeOverviewMode(next);
      setNotice(undefined);
      return undefined;
    },
    setNeedsYouFilter: (on) => {
      setNeedsYouOnly(on);
      return undefined;
    },
    stepAgent: (step) => {
      const { order: agents, pane: open, openAgent: show } = latest.current;
      const from = open
        ? agents.findIndex((agent) => agent.deckId === open.deckId && agent.agentId === open.agentId && (agent.incarnation === undefined || open.incarnation === undefined || agent.incarnation === open.incarnation))
        : -1;
      const at = stepAgentIndex(agents, from, step);
      if (at === undefined) return step === "needs-you" ? NO_AGENT_NEEDS_YOU : NO_OTHER_AGENT;
      setNotice(undefined);
      show(agents[at]);
      return undefined;
    },
    reportRefused: setNotice,
  }), []);
  const dismissNotice = useCallback(() => setNotice(undefined), []);
  return { mode: storedMode === "fleet" && !fleetShown ? "table" : storedMode, needsYouOnly, notice, dismissNotice, controls };
}
