import type { AgentInbox, AgentSession, HoldDetail, InboxAttentionItem, InputHeldCause } from "../types";
import { agentTitle } from "./agentNames";

/**
 * The words both clients use for a message's journey through an agent's inbox
 * (PRD #1666, CLAUDE.md rule 22). The TUI prints the same strings from
 * `src/inbox_display.rs`, and `tests/fixtures/inbox-display.json` pins the two
 * to each other: change a word here and there together.
 */
/**
 * Desktop only, so not in the glossary the TUI shares: the desktop app lists
 * the messages that need a decision but has no Retry or Cancel of its own
 * (issue #1308 removed the Daemons screen's buttons), so it says where they are.
 */
export const INBOX_ATTENTION_TUI_HINT = "To retry or cancel these, open the agent's card in the TUI and press i.";

export const INBOX_WORDS = {
  /** Prefixes the card's pending count (`✉2`) and a deck message's prompt line. */
  glyph: "✉",
  /** Messages waiting for the agent, taken or not. */
  queued: "queued",
  /** The agent's side acknowledged the message: its content reached the agent. */
  delivered: "delivered",
  /** The message could not reach the agent. */
  notDelivered: "not delivered",
  /** The worker reported back on a delegated task. */
  workDone: "work-done",
  /** Messages have waited longer than a wake-up takes while the agent was not working. */
  wakeStalled: "waiting to wake",
  /** What the user can do about `wakeStalled`. */
  wakeStalledHint: "send it a prompt",
  /**
   * PRD #1666 part 3, round 5-wake: why the deck holds the doorbell, after the
   * glyph and the pending count, by the daemon's wire value.
   */
  wakeHolds: {
    possible_draft: "waiting: there may be an unsent draft. Send it or clear it.",
    awaiting_prompt: "not yet taken: the agent may be waiting at a prompt. Check its pane.",
    paste_open: "waiting: a paste into its input has not finished.",
    cannot_type: "waiting for the agent to fetch it. Send it a prompt.",
    not_taken: "waiting: the agent did not take the deck's Enter. Send it a prompt.",
    uncertain_input: "waiting: the deck's notice may be in its input. Check it before Enter.",
    dialog_during_ring: "waiting: a dialog may have taken the deck's keys. Check its pane.",
    /** PRD #1666 part 3 (Q35, R4 §7.5): the deck holds its notice until the agent fetches its messages itself. */
    needs_fetch: "waiting: ask the agent to run dot-agent-deck inbox fetch; reinstall the deck integration to restore automatic delivery",
    /** PRD #1666 part 3 (Q35): the deck can't check the agent's input box, when no detail it understands says why. */
    cannot_check: "waiting: the deck can't check this agent's input box. Check its pane.",
    /** Issue #2389: the agent shows as busy, and its oldest message has waited the busy bound with nothing from the agent. */
    no_activity: "not taken: the agent shows as busy but has sent nothing for a while. Ask it to run dot-agent-deck inbox fetch.",
    /** Issue #2468: nothing has woken the agent, and no hold above explains it. */
    not_woken: "waiting: nothing has woken this agent for it. Send it a prompt.",
  } as Partial<Record<string, string>>,
  /** The one hold each of `holdReasons` explains, the TUI's `HoldCause::reason_hold`; beside another it is not shown. */
  holdReasonHolds: {
    key_binding: "cannot_type",
    paste_as_keys: "cannot_type",
    bindings_unreadable: "cannot_type",
    unknown_agent: "cannot_type",
    agent_not_supported: "cannot_type",
    turned_off: "cannot_type",
    unknown_release: "cannot_type",
    release_conflict: "cannot_type",
    scanner_geometry: "cannot_type",
    scanner_budget: "cannot_type",
    agent_unproven: "cannot_type",
    input_mode_unverified: "cannot_type",
    input_mode_cooked: "cannot_type",
    input_mode_stale: "cannot_type",
    input_mode_conflict: "cannot_type",
    clock_namespace: "cannot_type",
    attempt_exhausted: "cannot_type",
    no_submit_route: "cannot_type",
    notice_not_pasteable: "cannot_type",
    box_not_checked: "cannot_type",
    screen_not_ready: "awaiting_prompt",
    screen_dialog: "awaiting_prompt",
    screen_changed: "awaiting_prompt",
    paste_mode_off: "awaiting_prompt",
    check_refused: "cannot_check",
    check_failing: "cannot_check",
    settling: "not_woken",
    after_dialog: "not_woken",
    not_reported: "not_woken",
    agent_error: "not_woken",
    no_live_terminal: "not_woken",
    integration_waiting: "not_woken",
    press_first: "not_woken",
    try_failed: "not_woken",
    unanswered: "not_woken",
    sandbox_starting: "not_woken",
    sandbox_reconnecting: "not_woken",
    sandbox_waking: "not_woken",
    sandbox_wake_failed: "not_woken",
  },
  /** Issues #2956, #2468: a hold's words by its detail's cause, beside the hold it explains (`holdReasonHolds`). */
  holdReasons: {
    key_binding: "waiting: a Codex key binding uses a letter the deck types. Send it a prompt, or change the binding and restart Codex.",
    paste_as_keys: "waiting: this console hands the deck's notice to Codex as separate keys. Send it a prompt, or restart Codex. If that does not help, update Codex and Windows.",
    bindings_unreadable: "waiting: the deck can't read this Codex's key bindings. Send it a prompt.",
    unknown_agent: "waiting: the deck doesn't know which agent runs in this pane. Send it a prompt.",
    agent_not_supported: "waiting: the deck types no notice into this kind of agent. Send it a prompt.",
    turned_off: "waiting: the deck's notice is turned off for this agent. Send it a prompt.",
    unknown_release: "waiting: the deck didn't see this agent's version when it started. Send it a prompt.",
    release_conflict: "waiting: the deck saw two versions when this agent started. Send it a prompt.",
    scanner_geometry: "waiting: the pane's size kept the deck from reading this agent's version when it started. Send it a prompt.",
    scanner_budget: "waiting: the deck stopped reading this agent's start-up screen before it saw a version. Send it a prompt.",
    agent_unproven: "waiting: the deck can't tell whether typing into this agent is safe. Send it a prompt.",
    input_mode_unverified: "waiting: the deck can't tell how this agent's terminal takes input. Send it a prompt.",
    input_mode_cooked: "waiting: this agent isn't reading its terminal key by key. Check its pane.",
    input_mode_stale: "waiting: the deck's last reading of this agent's terminal is too old. Send it a prompt.",
    input_mode_conflict: "waiting: two processes report on this agent's terminal. Send it a prompt.",
    clock_namespace: "waiting: this agent runs on a different clock than the deck. Send it a prompt.",
    attempt_exhausted: "waiting: the deck has used all its tries for this agent. Send it a prompt.",
    no_submit_route: "waiting: the deck couldn't see whether this agent took its notice. Send it a prompt.",
    notice_not_pasteable: "waiting: the deck's notice can't go into this agent as one paste. Send it a prompt.",
    box_not_checked: "waiting: something was typed into its input, which the deck can't check. Send it a prompt.",
    screen_not_ready: "not yet taken: the deck sees no empty input box in its pane. Check its pane.",
    screen_dialog: "not yet taken: a dialog is open in its pane. Check its pane.",
    screen_changed: "not yet taken: the agent hasn't redrawn its screen since the pane changed. Check its pane.",
    paste_mode_off: "not yet taken: the agent isn't accepting a paste right now. Check its pane.",
    check_refused: "waiting: the deck couldn't start its check of this agent's input box. Check its pane.",
    check_failing: "waiting: the deck's last check of this agent's input box failed. Check its pane.",
    settling: "waiting: the deck hasn't seen this agent finish starting. Check its pane.",
    after_dialog: "waiting: a dialog was open in its pane, and the deck hasn't seen it settle since. Check its pane.",
    not_reported: "waiting: this agent hasn't told the deck it is ready. Send it a prompt.",
    agent_error: "waiting: this agent's last turn ended in an error. Check its pane.",
    no_live_terminal: "waiting: this agent has no live terminal for the deck to type into.",
    integration_waiting: "waiting for this agent's deck integration to take it. Send it a prompt.",
    press_first: "waiting: a message you sent from the deck goes in first. Check its pane.",
    try_failed: "waiting: the deck's last try to type its notice failed. Send it a prompt.",
    unanswered: "not taken: the deck typed its notice and the agent didn't fetch the message. Send it a prompt.",
    /** PRD #2662: an agent in a sandbox the deck can't reach now. */
    sandbox_starting: "waiting: the deck is still starting this agent. It gets the message once it runs.",
    sandbox_reconnecting: "waiting: the deck lost its connection to this agent and is reconnecting. It gets the message after that.",
    sandbox_waking: "waiting: the deck is waking this agent. It gets the message once it is awake.",
    sandbox_wake_failed: "waiting: the deck couldn't wake this agent, and tries again on its own. Check its pane.",
  } as Partial<Record<string, string>>,
  /**
   * PRD #1666 part 3 (Q35): `cannot_check`'s words with a detail; `{cause}`
   * is the cause's sentence (`holdCauses`), `{remedy}` its remedy.
   */
  cannotCheckDetail: "waiting: the deck can't check this agent's input box: {cause}. {remedy}",
  /**
   * What stopped the check, by the daemon's `HoldCause`: `{path}` is the
   * quoted, escaped path component and `{filesystem}` its filesystem's name.
   */
  holdCauses: {
    filesystem: "{path} is on {filesystem}, which the check doesn't support",
    writable_directory: "others can write to {path}, a directory you own",
    foreign_owner: "{path} belongs to another user",
    acl: "an access control list on {path} lets others write to it, or can't be read",
    export_file: "the agent's file {path} isn't one the check can trust",
    io: "the deck couldn't read {path}",
  } as Partial<Record<string, string>>,
  /** `{path}` when the detail names none. */
  holdPathUnnamed: "a path the deck didn't name",
  /** `{filesystem}` when the detail names none. */
  holdFilesystemUnnamed: "a filesystem the deck didn't name",
  /**
   * The remedies, as text and never as a command line: move the check to a
   * directory that passes (core §6.3 with RV7's correction), remove others'
   * write from a directory of the user's (CX-12 option C), or read it again.
   */
  holdRemedies: {
    relocate: "Point TMPDIR (or CODEX_HOME) at a directory on ext4, XFS, Btrfs or tmpfs (Linux), or APFS or HFS+ (macOS), owned by you, with no group or other write permission on it or on any directory above it other than a sticky directory root owns, such as /tmp.",
    remove_write: "Remove the write permission others have on that directory, with chmod g-w (and chmod o-w if others can write too) on it.",
    reread: "Check that you can read it, or point TMPDIR (or CODEX_HOME) at another directory.",
  },
  /**
   * PRD #1666 part 3 (Q35, core §7): why the deck holds what the user typed
   * into the agent's pane, by the daemon's `InputHeldCause`.
   */
  inputHeld: {
    checking: "input held: the deck is checking the input box; what you typed or answered will appear in a moment",
    check_not_opened: "input held: the agent hasn't opened the deck's check yet; what you typed or answered is kept until it does. Restarting the agent discards it.",
    check_not_returned: "input held: the agent hasn't come back from the deck's check; what you typed or answered is kept until it does. Restarting the agent discards it.",
    after_your_ctrl_g: "input held: the agent didn't open the editor for your Ctrl+G; what you typed or answered is kept. Restarting the agent discards it.",
    queue_full: "input held: too much typing is waiting; the rest is paused",
    check_blocked: "waiting: can't check this input box; press Ctrl+G to let the deck check it",
    unknown: "input held: what you typed or answered is kept while the deck checks this input box",
  },
  /**
   * PRD #1666 part 3 (Q35-20e, Q104b): the successor's card, when the agent
   * generation it replaced still held typing as it retired.
   */
  inputNotDelivered: "not delivered: your held typing; restarting the agent discarded it. Type it again if you still need it.",
  /**
   * PRD #1666 part 3 (Q15-2): a refused input's words, by the daemon's
   * reason (`""` for none). The tile's notice is written into the terminal
   * by the desktop's Rust side from `inbox_display::input_rejected`, the
   * TUI's status line from the same function; they are listed here because
   * this table mirrors the whole shared fixture.
   */
  inputRejected: {
    "history-only": "Input not delivered: this agent has no live terminal",
    exited: "Input not delivered: the agent has exited",
    "write-failed": "Input not delivered: the agent's terminal did not take it",
    stale: "Input not delivered: the agent in this pane was replaced or closed",
    "wrong-session": "Input not delivered: the agent in this pane was replaced or closed",
    "ctrl-g-refused": "Input not delivered: your Ctrl+G and what you typed after it; the deck passes no more Ctrl+G to this agent until it restarts",
    "signal-key-refused": "Input not delivered: your Ctrl+C, Ctrl+Z or Ctrl+\\ and what you typed after it, while the deck's check had your editor open; type it again once the editor has closed",
    "": "Input not delivered",
  },
  /**
   * Merge review U3-2: a terminal that takes no input, by the daemon's
   * `writable` value, before anything is typed — the tile's standing notice
   * (`terminalInputState`), and the TUI's words when you try to type into the
   * same card (`inbox_display::input_unavailable`).
   */
  inputUnavailable: {
    "history-only": "Terminal input unavailable: this agent has no live terminal, only its history",
    none: "Terminal input unavailable: this agent has no live terminal",
  },
  /**
   * The two holds that warn even with nothing waiting, in the words they
   * take then.
   */
  wakeHoldsAlone: {
    uncertain_input: "The deck's notice may be in its input. Check it before pressing Enter.",
    dialog_during_ring: "A dialog may have taken the deck's keys. Check the agent's pane.",
  } as Partial<Record<string, string>>,
  uncertain: "delivery uncertain",
  uncertainMany: "deliveries uncertain",
  uncertainReason: "a deck message may or may not have reached this agent. Retry sends it again marked as a possible repeat; Cancel stops delivering it.",
  outOfAttempts: "out of attempts: the deck sent this message as many times as it allows. Cancel it, or post it again.",
  heldLong: "the agent has had a deck message for an hour without confirming it. It may still be working on it.",
  notStarted: "may not have reached the agent",
  notStartedReason: "the agent has been idle for a few minutes and the deck has not seen it start on this deck message, so the message may not have reached it. Retry sends it again, so the agent may get it twice. Cancel stops further delivery but cannot take back a copy the agent already has.",
  retry: "Retry",
  cancel: "Cancel",
  retryLimit: "retry limit reached; Cancel it, or post it again",
  actionStale: "another client already acted on this message; the card shows where it stands now",
  actionSettled: "it reached the agent after all",
  actionGone: "this message no longer needs a decision",
  retryApplied: "sent again, marked as a possible repeat",
  cancelApplied: "delivery cancelled",
  actionUnsupported: "this deck cannot Retry or Cancel deck messages: upgrade dot-agent-deck",
  attentionTitle: "Deck messages",
  /**
   * Issue #2387: the marker a held agent's tile and row carry beside its
   * status, and the word the header's attention item names them with
   * (`✉ held: Captain, coder`) or counts them with (`✉ 4 held`).
   */
  attentionHeld: "held",
  /**
   * PRD #1666 part 3, round 5-wake: what ended an agent's pane before it took
   * a message, by the daemon's `termination.kind`; `{code}` is the exit code.
   * They name the command the deck started in the pane, never the agent.
   */
  terminations: {
    pane_command_exited: "the command started in the agent's pane exited (code {code}) before taking this message",
    connection_ended: "the deck's connection to the agent's pane ended before it took this message; whether the agent is still running is unknown",
    replaced: "the agent's pane was replaced before it took this message; the message stays with the previous agent",
    closed: "the pane was closed before the agent took this message",
    unknown: "the agent's pane ended before it took this message",
  },
  adapterTooOld: "this agent's deck integration is out of date; restart the agent to update it",
  cliTooOld: "the dot-agent-deck command this agent runs does not support this deck's integration: upgrade dot-agent-deck, then restart the agent",
  notArmed: "this agent's deck integration has not connected yet; its messages wait until it does",
  refreshFailed: "the deck could not update this agent's deck integration: run dot-agent-deck hooks install --agent opencode to see why, then restart the agent",
  refreshFailedPi: "the deck could not update this agent's Pi extension: run dot-agent-deck orchestrator setup with the same HOME and PI_CODING_AGENT_DIR as the agent to see why, then restart the agent",
  /** The agent's deck hooks run an older dot-agent-deck; followed by the command that fixes them. */
  hooksTooOld: "this agent's deck hooks run a dot-agent-deck too old for its messages",
  /** `hooksTooOld`'s fix when the deck names no command. */
  hooksTooOldUpgrade: "upgrade the dot-agent-deck the hooks run, or run hooks install from the copy you want them to use, then restart the agent",
  receiptsDegraded: "messages may repeat: the deck cannot record message receipts for this agent",
  evidencePaused: "deck messages paused: {n} delivered messages still wait for proof that older copies cannot run; restart the agent to clear them",
  /** PRD #1666 part 3 (R-2): the deck refused the agent's own request for its waiting messages. */
  admissionRefused: "Messages can't reach this agent",
  /** `admissionRefused`'s remedy, after the cause. */
  admissionRefusedRemedy: "Restart it from the deck; messages addressed to it are not handed to the restarted agent, so have them sent again.",
  /** `admissionRefused`'s cause, by the refusal code; an unknown code names none. */
  admissionCauses: {
    inbox_other_user: "a process running as another user asked for them",
    inbox_peer_unidentified: "the deck could not identify the process that asked for them",
    inbox_component_not_caller: "its integration named a process other than its own",
    inbox_nested_agent: "an agent of the same kind running inside it asked for them",
    inbox_not_agent_process: "a process outside the agent asked for them",
    inbox_receiver_above_agent: "its integration named a process the agent itself runs under",
  },
} as const;

