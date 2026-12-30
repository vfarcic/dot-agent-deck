import { useCallback, useContext, useEffect, useId, useRef, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import {
  AlertTriangle,
  BellRing,
  ChevronLeft,
  ChevronRight,
  CircleStop,
  FileCog,
  FileText,
  SquareTerminal,
  Unplug,
  X,
} from "lucide-react";
import { UNREPORTED } from "../types";
import { statusWord, statusWordLabel } from "../lib/statusWords";
import type {
  AgentSession,
  AgentTarget,
  InboxAttentionItem,
  RuntimeMode,
  TerminalFeed,
} from "../types";
import { terminalInputState, type AgentRecordFreshness, type NoTerminalState } from "../lib/terminalInput";
import { blockedReasonText } from "../lib/blockedReason";
import { restoreWarningText } from "../lib/restoreWarning";
import { attentionReason, inboxAttentionWords, inboxBadge, inboxNotice, inputHeldText, INBOX_ATTENTION_TUI_HINT, INBOX_WORDS } from "../lib/inboxWords";
import { displayBackgroundWork, displayUptime, plainPath } from "../lib/displayText";
import { agentTitle } from "../lib/agentNames";
import { configActionVerb, OVERVIEW_CLOCK_TICK_MS } from "./AgentOverview";
import { PullRequestBadge } from "./PullRequestBadge";
import { OpenPullRequest } from "../lib/githubLinks";
import { StartAgainContext, isStartAgainKey, startAgainLabel } from "../lib/startAgain";
import { questionBadgeText } from "../lib/questionAge";
import { TerminalViewport } from "./TerminalViewport";
import { reportRefusal, type AppControls } from "../lib/appControls";
import type { PaneSteps } from "../lib/paneSteps";

/**
 * Issue #1400 — ONE clock for every tile's TIME reading, however many tiles
 * subscribe, rather than a `useOverviewClock` per tile: nine tiles would be nine
 * intervals and nine visibility listeners ticking the same instant. Lifting a
 * clock into the deck instead would repaint the whole deck on every tick; a
 * subscription repaints only the tiles that read it. Same tick and the same
 * visibility rule as the overview's clock — paused while the document is
 * hidden, re-read the moment it is visible again.
 */
const tileClock = (() => {
  let now = Date.now();
  let timer: number | undefined;
  const listeners = new Set<() => void>();
  const read = () => { now = Date.now(); listeners.forEach((listener) => listener()); };
  const start = () => { if (timer === undefined) timer = window.setInterval(read, OVERVIEW_CLOCK_TICK_MS); };
  const stop = () => { if (timer !== undefined) { window.clearInterval(timer); timer = undefined; } };
  const onVisibilityChange = () => {
    if (document.visibilityState === "hidden") { stop(); return; }
    read();
    start();
  };
  return {
    subscribe(listener: () => void) {
      if (listeners.size === 0) {
        now = Date.now();
        if (document.visibilityState !== "hidden") start();
        document.addEventListener("visibilitychange", onVisibilityChange);
      }
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        if (listeners.size > 0) return;
        stop();
        document.removeEventListener("visibilitychange", onVisibilityChange);
      };
    },
    now: () => now,
  };
})();

const noSubscription = () => () => undefined;

/**
 * `Ctrl+D` switches the keyboard between an agent's terminal and the app, as
 * it switches between typing and command mode in the TUI: it is the key that
 * leaves a terminal, since `Escape` and `Tab` there are the agent's. The agent
 * does not receive it from this app, as it does not from the TUI on its default
 * keys. `Shift`, `Alt` and `⌘` with it are not it, so they keep whatever they
 * did.
 */
function isTerminalSwitchKey(event: KeyboardEvent): boolean {
  return event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "d";
}

/** The shared tile clock, subscribed only while `ticking` — a tile with no uptime to count does not repaint on the tick. */
function useTileClock(ticking: boolean): number {
  return useSyncExternalStore(ticking ? tileClock.subscribe : noSubscription, tileClock.now);
}

