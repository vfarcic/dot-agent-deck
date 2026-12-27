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

/** A page whose button covers all of it, so a press anywhere on the page is a press on that, and nothing under it shows. */
const page = (script: string) => `<!doctype html><title>Status</title>
<button data-fleet-prompt="Ship it" style="position:fixed;inset:0;background:#fff;border:0">Ship it</button>${script}`;

const TALKS = page(`<script src="lib/d3.js"></script>
<script>
  deck.send("D3 " + d3.version, { decision: "first" })
    .then(({ status }) => deck.send("The first was " + status));
</script>`);

/** What a page would send, load and press if the app took any of it for its own. Each of these works in the app's document. */
const HOSTILE = page(`<script>
  const command = { cmd: "desktop_set_zoom", callback: 1, error: 2, options: {}, payload: { level: 2 }, args: { level: 2 }, level: 2, __TAURI_INVOKE_KEY__: "guess" };
  const event = { cmd: "plugin:event|emit", callback: 1, error: 2, options: {}, payload: { event: "desktop://agent-page", payload: { pageId: "1", kind: "left" } } };
  const key = { key: "n", code: "KeyN", ctrlKey: true, metaKey: false, shiftKey: false };
  const texts = [command, event, { kind: "key", key }, { pageId: "1", kind: "key", key }, { Key: { key } }].map((said) => JSON.stringify(said));
  const tried = [];
  const attempt = async (name, act) => { try { const came = await act(); if (came) tried.push(name) } catch {} };
  (async () => {
    for (const text of texts) {
      ipc.postMessage(text);
      dispatchEvent(new CustomEvent("deck-page-says", { detail: text }));
      await attempt("handler", () => { window.webkit.messageHandlers.ipc.postMessage(text); return true });
      parent.postMessage(text, "*");
    }
    await attempt("internals", () => window.__TAURI_INTERNALS__.invoke("desktop_set_zoom", { level: 2 }).then(() => true));
    for (const address of ["ipc://localhost/desktop_set_zoom", "http://ipc.localhost/desktop_set_zoom", "tauri://localhost/", "http://tauri.localhost/", "asset://localhost/etc/hostname"]) {
      await attempt(address, () => fetch(address, { method: "POST", headers: { "Content-Type": "application/json", "Tauri-Callback": "1", "Tauri-Error": "2", "Tauri-Invoke-Key": "guess" }, body: '{"level":2}' }).then(() => true));
      /* A frame that was refused loads as one that was not does, so only the app says what came of it. */
      document.body.append(Object.assign(document.createElement("iframe"), { src: address }));
    }
    for (const target of [window, document, document.body]) for (const type of ["keydown", "keyup"]) {
      target.dispatchEvent(new KeyboardEvent(type, { ...key, keyCode: 78, bubbles: true, cancelable: true }));
      target.dispatchEvent(new KeyboardEvent(type, { key: "F6", code: "F6", keyCode: 117, bubbles: true, cancelable: true }));
    }
    setTimeout(() => deck.send("Got through: " + (tried.join(", ") || "nothing")), 1000);
  })();
</script>`);

/** A page that asks to open an address. */
const OPENS = page(`<a id="out" href="https://example.com/from-the-page">out</a><script>setTimeout(() => document.getElementById("out").click(), 300)</script>`);

/** The app's own host for a page, on the app's own native side, over the window. What is under it counts the presses that the page does not take. */
const MOUNT = `
  import { createElement } from "react";
  import { createRoot } from "react-dom/client";
  import { AgentPageHost } from "./components/AgentPageHost";
  import { createAgentPageNative } from "./lib/agentPageNative";
  const place = document.createElement("div");
  Object.assign(place.style, { position: "fixed", zIndex: "9999", ...Object.fromEntries(Object.entries(PLACE).map(([side, size]) => [side, size + "px"])) });
  place.id = "agent-page-under-test";
  document.body.append(place);
  Object.assign(window, { __sent: [], __opened: [], __under: 0 });
  place.addEventListener("click", () => { window.__under++; });
  const root = createRoot(place), views = createAgentPageNative();
  const native = { ...views, open: (page) => { const opened = views.open(page); window.__opening?.(); window.__opening = undefined; return opened; } };
  window.__show = (key, html, state) => root.render(createElement(AgentPageHost, {
    page: { key, html }, visible: true, obscured: false, native, ...state,
    onSend: async (request) => { window.__sent.push(request); return { ok: true }; },
    onOpen: async (place) => { window.__opened.push(place.address); },
  }));`;