/**
 * PRD #1666 part 3 (R-2): the card's notice for a refusal with `code`, the
 * row the TUI's card and Deck messages picker print too.
 */
function admissionRefusedText(code: string): string {
  const causes: Record<string, string> = INBOX_WORDS.admissionCauses;
  const cause = Object.prototype.hasOwnProperty.call(causes, code) ? causes[code] : undefined;
  return cause
    ? `${INBOX_WORDS.admissionRefused}: its connection to the deck was refused (${cause}). ${INBOX_WORDS.admissionRefusedRemedy}`
    : `${INBOX_WORDS.admissionRefused}: its connection to the deck was refused. ${INBOX_WORDS.admissionRefusedRemedy}`;
}

const countOf = (inbox: AgentInbox, kinds: ReadonlyArray<InboxAttentionItem["kind"]>) =>
  (inbox.attention ?? []).filter((item) => kinds.includes(item.kind)).length;
/** Uncertain deliveries, out of attempts included. */
const uncertainCount = (inbox: AgentInbox) => countOf(inbox, ["uncertain", "out_of_attempts"]);
/** PRD #1666 §7: uncertain deliveries out of attempts, whose rows offer Cancel alone. */
const outOfAttemptsCount = (inbox: AgentInbox) => countOf(inbox, ["out_of_attempts"]);
/** PRD #1666 G3: messages handed to an agent that has started no work since. */
const notStartedCount = (inbox: AgentInbox) => countOf(inbox, ["not_started"]);
const heldLongCount = (inbox: AgentInbox) => countOf(inbox, ["held_long"]);

