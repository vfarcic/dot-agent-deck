import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentTileBrief } from "../components/AgentTile";
import { FLEET_BRIEF_EMPTY, FleetDeckBody, type FleetDeckControls } from "../components/FleetView";
import { fleetErrorWords, fleetRefusalCode } from "../lib/bridge";
import { DISPLAY_LIMITS, deckName, displayText } from "../lib/displayText";
import { statusNeedsYou } from "../lib/statusWords";
import type { AgentSession, DeckRuntimeState, DeckSnapshot, DeckView, FleetDispatcher } from "../types";
import type { FleetViewState } from "./useFleetView";

type AgentView = Extract<DeckView, { kind: "agent" }>;

const BRIEF_AGENT_GONE = "This agent has ended or was replaced, so there is no Brief to show and nothing can be asked of it.";
const BRIEF_NEEDS_DECK_UPDATE = "This deck does not support Brief yet. Update the deck to use it; nothing was sent to the agent.";
const BRIEF_NO_PANE = "This agent has no pane on its deck, so it cannot be asked for a Brief.";
const BRIEF_NOT_HERE = "This window cannot show a Brief.";

/** What the shell keeps of the open pane's Brief tab. */
export interface BriefTabState {
  /** Whether Brief is the selected tab of the open pane. */
  selected: boolean;
  tab: AgentTileBrief | undefined;
}

/**
 * PRD #3014 — the Brief tab of the agent whose pane is open: which tab is
 * selected, the reading and asking that opening it does, and what it draws
 * around the page (why there is none, or why it may be old).
 *
 * An agent opens on Terminal, and moving to another one returns to Terminal.
 * Selecting Brief reads what the deck holds and then asks the agent for a page
 * once; Refresh asks for a whole one. Nothing else here asks an agent for
 * anything: no timer, and no other agent. A Brief opened while its deck is not
 * answering does its one reading and asking when the deck answers again,
 * if it is still the selected tab. Once opened, it is still drawn behind the
 * terminal, out of reach, so the page keeps what the user typed in it.
 */
