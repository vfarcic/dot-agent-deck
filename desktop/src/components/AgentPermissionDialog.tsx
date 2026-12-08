import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { ShieldQuestion } from "lucide-react";

import { insideVoicePeer, overlayAbove, OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import {
  AGENT_PERMISSION_ALLOW,
  AGENT_PERMISSION_BODY,
  AGENT_PERMISSION_COVERED,
  AGENT_PERMISSION_KEEP,
  AGENT_PERMISSION_KEYS_ARM_MS,
  AGENT_PERMISSION_NOT_SHOWN,
  AGENT_PERMISSION_TITLE,
  AGENT_PERMISSION_TOO_SMALL,
  answeredMessage,
  DECK_LABEL_BUDGET,
  deckParts,
  FOLDER_BUDGET,
  folderParts,
  joinParts,
  labelLine,
  PANE_NAME_BUDGET,
  paneParts,
  publishAgentPermission,
  shortPaneParts,
  type LabelParts,
} from "../lib/agentPermissions";
import { deckName } from "../lib/displayText";
import { ownWorkTicket } from "../lib/shownDialogs";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import type { AgentPermissionAnswer, AgentPermissionRequest, ConnectionView, DeckFleet } from "../types";

/** The key that makes each choice, the TUI prompt's: `k` keeps, `a` allows, `Esc` decides later. */
type Choice = "keep" | "allow" | "later";
const KEYS: Record<string, Choice> = { k: "keep", a: "allow", Escape: "later" };

/** The runtime calls the question needs; a runtime without `answerAgentPermission` shows none. */
export type AgentPermissionRuntime = {
  answerAgentPermission?: (deckId: string, requestId: string, allow: boolean) => Promise<AgentPermissionAnswer>;
  declareAgentPermissionDialog?: (open: boolean) => Promise<void>;
};

/** A sentence the question leaves behind, for the shell's toast. */
export type AgentPermissionNotice = { message: string; detail?: string };

/** One waiting question of one connected deck, with what the app calls that deck. */
type Pending = { deckId: string; revision: number; request: AgentPermissionRequest; deck: AskingDeck };

/** The deck that asks, as the app itself names it (audit A4). */
export type AskingDeck = { name: string; address?: string };

/** What the app calls `connection`'s deck: its `deckName`, and its address. */
function askingDeck(connection: ConnectionView): AskingDeck {
  return { name: deckName(connection), ...(connection.socketPath ? { address: connection.socketPath } : {}) };
}

/** The deck line's parts, every one through `labelLine`. */
function deckLabel(deck: AskingDeck): LabelParts {
  return deckParts(labelLine(deck.name, DECK_LABEL_BUDGET), deck.address === undefined ? undefined : labelLine(deck.address, DECK_LABEL_BUDGET));
}

/**
 * One label line: the fixed words and the label, the label in a span of its
 * own so the dialog can tell whether its start is drawn. A row of its own,
 * cut with an ellipsis rather than wrapped (audit A5); `title` carries the
 * whole line.
 */
function LabelRow({ parts, rowRef, className, testId }: { parts: LabelParts; rowRef: RefObject<HTMLParagraphElement | null>; className?: string; testId: string }) {
  const text = joinParts(parts);
  return <p ref={rowRef} className={className === undefined ? "agent-permission-label" : `agent-permission-label ${className}`} data-testid={testId} title={text}>{parts.before}<span className="agent-permission-name">{parts.label}</span>{parts.after}</p>;
}

/**
 * Whether the start of `row`'s label (its first character, with room for the
 * ellipsis after it) is drawn inside the row: the row is cut at its right
 * edge, so a label that starts past it is not shown at all (PR #2733 review
 * M4, the TUI's blank pane name).
 */
function labelStartShown(row: HTMLElement): boolean {
  const label = row.querySelector<HTMLElement>(".agent-permission-name");
  if (!label) return false;
  const drawn = label.getBoundingClientRect();
  /* Its first character and the ellipsis after it, about one and a half
     characters, or the whole label when it is shorter than that. */
  const room = Math.min(drawn.width, 1.5 * (Number.parseFloat(getComputedStyle(row).fontSize) || 0));
  return drawn.left + room <= row.getBoundingClientRect().right;
}

/** The identity of a question in this app: its deck and its id there. */
function questionKey(deckId: string, requestId: string): string {
  return `${deckId}\u0000${requestId}`;
}

/**
 * The first waiting stop-deck question of the observed decks, in fleet order.
 * Only a connected deck's, only while unanswered, and not one `skip` holds
 * back (review R2: a question put away or answered on one deck must not hide
 * another deck's behind it).
 */
export function pendingAgentPermission(fleet: DeckFleet, skip: (question: Omit<Pending, "deck">) => boolean = () => false): Pending | undefined {
  for (const deck of fleet) {
    const { connection } = deck;
    const deckId = connection.deckId;
    const permissions = connection.agentPermissions;
    if (deckId === undefined || connection.status !== "connected" || !permissions) continue;
    if (permissions.stopDeckAllowed !== undefined) continue;
    const request = permissions.requests.find((candidate) => candidate.key === "stop-deck");
    if (!request) continue;
    const question = { deckId, revision: permissions.revision, request };
    if (!skip(question)) return { ...question, deck: askingDeck(connection) };
  }
  return undefined;
}

/**
 * PRD #1886 part B — the shell's half of the question: shows the first deck's
 * waiting question over whatever is open, since an agent is waiting on the
 * answer. `Esc` (and voice's `close`) puts it away until an agent asks again;
 * an answer goes to the deck, which stores it for good and tells the agents.
 */
export function AgentPermissionGate({ runtime, fleet, onNotice }: { runtime: AgentPermissionRuntime; fleet: DeckFleet; onNotice: (notice: AgentPermissionNotice) => void }) {
  /* The revision each question was put away at: it opens again when the
     deck's revision moves past it (an agent asked again). */
  const dismissed = useRef(new Map<string, number>());
  /* A question answered here, hidden until the deck's snapshot drops it. */
  const answered = useRef(new Set<string>());
  // voice-registry-exempt: re-renders the gate after a dismissal or an answer recorded in the refs above; set only by the dialog's own answers
  const [, setTick] = useState(0);
  /* Skipping the put-away and answered questions in the search, rather than
     after it, lets the next deck's question show (review R2). */
  const pending = pendingAgentPermission(fleet, (question) => {
    const asked = questionKey(question.deckId, question.request.requestId);
    const put = dismissed.current.get(asked);
    return answered.current.has(asked) || (put !== undefined && question.revision <= put);
  });
  const answer = runtime.answerAgentPermission;
  const key = pending ? questionKey(pending.deckId, pending.request.requestId) : undefined;
  const shown = pending !== undefined && answer !== undefined && key !== undefined;

  const declare = runtime.declareAgentPermissionDialog;
  useEffect(() => {
    if (!shown || !declare) return;
    void declare(true).catch(() => undefined);
    return () => { void declare(false).catch(() => undefined); };
  }, [shown, declare]);

  const choose = useCallback((choice: Choice) => {
    if (!pending || !answer || key === undefined) return;
    if (choice === "later") {
      dismissed.current.set(key, pending.revision);
      setTick((tick) => tick + 1);
      return;
    }
    answered.current.add(key);
    setTick((tick) => tick + 1);
    /* PR #2733 review, round 4 — an answer a voice command gave is that
       command's own work until the deck has saved it (or refused it, and the
       question comes back), so the next deck's question taking this one's
       place is the answer's result, not a change behind the user's back
       (`lib/shownDialogs.ts`). */
    const finish = ownWorkTicket();
    answer(pending.deckId, pending.request.requestId, choice === "allow").then(
      (reply) => {
        onNotice({ message: answeredMessage(reply.allowed) });
        finish();
      },
      (error: unknown) => {
        answered.current.delete(key);
        setTick((tick) => tick + 1);
        onNotice({ message: "DOT Deck could not save your answer; it will ask again.", detail: error instanceof Error ? error.message : String(error) });
        finish();
      },
    );
  }, [answer, key, onNotice, pending]);

  if (!shown || !pending) return null;
  return <AgentPermissionDialog key={key} token={key} request={pending.request} deck={pending.deck} onAnswer={(allow) => choose(allow ? "allow" : "keep")} onDismiss={() => choose("later")} />;
}

/**
 * PRD #1886 part B — the "Let agents stop the deck?" question: the TUI's
 * prompt, in its words and with its keys. `k` (Keep it to me) keeps stopping
 * the deck to the user, `a` (Let agents stop the deck) lets agents stop it,
 * and `Esc` decides later. Keep has the focus when it opens, as in the TUI.
 *
 * The pane name and folder come from the deck and are shown as text nodes
 * only, through `labelLine` (one line, no control, bidi or invisible
 * characters, cut to a budget). Each answer button dispatches through the
 * voice action registry (CLAUDE.md rule 23): `keepDeckStopToMe` and
 * `letAgentsStopDeck` are the `keep_deck_stop_to_me` and
 * `let_agents_stop_deck` rows, which answer only while this dialog is on
 * screen and nothing is drawn over it.
 */
export function AgentPermissionDialog({ request, deck, token, onAnswer, onDismiss }: { request: AgentPermissionRequest; deck?: AskingDeck; token?: string; onAnswer: (allow: boolean) => void; onDismiss: () => void }) {
  const [inVoicePeer, setInVoicePeer] = useState<boolean>();
  const placed = useCallback((node: HTMLDivElement | null) => { if (node) setInVoicePeer(insideVoicePeer(node)); }, []);
  const ref = useInertBackground<HTMLElement>(inVoicePeer === false, OVERLAY_LAYER.dialog, onDismiss);
  const keepButton = useRef<HTMLButtonElement>(null);
  const allowButton = useRef<HTMLButtonElement>(null);
  const deckRow = useRef<HTMLParagraphElement>(null);
  const paneRow = useRef<HTMLParagraphElement>(null);
  const folderRow = useRef<HTMLParagraphElement>(null);

  /* PR #2733 audit P2 — whether what identifies the question (the deck, pane
     and folder lines, each with the start of its label drawn) and both
     choices are all wholly inside the dialog's visible box, with no choice
     drawn over a line. The stylesheet lays them out one under another and
     clips the dialog rather than scrolling it, so a window too short or a
     zoom too large leaves the choices out; the keys then answer nothing, as
     the TUI's prompt does under its "enlarge the terminal" notice, and `Esc`
     still decides later. */
  const shown = useCallback((): boolean => {
    const section = ref.current;
    const buttons = [keepButton.current, allowButton.current];
    if (!section || buttons.some((button) => !button)) return false;
    const visible = section.getBoundingClientRect();
    const inside = (box: DOMRect) => box.top >= visible.top && box.bottom <= visible.bottom && box.left >= visible.left && box.right <= visible.right;
    const overlap = (a: DOMRect, b: DOMRect) => a.top < b.bottom && b.top < a.bottom && a.left < b.right && b.left < a.right;
    const choices = buttons.map((button) => button!.getBoundingClientRect());
    if (!choices.every(inside)) return false;
    return [deckRow.current, paneRow.current, folderRow.current].every((row) => {
      if (!row) return row === deckRow.current;
      const box = row.getBoundingClientRect();
      return inside(box) && !choices.some((choice) => overlap(box, choice)) && labelStartShown(row);
    });
  }, [ref]);

  /* The pane line in the TUI's narrow form, `Pane: “…”`, once the sentence
     left no room for the name: kept until the row is wider than it was when
     the sentence failed, so the two forms never take turns at one width. */
  const [shortPane, setShortPane] = useState(false);
  const shortPaneAt = useRef<number | undefined>(undefined);
  /* Whether the question was all in view when last measured, starting from
     unmeasured: the keys arm only once it is. */
  const [whole, setWhole] = useState(true);
  const wholeNow = useRef(true);
  const rearm = useRef<() => void>(() => undefined);

  /** Measure the drawn dialog: switch the pane line's form if it must, else note whether the question is all in view, arming the keys afresh when it comes back into view. */
  const settle = useCallback(() => {
    const row = paneRow.current;
    if (row) {
      const width = row.clientWidth;
      if (shortPaneAt.current === undefined && !labelStartShown(row)) {
        shortPaneAt.current = width;
        setShortPane(true);
        return;
      }
      if (shortPaneAt.current !== undefined && width > shortPaneAt.current) {
        shortPaneAt.current = undefined;
        setShortPane(false);
        return;
      }
    }
    const now = shown();
    if (now === wholeNow.current) return;
    wholeNow.current = now;
    setWhole(now);
    if (now) rearm.current();
  }, [shown]);

  /** Whether a key or a spoken answer may answer now: the question was in view before this moment and still is. One that has just come back into view arms afresh instead. */
  const answerable = useCallback(() => {
    const before = wholeNow.current;
    settle();
    return before && wholeNow.current;
  }, [settle]);

  const onChoose = useCallback((choice: Choice) => {
    if (choice === "later") onDismiss();
    else if (answerable()) onAnswer(choice === "allow");
  }, [answerable, onAnswer, onDismiss]);

  /* Voice's two answers, published while the dialog is on screen. A LAYOUT
     effect, so they are published in the commit that draws the dialog and
     taken back in the one that removes it. The token is the deck and the
     question (the gate's key), so a spoken answer is refused when another
     question took this one's place after the words were spoken (PRD #1886
     review, Qodo 1 / Greptile P1); a dialog shown alone names its request. */
  const published = token ?? request.requestId;
  useLayoutEffect(() => publishAgentPermission({
    token: published,
    answer: (allow) => {
      if (overlayAbove(ref.current)) return AGENT_PERMISSION_COVERED;
      if (!answerable()) return AGENT_PERMISSION_NOT_SHOWN;
      onAnswer(allow);
      return undefined;
    },
  }), [answerable, onAnswer, published, ref]);

  /* The keys answer only after a pause as long as the TUI's arm delay, each
     key held back before then starting the wait again (audit A3): it opens on
     its own, so typing that was going on elsewhere answers nothing, however
     long it goes on. */
  const keys = useReminderKeys(ref, KEYS, AGENT_PERMISSION_KEYS_ARM_MS, onChoose, { quiet: true });
  rearm.current = keys.rearm;

  /* Measured after every render, before it is painted, and again whenever
     the dialog's size or the window's (a resize, a zoom) changes. */
  useLayoutEffect(() => { settle(); });
  useEffect(() => {
    const again = () => settle();
    window.addEventListener("resize", again);
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(again);
    if (ref.current) observer?.observe(ref.current);
    void document.fonts?.ready.then(again);
    return () => {
      window.removeEventListener("resize", again);
      observer?.disconnect();
    };
  }, [ref, settle]);

  /* Keep has the focus, as in the TUI: the safe answer is the default. The
     dialog clips rather than scrolls, so focusing never moves what it shows. */
  useEffect(() => { keepButton.current?.focus({ preventScroll: true }); }, []);

  const paneName = labelLine(request.paneName, PANE_NAME_BUDGET);
  const pane = shortPane ? shortPaneParts(paneName) : paneParts(paneName);
  const folder = folderParts(labelLine(request.folder, FOLDER_BUDGET));

  /** A button's answer; a click a key made before the keys arm, or while the question is not all in view, answers nothing. */
  const here = (allow: boolean, event: { detail: number }) => () => {
    if (keys.pressed(event) && (event.detail > 0 || answerable())) onAnswer(allow);
    return undefined;
  };

  return <div ref={placed} className="dialog-backdrop agent-permission-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog agent-permission-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="agent-permission-title"
      aria-describedby="agent-permission-body"
      data-testid="agent-permission-dialog"
      data-keys-ready={keys.ready}
      data-whole={whole}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><ShieldQuestion size={20} /></div>
      <h2 id="agent-permission-title">{AGENT_PERMISSION_TITLE}</h2>
      {/* Audit A5: each label on a line of its own, cut with an ellipsis
          rather than wrapped, so no label can push the warning or the
          choices away. */}
      <div className="agent-permission-labels">
        {deck && <LabelRow parts={deckLabel(deck)} rowRef={deckRow} className="agent-permission-deck" testId="agent-permission-deck" />}
        <LabelRow parts={pane} rowRef={paneRow} testId="agent-permission-pane" />
        <LabelRow parts={folder} rowRef={folderRow} testId="agent-permission-folder" />
      </div>
      <p id="agent-permission-body">{AGENT_PERMISSION_BODY}</p>
      <div className="agent-permission-choices">
        <button ref={keepButton} className="button primary" onClick={(event) => VOICE_ACTIONS.keepDeckStopToMe.run({ keepDeckStopToMe: here(false, event) })}><kbd>k</kbd> {AGENT_PERMISSION_KEEP}</button>
        <button ref={allowButton} className="button secondary" onClick={(event) => VOICE_ACTIONS.letAgentsStopDeck.run({ letAgentsStopDeck: here(true, event) })}><kbd>a</kbd> {AGENT_PERMISSION_ALLOW}</button>
      </div>
      {!whole && <p className="agent-permission-too-small" role="status" data-testid="agent-permission-too-small">{AGENT_PERMISSION_TOO_SMALL}</p>}
    </section>
  </div>;
}