/**
 * PRD #1666 part 3, round 5-wake: why the deck holds the doorbell, with the
 * pending count, while messages wait (`✉2 waiting: there may be an unsent
 * draft. Send it or clear it.`). With none pending, only the two
 * warnings that stand on their own (the deck's line may be in the input, a
 * dialog may have taken its keys); nothing otherwise, or for a hold this
 * build does not know. The TUI's card prints the same row.
 */
function inboxHoldText(inbox: AgentInbox): string | undefined {
  const pending = inbox.queued + inbox.fetched;
  const words = holdWords(inbox);
  if (inbox.wakeHold === undefined || words === undefined) return undefined;
  if (pending <= 0) return INBOX_WORDS.wakeHoldsAlone[inbox.wakeHold];
  return `${INBOX_WORDS.glyph}${pending} ${words}`;
}

/**
 * The hold's words: `cannot_check`'s with the cause, path and remedy its
 * detail names, when this build knows the cause (`holdDetailWords`),
 * the cause's own words (`holdReasons`) beside the hold it explains, and the
 * hold's own words otherwise; nothing for a hold with no words, which keeps
 * the stall's. The TUI's `WakeHold::words_with` is the same.
 */
function holdWords(inbox: AgentInbox): string | undefined {
  if (inbox.wakeHold === undefined || inbox.wakeHold === "unknown") return undefined;
  if (inbox.wakeHold === "cannot_check" && inbox.holdDetail) {
    const detailed = holdDetailWords(inbox.holdDetail);
    if (detailed !== undefined) return detailed;
  }
  if (inbox.holdDetail) {
    const { cause } = inbox.holdDetail;
    const holds: Partial<Record<string, string>> = INBOX_WORDS.holdReasonHolds;
    const reasons: Partial<Record<string, string>> = INBOX_WORDS.holdReasons;
    if (Object.prototype.hasOwnProperty.call(holds, cause) && holds[cause] === inbox.wakeHold) return reasons[cause];
  }
  const table: Partial<Record<string, string>> = INBOX_WORDS.wakeHolds;
  return Object.prototype.hasOwnProperty.call(table, inbox.wakeHold) ? table[inbox.wakeHold] : undefined;
}