export interface AgentTileProps {
  agent: AgentSession;
  /** The pane's moves between agents (previous, next and next needing you) in the header, and why the last one did not happen. */
  steps?: PaneSteps;
  mode: RuntimeMode;
  terminalFeed?: TerminalFeed;
  /**
   * PRD #1105 — set when this pane has no terminal at all, and why.
   *
   * Absent means one is attached. Set, the terminal
   * tab renders the state and its sentence INSTEAD of a `TerminalViewport`:
   * mounting one that will receive no bytes paints a black rectangle reading
   * "this agent is producing no output", which is false about an agent working
   * normally elsewhere. See {@link NoTerminalState} for why it is not a value
   * inside the `SendResult` input vocabulary. Only a caller that can see both
   * the agent's deck and the selected one is able to answer it.
   */
  noTerminal?: NoTerminalState;
  /**
   * Issue #1143 — whether {@link AgentTileProps.agent} is this deck's current
   * answer or the last one it gave, defaulting to `"live"` because every other
   * render site in the app builds its records from a snapshot that just
   * arrived.
   *
   * `"held"` changes what the header ASSERTS, and only that. The status is the
   * field that lies hardest — `running` beside a live dot is a claim about
   * *now*, and the record may be arbitrarily old — so it reads `last seen:
   * running` and drops its live colour. The heading, the role and the identity
   * are left alone: they are what the agent IS rather than what it is doing,
   * and they do not decay the way a status does.
   */
  recordFreshness?: AgentRecordFreshness;
  /**
   * Both take the COMPOSITE identity since PRD #1105's cross-deck pane: this
   * tile's agent may be on a deck that is not the selected one, and an id alone
   * names an agent on every deck (`AgentTarget`).
   */
  onTerminalInput: (target: AgentTarget, data: string) => Promise<void>;
  onTerminalResize: (target: AgentTarget, cols: number, rows: number) => Promise<void>;
  /** PRD #882 — the geometry the daemon has applied for this agent, if known. */
  appliedGeometry?: { rows: number; cols: number };
  /**
   * PRD #1105 M2 — close the pane. Closing acts on the VIEW and this component
   * holds no view state, so the wrapper that positions the pane supplies it.
   */
  onClose?: () => void;
  /** Ask to end the agent, separately from the view-only Back control (issue #1402). */
  stopContext?: Pick<AppControls, "confirmStopAgent"> & Partial<Pick<AppControls, "reportRefused">>;
  /**
   * PRD #2119 — the open pane's Generate config: `context` is what its button
   * calls `confirmGenerateConfig` on, and `notice` is
   * the outcome of a request sent for this agent, shown in the pane so it is
   * not hidden behind it.
   */
  generateConfig?: { context?: Pick<AppControls, "confirmGenerateConfig"> & Partial<Pick<AppControls, "reportRefused">>; notice?: string };
  /** PRD #3014 — the agent's Brief tab. */
  brief?: AgentTileBrief;
}

/** PRD #3014 — the Brief tab beside the terminal, as the shell keeps it for the open agent (`useBriefTab`). */
export interface AgentTileBrief {
  /** Whether Brief is the selected tab. */
  selected: boolean;
  select: (selected: boolean) => void;
  /** Whether the agent waits for the user in its terminal. */
  needsYou: boolean;
  /** Whether the user opened Brief on this agent since its pane opened: its page is then kept behind the terminal, so what they typed or opened in it is there when they come back. */
  opened: boolean;
  /** What the tab draws, given how to go to the terminal. Behind the terminal (`selected` false) it takes no focus and sends nothing. */
  render: (openTerminal: () => void) => ReactNode;
}

/**
 * PRD #1666 §6.4: one listed deck message — who sent it, its subject, what it
 * means.
 */
function InboxAttentionRow({ item }: { item: InboxAttentionItem }) {
  return (
    <li className="agent-inbox-attention-row" data-testid={`inbox-attention-${item.messageId}`}>
      <span className="agent-inbox-attention-who">{item.fromLabel}</span>
      <span aria-hidden="true"> · </span>
      <span className="agent-inbox-attention-subject">{item.subject}</span>
      <span className="agent-inbox-attention-reason">{attentionReason(item.kind)}</span>
    </li>
  );
}

function formatTokens(tokens: number): string {
  return tokens >= 1_000 ? `${(tokens / 1_000).toFixed(1)}k` : String(tokens);
}

