// PRD #3038 — a page with scripts in the real window: the app's commands, the
// native view over the app's own, and what a page and the deck tell each other.
//
// Brief opens ScriptPage through this same host. These isolated host scenarios
// mount it directly to exercise its native boundary independently of composition.
// `desktop/agent-page/tests/engine` covers what holds the page in.

import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { type Deck, waitFor, withDeck } from "./harness.ts";
import { answerQuestion, BRIEF, focusPage, newAgent, PANE, questionText, shellQuote, steady, TERMINAL } from "./brief-page.ts";
import { ENTER } from "./webdriver.ts";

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

/// Scenario: the actual Brief has a native page when the app receives its page-still-running notice. A tall toast stack overlaps that slot: the page must give up that height while leaving both the notice and a usable page visible.
test("agent_page_004 a native Brief leaves room for its real toast (desktop/agent-page/010, desktop/agent-page/031)", async () => {
  await withScriptBrief("agent_page_004", async (deck) => {
    await deck.session.execute("return window.__TAURI_INTERNALS__.invoke('plugin:event|emit', { event:'desktop://agent-page', payload:{pageId:'closed-other-page',kind:'still-running'} })");
    await deck.textOf(".toast-stack", text => text.includes("may still be running"), "the app's actual page-left notice");
    // A tall stack is a layout fixture; the assertion reads the engine's
    // rectangles without prescribing the CSS rules that reserve the height.
    await deck.session.execute("const s=document.querySelector('.toast-stack'); s.style.height='240px'; s.style.maxHeight='none'");
    if (process.env.DAD_DRIVER_DISPLAY_CAPTURE) await promisify(execFile)(process.env.DAD_DRIVER_DISPLAY_CAPTURE_BIN ?? "import", ["-window", "root", process.env.DAD_DRIVER_DISPLAY_CAPTURE.replace(/\.png$/, "-peers.png")], { env: deck.env });
    const geometry = () => deck.session.execute<{ pageBottom: number; noticeTop: number; pageHeight: number }>(
      "const p=document.querySelector('.agent-page-slot').getBoundingClientRect();const n=document.querySelector('.toast-stack').getBoundingClientRect();return {pageBottom:p.bottom,noticeTop:n.top,pageHeight:p.height}");
    const last = await geometry();
    await waitFor("the native page to reserve the actual notice overlap", async () => {
      Object.assign(last, await geometry());
      return last.pageBottom <= last.noticeTop;
    }, 3_000).catch(() => { assert.fail(`the native page covers its own notice: ${JSON.stringify(last)}`); });
    assert.ok(last.pageHeight > 100, "the smaller page remains usable beside the notice");
    await deck.element(`${PANE} .agent-page-enter`, "the page stays shown while enough room remains");
  });
});