/** The longest hold detail string shown, in characters: the daemon's `MAX_HOLD_DETAIL_CHARS`. */
export const MAX_HOLD_DETAIL_CHARS = 256;

/** Unicode bidi formatting characters, `is_bidi_format_char` in `src/untrusted_text.rs`. */
const BIDI_FORMAT = /^[\u202a-\u202e\u2066-\u2069\u200e\u200f\u061c]$/u;

/**
 * PRD #1666 part 3 (Q35): a hold detail string as the card shows it — its
 * first 256 characters, with control characters and bidi formatting escaped
 * so they show rather than act, as Rust's `escape_control_and_bidi` writes
 * them (`\n`, `\u{1b}`, `\u{202e}`). Text, never markup or a command. The TUI's
 * `hold_detail_display` is the same.
 */
export function holdDetailText(value: string): string {
  return Array.from(value).slice(0, MAX_HOLD_DETAIL_CHARS).map((char) => {
    const code = char.codePointAt(0) ?? 0;
    if (char === "\t") return "\\t";
    if (char === "\r") return "\\r";
    if (char === "\n") return "\\n";
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f) || BIDI_FORMAT.test(char)) return `\\u{${code.toString(16)}}`;
    return char;
  }).join("");
}

/** `template` with each placeholder replaced by its value, in one pass, so a value is never read as a placeholder. */
function fill(template: string, values: Record<string, string>): string {
  return template.replace(/\{(\w+)\}/g, (whole, key: string) => (Object.prototype.hasOwnProperty.call(values, key) ? values[key] : whole));
}

