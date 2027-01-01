import { type Deck, waitFor } from "./harness.ts";

export const PANE = '[data-testid="agent-pane-overlay"]';
export const BRIEF = `${PANE} [role="tab"][aria-label="Brief"]`;
export const TERMINAL = `${PANE} [role="tab"][aria-label^="Terminal"]`;
export const QUESTION = `${PANE} .agent-page-question`;

/** Use the app's keyboard-entry control and wait for the other webview to own focus. */
export async function focusPage(deck: Deck): Promise<void> {
  await deck.element(`${PANE} .agent-page-enter`);
  await deck.session.execute("document.querySelector(arguments[0]).focus({preventScroll:true})", [`${PANE} .agent-page-enter`]);
  await deck.onScreen({ keys: "space" });
  await waitFor("the native page to take the keyboard from the app document", () => deck.session.execute<boolean>("return !document.hasFocus()"));
}

/** Ordinary New agent, through the real directory picker and command form. */
export async function newAgent(deck: Deck): Promise<void> {
  await deck.element('[data-testid="daemon-group"][data-deck-connected="yes"]');
  await deck.session.click(await deck.element('[data-testid="overview-new-agent"]'));
  await deck.textOf('[data-testid="new-agent-current-path"]', (text) => text.trim() === deck.project, "the sandbox project in New agent");
  await deck.session.click(await deck.element('[data-testid="new-agent-use-directory"]'));
  await deck.session.click(await deck.element('[data-testid="new-agent-mode-none"]'));
  await deck.session.click(await deck.element('[data-testid="new-agent-start"]'));
  await deck.element(`${PANE} .agent-terminal-stack[data-terminal-state="attached"]`);
}

export async function questionText(deck: Deck): Promise<string> {
  await deck.element(`${QUESTION} .agent-page-question-text`);
  return deck.session.execute<string>("return document.querySelector(arguments[0]).textContent", [`${QUESTION} .agent-page-question-text`]);
}

/**
 * Wait for the deck's guard, then make one real pointer press outside the page.
 *
 * Only Send is guarded, but Cancel waits for it too. The question comes up
 * where the page is, and the page's native view is hidden a moment after it: a
 * press made at once can land on that view, and then answers nothing. Nothing
 * here can ask whether the view has gone.
 */
export async function answerQuestion(deck: Deck, name: "Send" | "Cancel"): Promise<void> {
  const at = await waitFor("the deck's question to accept a deliberate press", () => deck.session.execute<{ x: number; y: number } | null>(
    "const all = Array.from(document.querySelectorAll(arguments[0] + ' button')); if (all.length === 0 || all.some(b => b.disabled || b.getAttribute('aria-disabled') === 'true')) return null; const b = all.find(b => b.textContent.trim() === arguments[1]); if (!b) return null; const r = b.getBoundingClientRect(); return { x:r.x+r.width/2, y:r.y+r.height/2 }", [QUESTION, name]));
  await deck.onScreen({ press: { x: Math.round(at.x), y: Math.round(at.y) } });
  await waitFor("the question to close after the one pointer press", async () => await deck.session.find(QUESTION) === null);
}

export const shellQuote = (text: string) => `'${text.replaceAll("'", "'\\''")}'`;
