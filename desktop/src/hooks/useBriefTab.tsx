import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { AgentTileBrief } from "../components/AgentTile";
import { BRIEF_WAITING_WORDS, BriefEmpty, FleetDeckBody, fleetBriefWaiting, type FleetDeckControls } from "../components/FleetView";
import { fleetErrorWords, fleetRefusalCode } from "../lib/bridge";
import { DISPLAY_LIMITS, deckName, displayText } from "../lib/displayText";
import { fleetLostTo } from "../lib/fleetPresses";
import { statusNeedsYou } from "../lib/statusWords";
import type { AgentSession, DeckRuntimeState, DeckSnapshot, DeckView, FleetDispatcher, FleetViewRequestAnswer } from "../types";
import type { FleetViewState } from "./useFleetView";

type AgentView = Extract<DeckView, { kind: "agent" }>;

const BRIEF_AGENT_GONE = "This agent has ended or was replaced, so there is no Brief to show and nothing can be asked of it.";
const BRIEF_NOT_STARTED = "This agent did not start, so there is no Brief to show and nothing can be asked of it.";
const BRIEF_NEEDS_DECK_UPDATE = "This deck does not support Brief yet. Update the deck to use it; nothing was sent to the agent.";
const BRIEF_NO_PANE = "This agent has no pane on its deck, so it cannot be asked for a Brief.";
const BRIEF_NOT_HERE = "This window cannot show a Brief.";

/** What the shell keeps of the open pane's Brief tab. */
export interface BriefTabState {
  /** Whether Brief is the selected tab of the open pane. */
  selected: boolean;
  tab: AgentTileBrief | undefined;
}

/** The pane Brief was opened in: its deck and agent, and the daemon process that listed the agent, when it was known. */
interface BriefPlace {
  view: string;
  incarnation: string | undefined;
}

/** What the latest attempt of an opening to read the Brief and ask for a page came to. An opening's attempts are its own reading and asking, and each Refresh. */
interface BriefAttempt {
  opening: object;
  /** Whether the deck said the agent was asked and has not answered. */
  asked: boolean;
  /** Whether a Refresh could not ask the agent; the Brief's notice says why. */
  refused?: boolean;
  failure?: {
    /** Whether the agent was asked: only the reading failed. */
    asked: boolean;
    why: string;
    gone: boolean;
    /** The read and the page the Brief was at when this attempt's own reading ended: a later one shows it recovered. */
    read: number;
    viewId: string | undefined;
  };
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
  const incarnation = agent?.incarnation ?? view?.incarnation;
  /* A restarted daemon gives its agent ids out again, so the same deck and id under another process is another agent. */
  const here = (place: BriefPlace | undefined) => place !== undefined && place.view === viewKey && (place.incarnation === undefined || view?.incarnation === undefined || place.incarnation === view.incarnation);
  /* One selecting of Brief: a new object each time, so each does its asking once. */
  const [opening, setOpening] = useState<BriefPlace>();
  const selected = here(opening);
  if (opening !== undefined && !selected) setOpening(undefined);
  /* Where Brief was opened: kept while its pane stays on that agent, whichever tab is selected. */
  const [openedIn, setOpenedIn] = useState<BriefPlace>();
  const opened = here(openedIn);
  if (openedIn !== undefined && !opened) setOpenedIn(undefined);

  const row = shown === undefined ? undefined : briefOf(briefs, view?.deckId, shown);
  const latestRow = useRef(row);
  latestRow.current = row;
  /* Attempts are ordered: only the latest one's outcome is kept, so an older one that fails late says nothing. */
  const attempts = useRef(0);
  const [attempt, setAttempt] = useState<BriefAttempt>();
  const outcome = attempt !== undefined && attempt.opening === opening ? attempt : undefined;
  /* A later read the deck answered ends a failure to read, and ends a failure to ask once it shows the agent asked or a page of its own. */
  const recovered = ({ asked, read: at, viewId }: NonNullable<BriefAttempt["failure"]>) => (
    row !== undefined && row.stale === undefined && (row.read ?? 0) > at && (asked || typeof row.askedAt === "string" || row.view?.viewId !== viewId)
  );
  const failure = outcome?.failure !== undefined && !recovered(outcome.failure) ? outcome.failure : undefined;

