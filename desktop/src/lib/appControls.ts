import type { BlockedHostTarget, DeckView, SavedTaskTarget } from "../types";
import type { OverviewMode } from "./overviewMode";
import type { AgentStep } from "../hooks/useOverviewView";
import type { DeckMove } from "./deckOrder";

/**
 * What the app's controls ask the shell and its surfaces to do.
 *
 * A control — a rail button, a key, a card's button — calls the member it
 * needs directly. Each surface takes a `Pick` of the members it uses, so its
 * props say what it needs; `DeckShell` and the overview build the values.
 * A member that can refuse returns the sentence that says why, which the
 * control shows with {@link reportRefusal}.
 */
/**
 * The overlays a control can open over the screen.
 *
 * Deliberately not part of {@link DeckView}: these are `useState` booleans
 * held by the shell, so *"an overlay is open"* is not a screen.
 */
export type DeckOverlay = "settings";

/** Which agent's pane to open, and which screen it is opened over. */
export type AgentViewTarget = {
  deckId: string;
  agentId: string;
  from: "overview";
  /**
   * PRD #1666 part 2 (G-fix6): the daemon process that listed the agent, from
   * an opener that holds its record. Absent where only the ids are known; the
   * shell then binds the view to the record
   * listed when it is opened.
   */
  incarnation?: string;
};