export function AgentTile({
  agent,
  steps,
  mode,
  terminalFeed,
  noTerminal,
  recordFreshness = "live",
  onTerminalInput,
  onTerminalResize,
  appliedGeometry,
  onClose,
  stopContext,
  generateConfig,
  brief,
}: AgentTileProps) {
  const briefSelected = brief?.selected === true;
  const generateContext = generateConfig?.context;
  /* PRD #1401 — the badge opens the pull request where the shell offers it. */
  const openPullRequest = useContext(OpenPullRequest);
  /* PRD #1666 part 2 (G-fix6): keystrokes and sizes carry the incarnation of
     the record this tile renders, so they reach the session attached for that
     process and never one attached for a restarted deck's agent of the same
     id. */
  const handleInput = useCallback((data: string) => {
    void onTerminalInput({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation }, data);
  }, [agent.daemonId, agent.id, agent.incarnation, onTerminalInput]);
  const handleResize = useCallback((cols: number, rows: number) => {
    void onTerminalResize({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation }, cols, rows);
  }, [agent.daemonId, agent.id, agent.incarnation, onTerminalResize]);
  // Issue #1042: one derivation for the terminal's state, its read-only gate
  // and the sentence beside it, so the three cannot disagree the way the tile's
  // inline status condition and the composer's own copy of it could.
  const startAgain = useContext(StartAgainContext);
  const offered = startAgain !== undefined && agent.startAgain === true && recordFreshness !== "held";
  const input = terminalInputState(agent, offered);
  const fixture = mode === "fixture";
  /* Issue #1143 — read once, so the header's two live-colour cues and its
     wording cannot disagree about the same record. */
  const held = recordFreshness === "held";
  /* Issue #1400 — TIME is the agent's uptime since the daemon spawned it, on
     the shared tile clock so it keeps counting between daemon events. A held
     record's process may be gone, so it claims no running span; nor does a
     record with no spawn instant, which keeps `duration`'s own reading. */
  const counting = !held && agent.spawnedAtMs !== undefined;
  /* Issue #1678 — background work the agent left running after its turn, on
     the same clock so its duration keeps counting between daemon events. A
     held record's reading may be arbitrarily old, so it claims none: the work
     it named may have ended long since, exactly as its process may have.
     The words carry seconds below an hour and the tick is
     `OVERVIEW_CLOCK_TICK_MS`, so between snapshots the reading advances in
     steps of up to that tick; it never runs ahead of the real span. */
  const background = held ? undefined : agent.background;
  /* Issue #2075 — a question the agent is waiting on, with how long it has
     waited, on the same clock. Not on a held record: its question may have
     been answered since, and an age counted from a past reading would claim
     a wait nobody can vouch for. */
  const question = held ? undefined : agent.pendingQuestion;
  const now = useTileClock(counting || background?.sinceMs !== undefined || question?.raisedAtMs !== undefined);
  const uptime = counting ? displayUptime(agent.spawnedAtMs, now) : undefined;
  const backgroundText = displayBackgroundWork(background, now);
  // Issue #2411: the daemon's word, the one the TUI's card uses (CLAUDE.md
  // rule 22), never the column the deck merges it into.
  const tileStatus = statusWord(agent);
  const tileStatusLabel = statusWordLabel(tileStatus);
  /*
    Issue #1798 — the title names the agent: its name, after its run's title
    for an orchestration agent. Every accessible name on the tile is built from
    the same clamped copy, so a screen reader names the tile the way it reads.
  */
  const title = agentTitle(agent);
  /*
    Issue #2001 — the muted words beside the title say what the agent IS, each
    fact once, and only the facts the deck has. The title is the agent's name, so a
    part that spells the same word is dropped: an agent started without a name
    is named after its command (`claude`), and a role keeps its role name until
    someone renames it. The role leads for an orchestration role and in the
    preview; outside an orchestration a live deck's role IS the agent type,
    which the binary already says, and so is a role that spells the binary
    (`Codex` beside `codex`). With no binary reported, that role is the only
    word for the type left, so it stays. The model is the preview's alone — a live
    deck has none, and deciding that by mode rather than by matching the word
    the bridge stores means no value the daemon sends can be hidden by its
    spelling.
  */
  const sameWord = (a: string, b?: string) => b !== undefined && a.trim().toLowerCase() === b.trim().toLowerCase();
  const nameIs = (word: string) => sameWord(word, agent.displayName);
  const identityParts = [
    (fixture || agent.tab.kind === "orchestration" || !agent.cli) && !nameIs(agent.role) && !sameWord(agent.role, agent.cli) ? agent.role : undefined,
    agent.cli && !nameIs(agent.cli) ? agent.cli : undefined,
    fixture ? agent.model : undefined,
    // PRD #2662 M9g — the TUI card's `Size:` row.
    agent.sandboxSize,
    agent.sandboxImage && `Image: ${agent.sandboxImage}`,
  ].filter((part): part is string => Boolean(part));
  const badge = inboxBadge(agent.inbox);
  /* Issue #2387: the deck holds a message for this agent — the header names
     exactly the agents this marks (`heldAgents`). */
  const holdWords = inboxAttentionWords(agent.inbox);
  const inboxNoticeRow = inboxNotice(agent.inbox);
  const inputHeldRow = inputHeldText(agent.inputHeld, agent.inputDiscarded === true);
  // PRD #1790 PR C: the TUI card's restore-warning row, in its words.
  const restoreWarningRow = restoreWarningText(agent.restoreWarning);
  const attention = agent.inbox?.attention ?? [];

  /*
   * Issue #2685 — opening an agent's pane puts the keyboard in its terminal,
   * so the user types a prompt without clicking the terminal first. Every way
   * into one agent's view (a row, the New agent dialog) mounts
   * this pane, so this is the one place that has to ask, and it asks through
   * the viewport's `focusToken`.
   *
   * Asked once per opening, when the pane mounts. The dashboard pane's
   * Previous / Next / Next needing you keep the same pane open with another
   * agent in it, so they ask nothing: `[`, `]` and `n` step
   * through agents only while the keyboard is outside the terminal, and
   * pulling it in after each step would make the second key a keystroke for
   * the agent.
   *
   * The deliberate exceptions, each read at the moment the pane opens:
   * - the agent has no terminal here (`noTerminal`), or its terminal is
   *   read-only, whose helper textarea is disabled and cannot take focus — so
   *   `Escape` still leaves such a pane;
   * - another dialog has the keyboard (a confirmation), which keeps it.
   *
   * While Brief is the selected tab the terminal takes no keyboard at all
   * (PRD #3014): it is mounted behind it, inert.
   */
  const tileRef = useRef<HTMLElement>(null);
  const focusOnOpen = useRef(false);
  focusOnOpen.current = !noTerminal && !input.readOnly && !briefSelected;
  /*
   * One focus request at a time, handed to the viewport for ONE commit and
   * then withdrawn (PR #2686 review). The viewport focuses whenever its token
   * changes to a positive value, including on mount, so a token left standing
   * would be replayed by any later remount of the terminal, such as one that
   * comes back after its daemon stopped answering. `live` is cleared by the effect below, which runs after the
   * viewport's own effect has focused (children's effects run first), so the
   * viewport sees N, then 0, then N+1 for the next request.
   */
  const [focusRequest, setFocusRequest] = useState({ token: 0, live: false });
  const request = useCallback(() => setFocusRequest((current) => ({ token: current.token + 1, live: true })), []);
  useEffect(() => {
    if (!focusOnOpen.current) return;
    const dialog = document.activeElement?.closest("[aria-modal='true']");
    if (dialog && !(tileRef.current && dialog.contains(tileRef.current))) return;
    request();
  }, [request]);
  useEffect(() => {
    if (focusRequest.live) setFocusRequest((current) => ({ ...current, live: false }));
  }, [focusRequest]);
  /*
   * `Ctrl+D` out of the terminal (see `isTerminalSwitchKey`). A capture
   * listener on the tile, so it runs before xterm's own on its helper textarea
   * and the agent never sees the key. The keyboard goes to the pane itself,
   * where `Escape`, `Tab` and `[` `]` `n` are the pane's again.
   */
  useEffect(() => {
    const tileNode = tileRef.current;
    if (!tileNode) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isTerminalSwitchKey(event)) return;
      const focused = document.activeElement;
      if (!(focused instanceof HTMLElement) || !tileNode.contains(focused) || !focused.closest(".agent-terminal-stack")) return;
      event.preventDefault();
      event.stopPropagation();
      const pane = tileNode.closest<HTMLElement>("[aria-modal='true']");
      if (pane) pane.focus({ preventScroll: true });
      else focused.blur();
    };
    tileNode.addEventListener("keydown", onKeyDown, true);
    return () => tileNode.removeEventListener("keydown", onKeyDown, true);
  }, []);
  /*
   * `Ctrl+D` back into the pane's terminal, from anywhere in the pane. Not
   * from a text field or another terminal, whose keys they are, nor from a
   * dialog over the pane or a control beside it, and only into a terminal that
   * would take focus on opening (the Terminal tab, writable).
   */
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const tileNode = tileRef.current;
      if (!isTerminalSwitchKey(event) || !tileNode || !focusOnOpen.current) return;
      const focused = document.activeElement;
      if (focused instanceof Element && focused.closest(".xterm, input, textarea, select, [contenteditable='true']")) return;
      const dialog = focused?.closest("[aria-modal='true']");
      /* From inside this pane, or with nothing focused; not from another
         dialog, nor from a control beside the pane that it leaves reachable,
         which keeps its own keys. */
      const inPane = dialog ? dialog.contains(tileNode) : !focused || focused === document.body;
      if (!inPane) return;
      event.preventDefault();
      request();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [request]);
  /*
   * PRD #3014 — a Brief kept behind Terminal is inert, which keeps the user's
   * keyboard out of it, but not a script of its page: that can still focus
   * something in the page's frame. The window then hears a blur while the
   * document still has focus, and the keyboard goes back to what had it.
   * `document.activeElement` does not tell: it can name the terminal while the
   * keys go to the frame. The window hears a focus once they really are back,
   * so it is looked at again until then: the script's focus and this one cross.
   */
  const briefPanel = useRef<HTMLDivElement>(null);
  const briefBehind = brief !== undefined && brief.opened && !briefSelected;
  useEffect(() => {
    if (!briefBehind) return;
    const inBrief = (node: Element | null) => briefPanel.current?.contains(node) === true;
    let last = inBrief(document.activeElement) ? null : document.activeElement;
    let taken = false;
    let checks: number[] = [];
    const stop = () => { checks.forEach((check) => window.clearTimeout(check)); checks = []; };
    const giveBack = () => {
      /* No focus in the document at all is another application's window. */
      if (!taken || !document.hasFocus()) return;
      const active = document.activeElement;
      /* Focusing what the document already calls active does nothing. */
      if (active instanceof HTMLElement) active.blur();
      window.focus();
      if (last instanceof HTMLElement && last.isConnected) last.focus({ preventScroll: true });
    };
    const onFocusIn = () => { if (!inBrief(document.activeElement)) last = document.activeElement; };
    const onFocus = () => { taken = false; };
    const onBlur = () => {
      taken = true;
      stop();
      checks = [0, 50, 250].map((after) => window.setTimeout(giveBack, after));
    };
    document.addEventListener("focusin", onFocusIn);
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    return () => {
      stop();
      document.removeEventListener("focusin", onFocusIn);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
    };
  }, [briefBehind]);
  /*
   * PRD #3014 — the tab strip. Arrow keys, Home and End move the keyboard
   * along it, and Enter, Space or a click selects: selecting Brief may ask the
   * agent for a page, so passing over it asks nothing. Choosing Terminal, here
   * or from the Brief, puts the keyboard back in the terminal when it takes any.
   */
  const tabsId = useId();
  const terminalTab = useRef<HTMLButtonElement>(null);
  const briefTab = useRef<HTMLButtonElement>(null);
  const openTerminal = () => {
    if (briefSelected) brief?.select(false);
    if (!noTerminal && !input.readOnly) request();
    else terminalTab.current?.focus();
  };
  const openBrief = () => {
    briefTab.current?.focus();
    if (!briefSelected) brief?.select(true);
  };
  const onTabKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, select: () => void) => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      select();
      return;
    }
    const other = event.currentTarget === terminalTab.current ? briefTab.current : terminalTab.current;
    const target = event.key === "ArrowLeft" || event.key === "ArrowRight" ? other : event.key === "Home" ? terminalTab.current : event.key === "End" ? briefTab.current : undefined;
    if (!target) return;
    event.preventDefault();
    target.focus();
  };
  const terminalNeedsYou = brief?.needsYou === true;
  /*
   * PRD #2662 M9h: `t` starts again an agent that did not start, from inside
   * its tile, or from its open pane with nothing focused. Never while text is
   * typed.
   */
  const again = offered ? () => startAgain({ deckId: agent.daemonId, agentId: agent.id }) : undefined;
  const pressAgain = useRef(again);
  pressAgain.current = again;
  useEffect(() => {
    if (!offered) return;
    const onKeyDown = (event: KeyboardEvent) => {
      const tileNode = tileRef.current;
      if (!isStartAgainKey(event) || event.defaultPrevented || !tileNode) return;
      const focused = document.activeElement;
      if (focused instanceof Element && focused.closest("input, textarea, select, [contenteditable='true']")) return;
      const pane = focused?.closest("[aria-modal='true']");
      const here = focused && focused !== document.body ? tileNode.contains(focused) || (pane?.contains(tileNode) ?? false) : focusOnOpen.current;
      if (!here) return;
      event.preventDefault();
      pressAgain.current?.();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [offered]);

  return (
    <article
      ref={tileRef}
      className="agent-tile"
      data-testid={`agent-tile-${agent.role.toLowerCase().replaceAll(" ", "-")}`}
      data-status={agent.status}
      /*
        Issue #1143 — whether the record behind every field in this box is the
        deck's current answer or its last one. Deliberately a SIBLING of
        `data-status` rather than a value inside it: a `held` written into the
        status vocabulary would have to be read by everything that keys on a
        status, and the held record still HAS a status — it is simply one that
        was true earlier. Two facts, two attributes.
      */
      data-agent-record={recordFreshness}
      /* The seam the stylesheet's pane rules key off. An attribute selector outranks a bare class even
         inside a media query, so `[data-presentation="overlay"]` overrides the
         `.agent-*` base rules with no stylesheet reordering. */
      data-presentation="overlay"
      /* Its name, so the pane can be told apart without its contents. */
      aria-label={title.shown}
    >
      <header className="agent-header">
        <div className="agent-identity">
          <span className={`agent-state-mark status-${tileStatus}${held ? " is-held" : ""}`} aria-hidden="true" />
          <div>
            {/*
              Issue #1798 — one line: the agent's name, the muted facts that
              say what it is, and its badges and status.
            */}
            <div className="agent-title-line">
                  <h2 title={title.full}>{title.shown}</h2>
                  {/* Issue #856: the binary the daemon named, dropped entirely
                      when it named none — each separator goes with the part it
                      precedes rather than dangling. */}
                  {identityParts.length > 0 && (
                    <span className="agent-identity-facts">
                      {identityParts.map((part, index) => (
                        <span key={index}>{index > 0 && <span aria-hidden="true"> · </span>}{part}</span>
                      ))}
                    </span>
                  )}
              {/* PRD #2662 M9i — what the sandbox uses of its size, the TUI card's line. Not on a held record: that use is a past reading. */}
              {agent.sandboxUse && !held && <span className={agent.closeToLimit ? "sandbox-use is-close" : "sandbox-use"} data-testid={`sandbox-use-${agent.id}`}>{agent.sandboxUse}</span>}
              {agent.isStartRole && <span className="coordinator-badge" title="Orchestration start role">ORCHESTRATOR</span>}
              {/* PRD #2662 M2 — where the agent runs, in the TUI's words: the card and the pane's top border there. */}
              {agent.placement && <span className="placement-badge" data-testid={`placement-badge-${agent.id}`} title={`Runs in ${agent.placement}`}>{agent.placement}</span>}
              {/* Issue #2075 — the TUI card's badge, in the same words. */}
              {question && <span className="question-badge" data-testid={`question-badge-${agent.id}`} title="A question is waiting for an answer">{questionBadgeText(question, now)}</span>}
              {/*
                Issue #1143 — a held record's status is a past reading, so it is
                worded as one, and the live colour goes with it because a teal
                dot says "now" louder than any label can unsay.

                `last seen: <status>` rather than `last seen <status>`: the
                label-and-value reading is grammatical for every value the field
                takes, and half of them are not verbs — `last seen passed` and
                `last seen queued` do not parse, where `last seen: passed` does.
              */}
              <span className={`status-label status-${tileStatus}${held ? " is-held" : ""}`}>{held ? `last seen: ${tileStatusLabel}` : tileStatusLabel}</span>
              {/*
                Issue #2387 — beside the status, never instead of it: the status
                is what the agent is doing, this is what the deck is doing. Its
                hover gives the hold's words, the ones the header's name gives.
                A held record (a daemon that is not answering) keeps the marker
                as part of its past report, greyed like its status, so no agent
                the header could ever name is drawn without it.
              */}
              {holdWords && <span className={`held-marker${held ? " is-held" : ""}`} data-testid={`held-marker-${agent.id}`} title={held ? `last seen: ${holdWords}` : holdWords}>{INBOX_WORDS.attentionHeld}</span>}
              {/* PRD #1401 — the agent's pull request, when the daemon found one. */}
              {agent.pullRequest && (
                <PullRequestBadge
                  pullRequest={agent.pullRequest}
                  testId={`pr-badge-${agent.id}`}
                  onOpen={openPullRequest && agent.pullRequest.url ? () => openPullRequest({ deckId: agent.daemonId, agentId: agent.id }) : undefined}
                />
              )}
              {/* PRD #1666: the inbox line the TUI's card prints too. */}
              {badge && !held && <span className="agent-inbox-badge" data-testid={`inbox-badge-${agent.id}`}>{badge}</span>}
            </div>
            {/* Issue #714: say WHY the agent is blocked, beside the status it
                explains. Not on a held record: that status is a past reading. */}
            {agent.status === "blocked" && !held && (
              <p className="agent-blocked-reason" data-testid={`blocked-reason-${agent.id}`}>{blockedReasonText(agent.blocked)}</p>
            )}
            {/* PRD #1666: why the agent is in error, when the deck said — a
                message it could not deliver. */}
            {agent.deliveryNotice && !held && (
              <p className="agent-delivery-notice" data-testid={`delivery-notice-${agent.id}`}>{agent.deliveryNotice}</p>
            )}
            {/* PRD #211: the agent's own words for its error or Needs Input —
                the TUI card's reason row. */}
            {agent.statusReason && !held && (
              <p className={agent.status === "failed" ? "agent-delivery-notice" : "agent-status-reason"} data-testid={`status-reason-${agent.id}`}>{agent.statusReason}</p>
            )}
            {/* PRD #1666 §6.5: what the deck says about this agent's deck
                messages beyond the badge — the TUI card's notice row — and the
                messages waiting on the user's Retry or Cancel. */}
            {/* PRD #1666 part 3 (Q35, core §7): the deck holds what the user
                typed into this pane, and says why — the TUI card's row. */}
            {/* PRD #2119: what became of Generate config for this agent. */}
            {generateConfig?.notice && (
              <p className="agent-config-notice" role="status" data-testid={`config-notice-${agent.id}`}>{generateConfig.notice}</p>
            )}
            {inputHeldRow && !held && (
              <p className="agent-inbox-notice" data-testid={`input-held-${agent.id}`}>{inputHeldRow}</p>
            )}
            {inboxNoticeRow && !held && (
              <p className="agent-inbox-notice" data-testid={`inbox-notice-${agent.id}`}>{inboxNoticeRow}</p>
            )}
            {attention.length > 0 && !held && (
              <ul className="agent-inbox-attention" data-testid={`inbox-attention-list-${agent.id}`}>
                {attention.map((item) => (
                  <InboxAttentionRow key={item.messageId} item={item} />
                ))}
              </ul>
            )}
            {attention.length > 0 && !held && (
              <p className="agent-inbox-notice" data-testid={`inbox-attention-tui-${agent.id}`}>{INBOX_ATTENTION_TUI_HINT}</p>
            )}
            {/* PRD #1790 PR C: the deck saw this agent start outside its
                launcher, so a restart will not bring it back. Display only:
                there is nothing to act on. */}
            {restoreWarningRow && !held && (
              <p className="agent-delivery-notice" data-testid={`restore-warning-${agent.id}`}>{restoreWarningRow}</p>
            )}
            {/* PRD #2662 M5a: hosts the agent's network refused, the TUI
                card's line. Display here; the dashboard row's line opens the
                list with the allows. */}
            {agent.blockedLine && (
              <p className="agent-delivery-notice" data-testid={`blocked-line-${agent.id}`}>{agent.blockedLine}</p>
            )}
            {/* PRD #2662 M9a: the agent never started, in the TUI card's
                words. Display only; the tile's close is how it ends. */}
            {agent.startFailedLine && (
              <p className="agent-delivery-notice" role="status" data-testid={`start-failed-line-${agent.id}`}>{agent.startFailedLine}</p>
            )}
            {/* PRD #2662 M9h: New agent, filled in with what that start was given. */}
            {again && (
              <button type="button" className="button secondary compact start-again" data-testid={`start-again-${agent.id}`} aria-keyshortcuts="t" onClick={again}><kbd aria-hidden="true">t</kbd> {startAgainLabel(agent)}</button>
            )}
            {/* PRD #2662 M9b, M9i: the agent ended, its sandbox kept or not, in
                the TUI card's words. Display only; closing the agent deletes it. */}
            {agent.keptLine && (
              <p className="agent-delivery-notice" role="status" data-testid={`kept-line-${agent.id}`}>{agent.keptLine}</p>
            )}
            {/* PRD #2662: what a person can do for an agent close to its memory
                limit, in the TUI card's words; gone with the use line. */}
            {agent.closeToLimit && agent.sizeAdvice && !held && (
              <p className="agent-status-reason" role="status" data-testid={`size-advice-${agent.id}`}>{agent.sizeAdvice}</p>
            )}
            {/* PRD #2662 M9a: the deck restarted and took the agent back, in
                the TUI card's words; drawn here, outside the terminal, so
                nothing the agent draws hides them. Display only. */}
            {agent.restartLines?.map((line, index) => (
              <p key={index} className="agent-delivery-notice" role="status" data-testid={`restart-line-${agent.id}-${index}`}>{line}</p>
            ))}
            {/* Issue #1678: the agent's turn is over and something it started
                is still running — the TUI card's words, counts only. */}
            {backgroundText && (
              <p className="agent-background-work" data-testid={`background-work-${agent.id}`}>{backgroundText}</p>
            )}
          </div>
        </div>
        <div className="agent-header-actions">
          {/* PR #2491 decision 2026-11-25 — the moves between agents, in the dashboard's order. */}
          {steps && (
            <div className="agent-pane-nav" role="group" aria-label="Agents">
              {steps.notice && <span className="agent-pane-nav-notice" role="status" data-testid="agent-pane-nav-notice">{steps.notice}</span>}
              <button
                type="button"
                className="agent-pane-control"
                data-testid="agent-pane-previous"
                aria-label="Previous agent"
                title="Previous agent ([)"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => reportRefusal(steps.controls.stepAgent("previous"), steps.controls.reportRefused)}
              ><ChevronLeft size={14} /></button>
              <button
                type="button"
                className="agent-pane-control"
                data-testid="agent-pane-next"
                aria-label="Next agent"
                title="Next agent (])"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => reportRefusal(steps.controls.stepAgent("next"), steps.controls.reportRefused)}
              ><ChevronRight size={14} /></button>
              <button
                type="button"
                className="agent-pane-needs-you"
                data-testid="agent-pane-next-needs-you"
                title="Next agent that needs you (n)"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => reportRefusal(steps.controls.stepAgent("needs-you"), steps.controls.reportRefused)}
              ><BellRing size={13} aria-hidden="true" /><span className="agent-pane-needs-you-words">Next needing you</span></button>
            </div>
          )}
          {/* PRD #2119 — Update config when the daemon reports the project already has one; each label written out whole. */}
          {generateContext && (configActionVerb(agent) === "Update" ? (
            <button
              className="agent-generate-config-control"
              title="Update config"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => reportRefusal(generateContext.confirmGenerateConfig({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" }), generateContext.reportRefused)}
            ><FileCog size={14} aria-hidden="true" /> Update config</button>
          ) : (
            <button
              className="agent-generate-config-control"
              title="Generate config"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => reportRefusal(generateContext.confirmGenerateConfig({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" }), generateContext.reportRefused)}
            ><FileCog size={14} aria-hidden="true" /> Generate config</button>
          ))}
          {stopContext && (
            <button
              className="agent-stop-control"
              title="Close agent"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => reportRefusal(stopContext.confirmStopAgent({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" }), stopContext.reportRefused)}
            ><CircleStop size={14} aria-hidden="true" /> Close agent</button>
          )}
          {onClose && (
            <button
              className="agent-pane-control"
              aria-label="Back to dashboard"
              title="Back to dashboard"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={onClose}
            ><X size={14} /></button>
          )}
        </div>
      </header>

      <div className="agent-assignment">
        <span>ASSIGNMENT</span>
        <p>{agent.task}</p>
      </div>

      <div className="agent-instruments" aria-label={`${title.shown} run metrics`}>
        <div title={uptime && `Spawned by the daemon at: ${uptime.title}`}><span>TIME</span><strong>{uptime?.label ?? agent.duration}</strong></div>
        {fixture ? (
          <>
            <div><span>TOKENS</span><strong>{formatTokens(agent.tokens)}</strong></div>
            <div><span>COST</span><strong>${agent.cost.toFixed(2)}</strong></div>
            <div><span>CONTEXT</span><strong>{agent.contextPercent}%</strong></div>
          </>
        ) : (
          <>
            <div><span>TOOLS</span><strong>{agent.toolCount}</strong></div>
          </>
        )}
      </div>

      <div className="agent-tabs" role="tablist" aria-label={`${title.shown} details`}>
        <button
          ref={terminalTab}
          type="button"
          id={`${tabsId}-terminal`}
          className={["is-terminal", briefSelected ? "" : "is-active", terminalNeedsYou ? "needs-you" : ""].filter(Boolean).join(" ")}
          role="tab"
          aria-selected={!briefSelected}
          aria-controls={`${tabsId}-terminal-panel`}
          tabIndex={briefSelected ? -1 : 0}
          aria-label={terminalNeedsYou ? "Terminal, Needs you" : "Terminal"}
          title={terminalNeedsYou ? "Terminal: this agent needs you there" : "Terminal"}
          onMouseDown={(event) => event.stopPropagation()}
          onKeyDown={(event) => onTabKeyDown(event, openTerminal)}
          onClick={openTerminal}
        >
          <SquareTerminal size={16} aria-hidden="true" />
          <span>Terminal</span>
          {terminalNeedsYou && <span className="agent-tab-needs-you"><BellRing size={13} aria-hidden="true" /> Needs you</span>}
        </button>
        {brief && (
          <button
            ref={briefTab}
            type="button"
            id={`${tabsId}-brief`}
            className={briefSelected ? "is-active" : undefined}
            role="tab"
            aria-selected={briefSelected}
            aria-controls={briefSelected || brief.opened ? `${tabsId}-brief-panel` : undefined}
            tabIndex={briefSelected ? 0 : -1}
            aria-label="Brief"
            title="Brief: the page this agent keeps for you"
            onMouseDown={(event) => event.stopPropagation()}
            onKeyDown={(event) => onTabKeyDown(event, openBrief)}
            onClick={openBrief}
          >
            <FileText size={16} aria-hidden="true" />
            <span>Brief</span>
          </button>
        )}
      </div>

      <div className="agent-panels">
      {/* PRD #3014 — while Brief is selected the terminal stays mounted behind it at its own size, so switching neither restarts it, clears it nor resizes the agent's; hidden and inert, it takes no key and is not read out. */}
      <div className={`agent-panel${briefSelected ? " is-behind" : ""}`} role="tabpanel" id={`${tabsId}-terminal-panel`} aria-labelledby={`${tabsId}-terminal`} inert={briefSelected} aria-hidden={briefSelected || undefined}>
        {/*
          PRD #1105 — `data-terminal-state` is the sibling of the viewport's
          own `data-input-state`, and it answers the outer question: is there
          a terminal here at all. `"attached"` is written positively rather
          than left absent so both directions can be asserted, and so a
          reader of the DOM never has to infer a state from a missing
          attribute.
        */}
        <div className="agent-terminal-stack" data-terminal-state={noTerminal?.reason ?? "attached"}>
          {noTerminal ? (
            /*
              No `TerminalViewport` — this is the whole point rather than a
              saving. One mounted here would allocate an xterm and a WebGL
              context to render nothing, and what the user would read off that
              black rectangle is a claim about the agent. The box carries the
              sentence itself and is its own live region: there is no terminal
              beside it for the sentence to be beside.
            */
            <div
              className="panel-empty terminal-absent"
              data-testid={`terminal-absent-${agent.id}`}
              role="status"
              /* The exact instant behind the sentence's relative age, the
                 same pairing every other relativised instant in this app
                 uses (`ActivityDisplay`) — and labelled here rather than
                 left bare, exactly as the overview's activity and uptime
                 cells label theirs, because an ISO string alone in a tooltip
                 says nothing about what it is the time OF. Absent where
                 there is no held record to date. */
              title={noTerminal.noticeTitle && `Last reported by the daemon at: ${noTerminal.noticeTitle}`}
            >
              <Unplug size={15} aria-hidden="true" />
              <span>{noTerminal.notice}</span>
            </div>
          ) : (
            <>
              <TerminalViewport
                agentId={agent.id}
                /* The agent's OWN deck, never the selected one: the feed is keyed
                   by the composite identity because ids collide across decks. */
                deckId={agent.daemonId}
                /* And its daemon process (PRD #1666 part 2, G-fix7): a
                   restarted deck's agent with the same id has a feed and an
                   xterm of its own. */
                incarnation={agent.incarnation}
                label={title.shown}
                transcript={agent.transcript}
                terminalFeed={terminalFeed}
                readOnly={input.readOnly}
                inputState={input.state}
                focusToken={focusRequest.live ? focusRequest.token : 0}
                onInput={handleInput}
                onResize={handleResize}
                applied={appliedGeometry}
              />
              {input.notice && (
                <p
                  className={`terminal-input-status is-${input.tone}`}
                  data-testid={`terminal-input-status-${agent.id}`}
                  role="status"
                >
                  <AlertTriangle size={12} aria-hidden="true" />
                  {input.notice}
                </p>
              )}
            </>
          )}
        </div>
      </div>
      {brief && (briefSelected || brief.opened) && (
        /* Hidden without leaving the layout: a page's frame loses its document, and what was typed in it, when it is removed, and its height when it has no box. */
        <div ref={briefPanel} className={`agent-brief${briefSelected ? "" : " is-behind"}`} role="tabpanel" id={`${tabsId}-brief-panel`} aria-labelledby={`${tabsId}-brief`} inert={!briefSelected} aria-hidden={!briefSelected || undefined}>
          {brief.render(openTerminal)}
        </div>
      )}
      </div>

      <footer className="agent-footer">
        {/* Issue #2001 — the lease is the preview's; a live tile prints none
            rather than a fixed `LEASE · UNAVAILABLE`, and neither prints
            `"unknown"`, the field's own absence marker (no daemon value spells
            it; see `AgentSession.writeLease`). An empty cell keeps the footer's
            three columns where they are. */}
        <span>{fixture && agent.writeLease !== "unknown" ? `LEASE · ${agent.writeLease.toUpperCase()}` : null}</span>
        {/*
          The deck's own word for a working directory the daemon did not report.
          The model says `undefined` rather than carrying the word, because the
          daemon can legitimately report a directory NAMED "Unavailable" and a
          sentinel it can spell is one it can forge (M8 audit); the substitution
          lives here, where it is printed, so nothing matches on it. No `title`
          in that case — there is no path to put in one.
        */}
        <span title={agent.cwd && plainPath(agent.cwd)}>{fixture ? agent.worktree : agent.cwd == null ? UNREPORTED : plainPath(agent.cwd)}</span>
        {agent.activeTool && <strong>{agent.activeTool}</strong>}
      </footer>
    </article>
  );
}