  const connected = deck?.connection.status === "connected";
  const supported = deck?.connection.brief === true;
  /* PRD #2662: an agent in Substrate that did not start, or that ended with its sandbox kept, stays listed, with nobody to ask. */
  const notStarted = Boolean(shown?.startFailedLine);
  const gone = failure?.gone === true || (connected && agent === undefined) || shown?.status === "stopped" || notStarted || Boolean(shown?.keptLine);
  const { getBrief, requestBrief } = runtime;
  const paneId = agent?.paneId;
  const agentId = agent?.id;
  const deckId = view?.deckId;
  const askable = selected && connected && supported && !gone;

  const read = useCallback(async (of: object, force: boolean): Promise<void> => {
    if (!getBrief || !requestBrief || paneId === undefined || agentId === undefined || deckId === undefined) return;
    const at = attempts.current += 1;
    const settle = (next: Omit<BriefAttempt, "opening">) => { if (attempts.current === at) setAttempt({ opening: of, ...next }); };
    /* The reading goes first: it is what makes the deck say when the agent's Brief changes. */
    const reading = getBrief(paneId, agentId, deckId, incarnation);
    /* What was held as this reading failed, not once the asking has answered too: the deck can have read the page again by then, which ends this failure. */
    const held = reading.catch(() => latestRow.current);
    const request = requestBrief(paneId, agentId, force, deckId, incarnation);
    request.then((answer) => settle({ asked: outstanding(answer) }), () => undefined);
    const [page, answer] = await Promise.allSettled([reading, request]);
    const errors = [page, answer].flatMap((one) => (one.status === "rejected" ? [one.reason as unknown] : []));
    if (errors.length === 0) return;
    const before = await held;
    settle({
      asked: answer.status === "fulfilled" && outstanding(answer.value),
      failure: { asked: answer.status === "fulfilled", why: fleetErrorWords(errors.at(-1)), gone: errors.some((error) => fleetRefusalCode(error) === "agent_gone"), read: before?.read ?? 0, viewId: before?.view?.viewId },
    });
  }, [agentId, deckId, getBrief, incarnation, paneId, requestBrief]);
  const asked = useRef<object>(undefined);
  useEffect(() => {
    if (!askable || opening === undefined || asked.current === opening || paneId === undefined) return;
    asked.current = opening;
    void read(opening, false);
  }, [askable, opening, paneId, read]);

  const select = useCallback((on: boolean) => {
    const place = on && viewKey !== undefined ? { view: viewKey, incarnation } : undefined;
    setOpening(place);
    if (place !== undefined) setOpenedIn(place);
  }, [incarnation, viewKey]);
  const needsYou = agent !== undefined && connected && statusNeedsYou(agent.status);
  const controls = useMemo(() => (deckId === undefined ? undefined : briefs.controlsFor(deckId)), [briefs, deckId]);