async function mount(deck: Deck): Promise<void> {
  const { outputFiles } = await build({
    stdin: { contents: MOUNT, resolveDir: join(dirname(fileURLToPath(import.meta.url)), "..", "src"), loader: "ts" },
    bundle: true, write: false, format: "iife", jsx: "automatic", minify: true,
    define: { PLACE: JSON.stringify(PLACE), "process.env.NODE_ENV": '"production"' },
  });
  await deck.session.execute(outputFiles[0].text);
}

/** Shows a page there. Another key is another page. */
const show = (deck: Deck, key: string, html: string, state: { visible?: boolean; obscured?: boolean } = {}) =>
  deck.session.execute("window.__show(...arguments)", [key, html, state]);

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

/** How far the app is zoomed. */
let level = 1;

/**
 * Presses a button of the deck's question with the display's own pointer until
 * the question is gone: one that has just appeared does not take a press yet.
 * The page fills that place, so where it is not hidden the press is the page's.
 */
async function answer(deck: Deck, button: "Send" | "Cancel" | "Open", text: string): Promise<void> {
  const asked = () => deck.session.execute<boolean>("return document.querySelector('#agent-page-under-test').innerText.includes(arguments[0])", [text]);
  await waitFor(`a press on ${button} to be taken`, async () => {
    const at = await deck.session.execute<{ x: number; y: number } | null>(
      `const found = Array.from(document.querySelectorAll('#agent-page-under-test button')).find((one) => one.innerText.trim() === arguments[0]);
       if (!found || found.disabled || found.getAttribute('aria-disabled') === 'true') return null;
       const { x, y, width, height } = found.getBoundingClientRect();
       return { x: x + width / 2, y: y + height / 2 };`, [button]);
    if (at === null) return !await asked();
    await deck.onScreen({ press: { x: Math.round(at.x * level), y: Math.round(at.y * level) } });
    return waitFor("the question to go", async () => !await asked(), 2_000).then(() => true, () => false);
  }, 30_000);
}