/** The remedy for a hold cause, the TUI's `HoldCause::remedy`. */
function holdRemedy(cause: HoldDetail["cause"]): string {
  if (cause === "writable_directory") return INBOX_WORDS.holdRemedies.remove_write;
  if (cause === "io") return INBOX_WORDS.holdRemedies.reread;
  return INBOX_WORDS.holdRemedies.relocate;
}

/**
 * PRD #1666 part 3 (Q35): `cannot_check`'s words with `detail`, or
 * `undefined` for a cause this build does not know — which keeps the generic
 * words and shows none of the detail's path. The TUI's `HoldDetail::words`.
 */
export function holdDetailWords(detail: HoldDetail): string | undefined {
  const causes: Partial<Record<string, string>> = INBOX_WORDS.holdCauses;
  const template = Object.prototype.hasOwnProperty.call(causes, detail.cause) ? causes[detail.cause] : undefined;
  if (template === undefined) return undefined;
  const cause = fill(template, {
    path: detail.pathComponent === undefined ? INBOX_WORDS.holdPathUnnamed : `\u201c${holdDetailText(detail.pathComponent)}\u201d`,
    filesystem: detail.filesystem === undefined ? INBOX_WORDS.holdFilesystemUnnamed : holdDetailText(detail.filesystem),
  });
  return fill(INBOX_WORDS.cannotCheckDetail, { cause, remedy: holdRemedy(detail.cause) });
}