export type AppControls = {
  /** Replace the mounted screen, or overlay an agent's pane on it. */
  navigate: (view: DeckView) => void;
  /** Put one overlay over the screen. Leaves the others exactly as they were. */
  openOverlay: (overlay: DeckOverlay) => void;
  /**
   * Issue #1492 — scroll the agent dashboard so one agent's row is on screen,
   * before its pane opens over it, so the row is in view behind the pane.
   * Served by the overview.
   */
  revealAgent: (deckId: string, agentId: string) => void;
  /**
   * Say that a press reached something that would not do it, in that thing's
   * own words. The sentence itself belongs to whatever refused.
   */
  reportRefused: (reason: string) => void;
  /**
   * Open the New agent dialog (PRD #1223), with `deckId` preselected when the
   * control that opened it belongs to one deck — a deck group's header.
   *
   * **Served by the OVERVIEW alone**, the screen the flow lives on and the one
   * whose fleet the deck step lists.
   */
  openNewAgent: (deckId?: string) => void;
  /**
   * PR #1672 — open one daemon's Host figures: the popover its **Host** button
   * beside the daemon's name opens (PRD #1258). `deckId` is the button's own
   * daemon; without one, the one daemon on the dashboard that shows a Host
   * button. Answers `undefined` when it opened, or the sentence saying why
   * not: no daemon named and several shown, a named daemon that is not
   * connected, or none to show.
   *
   * **Served by the OVERVIEW**, which renders the buttons and holds which
   * popover is open.
   */
  showHostMetrics: (deckId?: string) => string | undefined;
  /**
   * Issue #2801 — move a daemon's section on the agent dashboard: one place
   * up or down (its ⋯ menu's Move up and Move down, the arrow keys on its
   * drag handle), or to a position in the order shown (a drag's drop).
   * `deckId` is the control's own daemon. The new order is
   * saved and kept across restarts. Answers `undefined` when the daemon moved
   * (or a drop left it where it was), or the sentence saying why not: no
   * daemon named, one that is not on the dashboard, or one already at that
   * end. **Served by the OVERVIEW**, which renders the sections.
   */
  moveDeck: (deckId: string | undefined, move: DeckMove) => string | undefined;
  /**
   * The agent dashboard's counters (issue #2312 follow-up): the one button in
   * the top bar that replaced the row of AGENTS, RUNNING, NEEDS INPUT … DAEMONS
   * instruments, and the popover it opens with every one of them. Opening it
   * is what the button's click does. **Served by the OVERVIEW**, which holds whether it is open.
   */
  showDashboardCounters: () => void;
  /**
   * PRD #1790 stage 2 — open a daemon's "Interrupted work" dialog: what its
   * banner's Show does. `deckId` is the banner's own daemon; without one (the
   * `I` key), the connected daemon when there is
   * one, and with several, the one that lists work once each has been asked
   * again (final reviewer 2). Answers `undefined` when it opened, or the
   * sentence saying why not — later, as a promise, when it asked again first.
   * **Served by the OVERVIEW**, which renders the banners.
   */
  showInterruptedWork: (deckId?: string) => string | undefined | Promise<string | undefined>;
  /** PRD #1790 stage 2 — hide a daemon's interrupted work banner until it is another daemon process: records nothing. */
  hideInterruptedWork: (deckId: string) => void;
  /**
   * PRD #1790 decision D4 — send agent `agentId` the saved task the deck held
   * when it started that agent over after a restart; with no agent named, the
   * one agent on screen holding one. `target` is the row's deck, agent id and
   * daemon process (review R5/R6), never an agent id alone. Answers
   * `undefined` when it sent (or started sending), else the sentence saying
   * why not. Served by the overview, whose rows carry the Send saved task
   * button.
   */
  sendSavedTask: (target?: SavedTaskTarget) => string | undefined | Promise<string | undefined>;
  /**
   * PRD #802 D5 — the two members that lead to a STOP, and the one rule they
   * share: **each can only OPEN a confirmation.** Neither runs a deck action;
   * the confirmation's own button does, pressed by the user.
   *
   * - `confirmStopAgent` — the overview row's Stop, or the open pane's Close
   *   agent: the same confirmation those buttons open.
   * - `confirmCloseOrchestration` — an orchestration card's Close
   *   (`target.orchestrationAgentId`): the same confirmation, naming every
   *   role it will stop.
   *
   * Each answers `undefined` when it opened the confirmation, or the sentence
   * saying why it did not.
   */
  confirmStopAgent: (target: AgentViewTarget) => string | undefined;
  /**
   * PRD #2119 — an agent's Generate config: OPEN the neutral Yes/No
   * confirmation for the open pane's agent (the pane's control). Like the two
   * stops it only asks: the request is sent by the confirmation's Yes, pressed
   * by the user, bound to the agent as it was when the question opened.
   * Answers `undefined` when it opened the confirmation, or the sentence
   * saying why it did not.
   */
  confirmGenerateConfig: (target: AgentViewTarget) => string | undefined;
  /*
   * How the dashboard is looked at, served by the OVERVIEW. Each answers
   * `undefined` when it happened, or the sentence saying why not.
   */
  /** Show the dashboard as its table or as Fleet (remembered per window). */
  setOverviewMode: (mode: OverviewMode) => string | undefined;
  /** Open the pane of the next or previous agent in the dashboard's order, or of the next one that needs the user. */
  stepAgent: (step: AgentStep) => string | undefined;
  /** Show only the agents that need the user, or every agent. */
  setNeedsYouFilter: (on: boolean) => string | undefined;
  /**
   * PRD #2662 M5a — open the blocked hosts list of agent `target` (the
   * tile's or row's Blocked line). Served by the overview.
   */
  openBlockedHosts: (target: BlockedHostTarget) => void;
  /**
   * PRD #2662 M5a — allow `target.host` for that agent alone: `undefined`
   * once allowed, or why not.
   */
  allowBlockedHost: (target: BlockedHostTarget & { host: string }) => string | undefined | Promise<string | undefined>;
  /** PRD #2662 M5a — allow `target.host` for every agent on the agent's deck (`network.allow`). */
  allowBlockedHostOnDeck: (target: BlockedHostTarget & { host: string }) => string | undefined | Promise<string | undefined>;
  /** PRD #2662 M5a — close the blocked hosts list. */
  closeBlockedHosts: () => void;
};

/**
 * Show the sentence a control's member refused with, when it refused.
 *
 * A member answers `undefined` when it did what was asked, the sentence that
 * says why when it did not, or a promise of either when the answer comes from
 * a daemon. Anything that is not a sentence is not a refusal.
 */
export function reportRefusal(refused: unknown, report: ((sentence: string) => void) | undefined): void {
  if (refused instanceof Promise) {
    void refused.then((later: unknown) => { if (typeof later === "string") report?.(later); });
    return;
  }
  if (typeof refused === "string") report?.(refused);
}

/**
 * Open one agent's pane over the current screen: the dashboard's row is
 * scrolled on screen first (issue #1492), where the host can reveal rows.
 */
export function openAgentView(context: Pick<AppControls, "navigate"> & Partial<Pick<AppControls, "revealAgent">>, target: AgentViewTarget): void {
  context.revealAgent?.(target.deckId, target.agentId);
  /* The view members named rather than spread, so nothing else a caller's
     target carries reaches the app's view state. */
  context.navigate({ kind: "agent", deckId: target.deckId, agentId: target.agentId, from: target.from, ...(target.incarnation !== undefined ? { incarnation: target.incarnation } : {}) });
}