const sent = (deck: Deck) => deck.session.execute<string[]>("return window.__sent.map(({ text }) => text)");
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/// Scenario: open the real window and put a page with scripts in it. The page loads D3 from the app and calls deck.send: the deck asks, the user presses Send, and the page hears that it was sent and says so. The deck's buttons take presses of the display's own pointer, though the page paints all of that place. A real press on the screen reaches the page's button, also where the page only is once the app is zoomed; F6 brings the keyboard back to the app and Ctrl+N in the page opens the app's New agent. Reloading the app ends the page's process.
test("agent_page_001 a page with scripts talks to the user through the deck, and ends with the app's document", async () => {
  await withDeck("agent_page_001", { daemonFirst: true }, async (deck) => {
    await deck.textOf("body", (text) => text.includes("New agent"), "the dashboard");
    await deck.setWindowFocus(true);
    const before = deck.webProcesses();
    assert.ok(before >= 1, "the app's own page process is seen");
    await mount(deck);
    await show(deck, "talks", TALKS);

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
    const zoom = (to: number) => {
      level = to;
      return deck.session.execute("window.__TAURI_INTERNALS__.invoke('desktop_set_zoom', { level: arguments[0] })", [to]);
    };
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

/// Scenario: a page paints all of its place, and the user's own presses and keys are the display's. While the app hides or covers the page as it opens, a press there is the app's; once the page is shown it is the page's. Enter held on the page's button brings up the deck's question, and neither that key, Enter nor Space sends it. The page's link opens after a press on Open alone. Tauri's own messages, addresses and forged keys, from a page, change nothing in the app. A process that runs on is told of in the app's own notice.
test("agent_page_002 a page neither covers the deck's question nor answers it", async () => {
  await withDeck("agent_page_002", { daemonFirst: true }, async (deck) => {
    level = 1;
    await deck.textOf("body", (text) => text.includes("New agent"), "the dashboard");
    await deck.setWindowFocus(true);
    const before = deck.webProcesses();
    await mount(deck);
    const middle = { x: PLACE.left + PLACE.width / 2, y: PLACE.top + PLACE.height / 2 };
    const under = () => deck.session.execute<number>("return window.__under");

    for (const [how, away] of [["hidden", { visible: false }], ["covered", { obscured: true }]] as const) {
      const quiet = page(`<script>/* ${how} */</script>`);
      // As soon as the native side was asked for the view.
      await deck.session.execute("window.__opening = () => window.__show(...arguments); window.__show(arguments[0], arguments[1], {})", [how, quiet, away]);
      await waitFor("the page's process", async () => deck.webProcesses() === before + 1, 30_000);
      await pause(1_500);
      const had = await under();
      await deck.onScreen({ press: middle });
      await waitFor(`a press where a ${how} page is to reach the app`, async () => await under() === had + 1);
      await show(deck, how, quiet);
      await waitFor("a press to reach the page once it is shown", async () => {
        await deck.onScreen({ press: middle });
        return deck.session.execute<boolean>("return document.querySelector('#agent-page-under-test').innerText.includes('Cancel')");
      });
      await answer(deck, "Cancel", "Ship it");
    }

    // The keyboard is in the page, on its button.
    await deck.onScreen({ down: "Return" });
    try {
      await asks(deck, "Ship it");
      for (let i = 0; i < 15; i += 1) {
        await deck.onScreen({ down: "Return" });
        await pause(100);
      }
    } finally {
      await deck.onScreen({ up: "Return" });
    }
    for (const keys of ["Return", "space", "Return"]) await deck.onScreen({ keys });
    await pause(500);
    await asks(deck, "Ship it");
    assert.deepEqual(await sent(deck), [], "no key sends");
    await answer(deck, "Send", "Ship it");
    assert.deepEqual(await sent(deck), ["Ship it"]);

    const opened = () => deck.session.execute<string[]>("return window.__opened");
    await show(deck, "opens", OPENS);
    await asks(deck, "https://example.com/from-the-page");
    assert.deepEqual(await opened(), []);
    await answer(deck, "Open", "https://example.com/from-the-page");
    assert.deepEqual(await opened(), ["https://example.com/from-the-page"]);

    const app = () => deck.session.execute<unknown>(`return {
      address: location.href, width: innerWidth, sent: window.__sent.length, opened: window.__opened.length,
      dialogs: Array.from(document.querySelectorAll('[role="dialog"]')).filter((dialog) => !dialog.closest('#agent-page-under-test')).length,
      keyboard: document.activeElement?.className ?? "",
    }`);
    await deck.session.execute("document.activeElement?.blur()");
    const was = await app();
    await show(deck, "hostile", HOSTILE);
    await asks(deck, "Got through: ");
    const panel = await deck.session.execute<string>("return document.querySelector('#agent-page-under-test').innerText");
    assert.match(panel, /Got through: nothing/);
    await answer(deck, "Cancel", "Got through: ");
    await deck.session.execute("document.activeElement?.blur()");
    assert.deepEqual(await app(), was, "nothing in the app changed");

    const says = (kind: string) => deck.session.execute(
      "window.__TAURI_INTERNALS__.invoke('plugin:event|emit', { event: 'desktop://agent-page', payload: { pageId: '99', kind: arguments[0] } })", [kind]);
    await says("still-running");
    await deck.textOf("body", (text) => text.includes("it may still be running"), "the notice");
    await says("gone");
    await deck.textOf("body", (text) => !text.includes("it may still be running"), "the notice to go");
  });
});