/**
 * PRD #1666 part 3 (Q35, core §7): the row saying the deck holds what the
 * user typed into the agent's pane, or an answer it is sending for them, and
 * why, whatever else the card shows; with nothing held, that typing an
 * earlier generation of the pane held was not delivered (Q35-20e). The TUI's
 * `CardInbox::input_held_text`.
 */
export function inputHeldText(cause: InputHeldCause | undefined, discarded = false): string | undefined {
  if (cause !== undefined) return INBOX_WORDS.inputHeld[cause];
  return discarded ? INBOX_WORDS.inputNotDelivered : undefined;
}

/**
 * PRD #1666 part 3, round 5-wake (Q6): the words the header's attention item
 * gives an agent's hold, without the count: the hold's words while messages
 * wait (`wakeStalled`'s for a hold this build does not know), the two warnings
 * that stand alone with nothing waiting, and nothing when the deck holds
 * nothing for it. The TUI's `CardInbox::attention_words` is the same.
 */
export function inboxAttentionWords(inbox: AgentInbox | undefined): string | undefined {
  if (inbox?.wakeHold === undefined) return undefined;
  const pending = inbox.queued + inbox.fetched;
  if (pending <= 0) return inbox.wakeHold === "unknown" ? undefined : INBOX_WORDS.wakeHoldsAlone[inbox.wakeHold];
  return holdWords(inbox) ?? `${INBOX_WORDS.wakeStalled}: ${INBOX_WORDS.wakeStalledHint}`;
}

/**
 * Issue #2387: the most held agents the header's attention item names; with
 * more it counts them. The TUI's `DECK_ATTENTION_MAX_NAMES` is the same.
 */
export const DECK_ATTENTION_MAX_NAMES = 3;

/**
 * A held agent, with the words its `held` marker gives on hover. `name` is
 * what its tile's title shows (`agentTitle`): a run's agents after the run's
 * name, so two runs' `coder` read apart; `fullName` is that title unclamped.
 */
export type HeldAgent = { agent: AgentSession; name: string; fullName: string; words: string };

