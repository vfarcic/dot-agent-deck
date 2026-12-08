import { useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { VoiceNumber } from "./VoiceNumber";
import {
  AlertTriangle,
  BellRing,
  BookOpenText,
  Box,
  Check,
  CheckCircle2,
  ChevronLeft,
  ChevronRight,
  CircleDot,
  CircleStop,
  FileCode2,
  FileCog,
  GitCompareArrows,
  Handshake,
  IdCard,
  Maximize2,
  Pencil,
  ShieldCheck,
  SquareTerminal,
  Unplug,
  X,
} from "lucide-react";
import { UNREPORTED } from "../types";
import { statusWord, statusWordLabel } from "../lib/statusWords";
import type {
  AgentPanePresentation,
  AgentSession,
  AgentTarget,
  EvidenceItem,
  InboxActionResult,
  InboxActionVerb,
  InboxAttentionItem,
  PanelTab,
  RuntimeMode,
  TerminalFeed,
} from "../types";
import { terminalInputState, type AgentRecordFreshness, type NoTerminalState } from "../lib/terminalInput";
import { blockedReasonText } from "../lib/blockedReason";
import { restoreWarningText } from "../lib/restoreWarning";
import { attentionReason, inboxActionText, inboxAttentionWords, inboxBadge, inboxNotice, inputHeldText, INBOX_WORDS } from "../lib/inboxWords";
import { displayBackgroundWork, displayUptime } from "../lib/displayText";
import { agentTitle } from "../lib/agentNames";
import { configActionVerb, OVERVIEW_CLOCK_TICK_MS } from "./AgentOverview";
import { OutputReader } from "./OutputReader";
import { PullRequestBadge } from "./PullRequestBadge";
import { OpenPullRequest } from "../lib/prBrowser";
import { questionBadgeText } from "../lib/questionAge";
import { TerminalViewport } from "./TerminalViewport";
import { VOICE_ACTIONS, type VoiceActionContext } from "../lib/voiceActions";

const tabs: { id: PanelTab; label: string; icon: typeof SquareTerminal }[] = [
  { id: "terminal", label: "Terminal", icon: SquareTerminal },
  /* PR #2491 decision 2026-11-26 — offered wherever the pane has the agent's
     card (`cardTab`), with or without the experimental flag. */
  { id: "card", label: "Card", icon: IdCard },
  { id: "diff", label: "Diff", icon: GitCompareArrows },
  { id: "checks", label: "Checks", icon: ShieldCheck },
  { id: "handoffs", label: "Delegations", icon: Handshake },
  { id: "artifacts", label: "Artifacts", icon: Box },
];

/**
 * Issue #1400 — the tab this agent's pane actually shows. With the agent
 * details hidden (`DesktopFeatures.showAgentDetails` off) only Terminal and,
 * where the pane has the agent's card (`hasCard`, PR #2491 decision
 * 2026-11-26), Card are on offer, so a stored tab naming one of the other four
 * falls back to Terminal rather than rendering a panel no tab selects; so does
 * Card on a pane with no card. Derived, never written back, so the stored
 * choice survives the flag being turned on. `App`'s list of shown terminals
 * reads this too, so the two cannot disagree about which tiles mounted one.
 */
export function shownPanelTab(tab: PanelTab, showDetails: boolean, hasCard = false): PanelTab {
  if (tab === "card") return hasCard ? "card" : "terminal";
  return showDetails ? tab : "terminal";
}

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

/**
 * The tile whose terminal `Ctrl+D` last left: with no pane open, `Ctrl+D`
 * goes back to it, as the TUI's goes back to the pane you came from. One for
 * the whole app, because the keyboard is one.
 */
let terminalLeft: HTMLElement | undefined;

/** The shared tile clock, subscribed only while `ticking` — a tile with no uptime to count does not repaint on the tick. */
function useTileClock(ticking: boolean): number {
  return useSyncExternalStore(ticking ? tileClock.subscribe : noSubscription, tileClock.now);
}

export interface AgentTileProps {
  agent: AgentSession;
  /**
   * PR #2491 decision 2026-11-25 — the overview pane's navigation (previous,
   * next and next needing-you agent), in the header, when the agent's daemon
   * shows cards.
   */
  cardHeader?: { controls: Pick<VoiceActionContext, "stepAgentCard"> & Partial<Pick<VoiceActionContext, "reportRefused">> };
  /**
   * PR #2491 decision 2026-11-26 — the agent's Card tab, beside Terminal:
   * `panel` is what it shows (rendered only while it is the shown tab), and
   * `needsYou` puts a bell on the tab and says so in its name. The terminal
   * stays mounted, in the same box, under the Card tab, so switching tabs
   * never resizes it.
   */
  cardTab?: { panel: ReactNode; needsYou: boolean };
  /**
   * PR #1451 round 3, change 3 — the number this tile shows while voice is
   * on: first in its header and in its accessible name. The 1–4 keys focus
   * the same tiles in the same order.
   */
  voiceNumber?: number;
  /**
   * PRD #1105 M1 — which of this component's two presentations to render.
   *
   * Required rather than defaulted to `"tile"`, so a new render site has to
   * say which of the two it is instead of inheriting one silently. M3 made
   * `App.tsx`'s `AgentPaneFrame` the only thing that renders this component,
   * at either presentation, so the prop is set in exactly one place and the
   * cost of requiring it stayed one line.
   *
   * The four differences M1 established, recorded here because this prop is
   * where a later implementer will look for them:
   *
   * 1. **Panel tabs — the same set at BOTH sizes** (all five with
   *    `showDetails`, Terminal alone without it, and Card beside Terminal
   *    wherever `cardTab` is given). The tab set is a property of
   *    the agent, not of the box. `tab` is controlled by `App` and keyed by
   *    agent id, so the overlay inherits the tile's tab and hands it back on
   *    close; a presentation that dropped tabs would have to coerce that
   *    shared state behind the user's back. What the presentation DOES change
   *    is the strip's labels — today they are shown by a `min-width: 1450px`
   *    media query, which asks about the WINDOW when the question is how wide
   *    this pane is.
   * 2. **Header — same content, relaxed clamps.** Everything in the header
   *    identifies the agent, and identity matters MORE in the overlay, where
   *    the grid position that used to say which agent you are looking at is
   *    gone. So nothing is removed; `.agent-assignment`'s two-line clamp is
   *    relaxed because it exists for a half-width tile. The close control is
   *    NOT derived from this prop — closing acts on the view, not on the
   *    agent, so it arrives as an optional `onClose` callback gating an
   *    affordance, the pattern `onRename` already uses here.
   * 3. **The terminal's box — CSS only, no measurement change.**
   *    `TerminalViewport` measures its host with `FitAddon` under a
   *    `ResizeObserver`, so a bigger box reports a bigger geometry through the
   *    path that already exists. `"overlay"` drops `.agent-panel`'s fixed
   *    `height: 42vh` band for `flex: 1 1 auto`. Note the overlay must
   *    override the tile's media queries too, `max-width: 680px`'s
   *    `.agent-panel, .agent-tabs { display: none }` above all — an overlay
   *    that inherited it would show no terminal at all.
   * 4. **The Reader launcher — `"tile"` only.** `OutputReader` binds `Escape`
   *    on `window`, and so will the overlay; two listeners on the same target
   *    both fire, so one `Escape` inside the overlay would close the Reader
   *    AND the overlay. Beyond that the overlay already IS reading width, with
   *    colour and a cursor. Hiding the button is not sufficient on its own:
   *    `readerOpen` is local state reset only on `agent.id`, so the overlay
   *    must also not RENDER `<OutputReader>`.
   *
   *    **This difference is necessary and was not sufficient**, which is the
   *    correction the PR review made. It governs the tile being promoted and
   *    says nothing about the other tiles the pane is drawn over, which stay at
   *    `"tile"` and keep any Reader they already had — a second `window`
   *    listener, behind the scrim, answering the same `Escape`. The screen-wide
   *    half is {@link AgentTileProps.panePresent}, and the two are deliberately
   *    separate: one is a fact about this box, the other a fact about the
   *    screen, and only the first is a presentation.
   *
   * What this prop deliberately CANNOT express: that the tile and the overlay
   * share one xterm instance. That is a property of where the element sits in
   * the React tree, not of what it is rendered with — which is why M3 has to
   * promote the tile's element in place rather than re-parent it.
   */
  presentation: AgentPanePresentation;
  /**
   * Issue #1400 — `DesktopFeatures.showAgentDetails`: whether to offer the
   * Diff, Checks, Delegations and Artifacts tabs, which a live daemon supplies
   * nothing for. Required, so each render
   * site says which rather than inheriting a default. PRD #1399 decides what
   * becomes of each.
   */
  showDetails: boolean;
  mode: RuntimeMode;
  selected: boolean;
  tab: PanelTab;
  terminalFeed?: TerminalFeed;
  evidence: EvidenceItem[];
  /**
   * PRD #1105 — set when this pane has no terminal at all, and why.
   *
   * Absent means one is attached, which is every tile on the deck and every
   * overview-origin pane whose agent is on the selected deck. Set, the terminal
   * tab renders the state and its sentence INSTEAD of a `TerminalViewport`:
   * mounting one that will receive no bytes paints a black rectangle reading
   * "this agent is producing no output", which is false about an agent working
   * normally elsewhere. See {@link NoTerminalState} for why it is not a value
   * inside the `SendResult` input vocabulary.
   *
   * A capability-shaped prop rather than a `presentation` branch, for the
   * reason {@link AgentTileProps.onOpen} is one: it describes what this render
   * site can honour, and only a caller that can see both the agent's deck and
   * the selected one is able to answer it.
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
  /** Increments when the command palette asks this tile's terminal to focus. */
  terminalFocusToken?: number;
  onSelect: () => void;
  onTabChange: (tab: PanelTab) => void;
  /**
   * Both take the COMPOSITE identity since PRD #1105's cross-deck pane: this
   * tile's agent may be on a deck that is not the selected one, and an id alone
   * names an agent on every deck (`AgentTarget`).
   */
  onTerminalInput: (target: AgentTarget, data: string) => Promise<void>;
  onTerminalResize: (target: AgentTarget, cols: number, rows: number) => Promise<void>;
  /** PRD #882 — the geometry the daemon has applied for this agent, if known. */
  appliedGeometry?: { rows: number; cols: number };
  onEvidenceSelect: (id: string) => void;
  /** Rename the agent; an empty `displayName` clears its name. */
  onRename?: (agentId: string, displayName: string, incarnation?: string) => Promise<void>;
  /**
   * PRD #1105 M5 — enlarge this agent, supplied only by a parent that owns the
   * view. A capability rather than a `presentation` branch, for the reason
   * `onRename` is one: the affordance exists exactly when somebody can honour
   * it, and a tile rendered by a caller with no navigation (every standalone
   * `ControlDeck` in the tests) must not offer a control that does nothing.
   */
  onOpen?: () => void;
  /**
   * True while an agent pane is open ANYWHERE in this screen — including over
   * a different agent's tile.
   *
   * This is not `presentation === "overlay"` and cannot be derived from it. The
   * promoted tile renders no Reader, but the tiles it is drawn over stay at
   * `presentation="tile"`, and a background tile whose Reader was already open
   * keeps an `OutputReader` mounted behind the scrim with its own `window`
   * `keydown` listener. Two listeners on one target both answer one `Escape` —
   * `stopPropagation` does nothing between them — so opening the Reader on tile
   * A and then the pane on tile B made one `Escape` close both. Dismissing a
   * Reader nobody can see costs the user nothing and is what makes
   * `DeckShell`'s "exactly one listener" true rather than documented-as-false.
   */
  panePresent?: boolean;
  /**
   * PRD #1105 M2 — close the pane, the mirror of {@link AgentTileProps.onOpen}.
   *
   * Deliberately NOT derived from `presentation`: closing acts on the VIEW and
   * this component holds no view state, so "is this rendered as an overlay" and
   * "can this be closed" are two facts and only one of them is a presentation.
   * The wrapper that positions the tile is what supplies it.
   */
  onClose?: () => void;
  /** Ask to end the agent, separately from the view-only Back control (issue #1402). */
  stopContext?: Pick<VoiceActionContext, "confirmStopAgent" | "reportRefused">;
  /**
   * PRD #2119 — the open pane's Generate config: `context` is what its button
   * dispatches `VOICE_ACTIONS.confirmGenerateConfig` through, and `notice` is
   * the outcome of a request sent for this agent, shown in the pane so it is
   * not hidden behind it.
   */
  generateConfig?: { context?: Pick<VoiceActionContext, "confirmGenerateConfig" | "reportRefused">; notice?: string };
  /**
   * PRD #1666 §6.4 — Retry or Cancel one deck message the tile lists, at the
   * revision it shows. Supplied only where a daemon can answer: without it the
   * rows show no buttons, as a control that does nothing must not exist.
   */
  onInboxAction?: (target: AgentTarget, item: { paneId: string; messageId: string; revision: number }, verb: InboxActionVerb) => Promise<InboxActionResult>;
}

/**
 * PRD #1666 §6.4: one listed deck message — who sent it, its subject, what it
 * means — with its own Retry and Cancel, and the deck's answer once one was
 * pressed. Retry is not offered once the message is out of attempts.
 */
function InboxAttentionRow({ agent, item, onInboxAction }: {
  agent: AgentSession;
  item: InboxAttentionItem;
  onInboxAction?: AgentTileProps["onInboxAction"];
}) {
  const [answer, setAnswer] = useState<string>();
  const [busy, setBusy] = useState(false);
  const paneId = agent.paneId;
  const act = async (verb: InboxActionVerb) => {
    if (!onInboxAction || busy || !paneId) return;
    setBusy(true);
    try {
      const result = await onInboxAction(
        { deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation },
        { paneId, messageId: item.messageId, revision: item.revision },
        verb,
      );
      setAnswer(inboxActionText(verb, result.outcome));
    } catch (cause) {
      setAnswer(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <li className="agent-inbox-attention-row" data-testid={`inbox-attention-${item.messageId}`} onMouseDown={(event) => event.stopPropagation()}>
      <span className="agent-inbox-attention-who">{item.fromLabel}</span>
      <span aria-hidden="true"> · </span>
      <span className="agent-inbox-attention-subject">{item.subject}</span>
      <span className="agent-inbox-attention-reason">{attentionReason(item.kind)}</span>
      {onInboxAction && paneId && (
        <span className="agent-inbox-attention-actions">
          {item.kind !== "out_of_attempts" && (
            <button type="button" disabled={busy} onClick={() => void act("retry")}>{INBOX_WORDS.retry}</button>
          )}
          <button type="button" disabled={busy} onClick={() => void act("cancel")}>{INBOX_WORDS.cancel}</button>
        </span>
      )}
      {answer && <span className="agent-inbox-attention-answer" role="status">{answer}</span>}
    </li>
  );
}

function formatTokens(tokens: number): string {
  return tokens >= 1_000 ? `${(tokens / 1_000).toFixed(1)}k` : String(tokens);
}

export function AgentTile({
  agent,
  cardHeader,
  cardTab,
  voiceNumber,
  presentation,
  showDetails,
  mode,
  selected,
  tab: storedTab,
  terminalFeed,
  evidence,
  noTerminal,
  recordFreshness = "live",
  terminalFocusToken,
  onSelect,
  onTabChange,
  onTerminalInput,
  onTerminalResize,
  appliedGeometry,
  onEvidenceSelect,
  onRename,
  onOpen,
  panePresent,
  onClose,
  stopContext,
  generateConfig,
  onInboxAction,
}: AgentTileProps) {
  const generateContext = generateConfig?.context;
  /* PRD #1401 — the badge opens the in-app browser where the shell offers one. */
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
  const agentEvidence = evidence.filter((item) => agent.handoffIds.includes(item.id) || item.agentId === agent.id);
  // Issue #1042: one derivation for the terminal's state, its read-only gate
  // and the sentence beside it, so the three cannot disagree the way the tile's
  // inline status condition and the composer's own copy of it could.
  const input = terminalInputState(agent);
  const fixture = mode === "fixture";
  const tab = shownPanelTab(storedTab, showDetails, cardTab !== undefined);
  /* The tabs on offer: Terminal; Card where the pane has the agent's card;
     the other four with the agent details shown. */
  const offeredTabs = tabs.filter(({ id }) => id === "terminal" || (id === "card" ? cardTab !== undefined : showDetails));
  /**
   * PRD #1105 M1 difference 4. The Reader launcher is `"tile"`-only, and
   * hiding the BUTTON is not enough: `readerOpen` is reset only when
   * `agent.id` changes, so a user with the Reader open on this tile who then
   * enlarges this same agent would carry `true` across and mount an
   * `OutputReader` inside the overlay — whose `window` `keydown` listener and
   * the overlay's would both answer one `Escape`, closing the Reader AND the
   * pane behind it. So the render is gated too, and the state is simply
   * unreachable at overlay presentation.
   *
   * That closes the SAME-tile route and no other; the cross-tile one is
   * `panePresent`, folded in at `readerSuppressed` below.
   */
  const overlay = presentation === "overlay";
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
  /**
   * The Reader is suppressed at overlay presentation (M1 difference 4, above)
   * AND whenever any pane is open over this screen (see `panePresent`). The
   * second term is the cross-tile half the first cannot express: it is a fact
   * about the screen, not about this tile's own box.
   *
   * Gating the render as well as the state is deliberate. The effect below
   * dismisses an open Reader, but effects run after the commit, so for one
   * commit both listeners would still be bound without this.
   */
  const readerSuppressed = overlay || Boolean(panePresent);
  const [renameDraft, setRenameDraft] = useState<string>();
  const [readerOpen, setReaderOpen] = useState(false);
  /* A deck restart can hand this tile another agent under the same id (PRD
     #1666 part 2): the draft goes with the agent it was opened on. */
  useEffect(() => { setRenameDraft(undefined); setReaderOpen(false); }, [agent.id, agent.incarnation]);
  // Dismissed, not merely hidden: a Reader that came back when the pane closed
  // would answer the NEXT `Escape` instead of the deck, which is the same
  // surprise one step later.
  useEffect(() => { if (readerSuppressed) setReaderOpen(false); }, [readerSuppressed]);

  /* An empty name clears the agent's name, so its title goes back to its
     default, as an empty Rename does in the TUI (CLAUDE.md rule 22). */
  const commitRename = () => {
    const next = renameDraft?.trim();
    setRenameDraft(undefined);
    if (!onRename || next === undefined || next === agent.displayName) return;
    void onRename(agent.id, next, agent.incarnation);
  };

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
   * into one agent's view (a row, a card, a tile's Open, voice, the New agent
   * dialog) ends in this tile at overlay presentation, so this is the one
   * place that has to ask, and it asks through the viewport's `focusToken`, as
   * the palette's "Focus" entry does.
   *
   * Asked once per opening, when the presentation becomes `overlay`. The
   * dashboard pane's Previous / Next / Next needing you keep the same tile
   * open with another agent in it, so they ask nothing: `[`, `]` and `n` step
   * through agents only while the keyboard is outside the terminal, and
   * pulling it in after each step would make the second key a keystroke for
   * the agent.
   *
   * The deliberate exceptions, each read at the moment the pane opens:
   * - the pane opens on its Card tab, where the terminal is covered;
   * - the agent has no terminal here (`noTerminal`), or its terminal is
   *   read-only, whose helper textarea is disabled and cannot take focus — so
   *   `Escape` still leaves such a pane;
   * - another dialog has the keyboard (a confirmation, voice's "Which one?"),
   *   which keeps it.
   * Voice is not one: listening, voice typing and Reading do not go through
   * the focused element, so the terminal takes focus with voice on as well.
   */
  const tileRef = useRef<HTMLElement>(null);
  const focusOnOpen = useRef(false);
  focusOnOpen.current = tab === "terminal" && !noTerminal && !input.readOnly;
  /*
   * One focus request at a time, handed to the viewport for ONE commit and
   * then withdrawn (PR #2686 review). The viewport focuses whenever its token
   * changes to a positive value, including on mount, so a token left standing
   * would be replayed by any later remount of the terminal — a closed tile's
   * tab switched away and back — and a token derived from the palette's
   * per-agent value would change again when the palette targets another
   * agent. `live` is cleared by the effect below, which runs after the
   * viewport's own effect has focused (children's effects run first), so the
   * viewport sees N, then 0, then N+1 for the next request.
   */
  const [focusRequest, setFocusRequest] = useState({ token: 0, live: false });
  const request = useCallback(() => setFocusRequest((current) => ({ token: current.token + 1, live: true })), []);
  useEffect(() => {
    if (!overlay || !focusOnOpen.current) return;
    const dialog = document.activeElement?.closest("[aria-modal='true']");
    if (dialog && !(tileRef.current && dialog.contains(tileRef.current))) return;
    request();
  }, [overlay, request]);
  /* The palette's request: a NEW positive value for this tile. Its value going
     back to zero, when the palette targets another agent, asks nothing. */
  const paletteToken = useRef(0);
  useEffect(() => {
    const token = terminalFocusToken ?? 0;
    const asked = token > 0 && token !== paletteToken.current;
    paletteToken.current = token;
    if (asked) request();
  }, [terminalFocusToken, request]);
  useEffect(() => {
    if (focusRequest.live) setFocusRequest((current) => ({ ...current, live: false }));
  }, [focusRequest]);
  /*
   * `Ctrl+D` out of the terminal (see `isTerminalSwitchKey`). A capture
   * listener on the tile, so it runs before xterm's own on its helper textarea
   * and the agent never sees the key. In the open pane the keyboard goes to the
   * pane itself, where `Escape`, `Tab` and `[` `]` `n` are the pane's again;
   * in a tile on the daemon's screen it goes back to the app, whose keys
   * (`?`, `1`–`4`, `⌘K`) then work.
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
      terminalLeft = tileNode;
      const pane = overlay ? tileNode.closest<HTMLElement>("[aria-modal='true']") : null;
      if (pane) pane.focus({ preventScroll: true });
      else focused.blur();
    };
    tileNode.addEventListener("keydown", onKeyDown, true);
    return () => tileNode.removeEventListener("keydown", onKeyDown, true);
  }, [overlay]);
  /*
   * `Ctrl+D` back into the terminal: the open pane's, from anywhere in that
   * pane, or with no pane open the one `Ctrl+D` last left. Not from a text
   * field or another terminal, whose keys they are, nor from a dialog over
   * them or a control beside the open pane, and only into a terminal that
   * would take focus on opening (the Terminal tab, writable).
   */
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const tileNode = tileRef.current;
      if (!isTerminalSwitchKey(event) || !tileNode || !focusOnOpen.current) return;
      const focused = document.activeElement;
      if (focused instanceof Element && focused.closest(".xterm, input, textarea, select, [contenteditable='true']")) return;
      const dialog = focused?.closest("[aria-modal='true']");
      if (overlay) {
        /* From inside this pane, or with nothing focused; not from another
           dialog, nor from a control beside the pane that it leaves
           reachable (voice's), which keeps its own keys. */
        const inPane = dialog ? dialog.contains(tileNode) : !focused || focused === document.body;
        if (!inPane) return;
      } else if (terminalLeft !== tileNode || dialog || document.querySelector(".agent-pane-overlay")) {
        return;
      }
      event.preventDefault();
      request();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [overlay, request]);

  return (
    <article
      ref={tileRef}
      className={`agent-tile ${selected ? "is-selected" : ""}`}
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
      /* The seam the presentation differences key off. An attribute selector
         outranks a bare class even inside a media query, so
         `[data-presentation="overlay"]` can override the tile's own responsive
         rules with no stylesheet reordering. Nothing matches it yet. */
      data-presentation={presentation}
      /* Its name, so the tile can be told apart without its contents — with
         the voice number first while one is shown. */
      aria-label={voiceNumber === undefined ? title.shown : `${voiceNumber}. ${title.shown}`}
      data-voice-number={voiceNumber}
      onMouseDown={onSelect}
    >
      <header className="agent-header">
        <div className="agent-identity">
          <span className={`agent-state-mark status-${tileStatus}${held ? " is-held" : ""}`} aria-hidden="true" />
          <div>
            {/*
              Issue #1798 — one line: the agent's name, the muted facts that
              say what it is, its badges and status, and the rename pencil.
              Renaming swaps the name and its facts for the field, in place.
            */}
            <div className="agent-title-line">
              <VoiceNumber number={voiceNumber} hidden />
              {renameDraft !== undefined ? (
                <div className="agent-rename" onMouseDown={(event) => event.stopPropagation()}>
                  <input
                    autoFocus
                    aria-label={`Rename ${title.shown}`}
                    value={renameDraft}
                    onChange={(event) => setRenameDraft(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") { event.preventDefault(); commitRename(); }
                      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); setRenameDraft(undefined); }
                    }}
                  />
                  <button aria-label={`Save ${title.shown} name`} onClick={commitRename}><Check size={12} /></button>
                  <button aria-label={`Cancel renaming ${title.shown}`} onClick={() => setRenameDraft(undefined)}><X size={12} /></button>
                </div>
              ) : (
                <>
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
                </>
              )}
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
              {onRename && renameDraft === undefined && (
                <button
                  className="agent-rename-trigger"
                  aria-label={`Rename ${title.shown}`}
                  title={`Rename ${title.shown}`}
                  onMouseDown={(event) => event.stopPropagation()}
                  onClick={() => setRenameDraft(agent.displayName)}
                ><Pencil size={11} /></button>
              )}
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
                  <InboxAttentionRow key={item.messageId} agent={agent} item={item} onInboxAction={onInboxAction} />
                ))}
              </ul>
            )}
            {/* PRD #1790 PR C: the deck saw this agent start outside its
                launcher, so a restart will not bring it back. Display only:
                there is nothing to act on, so no voice action (rule 23). */}
            {restoreWarningRow && !held && (
              <p className="agent-delivery-notice" data-testid={`restore-warning-${agent.id}`}>{restoreWarningRow}</p>
            )}
            {/* Issue #1678: the agent's turn is over and something it started
                is still running — the TUI card's words, counts only. */}
            {backgroundText && (
              <p className="agent-background-work" data-testid={`background-work-${agent.id}`}>{backgroundText}</p>
            )}
          </div>
        </div>
        <div className="agent-header-actions">
          {/* PR #2491 decision 2026-11-25 — the moves between agents, in the dashboard's order. */}
          {cardHeader && (
            <div className="agent-pane-card-nav" role="group" aria-label="Agents">
              <button
                type="button"
                className="agent-pane-control"
                data-testid="agent-pane-previous"
                aria-label="Previous agent"
                title="Previous agent ([)"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => VOICE_ACTIONS.previousAgentCard.run(cardHeader.controls)}
              ><ChevronLeft size={14} /></button>
              <button
                type="button"
                className="agent-pane-control"
                data-testid="agent-pane-next"
                aria-label="Next agent"
                title="Next agent (])"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => VOICE_ACTIONS.nextAgentCard.run(cardHeader.controls)}
              ><ChevronRight size={14} /></button>
              <button
                type="button"
                className="agent-pane-needs-you"
                data-testid="agent-pane-next-needs-you"
                title="Next agent that needs you (n)"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => VOICE_ACTIONS.nextNeedsYouCard.run(cardHeader.controls)}
              ><BellRing size={13} aria-hidden="true" /><span className="agent-pane-needs-you-words">Next needing you</span></button>
            </div>
          )}
          {/*
            PRD #1105 M5's deck entry point, and M2's way back out. Both are
            native `<button>`s in the header rather than a click handler on the
            article, because the article already owns `onMouseDown` for
            selection and a whole-tile activation would have no keyboard
            equivalent, no role and no accessible name. The name carries the
            agent so a deck of nine reads as nine distinct controls.
          */}
          {onOpen && (
            <button
              className="agent-pane-control"
              aria-label={`Open ${title.shown} agent`}
              title={`Open ${title.shown} in a full-window pane`}
              onMouseDown={(event) => event.stopPropagation()}
              onClick={onOpen}
            ><Maximize2 size={13} /></button>
          )}
          {/* PRD #2119 — Update config when the daemon reports the project already has one; each label written out whole for the voice table's label check. */}
          {generateContext && (configActionVerb(agent) === "Update" ? (
            <button
              className="agent-generate-config-control"
              title="Update config"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => VOICE_ACTIONS.confirmGenerateConfig.run(generateContext, { deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" })}
            ><FileCog size={14} aria-hidden="true" /> Update config</button>
          ) : (
            <button
              className="agent-generate-config-control"
              title="Generate config"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => VOICE_ACTIONS.confirmGenerateConfig.run(generateContext, { deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" })}
            ><FileCog size={14} aria-hidden="true" /> Generate config</button>
          ))}
          {stopContext && (
            <button
              className="agent-stop-control"
              title="Close agent"
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => VOICE_ACTIONS.confirmStopAgent.run(stopContext, { deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation, from: "overview" })}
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
        {offeredTabs.map(({ id, label, icon: Icon }) => {
          /* PR #2491 decision 2026-11-26 — the Card tab's bell while the agent needs you, drawn as the Checks tab draws its count, and said in its name. */
          const named = id === "card" && cardTab?.needsYou ? "Card, needs you" : label;
          return (
            <button
              key={id}
              className={tab === id ? "is-active" : ""}
              role="tab"
              aria-selected={tab === id}
              aria-label={named}
              title={named}
              data-testid={id === "card" ? "agent-card-tab" : undefined}
              onMouseDown={(event) => event.stopPropagation()}
              onClick={() => onTabChange(id)}
            >
              <Icon size={13} aria-hidden="true" />
              <span>{label}</span>
              {id === "checks" && agent.checks.length > 0 && <em>{agent.checks.length}</em>}
              {id === "card" && cardTab?.needsYou && <em className="agent-tab-bell" data-testid="card-tab-bell"><BellRing size={10} aria-hidden="true" /></em>}
            </button>
          );
        })}
        {!readerSuppressed && (
          <button
            className="reader-open"
            data-testid={`reader-open-${agent.id}`}
            title="Open a large readable view of this agent's output"
            onMouseDown={(event) => event.stopPropagation()}
            onClick={() => setReaderOpen(true)}
          >
            <BookOpenText size={13} aria-hidden="true" />
            <span>Reader</span>
          </button>
        )}
      </div>

      {!readerSuppressed && readerOpen && <OutputReader agent={agent} onClose={() => setReaderOpen(false)} />}

      <div className="agent-panel" role="tabpanel" aria-label={tab === "card" ? `${title.shown}'s card` : undefined}>
        {(tab === "terminal" || tab === "card") && (
          /*
            PRD #1105 — `data-terminal-state` is the sibling of the viewport's
            own `data-input-state`, and it answers the outer question: is there
            a terminal here at all. `"attached"` is written positively rather
            than left absent so both directions can be asserted, and so a
            reader of the DOM never has to infer a state from a missing
            attribute.

            PR #2491 decision 2026-11-26 — kept mounted, in its own box, while
            the Card tab is drawn over it (`is-covered` hides it without
            changing its size), so switching tabs never resizes the agent's
            terminal.
          */
          <div className={`agent-terminal-stack${tab === "card" ? " is-covered" : ""}`} data-terminal-state={noTerminal?.reason ?? "attached"}>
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
                  onFocus={onSelect}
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
        )}
        {tab === "card" && cardTab && <div className="agent-card-tab">{cardTab.panel}</div>}
        {tab === "diff" && (
          <div className="text-panel diff-panel">
            <div className="panel-caption"><FileCode2 size={14} /> Changed files</div>
            {agent.diff.length ? agent.diff.map((line) => <code key={line}>{line}</code>) : <EmptyPanel label={fixture ? "No changes in this agent's lease" : "Diff data is not exposed by the daemon"} />}
          </div>
        )}
        {tab === "checks" && (
          <div className="text-panel checks-panel">
            {agent.checks.length ? agent.checks.map((check) => (
              <div className="check-row" key={check.id}>
                {check.status === "passed" ? <CheckCircle2 size={15} /> : <CircleDot size={15} />}
                <div><strong>{check.name}</strong><span>{check.command ?? "Pending command"}</span></div>
                <small>{check.duration ?? check.status}</small>
              </div>
            )) : <EmptyPanel label={fixture ? "No checks attached" : "Check results are not exposed by the daemon"} />}
          </div>
        )}
        {tab === "handoffs" && (
          <div className="text-panel handoff-panel">
            {agentEvidence.length ? agentEvidence.map((item) => (
              <button key={item.id} onClick={() => onEvidenceSelect(item.id)}>
                <span className={`verdict verdict-${item.verdict.toLowerCase()}`}>{item.verdict}</span>
                <div><strong>{item.title}</strong><small>{item.from} → {item.to}</small></div>
              </button>
            )) : <EmptyPanel label={fixture ? "No delegation events yet" : "Structured delegations are not exposed by the daemon"} />}
          </div>
        )}
        {tab === "artifacts" && (
          <div className="text-panel artifact-panel">
            {agent.artifacts.length ? agent.artifacts.map((artifact) => (
              <div key={artifact.id}><Box size={14} /><span><strong>{artifact.name}</strong><code>{artifact.path}</code></span></div>
            )) : <EmptyPanel label={fixture ? "No artifacts produced" : "Artifacts are not exposed by the daemon"} />}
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
        <span title={agent.cwd}>{fixture ? agent.worktree : agent.cwd ?? UNREPORTED}</span>
        {agent.activeTool && <strong>{agent.activeTool}</strong>}
      </footer>
    </article>
  );
}

function EmptyPanel({ label }: { label: string }) {
  return <div className="panel-empty"><CircleDot size={15} /><span>{label}</span></div>;
}
