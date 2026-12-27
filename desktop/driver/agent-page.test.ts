// PRD #3038 — a page with scripts in the real window: the app's commands, the
// native view over the app's own, and what a page and the deck tell each other.
//
// Nothing in the app opens such a page yet, so the scenario puts the app's own
// component on the screen itself, with the app's own native side behind it.
// `desktop/agent-page/tests/engine` covers what holds the page in.

import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { type Deck, waitFor, withDeck } from "./harness.ts";

const PLACE = { left: 200, top: 200, width: 400, height: 300 };

/** What a page's own script does; the button fills the page, so a press anywhere on it is a press on that. */
const PAGE = `<!doctype html><title>Status</title>
<button data-fleet-prompt="Ship it" style="position:fixed;inset:0">Ship it</button>
<script src="lib/d3.js"></script>
<script>
  deck.send("D3 " + d3.version, { decision: "first" })
    .then(({ status }) => deck.send("The first was " + status));
</script>`;

/** The app's own host for a page, on the app's own native side, over the window. */
const MOUNT = `
  import { createElement } from "react";
  import { createRoot } from "react-dom/client";
  import { AgentPageHost } from "./components/AgentPageHost";
  import { createAgentPageNative } from "./lib/agentPageNative";
  const place = document.createElement("div");
  Object.assign(place.style, { position: "fixed", zIndex: "9999", ...Object.fromEntries(Object.entries(PLACE).map(([side, size]) => [side, size + "px"])) });
  place.id = "agent-page-under-test";
  document.body.append(place);
  window.__sent = [];
  createRoot(place).render(createElement(AgentPageHost, {
    page: { key: "page", html: PAGE }, visible: true, obscured: false, native: createAgentPageNative(),
    onSend: async (request) => { window.__sent.push(request); return { ok: true }; },
  }));`;

async function mount(deck: Deck): Promise<void> {
  const { outputFiles } = await build({
    stdin: { contents: MOUNT, resolveDir: join(dirname(fileURLToPath(import.meta.url)), "..", "src"), loader: "ts" },
    bundle: true, write: false, format: "iife", jsx: "automatic", minify: true,
    define: { PLACE: JSON.stringify(PLACE), PAGE: JSON.stringify(PAGE), "process.env.NODE_ENV": '"production"' },
  });
  await deck.session.execute(outputFiles[0].text);
}

/** Waits for the deck's question about exactly this text. */
async function asks(deck: Deck, text: string): Promise<void> {
  const shown = () => deck.session.execute<string>(`const panel = document.querySelector('#agent-page-under-test'); return panel ? panel.innerText : "nothing is mounted";`);
  let last = "";
  try {
    await waitFor("the question", async () => {
      last = await shown();
      return last.includes(text) && last.includes("Cancel");
    }, 30_000);
  } catch {
    throw new Error(`the deck did not ask about ${JSON.stringify(text)}; the page's place says ${JSON.stringify(last)}`);
  }
}

/** Presses a button of the deck's question until it is gone: one that has just appeared does not take a press yet. */
async function answer(deck: Deck, button: "Send" | "Cancel", text: string): Promise<void> {
  await waitFor(`${button} to be taken`, async () => deck.session.execute<boolean>(
    `const place = document.querySelector('#agent-page-under-test');
     if (!place.innerText.includes(arguments[0])) return true;
     const found = Array.from(place.querySelectorAll('button')).find((one) => one.innerText.trim() === arguments[1]);
     if (found && !found.disabled) found.click();
     return false;`, [text, button]));
}

/// Scenario: open the real window and put a page with scripts in it. The page loads D3 from the app and calls deck.send: the deck asks, the user presses Send, and the page hears that it was sent and says so. A real press on the screen reaches the page's button, also where the page only is once the app is zoomed; F6 brings the keyboard back to the app and Ctrl+N in the page opens the app's New agent. Reloading the app ends the page's process.
test("agent_page_001 a page with scripts talks to the user through the deck, and ends with the app's document", async () => {
  await withDeck("agent_page_001", { daemonFirst: true }, async (deck) => {
    await deck.textOf("body", (text) => text.includes("New agent"), "the dashboard");
    await deck.setWindowFocus(true);
    const before = deck.webProcesses();
    assert.ok(before >= 1, "the app's own page process is seen");
    await mount(deck);

    await asks(deck, "D3 7.");
    assert.equal(deck.webProcesses(), before + 1, "the page has a process of its own");
    await answer(deck, "Send", "D3 7.");
    assert.deepEqual(
      await deck.session.execute("return window.__sent.map(({ decision, text }) => [decision, text.slice(0, 5)])"),
      [["first", "D3 7."]],
    );
    await asks(deck, "The first was sent");
    await answer(deck, "Cancel", "The first was sent");

    // The page's button, under the middle of the page.
    const { left, top, width, height } = PLACE;
    const pressed = async (press: { x: number; y: number }) => {
      await waitFor("the press to reach the page", async () => {
        await deck.onScreen({ press });
        return deck.session.execute<boolean>(`return document.querySelector('#agent-page-under-test').innerText.includes("Cancel")`);
      });
      await asks(deck, "Ship it");
      await answer(deck, "Cancel", "Ship it");
    };
    await pressed({ x: left + width / 2, y: top + height / 2 });

    // F6, from the page that the press gave the keyboard to. By its code: by name,
    // Ubuntu's xdotool presses Alt with it, as its keymap has F6 on such a level too.
    const F6 = "72";
    let where = "";
    try {
      await waitFor("the keyboard", async () => {
        await deck.onScreen({ keys: F6 });
        where = await deck.session.execute<string>("return [document.activeElement?.className, document.hasFocus(), document.querySelector('#agent-page-under-test')?.outerHTML].join(' | ')");
        return where.startsWith("agent-page-enter");
      }, 30_000);
    } catch {
      throw new Error(`F6 in the page did not bring the keyboard back to the app; it is at: ${where}`);
    }

    // At 150% the page's corner is where nothing of it was before.
    const zoom = (level: number) => deck.session.execute("window.__TAURI_INTERNALS__.invoke('desktop_set_zoom', { level: arguments[0] })", [level]);
    await zoom(1.5);
    await pressed({ x: 1.5 * (left + width) - 20, y: 1.5 * (top + height) - 20 });
    await zoom(1);

    await waitFor("New agent to open from a key pressed in the page", async () => {
      await deck.onScreen({ keys: "ctrl+n" });
      return deck.session.execute<boolean>(`return Array.from(document.querySelectorAll('[role="dialog"]')).some((dialog) => dialog.innerText.includes("New agent"))`);
    });

    await deck.session.execute("location.reload()");
    await waitFor("the page's process to end with the app's document", async () => deck.webProcesses() === before, 30_000);
    await deck.textOf("body", (text) => text.includes("New agent"), "the dashboard, after the reload");
    assert.equal(await deck.session.execute("return document.querySelector('#agent-page-under-test')"), null);
  });
});