/**
 * Issue #2387: the agents whose tile or row carries the `held` marker — the
 * ones `inboxAttentionWords` gives words — in the order the header names
 * them: orchestration start roles first, then by name. The header counts
 * exactly these, so it can never count an agent no tile marks. The TUI's
 * `deck_attention` builds the same list from its cards.
 */
export function heldAgents(agents: readonly AgentSession[]): HeldAgent[] {
  const held = agents.flatMap((agent) => {
    const words = inboxAttentionWords(agent.inbox);
    if (words === undefined) return [];
    const title = agentTitle(agent);
    return [{ agent, name: title.shown, fullName: title.full, words }];
  });
  const key = (entry: HeldAgent) => entry.name.toLowerCase();
  return held.sort((a, b) => Number(Boolean(b.agent.isStartRole)) - Number(Boolean(a.agent.isStartRole)) || (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
}

/**
 * Issue #2387: the header's attention item for `names`, the held agents in
 * {@link heldAgents}' order: `✉ held: Captain, coder`, or `✉ 4 held` past
 * {@link DECK_ATTENTION_MAX_NAMES}, or nothing. The TUI's
 * `deck_attention_text` is the same.
 */
export function deckAttentionNamesText(names: readonly string[]): string | undefined {
  if (names.length === 0) return undefined;
  if (names.length > DECK_ATTENTION_MAX_NAMES) return `${INBOX_WORDS.glyph} ${names.length} ${INBOX_WORDS.attentionHeld}`;
  return `${INBOX_WORDS.glyph} ${INBOX_WORDS.attentionHeld}: ${names.join(", ")}`;
}

/** {@link deckAttentionNamesText} for the held ones among `agents`. */
export function deckAttentionText(agents: readonly AgentSession[]): string | undefined {
  return deckAttentionNamesText(heldAgents(agents).map((entry) => entry.name));
}

/**
 * Whether the notice row is the hold's, so the badge keeps only the count:
 * `inboxHoldText` has words and none of the checks `inboxNotice` makes before
 * it holds — the agent notice, a refused request, an integration notice,
 * paused hand-outs, uncertain, not-started and held-long messages. One added
 * to `inboxNotice` ahead of the hold belongs here too (and in the TUI's
 * `CardInbox::hold_in_notice`), or the hold's words show nowhere.
 */
function holdInNotice(inbox: AgentInbox): boolean {
  return inboxHoldText(inbox) !== undefined
    && !inbox.agentNotice
    && inbox.admissionRefused === undefined
    && inbox.integration === undefined
    && inbox.evidencePaused === undefined
    && uncertainCount(inbox) === 0
    && notStartedCount(inbox) === 0
    && heldLongCount(inbox) === 0;
}

/**
 * The card's inbox line (PRD #1666 §2.8): `✉ delivery uncertain` while
 * deliveries are uncertain, then `✉ may not have reached the agent` (G3), then
 * `✉2` alone while the notice row says why the deck holds the doorbell
 * (`inboxHoldText`), `✉2 waiting to wake: send it a prompt` while the deck
 * reports nothing has woken the agent for them (and for a hold this build does
 * not know), `✉2 queued` while messages are queued or taken but not
 * acknowledged, `✉ delivered` once the agent has acknowledged one and nothing
 * is pending, and nothing for an inbox that has held neither. The TUI's card
 * prints the same line.
 */
export function inboxBadge(inbox: AgentInbox | undefined): string | undefined {
  if (!inbox) return undefined;
  const uncertain = uncertainCount(inbox);
  if (uncertain === 1) return `${INBOX_WORDS.glyph} ${INBOX_WORDS.uncertain}`;
  if (uncertain > 1) return `${INBOX_WORDS.glyph} ${uncertain} ${INBOX_WORDS.uncertainMany}`;
  const notStarted = notStartedCount(inbox);
  if (notStarted === 1) return `${INBOX_WORDS.glyph} ${INBOX_WORDS.notStarted}`;
  if (notStarted > 1) return `${INBOX_WORDS.glyph} ${notStarted} ${INBOX_WORDS.notStarted}`;
  const pending = inbox.queued + inbox.fetched;
  if (holdInNotice(inbox) && pending > 0) return `${INBOX_WORDS.glyph}${pending}`;
  if (pending > 0 && (inbox.wakeStalled || (inbox.wakeHold !== undefined && holdWords(inbox) === undefined))) {
    return `${INBOX_WORDS.glyph}${pending} ${INBOX_WORDS.wakeStalled}: ${INBOX_WORDS.wakeStalledHint}`;
  }
  if (pending > 0) return `${INBOX_WORDS.glyph}${pending} ${INBOX_WORDS.queued}`;
  return inbox.lastAckedAt ? `${INBOX_WORDS.glyph} ${INBOX_WORDS.delivered}` : undefined;
}

/**
 * PRD #1666 §6.5: the card's inbox notice row, when the deck has something to
 * say beyond the badge — the first that holds of: the daemon's notice about a
 * way the agent runs that the deck cannot fully support (PRD #2050), a refused request of the
 * agent's own for its messages (part 3, R-2), why the integration takes
 * nothing yet, paused hand-outs, what an uncertain delivery means (what running
 * out of attempts means, when every uncertain one has: its row offers no
 * Retry), what a message the agent may not have received means, held_long
 * attention, why the deck holds the doorbell (part 3, round 5-wake), failed
 * receipt storage. The TUI's card prints the same row.
 */
export function inboxNotice(inbox: AgentInbox | undefined): string | undefined {
  if (!inbox) return undefined;
  // PRD #2050: first, because it explains everything below it and says what
  // to do; daemon text, so both clients show the same sentence.
  if (inbox.agentNotice) return inbox.agentNotice;
  // PRD #1666 part 3 (R-2): nothing else reaches the agent until this is fixed.
  if (inbox.admissionRefused !== undefined) return admissionRefusedText(inbox.admissionRefused);
  if (inbox.integration === "cli_too_old") return INBOX_WORDS.cliTooOld;
  if (inbox.integration === "adapter_too_old") return INBOX_WORDS.adapterTooOld;
  if (inbox.integration === "not_armed") return INBOX_WORDS.notArmed;
  if (inbox.integration === "refresh_failed") return INBOX_WORDS.refreshFailed;
  if (inbox.integration === "refresh_failed_pi") return INBOX_WORDS.refreshFailedPi;
  if (inbox.integration === "hooks_too_old") {
    return inbox.integrationCommand
      ? `${INBOX_WORDS.hooksTooOld}: run ${inbox.integrationCommand}, then restart the agent`
      : `${INBOX_WORDS.hooksTooOld}: ${INBOX_WORDS.hooksTooOldUpgrade}`;
  }
  if (inbox.evidencePaused !== undefined) return INBOX_WORDS.evidencePaused.replace("{n}", String(inbox.evidencePaused));
  if (uncertainCount(inbox) > outOfAttemptsCount(inbox)) return INBOX_WORDS.uncertainReason;
  if (outOfAttemptsCount(inbox) > 0) return INBOX_WORDS.outOfAttempts;
  if (notStartedCount(inbox) > 0) return INBOX_WORDS.notStartedReason;
  if (heldLongCount(inbox) > 0) return INBOX_WORDS.heldLong;
  const hold = inboxHoldText(inbox);
  if (hold !== undefined) return hold;
  if (inbox.receiptsDegraded !== undefined) return `${INBOX_WORDS.receiptsDegraded} (${inbox.receiptsDegraded})`;
  return undefined;
}

/**
 * PRD #1666 part 3, round 5-wake: the words for a notice's `termination`, what
 * ended the agent's pane before it took the message; a kind this build does
 * not know, or none at all, reads as the pane having ended. The TUI's
 * `PaneTermination::words` is the same.
 */
export function terminationText(termination: unknown): string {
  const kind = typeof termination === "object" && termination !== null ? (termination as { kind?: unknown }).kind : undefined;
  const code = typeof termination === "object" && termination !== null ? (termination as { code?: unknown }).code : undefined;
  switch (kind) {
    case "pane_command_exited":
      return typeof code === "number" && Number.isInteger(code) && code >= 0
        ? INBOX_WORDS.terminations.pane_command_exited.replace("{code}", String(code))
        : INBOX_WORDS.terminations.unknown;
    case "connection_ended": return INBOX_WORDS.terminations.connection_ended;
    case "replaced": return INBOX_WORDS.terminations.replaced;
    case "closed": return INBOX_WORDS.terminations.closed;
    default: return INBOX_WORDS.terminations.unknown;
  }
}

/** PRD #1666 §6.4: what a listed item's row explains. */
export function attentionReason(kind: InboxAttentionItem["kind"]): string {
  switch (kind) {
    case "uncertain": return INBOX_WORDS.uncertainReason;
    case "out_of_attempts": return INBOX_WORDS.outOfAttempts;
    case "held_long": return INBOX_WORDS.heldLong;
    case "not_started": return INBOX_WORDS.notStartedReason;
  }
}