  const render = (openTerminal: () => void) => {
    /* Why there is no page to show at all, whatever this pane had. */
    const noPage = !getBrief || !requestBrief ? <BriefNote testId="brief-unavailable">{BRIEF_NOT_HERE}</BriefNote>
      : gone ? <BriefNote testId="brief-agent-gone">{notStarted ? BRIEF_NOT_STARTED : BRIEF_AGENT_GONE}</BriefNote>
        : connected && !supported ? <BriefNote testId="brief-needs-update">{BRIEF_NEEDS_DECK_UPDATE}</BriefNote>
          : undefined;
    if (shown === undefined || controls === undefined || deckId === undefined) return noPage ?? null;
    const tabControls: FleetDeckControls = {
      ...controls,
      askedForPage: outcome?.asked === true,
      pageOutOfReach: !connected || paneId === undefined || failure !== undefined || outcome?.refused === true || row?.stale !== undefined,
      canAskForPage: connected && paneId !== undefined && outcome !== undefined,
      /* Refresh is the opening's latest attempt, whatever an earlier one still says. */
      refresh: (dispatcher) => {
        if (opening === undefined || agentId === undefined) return controls.refresh(dispatcher);
        const at = attempts.current += 1;
        const current = () => attempts.current === at;
        return controls.refresh(dispatcher, { agentId, incarnation, current, answered: (answer) => { if (current()) setAttempt({ opening, asked: answer !== undefined && outstanding(answer), refused: answer === undefined }); } });
      },
      /* This pane's own, whichever agent has it now: no other pane's Brief shows them. One made to an earlier agent of the pane names it. */
      restartLost: () => (controls.restartLost?.() ?? [])
        .filter((entry) => entry.dispatcherPaneId === shown.paneId)
        .map((entry) => (fleetLostTo(entry, shown) ? { ...entry, agentName: undefined } : entry)),
      ...(needsYou ? { openTerminal } : {}),
    };
    const values = briefs.valuesFor(deckId);
    const setValue = briefs.setValueFor(deckId);
    /* No page, but still what the user pressed in this pane that may or may not have arrived: the Dashboard shows that only once the pane is gone. No agent's row is drawn, so nothing offers to press it again. */
    if (noPage !== undefined) return <>{noPage}{(gone || (tabControls.restartLost?.() ?? []).length > 0) && <FleetDeckBody behind={!selected} views={{ dispatchers: [] }} controls={tabControls} values={values} setValue={setValue} />}</>;
    const waiting = fleetBriefWaiting(row, tabControls);
    return (
      <>
        {/* One element while there is no page, before and after the deck's record of the agent arrives, so the wait is read out once. */}
        {!row?.view && <BriefWaitingStatus waiting={waiting && selected} />}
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
            <div className={`brief-empty${waiting ? " is-waiting" : ""}`}>
              {(failure === undefined || needsYou) && <BriefEmpty controls={tabControls} />}
              <button
                type="button"
                className="button secondary compact"
                onClick={() => {
                  if (opening === undefined) return;
                  setAttempt(undefined);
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

/** Whether a request's answer says the agent was asked and has not answered: by it, or by an earlier one the deck does not repeat. */
function outstanding(answer: FleetViewRequestAnswer): boolean {
  return answer.asked || answer.askedAt !== null;
}

/** The Brief the deck last showed of `agent`: its own by agent id, never one of another daemon process's agent with the same id. */
function briefOf(briefs: FleetViewState, deckId: string | undefined, agent: AgentSession): FleetDispatcher | undefined {
  const rows = (briefs.viewsOf(deckId)?.dispatchers ?? []).filter((row) => row.agentId === agent.id);
  return rows.find((row) => row.incarnation !== undefined && row.incarnation === agent.incarnation)
    ?? rows.find((row) => row.incarnation === undefined || agent.incarnation === undefined);
}

/** How long the wait has to last, or to be over, before its status says so. */
const BRIEF_STATUS_SETTLE_MS = 100;

/**
 * The wait for a first page, for a screen reader; the picture says it to
 * everyone else, at once. A status is read out when its text changes, not
 * reliably when it is inserted with text, so this one is mounted empty and
 * filled in a later task, also when Brief opens on a request that was already
 * outstanding. It empties while Terminal is selected, so each opening says it.
 */
function BriefWaitingStatus({ waiting }: { waiting: boolean }) {
  const [said, setSaid] = useState(false);
  useEffect(() => {
    const settled = window.setTimeout(() => setSaid(waiting), BRIEF_STATUS_SETTLE_MS);
    return () => window.clearTimeout(settled);
  }, [waiting]);
  return <p className="overview-sr-only" role="status">{said ? BRIEF_WAITING_WORDS : ""}</p>;
}

function BriefNote({ children, testId }: { children: string; testId: string }) {
  return <p className="fleet-empty" role="note" data-testid={testId}>{children}</p>;
}
