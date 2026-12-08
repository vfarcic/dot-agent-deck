import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ShieldQuestion } from "lucide-react";

import { insideVoicePeer, overlayAbove, OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import {
  AGENT_PERMISSION_ALLOW,
  AGENT_PERMISSION_BODY,
  AGENT_PERMISSION_COVERED,
  AGENT_PERMISSION_KEEP,
  AGENT_PERMISSION_KEYS_ARM_MS,
  AGENT_PERMISSION_TITLE,
  answeredMessage,
  DECK_LABEL_BUDGET,
  deckLine,
  FOLDER_BUDGET,
  folderLine,
  labelLine,
  PANE_NAME_BUDGET,
  paneLine,
  publishAgentPermission,
} from "../lib/agentPermissions";
import { deckName } from "../lib/displayText";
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

/** The deck line, every part through `labelLine`. */
function deckText(deck: AskingDeck): string {
  return deckLine(labelLine(deck.name, DECK_LABEL_BUDGET), deck.address === undefined ? undefined : labelLine(deck.address, DECK_LABEL_BUDGET));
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
    answer(pending.deckId, pending.request.requestId, choice === "allow").then(
      (reply) => onNotice({ message: answeredMessage(reply.allowed) }),
      (error: unknown) => {
        answered.current.delete(key);
        setTick((tick) => tick + 1);
        onNotice({ message: "DOT Deck could not save your answer; it will ask again.", detail: error instanceof Error ? error.message : String(error) });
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

  /* PR #2733 audit P2 — whether both choices are wholly inside the dialog's
     visible box. The stylesheet pins them to its bottom edge, so a dialog that
     has to scroll (a short window, a large zoom) still shows them; where even
     that leaves one out of view, the keys answer nothing, as the TUI's prompt
     does under its "enlarge the terminal" notice, and `Esc` still decides
     later. */
  const choicesShown = useCallback(() => {
    const visible = ref.current?.getBoundingClientRect();
    if (!visible) return false;
    return [keepButton.current, allowButton.current].every((button) => {
      const box = button?.getBoundingClientRect();
      return box !== undefined && box.top >= visible.top && box.bottom <= visible.bottom && box.left >= visible.left && box.right <= visible.right;
    });
  }, [ref]);

  const onChoose = useCallback((choice: Choice) => {
    if (choice === "later") onDismiss();
    else if (choicesShown()) onAnswer(choice === "allow");
  }, [choicesShown, onAnswer, onDismiss]);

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
      onAnswer(allow);
      return undefined;
    },
  }), [onAnswer, published, ref]);

  /* The keys answer only after a pause as long as the TUI's arm delay, each
     key held back before then starting the wait again (audit A3): it opens on
     its own, so typing that was going on elsewhere answers nothing, however
     long it goes on. */
  const keys = useReminderKeys(ref, KEYS, AGENT_PERMISSION_KEYS_ARM_MS, onChoose, { quiet: true });

  /* Keep has the focus, as in the TUI: the safe answer is the default. */
  useEffect(() => { keepButton.current?.focus(); }, []);

  const paneText = paneLine(labelLine(request.paneName, PANE_NAME_BUDGET));
  const folderText = folderLine(labelLine(request.folder, FOLDER_BUDGET));

  /** A button's answer; a click a key made before the keys arm, or while the choices are out of view, answers nothing. */
  const here = (allow: boolean, event: { detail: number }) => () => {
    if (keys.pressed(event) && (event.detail > 0 || choicesShown())) onAnswer(allow);
    return undefined;
  };

  return <div ref={placed} className="dialog-backdrop" role="presentation">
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
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><ShieldQuestion size={20} /></div>
      <h2 id="agent-permission-title">{AGENT_PERMISSION_TITLE}</h2>
      {/* Audit A5: each label on a line of its own, cut with an ellipsis
          rather than wrapped, so no label can push the warning or the
          choices away; `title` carries the whole line. */}
      <div className="agent-permission-labels">
        {deck && <p className="agent-permission-label agent-permission-deck" data-testid="agent-permission-deck" title={deckText(deck)}>{deckText(deck)}</p>}
        <p className="agent-permission-label" data-testid="agent-permission-pane" title={paneText}>{paneText}</p>
        <p className="agent-permission-label" data-testid="agent-permission-folder" title={folderText}>{folderText}</p>
      </div>
      <p id="agent-permission-body">{AGENT_PERMISSION_BODY}</p>
      <div className="agent-permission-choices">
        <button ref={keepButton} className="button primary" onClick={(event) => VOICE_ACTIONS.keepDeckStopToMe.run({ keepDeckStopToMe: here(false, event) })}><kbd>k</kbd> {AGENT_PERMISSION_KEEP}</button>
        <button ref={allowButton} className="button secondary" onClick={(event) => VOICE_ACTIONS.letAgentsStopDeck.run({ letAgentsStopDeck: here(true, event) })}><kbd>a</kbd> {AGENT_PERMISSION_ALLOW}</button>
      </div>
    </section>
  </div>;
}