/** A native Brief published by an ordinary shell agent, ready to use. */
async function withScriptBrief(name: string, run: (deck: Deck, view: (version: number) => unknown[], receipt: string) => Promise<void>): Promise<void> {
  const binary = join(dirname(fileURLToPath(import.meta.url)), "../../target/debug/dot-agent-deck");
  await withDeck(name, { daemonFirst: true, defaultCommand: "bash --noprofile --norc" }, async (deck) => {
    const receipt = join(deck.project, "received.txt");
    const html = `<!doctype html><html><head><style>body{margin:0;background:#f8fafc;color:#172554;font:16px sans-serif}input{position:absolute;left:20px;top:20px;width:160px;height:30px}button{position:absolute;left:20px;top:70px;width:160px;height:35px}.mermaid{position:absolute;top:150px;left:20px}</style></head><body><section id="headline"><h1 style="position:absolute;top:105px">Rollout</h1></section><section id="form"><form><input id="share" value="10" aria-label="Share"><button>Propose</button></form></section><section id="diagram"><pre class="mermaid">flowchart LR; Canary --> Production</pre></section><script src="lib/mermaid.js"></script><script>mermaid.initialize({startOnLoad:false});mermaid.run().then(()=>{document.addEventListener('submit',async e=>{e.preventDefault(); const svg=document.querySelector('#diagram svg'); const text=svg && svg.getBoundingClientRect().width>0 ? 'Roll out to '+document.querySelector('#share').value+'%' : 'DIAGRAM MISSING'; await deck.send(text,{decision:'rollout'}); document.querySelector('#share').focus();}); document.querySelector('#share').focus(); deck.send('Mermaid diagram ready'); let updated=false; document.addEventListener('deck-update',()=>{if(!updated && document.querySelector('h1').textContent==='Rollout 2'){updated=true;document.querySelector('#share').focus();deck.send('Version 2 ready; value='+document.querySelector('#share').value);}});});</script></body></html>`;
    const view = (version: number) => [
      { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
      { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
        { id: "root", component: "Column", children: ["note", "page"] },
        { id: "note", component: "Text", text: Array.from({ length: 60 }, (_, i) => `Separate line ${i}`).join("\n") },
        { id: "page", component: "ScriptPage", html: html.replace(">Rollout</h1>", `>Rollout ${version}</h1>`) },
      ] } },
      { version: "1.0", updateDataModel: { surfaceId: "fleet", path: "/composedAt", value: new Date().toISOString() } },
    ];
    writeFileSync(join(deck.project, "page.json"), JSON.stringify(view(1)));
    // The stand-in polls its own inbox and also accepts typed input. Its log is
    // the delivered text, rather than a callback substituted for pagePress.
    writeFileSync(join(deck.project, "receive.py"), readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../../tests/fixtures/fleet_view/brief_agent.py")));
    await newAgent(deck);
    // Let Brief negotiate catalog four before the agent publishes ScriptPage.
    await deck.session.click(await deck.element(BRIEF));
    await deck.session.click(await deck.element(TERMINAL));
    await deck.setWindowFocus(true);
    const input = await deck.element(`${PANE} textarea.xterm-helper-textarea:not([disabled])`);
    await deck.session.type(input, `${shellQuote(binary)} brief send --file page.json && stty -echo && exec python3 receive.py ${shellQuote(binary)}${ENTER}`);
    await waitFor("the agent stand-in to start", async () => { try { return readFileSync(join(deck.project, "ready"), "utf8") === "ready"; } catch { return false; } });
    await deck.session.click(await deck.element(BRIEF));
    // Only a page that has loaded asks. The control that enters the page is not
    // there while its question is, so it is looked for after the answer.
    assert.equal(await questionText(deck), "Mermaid diagram ready");
    await answerQuestion(deck, "Cancel");
    await deck.element(`${PANE} .agent-page-enter`, "the page is shown once its question is answered");
    await run(deck, view, receipt);
  });
}

/** Waits for the app's next three animation frames. It does not look at the screen: by then a page the document already holds is likely drawn, or about to be. That three are enough rests on agent_page_006, which passed 34 of 34 times on CI's runners with this wait, and 1 of 10 with a fixed 1.5 s (#3123). */
async function nextFrames(deck: Deck): Promise<void> {
  await deck.session.execute("window.__framesDone = false; let left = 3; const next = () => { left -= 1; if (left > 0) requestAnimationFrame(next); else window.__framesDone = true; }; requestAnimationFrame(next);");
  await waitFor("the next three animation frames", () => deck.session.execute<boolean>("return window.__framesDone"));
}

