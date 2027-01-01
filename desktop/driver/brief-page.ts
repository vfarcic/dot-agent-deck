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

/** What `measure` finds, once two readings at least `apart` milliseconds apart agree; finding nothing is no reading. For a place to press that is not in the app's own document: the Brief's layout can still move it after the page is there. Press right after it. */
export async function steady<T>(description: string, measure: () => Promise<T | null | undefined>, apart = 500): Promise<T> {
  let last: string | undefined;
  return waitFor(`${description} to be there and hold still`, async () => {
    const before = last;
    last = undefined;
    const found = await measure();
    if (found === null || found === undefined) throw new Error("nothing was there");
    last = JSON.stringify(found);
    if (last === before) return found;
    await new Promise((settle) => setTimeout(settle, apart));
    return false;
  });
}

/**
 * Wait for the deck's guard, then make one real pointer press outside the page.
 *
 * The question is in the app's document a moment before the page's native view is hidden, and the
 * display's pointer stays with that view until it is. A user sees no button until then, but this can
 * find it, and its press went to the page or to neither (issue #3136). So the pointer is moved onto
 * the button first, until the app's document has it there, and only then pressed, once.
 */
export async function answerQuestion(deck: Deck, name: "Send" | "Cancel"): Promise<void> {
  await deck.session.execute(`if (!window.__dadPointerAt) {
    window.__dadPointerAt = {};
    window.addEventListener("mousemove", (move) => { window.__dadPointerAt = { x: move.clientX, y: move.clientY, on: move.target }; }, true);
  }`);
  const button = "const b = Array.from(document.querySelectorAll(arguments[0] + ' button')).find(b => b.textContent.trim() === arguments[1]); if (!b || b.disabled || b.getAttribute('aria-disabled') === 'true') return null;";
  let moves = 0;
  await waitFor(`the app to have the pointer on the question's ${name}`, async () => {
    const at = await deck.session.execute<{ x: number; y: number } | null>(
      `${button} const r = b.getBoundingClientRect(); return { x:r.x+r.width/2, y:r.y+r.height/2 }`, [QUESTION, name]);
    if (at === null) return false;
    // Another pixel each time: a place the document heard of before says nothing of this move.
    const to = { x: Math.round(at.x) + (moves++ % 7) - 3, y: Math.round(at.y) };
    await deck.onScreen({ move: to });
    // Its failure is not caught: the wait around it goes on, and says the last one when it gives up.
    return waitFor("the move to arrive", () => deck.session.execute<boolean>(
      `${button} const at = window.__dadPointerAt; return at.x === arguments[2] && at.y === arguments[3] && b.contains(at.on)`, [QUESTION, name, to.x, to.y]), 1_000);
  });
  await deck.onScreen({ click: true });
  await waitFor("the question to close after the one pointer press", async () => await deck.session.find(QUESTION) === null);
}

export const shellQuote = (text: string) => `'${text.replaceAll("'", "'\\''")}'`;