export function useBriefTab({ runtime, briefs, view, deck, agent, shown }: {
  runtime: Pick<DeckRuntimeState, "getBrief" | "requestBrief">;
  briefs: FleetViewState;
  /** The open pane's view, if one is open. */
  view: AgentView | undefined;
  deck: DeckSnapshot | undefined;
  /** The agent as its deck lists it now; `undefined` once it does not. */
  agent: AgentSession | undefined;
  /** The record the pane draws: the current one, or the last its deck gave. */
  shown: AgentSession | undefined;
}): BriefTabState {
  const viewKey = view && `${view.deckId}\u0000${view.agentId}`;
  /* One selecting of Brief: a new object each time, so each does its asking once. */
  const [opening, setOpening] = useState<{ view: string }>();
  if (opening !== undefined && opening.view !== viewKey) setOpening(undefined);
  const selected = opening !== undefined && opening.view === viewKey;
  /* The view Brief was opened in: kept while its pane stays on that agent, whichever tab is selected. */
  const [openedIn, setOpenedIn] = useState<string>();
  if (openedIn !== undefined && openedIn !== viewKey) setOpenedIn(undefined);
  const opened = openedIn !== undefined && openedIn === viewKey;
  /* What the reading or asking of an opening, or of a Refresh with no page to hang its notice on, said when it failed. */
  const [failed, setFailed] = useState<{ opening: object; asked: boolean; why: string; gone: boolean }>();
  const failure = failed !== undefined && failed.opening === opening ? failed : undefined;

  const connected = deck?.connection.status === "connected";
  const supported = deck?.connection.brief === true;
  const gone = failure?.gone === true || (connected && agent === undefined) || shown?.status === "stopped";
  const { getBrief, requestBrief } = runtime;
  const paneId = agent?.paneId;
  const agentId = agent?.id;
  const deckId = view?.deckId;
  const askable = selected && connected && supported && !gone;

  const read = useCallback(async (of: object, force: boolean): Promise<void> => {
    if (!getBrief || !requestBrief || paneId === undefined || agentId === undefined || deckId === undefined) return;
    /* The reading goes first: it is what makes the deck say when the agent's Brief changes. */
    const answers = await Promise.allSettled([getBrief(paneId, agentId, deckId), requestBrief(paneId, agentId, force, deckId)]);
    const errors = answers.flatMap((answer) => (answer.status === "rejected" ? [answer.reason as unknown] : []));
    if (errors.length === 0) return;
    const asked = answers[1].status === "fulfilled";
    setFailed({ opening: of, asked, why: fleetErrorWords(errors.at(-1)), gone: errors.some((error) => fleetRefusalCode(error) === "agent_gone") });
  }, [agentId, deckId, getBrief, paneId, requestBrief]);
  const asked = useRef<object>(undefined);
  useEffect(() => {
    if (!askable || opening === undefined || asked.current === opening || paneId === undefined) return;
    asked.current = opening;
    void read(opening, false);
  }, [askable, opening, paneId, read]);

  const select = useCallback((on: boolean) => {
    setOpening(on && viewKey !== undefined ? { view: viewKey } : undefined);
    if (on) setOpenedIn(viewKey);
  }, [viewKey]);
  const row = shown === undefined ? undefined : briefOf(briefs, view?.deckId, shown);
  const needsYou = agent !== undefined && connected && statusNeedsYou(agent.status);
  const controls = useMemo(() => (deckId === undefined ? undefined : briefs.controlsFor(deckId)), [briefs, deckId]);

  const render = (openTerminal: () => void) => {
    if (!getBrief || !requestBrief) return <BriefNote testId="brief-unavailable">{BRIEF_NOT_HERE}</BriefNote>;
    if (!gone && connected && !supported) return <BriefNote testId="brief-needs-update">{BRIEF_NEEDS_DECK_UPDATE}</BriefNote>;
    const goneNote = gone && <BriefNote testId="brief-agent-gone">{BRIEF_AGENT_GONE}</BriefNote>;
    if (shown === undefined || controls === undefined || deckId === undefined) return goneNote || null;
    const tabControls: FleetDeckControls = {
      ...controls,
      /* This agent's own, and those of an agent that ended whose pane nothing runs in now: no other Brief shows them. */
      restartLost: () => (controls.restartLost?.() ?? []).filter((entry) => entry.dispatcherPaneId === row?.dispatcherPaneId || entry.dispatcherPaneId === shown.paneId || !(deck?.agents ?? []).some((one) => one.paneId === entry.dispatcherPaneId)),
      ...(needsYou ? { openTerminal } : {}),
    };
    const values = briefs.valuesFor(deckId);
    const setValue = briefs.setValueFor(deckId);
    /* No page of an agent that is gone, but still what the user pressed on it that may or may not have arrived. */
    if (gone) return <>{goneNote}<FleetDeckBody behind={!selected} views={{ dispatchers: [] }} controls={tabControls} values={values} setValue={setValue} /></>;
    return (
      <>
        {!connected && (
          <p className="overview-banner fleet-notice" role="status" data-testid="brief-deck-silent">
            <span>{deck ? deckName(deck.connection) : "This agent's deck"} is not answering, so {row ? "this Brief may be out of date and" : "its Brief cannot be read and"} the agent cannot be asked. It updates when the deck answers again.</span>
          </p>
        )}
        {connected && paneId === undefined && <BriefNote testId="brief-no-pane">{BRIEF_NO_PANE}</BriefNote>}
        {failure !== undefined && (row === undefined || row.stale === undefined) && (
          <p className="overview-banner fleet-notice" role="alert" data-testid="brief-not-asked"><span>{failure.asked ? "This agent's Brief could not be read" : "The agent was not asked for a page"}: {displayText(failure.why, DISPLAY_LIMITS.message)}</span></p>
        )}
        <FleetDeckBody
          behind={!selected}
          views={{ dispatchers: row ? [row] : [], ...(row?.stale !== undefined && connected ? { stale: row.stale } : {}) }}
          empty={connected && paneId !== undefined && (
            <div className="brief-empty">
              {failure === undefined && <BriefNote testId="fleet-view-empty">{FLEET_BRIEF_EMPTY}</BriefNote>}
              <button
                type="button"
                className="button secondary compact"
                onClick={() => {
                  if (opening === undefined) return;
                  setFailed(undefined);
                  void read(opening, true);
                }}
              >Refresh</button>
            </div>
          )}
          controls={tabControls}
          values={values}
          setValue={setValue}
        />
      </>
    );
  };

  return { selected, tab: view === undefined ? undefined : { selected, opened, select, needsYou, render } };
}

/** The Brief the deck last showed of `agent`: its own by agent id, never one of another daemon process's agent with the same id. */
function briefOf(briefs: FleetViewState, deckId: string | undefined, agent: AgentSession): FleetDispatcher | undefined {
  const rows = (briefs.viewsOf(deckId)?.dispatchers ?? []).filter((row) => row.agentId === agent.id);
  return rows.find((row) => row.incarnation !== undefined && row.incarnation === agent.incarnation)
    ?? rows.find((row) => row.incarnation === undefined || agent.incarnation === undefined);
}

function BriefNote({ children, testId }: { children: string; testId: string }) {
  return <p className="fleet-empty" role="note" data-testid={testId}>{children}</p>;
}