/// Scenario: an agent's Brief holds a page taller than the tab, first one without scripts and then one with scripts. The display's own wheel turns one notch over each, as the first scroll there. The Brief scrolls under the first page, and the second page scrolls in its own view and says how far.
test("agent_page_006 the first turn of the wheel scrolls a Brief of either kind (desktop/fleet-view/065)", async () => {
  const binary = join(dirname(fileURLToPath(import.meta.url)), "../../target/debug/dot-agent-deck");
  await withDeck("agent_page_006", { daemonFirst: true, defaultCommand: "bash --noprofile --norc" }, async (deck) => {
    const tall = '<body style="margin:0"><h1 style="margin:0">Tall page</h1><div style="height:3000px">A long page</div>';
    const pages = {
      html: { component: "HtmlPage", html: `${tall}</body>` },
      script: { component: "ScriptPage", html: `${tall}<script>let settled; addEventListener("scroll", () => { clearTimeout(settled); settled = setTimeout(() => deck.send("Scrolled " + Math.round(scrollY)), 500); });</script></body>` },
    };
    for (const [name, page] of Object.entries(pages)) {
      writeFileSync(join(deck.project, `${name}.json`), JSON.stringify([
        { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
        { version: "1.0", updateComponents: { surfaceId: "fleet", components: [{ id: "root", component: "Column", children: ["page"] }, { id: "page", ...page }] } },
        { version: "1.0", updateDataModel: { surfaceId: "fleet", path: "/composedAt", value: new Date().toISOString() } },
      ]));
    }
    await newAgent(deck);
    // Let Brief negotiate catalog four before the agent publishes ScriptPage.
    await deck.session.click(await deck.element(BRIEF));
    await deck.session.click(await deck.element(TERMINAL));
    await deck.setWindowFocus(true);
    const send = async (name: string) => {
      await deck.session.click(await deck.element(TERMINAL));
      await deck.session.type(await deck.element(`${PANE} textarea.xterm-helper-textarea:not([disabled])`), `${shellQuote(binary)} brief send --file ${name}.json > ${name}.out 2>&1; echo "exit $?" > ${name}.sent${ENTER}`);
      // Brief takes no input for the terminal, so the command has to be through first.
      const sent = join(deck.project, `${name}.sent`);
      await waitFor(`${name}.json to be sent`, async () => existsSync(sent) && readFileSync(sent, "utf8").includes("exit"));
      assert.equal(readFileSync(sent, "utf8").trim(), "exit 0", readFileSync(join(deck.project, `${name}.out`), "utf8"));
      await deck.session.click(await deck.element(BRIEF));
    };
    /* The middle of what the tab shows of the page. */
    const middle = (selector: string) => deck.session.execute<{ x: number; y: number }>(
      "const tab = document.querySelector('.agent-brief').getBoundingClientRect(), page = document.querySelector(arguments[0]).getBoundingClientRect(); return { x: Math.round(page.x + page.width / 2), y: Math.round((Math.max(tab.top, page.top) + Math.min(tab.bottom, page.bottom)) / 2) }", [selector]);

    await send("html");
    const frame = `${PANE} iframe.fleet-page-frame`;
    await deck.element(frame);
    await waitFor("the frame to be as tall as its page", () => deck.session.execute<boolean>("return document.querySelector(arguments[0]).clientHeight > 3000", [frame]));
    /* The document can be ahead of the screen: in 13 filmed runs on CI's runners that lost the turn, the window still showed the dashboard 1.5 s after the frame had this height. All 18 turns made once the Brief was visible scrolled it. Probably WebKit scrolls by what it drew last. */
    await nextFrames(deck);
    const scrolled = () => deck.session.execute<number>("return document.querySelector('.agent-brief').scrollTop");
    const turn = async () => {
      await deck.onScreen({ wheel: await middle(frame) });
      await pause(1_500);
      return scrolled();
    };
    const first = await turn();
    assert.ok(first > 20, `the first turn of the wheel scrolls the Brief: it moved ${first}px, and ${await turn()}px after a second turn`);

    await send("script");
    await deck.element(`${PANE} .agent-page-enter`);
    await waitFor("the page with scripts to replace the other", async () => await deck.session.find(frame) === null);
    /* Nothing here can ask whether the native view has been drawn yet. */
    await pause(1_500);
    await deck.onScreen({ wheel: await middle(`${PANE} .agent-page-slot`) });
    const said = await questionText(deck);
    assert.match(said, /^Scrolled \d+$/);
    assert.ok(Number(said.slice("Scrolled ".length)) > 20, `one turn of the wheel scrolls the page with scripts: ${said}`);
    await answerQuestion(deck, "Cancel");
  });
});

/// Scenario: a shell agent started through New agent publishes ScriptPage with a form and Mermaid in its actual Brief. Display keys enter a value that survives a new version and Terminal; a real pointer confirms its exact text, the agent receives it once and the receipt under the native view is visible. Cancel sends nothing, and components beside the page scroll independently of the slot and dock.
test("agent_page_003 a scripted form and diagram in the real Brief send through the deck (desktop/agent-page/028)", async () => {
  await withScriptBrief("agent_page_003", async (deck, view, receipt) => {
    await focusPage(deck);
    await deck.onScreen({ keys: "ctrl+a" }); await deck.onScreen({ keys: "2" }); await deck.onScreen({ keys: "5" });
    // A compatible version arrives while the form is filled in.
    writeFileSync(join(deck.project, "page.json"), JSON.stringify(view(2)));
    await waitFor("the agent to publish its compatible next version", async () => { try { return readFileSync(join(deck.project, "published"), "utf8") === "updated"; } catch { return false; } });
    assert.equal(await questionText(deck), "Version 2 ready; value=25", "deck-update observes the merged version and retained form value");
    await answerQuestion(deck, "Cancel");
    await deck.session.click(await deck.element(TERMINAL));
    assert.equal(await deck.session.find(`${PANE} .agent-page-enter`), null, "the native view is hidden behind Terminal");
    await deck.session.click(await deck.element(BRIEF));
    await deck.element(`${PANE} .agent-page-enter`);
    if (process.env.DAD_DRIVER_DISPLAY_CAPTURE) await promisify(execFile)(process.env.DAD_DRIVER_DISPLAY_CAPTURE_BIN ?? "import", ["-window", "root", process.env.DAD_DRIVER_DISPLAY_CAPTURE], { env: deck.env });
    await focusPage(deck); await deck.onScreen({ keys: "Tab" }); await deck.onScreen({ keys: "Return" });
    assert.equal(await questionText(deck), "Roll out to 25%", "the form value and a rendered Mermaid SVG reach the deck's own question");
    const received = () => { try { return readFileSync(receipt, "utf8"); } catch { return ""; } };
    assert.ok(!received().includes("Roll out to 25%"), "nothing is delivered before Send");
    await answerQuestion(deck, "Send");
    await waitFor("the shell agent to receive the exact form answer", async () => received().includes("Roll out to 25%"));
    assert.equal(received().match(/Roll out to 25%/g)?.length, 1, "one pointer confirmation delivers one exact answer");
    const shown = await waitFor("the receipt to be visible under the native view", () => deck.session.execute<boolean>(
      "const dock=document.querySelector('.fleet-dock'); const r=dock?.getBoundingClientRect(); return !!r && r.height>0 && getComputedStyle(dock).visibility==='visible' && /Roll out to 25%/.test(dock.innerText)"));
    assert.equal(shown, true);
    await focusPage(deck); await deck.onScreen({ keys: "ctrl+a" }); await deck.onScreen({ keys: "5" }); await deck.onScreen({ keys: "0" }); await deck.onScreen({ keys: "Tab" }); await deck.onScreen({ keys: "Return" });
    assert.equal(await questionText(deck), "Roll out to 50%"); await answerQuestion(deck, "Cancel");
    assert.ok(!received().includes("Roll out to 50%"), "Cancel sends nothing");
    const layout = await deck.session.execute<{ outer: string; beside: string; page: number; dock: number }>(
      "const slot=document.querySelector('.agent-page-slot').getBoundingClientRect(); const dock=document.querySelector('.fleet-dock').getBoundingClientRect(); return { outer:getComputedStyle(document.querySelector('.agent-brief')).overflowY, beside:getComputedStyle(document.querySelector('.fleet-beside')).overflowY, page:slot.bottom, dock:dock.top }");
    assert.equal(layout.outer, "hidden"); assert.equal(layout.beside, "auto"); assert.ok(layout.page <= layout.dock, "dock is outside the native slot");
    const scroll = await deck.session.execute<{ moved: boolean; scrolls: boolean; page: number; dock: number }>(
      "const beside=document.querySelector('.fleet-beside'); const before=beside.scrollTop; beside.scrollTop=beside.scrollHeight; return { moved:beside.scrollTop>before, scrolls:beside.scrollHeight>beside.clientHeight, page:document.querySelector('.agent-page-slot').getBoundingClientRect().bottom, dock:document.querySelector('.fleet-dock').getBoundingClientRect().top }");
    assert.ok(scroll.scrolls && scroll.moved, "the structured components have an actual scroll area");
    assert.equal(scroll.page, layout.page, "scrolling the other components leaves the native slot still");
    assert.equal(scroll.dock, layout.dock, "the dock stays outside that scroll area");
    if (process.env.DAD_DRIVER_DISPLAY_CAPTURE) await promisify(execFile)(process.env.DAD_DRIVER_DISPLAY_CAPTURE_BIN ?? "import", ["-window", "root", process.env.DAD_DRIVER_DISPLAY_CAPTURE], { env: deck.env });
  });
});

/** A page that a press anywhere on makes ask to send where the engine drew it: its own extent, in the display's pixels. */
const EXTENT = (zoom: number) => `<!doctype html><style>body{margin:0;background:#ff00ff}</style><p id="size">Extent at ${zoom}</p><script>
  addEventListener("mousedown", (press) => deck.send(JSON.stringify({ left: Math.round(press.screenX - press.clientX * ${zoom}), top: Math.round(press.screenY - press.clientY * ${zoom}), width: Math.round(innerWidth * ${zoom}), height: Math.round(innerHeight * ${zoom}) })));
</script>`;

type Box = { left: number; top: number; right: number; bottom: number };

/** Whether `press`, in the window's pixels, is on the page's view when `slot` and what is `seen` of the Brief, in CSS pixels, are its place. As `set_bounds` in `desktop/agent-page/src/linux.rs` rounds it, the start and the length each on its own; the pixel at the start is the view's, the one at the end is not. */
function onPage(press: { x: number; y: number }, slot: Box, seen: Box, zoom: number): boolean {
  const within = (at: number, start: number, end: number) => {
    const first = Math.round(start * zoom);
    return at >= first && at < first + Math.round((end - start) * zoom);
  };
  return within(press.x, Math.max(slot.left, seen.left), Math.min(slot.right, seen.right)) && within(press.y, Math.max(slot.top, seen.top), Math.min(slot.bottom, seen.bottom));
}

/// Scenario: presses inside the place of a native page, outside it and on each of its edges, at the zooms the small Brief is shown in. The first pixel on the left and at the top is the page's, and the one at its right and its bottom limit is not, also where the limit is no whole pixel.
test("agent_page_007 a press on the right or bottom limit of a page's place is beside the page", () => {
  const slot = { left: 20, top: 100, right: 220, bottom: 400 }, seen = { left: 0, top: 120, right: 300, bottom: 300 };
  for (const zoom of [1, 1.25, 1.5, 2, 3]) {
    const on = (x: number, y: number) => onPage({ x, y }, slot, seen, zoom);
    const [left, top, right, bottom] = [20 * zoom, 120 * zoom, 220 * zoom, 300 * zoom];
    for (const [x, y] of [[left + 50, top + 50], [left, top + 50], [left + 50, top], [right - 1, top + 50], [left + 50, bottom - 1]]) assert.ok(on(Math.round(x), Math.round(y)), `${x},${y} is on the page at ${zoom}`);
    for (const [x, y] of [[left - 1, top + 50], [left + 50, top - 1], [right, top + 50], [left + 50, bottom], [right + 50, bottom + 50]]) assert.ok(!on(Math.round(x), Math.round(y)), `${x},${y} is beside the page at ${zoom}`);
  }
  // The view is given 304 to 616 here: from 304.484375, and 312 long.
  const between = { left: 0, top: 304.484375, right: 100, bottom: 616.4 };
  assert.deepEqual([303, 304, 615, 616].map((y) => onPage({ x: 50, y }, between, between, 1)), [false, true, true, false]);
});

/// Scenario: a Brief with a page of its own, receipts in its dock and warnings above it is open in the app's smallest window, and the app is zoomed step by step to 300%. At each step a press of the display's pointer has the page say where the engine drew it: that is inside what is to be seen of the Brief, so it covers none of the deck's lines around it. Where too little is left, the page is hidden and the deck says so; at 100% it is back.
test("agent_page_005 the native page stays inside a small, zoomed Brief (desktop/agent-page/010)", async () => {
  await withScriptBrief("agent_page_005", async (deck, view) => {
    const zoom = (to: number) => deck.session.execute("return window.__TAURI_INTERNALS__.invoke('desktop_set_zoom', { level: arguments[0] })", [to]);
    const cancel = async () => {
      await deck.session.execute("Array.from(document.querySelectorAll(arguments[0] + ' button')).find((button) => button.textContent.trim() === 'Cancel').click()", [`${PANE} .agent-page-question`]);
      await waitFor("the question to go", async () => await deck.session.find(`${PANE} .agent-page-question`) === null);
    };
    /**
     * What the app is told of its pages from here on, with this test's own marks among it, in the order of the app's document and in milliseconds since now.
     * It tells a page that did not load, and one the app heard nothing from, from one whose message brought no question. It does not tell a native view that is hidden or misplaced from a press that was lost.
     */
    type Told = { at: number; pageId?: string; kind?: string; message?: string; press?: number };
    await deck.session.execute(`const from = Date.now(); window.__told = []; window.__tell = (what) => { window.__told.push({ at: Date.now() - from, ...what }); };
      const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
      return invoke('plugin:event|listen', { event: 'desktop://agent-page', target: { kind: 'Any' }, handler: transformCallback(({ payload }) => window.__tell(payload)) });`);
    const told = () => deck.session.execute<Told[]>("return window.__told");
    const mark = (what: Omit<Told, "at">) => deck.session.execute("window.__tell(arguments[0])", [what]);
    /** Publishes the page for this zoom, and waits until the app has loaded it: its scripts are other ones, so it is a view of its own. */
    const publish = async (level: number) => {
      const before = (await told()).length;
      const next = view(1) as { updateComponents?: { components: { id: string; component: string; html?: string }[] } }[];
      next[1].updateComponents!.components = [{ id: "root", component: "ScriptPage", html: EXTENT(level) }];
      rmSync(join(deck.project, "published"), { force: true });
      writeFileSync(join(deck.project, "page.json"), JSON.stringify(next));
      await waitFor("the agent to publish the page for this zoom", async () => existsSync(join(deck.project, "published")));
      try {
        await waitFor("the page for this zoom to load", async () => (await told()).slice(before).some(({ kind }) => kind === "loaded"));
      } catch (error) {
        throw new Error(`${(error as Error).message}, at ${level}; the app was told ${JSON.stringify((await told()).slice(before))}, and runs ${deck.webProcesses()} page processes`);
      }
    };
    /** In CSS pixels: the page's slot, what is to be seen of the Brief, whether the page is shown, and what the deck says in its place. */
    const layout = () => deck.session.execute<{ slot: Box; seen: Box; shown: boolean; says: string }>(`
      const box = (r) => ({ left: r.left, top: r.top, right: r.right, bottom: r.bottom });
      const slot = box(document.querySelector('.agent-page-slot').getBoundingClientRect()), seen = box(document.querySelector('.agent-brief').getBoundingClientRect());
      return { slot, seen: { left: Math.max(0, seen.left), top: Math.max(0, seen.top), right: Math.min(innerWidth, seen.right), bottom: Math.min(innerHeight, seen.bottom) },
        shown: document.querySelector('.agent-page-enter') !== null, says: document.querySelector('.agent-page-slot').textContent };`);
    /** {@link layout}, once it held still for a second: what is above the page can still change its height some two seconds after the page came, and the page's view is placed a moment after the document. */
    const settled = () => steady("the Brief's layout", layout, 1_000);

    await deck.session.setWindowRect({ width: 1024, height: 680 });
    const window = await deck.session.windowRect();
    // The warnings' text is a layout fixture; their place, their style and the dock's receipts are the app's own.
    await deck.session.execute(`for (const [name, text] of [["fleet-restart-lost", "Not confirmed: the agent stopped before this press was confirmed. "], ["fleet-sent", "Check the agent's terminal first. "]]) {
      const warning = document.createElement("div"); warning.className = name; warning.textContent = text.repeat(3);
      document.querySelector(".fleet-dispatcher.has-native-page").prepend(warning);
    }`);
    const seen: string[] = [], wrong: string[] = [];
    for (const level of [1, 1.25, 1.5, 2, 3, 1]) {
      await zoom(level);
      await publish(level);
      let at = await settled();
      if (process.env.DAD_DRIVER_DISPLAY_CAPTURE) await promisify(execFile)(process.env.DAD_DRIVER_DISPLAY_CAPTURE_BIN ?? "import", ["-window", "root", process.env.DAD_DRIVER_DISPLAY_CAPTURE.replace(/\.png$/, `-small-${seen.length}.png`)], { env: deck.env });
      if (!at.shown) {
        seen.push(`${level}: hidden, ${JSON.stringify(at)}`);
        if (!/too little room/i.test(at.says)) wrong.push(`the deck does not say why the page is not there: ${seen.at(-1)}`);
        continue;
      }
      if (Math.min(at.slot.bottom, at.seen.bottom) - Math.max(at.slot.top, at.seen.top) < 16) {
        seen.push(`${level}: shown, ${JSON.stringify(at)}`);
        wrong.push(`the native page is shown where nothing is to be seen of its place: ${seen.at(-1)}`);
        continue;
      }
      // One press. Another is made only where the page moved away from the point that was pressed, as the press was then aimed at where the page had been (issue #3136): one on a place where the page still is, and that it does not answer, fails here.
      const before = (await told()).length;
      for (let presses = 1; ; presses += 1) {
        const inside = { x: (Math.max(at.slot.left, at.seen.left) + Math.min(at.slot.right, at.seen.right)) / 2, y: Math.max(at.slot.top, at.seen.top) + 8 };
        // A pixel beside the last, for `onScreen`.
        const press = { x: Math.round(inside.x * level) + presses % 2, y: Math.round(inside.y * level) };
        await mark({ press: presses });
        try {
          await deck.onScreen({ press });
          const came = await waitFor("the press to reach the page", async () => {
            if ((await deck.session.find(`${PANE} .agent-page-question-text`)) !== null) return "question";
            const { slot, seen } = await layout();
            return !onPage(press, slot, seen, level) && presses < 5 && "moved";
          });
          if (came === "question") break;
        } catch (error) {
          throw new Error(`${(error as Error).message}, at ${level}: press ${presses}, at ${JSON.stringify(press)}, brought no question. The app was told, with the presses among it, ${JSON.stringify(await told())}; the layout is ${JSON.stringify(await layout())}, was ${JSON.stringify(at)}, and ${deck.webProcesses()} page processes run`);
        }
        const was = at.slot;
        at = await settled();
        console.log(`agent_page_005: at ${level} the page's place moved from ${JSON.stringify(was)} to ${JSON.stringify(at.slot)} as it was pressed: ${JSON.stringify((await told()).slice(before))}`);
      }
      const { left, top, width, height } = JSON.parse(await questionText(deck)) as { left: number; top: number; width: number; height: number };
      const native = { left: left - window.x, top: top - window.y, right: left - window.x + width, bottom: top - window.y + height };
      const place = Object.fromEntries(Object.entries(at.seen).map(([side, edge]) => [side, edge * level])) as unknown as Box;
      seen.push(`${level}: native ${JSON.stringify(native)}, to be seen ${JSON.stringify(place)}, slot ${JSON.stringify(at.slot)}`);
      // Answered at 100%, a text stays in the dock as its receipt.
      if (level === 1) await answerQuestion(deck, "Send");
      else await cancel();
      const over = 2;
      if (native.left < place.left - over || native.top < place.top - over || native.right > place.right + over || native.bottom > place.bottom + over) wrong.push(`the native page leaves the Brief: ${seen.at(-1)}`);
      if (width < 90 * level || height < 90 * level) wrong.push(`what is shown is of no use: ${seen.at(-1)}`);
    }
    console.log(seen.join("\n"));
    assert.deepEqual(wrong, []);
    assert.ok(seen[0].startsWith("1: native") && seen.at(-1)!.startsWith("1: native"), "the page is shown at 100%, also after the zoom");
  });
});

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
