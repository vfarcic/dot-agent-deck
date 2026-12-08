/**
 * PRD #1886 part B — the one-time "Let agents stop the deck?" question, as the
 * desktop asks it. The words are the deck's (`src/agent_permissions.rs`) and
 * the TUI's (`src/agent_permission_prompt.rs`), pinned to one fixture,
 * `tests/fixtures/agent-permission-labels.json`, so the two clients say the
 * same thing (CLAUDE.md rule 22).
 */

export const AGENT_PERMISSION_TITLE = "Let agents stop the deck?";
export const AGENT_PERMISSION_BODY =
  "Stopping the deck stops every agent it runs. DOT Deck now leaves this to you, in the TUI, the desktop app or a terminal outside the deck, unless you let agents do it too. DOT Deck remembers your answer and won't ask again.";
export const AGENT_PERMISSION_KEEP = "Keep it to me";
export const AGENT_PERMISSION_ALLOW = "Let agents stop the deck";

/** The most characters of the asking pane's name and folder shown. */
export const PANE_NAME_BUDGET = 64;
export const FOLDER_BUDGET = 96;

/** How long the dialog is on screen before its keys answer (the TUI's `REQUEST_KEYS_ARM`). */
export const AGENT_PERMISSION_KEYS_ARM_MS = 400;

export const NO_AGENT_PERMISSION_QUESTION = "Nothing was answered: no deck is asking whether agents may stop it.";
export const AGENT_PERMISSION_COVERED = "Nothing was answered: something is open over the question.";
/**
 * A spoken answer whose question changed while the microphone was taking those
 * words, or after: it may be about either question, so it answers neither.
 */
export const AGENT_PERMISSION_CHANGED = "Nothing was answered: the question on screen changed around the time you spoke. Read it, then answer again.";

/** The status line after the user answered, the TUI's. */
export function answeredMessage(allowed: boolean): string {
  return allowed
    ? "Agents may now stop the deck. DOT Deck won't ask again."
    : "Stopping the deck stays with you. DOT Deck won't ask again.";
}

/** A bidi formatting mark (`src/untrusted_text.rs::is_bidi_format_char`). */
const BIDI = /^[‪-‮⁦-⁩‎‏؜]$/;
/** A control character (`char::is_control`, general category Cc). */
const CONTROL = /^\p{Cc}$/u;
/** An invisible formatting mark (`src/untrusted_text.rs::is_invisible_format_char`). */
const INVISIBLE = /^[­​-‍⁠-⁤⁪-⁯﻿]$/;

/**
 * The webview's mirror of `src/untrusted_text.rs::label_line`: one line, with
 * no control, bidi or invisible formatting character, at most `max`
 * characters. Cut, not quoted. Applied here as well as in the deck, so a deck
 * that sends something else is still shown safely.
 */
export function labelLine(raw: string, max: number): string {
  let out = "";
  let count = 0;
  for (const char of raw) {
    if (CONTROL.test(char) || BIDI.test(char) || INVISIBLE.test(char)) continue;
    if (count === max) break;
    out += char;
    count += 1;
  }
  return out;
}

/** The pane line, with the name already through {@link labelLine}. */
export function paneLine(paneName: string): string {
  return `An agent in pane “${paneName}” asked to stop the deck.`;
}

/** The folder line, with the folder already through {@link labelLine}. */
export function folderLine(folder: string): string {
  return `Folder: “${folder}”`;
}

/** The most characters of the asking deck's name and of its address shown. */
export const DECK_LABEL_BUDGET = 96;

/**
 * PRD #1886 audit A4 — the line naming the deck that asks, from what the app
 * itself calls that deck (its name in the deck list, and its socket path or
 * `user@host` address), never from the asking pane's own labels (a remote
 * deck's name comes from the deck list, which `remote add` writes). The app holds
 * several decks at once, and the pane and folder lines are an agent's to
 * choose, so this line is what tells two decks' questions apart. The address
 * is left off when it is the name. Both already through {@link labelLine}.
 */
export function deckLine(name: string, address?: string): string {
  return address && address !== name ? `Deck: “${name}” (${address})` : `Deck: “${name}”`;
}

/**
 * The question on screen, as the voice surface reaches it: `token` names the
 * deck and the question there (PRD #1886 review, Qodo 1 / Greptile P1).
 */
type PublishedAgentPermission = { token: string; answer: (allow: boolean) => string | undefined };

let published: PublishedAgentPermission | undefined;

/**
 * The identity of the question on screen, its deck and its id there, or
 * `undefined` with none. The voice surface reads it when a recording segment
 * starts and notes every change while the words are spoken, so an answer goes
 * to the question the user was looking at, or to none.
 */
export function shownAgentPermissionToken(): string | undefined {
  return published?.token;
}

/**
 * A spoken answer: give it to the question on screen when that is the one
 * `declared` names (the question the words were spoken against), or say why
 * not. With no question showing it answers nothing and says so; with another
 * question showing than the one declared (another client answered the first,
 * and the next deck's took its place), or with a `declared` the voice surface
 * marked as spoken while the question changed, it answers nothing and says the
 * question changed.
 */
export function answerShownAgentPermission(allow: boolean, declared: string | undefined): string | undefined {
  if (!published) return NO_AGENT_PERMISSION_QUESTION;
  if (declared !== published.token) return AGENT_PERMISSION_CHANGED;
  return published.answer(allow);
}

/** Publish the question on screen; answers the unpublish, which only takes back its own. */
export function publishAgentPermission(question: PublishedAgentPermission): () => void {
  published = question;
  return () => {
    if (published === question) published = undefined;
  };
}
