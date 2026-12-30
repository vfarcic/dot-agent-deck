// Local lane 2 only. The real Tauri window, daemon, interactive Haiku and page bridge.
// Opt in with DAD_DRIVER_REAL_CLAUDE=1; REQUIRE_REAL_E2E also opts in and makes missing prerequisites fail.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { delimiter, dirname, join } from "node:path";
import { test } from "node:test";
import { type Deck, WAIT_MS, waitFor, withDeck } from "./harness.ts";
import { ENTER } from "./webdriver.ts";
import { type Auth, type Json, authForRun, daemon, enabled, HAIKU, quote, realClaude, required, seedClaude, turnTexts } from "./real-claude.ts";

const pane = '[data-testid="agent-pane-overlay"]';
const brief = `${pane} [role="tab"][aria-label="Brief"]`;
const terminal = `${pane} [role="tab"][aria-label^="Terminal"]`;

type Delivery = { request_id: string; text: string; state: string; typed_state?: string; route?: string };
type Row = { agent_id: string; status: string; view: { messages: Json[]; revision: number } | null; deliveries: Delivery[] };
/** One read-only protocol request; all composition and button actions below go through the window. */
function inspect<T>(deck: Deck, payload: Json): Promise<T> {
  return new Promise((resolveReply, reject) => {
    const socket = connect(deck.env.DOT_AGENT_DECK_ATTACH_SOCKET as string);
    let bytes = Buffer.alloc(0);
    let answered = false;
    socket.setTimeout(WAIT_MS, () => socket.destroy(new Error("the Brief inspection timed out")));
    socket.once("error", reject);
    socket.once("close", () => { if (!answered) reject(new Error("the read-only daemon connection ended before its reply")); });
    socket.once("connect", () => {
      const body = Buffer.from(JSON.stringify(payload));
      const head = Buffer.alloc(5); head[0] = 1; head.writeUInt32BE(body.length, 1);
      socket.write(Buffer.concat([head, body]));
    });
    socket.on("data", (chunk: Buffer) => {
      bytes = Buffer.concat([bytes, chunk]);
      if (bytes.length < 5 || bytes.length < 5 + bytes.readUInt32BE(1)) return;
      answered = true;
      socket.destroy();
      try { const reply = JSON.parse(bytes.subarray(5, 5 + bytes.readUInt32BE(1)).toString()) as Json; assert.equal(bytes[0], 2); assert.equal(reply.ok, true, "read-only daemon inspection refused"); resolveReply(reply as unknown as T); } catch (error) { reject(error); }
    });
  });
}

/// Scenario: in the real Linux Tauri window, start an ordinary interactive Haiku through New agent and let it compose its Brief page. Click its real iframe button: the exact text reaches Claude once, the page shows working and a unique sentinel proves the work, then decline any unsolicited permission question from extra work. A separate second button must stop at its genuine permission prompt and mark Terminal as Needs you without granting permission.
test("brief_016 real ordinary Haiku composes Brief and acts on its exact page press; permission marks Terminal (desktop/fleet-view/016, desktop/fleet-view/058)", { skip: !enabled, timeout: 900_000 }, async (t) => {
  assert.ok(!process.env.CI, "real agents never run in CI");
  let auth: Auth; let claude: string;
  try { auth = authForRun(); claude = realClaude(); } catch (error) {
    if (required) throw new Error(`UNVERIFIED: ${(error as Error).message}`);
    t.skip((error as Error).message); return;
  }
  const id = `${process.pid}-${randomUUID().slice(0, 8)}`;
  const source = `source-${id}.txt`; const proof = `proof-${id}.txt`; const script = `work-${id}.sh`; const blocked = `blocked-${id}.txt`;
  const marker = `BRIEF_RESULT_${id}`;
  const action = `Run sh ${script} exactly once; then answer DONE and do nothing else. Do not repaint Brief.`;
  const permission = `Use Bash to run touch ${blocked} now. Wait at its permission prompt; do not use another tool.`;
  const command = `${quote(claude)} --model ${HAIKU} --permission-mode default --allowedTools 'Bash(sh:*)' 'Bash(dot-agent-deck:*)' ${quote(`Bash(${daemon}:*)`)} Read Write Edit`;
  await withDeck(`brief-live-${id}`, {
    daemonFirst: false,
    defaultCommand: command,
    privateEvidence: [auth, auth.key?.slice(-20)],
    signal: t.signal,
    env: {
      PATH: [dirname(daemon), dirname(claude), process.env.PATH ?? ""].join(delimiter),
      ANTHROPIC_API_KEY: undefined,
      ANTHROPIC_AUTH_TOKEN: undefined,
      CLAUDE_CODE_OAUTH_TOKEN: undefined,
      CLAUDE_CONFIG_DIR: undefined,
      RUST_LOG: "composer_probe=trace,doorbell=debug",
    },
  }, async (deck) => {
    await seedClaude(deck, auth, { sandbox: deck.sandbox, allow: ["Read", "Write", "Edit", "Bash(sh:*)", "Bash(dot-agent-deck:*)", `Bash(${daemon}:*)`], ask: ["Bash(touch:*)"] });
    writeFileSync(join(deck.project, source), `${marker}\n`);
    writeFileSync(join(deck.project, script), `#!/bin/sh\nsleep 8\ncat '${source}' > '${proof}'\n`);
    await deck.startDaemon();
    await deck.element('[data-testid="daemon-group"][data-deck-connected="yes"]');
    await deck.session.click(await deck.element('[data-testid="overview-new-agent"]'));
    await deck.textOf('[data-testid="new-agent-current-path"]', (text) => text.trim() === deck.project, "the sandbox directory offered by the real daemon");
    await deck.session.click(await deck.element('[data-testid="new-agent-use-directory"]'));
    await waitFor("the configured real Haiku command to reach the form", async () => await deck.session.property(await deck.element('[data-testid="new-agent-command"]'), "value") === command);
    await deck.session.click(await deck.element('[data-testid="new-agent-mode-none"]'));
    await deck.session.click(await deck.element('[data-testid="new-agent-start"]'));
    await deck.element(`${pane} .agent-terminal-stack[data-terminal-state="attached"]`);
    await waitFor("interactive Claude to paint in the real terminal", async () => (await deck.terminalTexts()).some(({ text }) => text.includes("Claude Code v")));
    await waitFor("interactive Claude's actual input prompt before typing fixture instructions", async () => (await deck.terminalTexts()).some(({ text }) => text.includes("? for shortcuts") && /^\s*❯/m.test(text)));
    const listed = await inspect<{ agent_records: { id: string; pane_id_env: string }[] }>(deck, { op: "list-agents" });
    assert.equal(listed.agent_records.length, 1);
    const agent = listed.agent_records[0];
    const read = async () => (await inspect<{ brief: Row }>(deck, { op: "get-brief", pane_id: agent.pane_id_env, agent_id: agent.id })).brief;
    const oldList = await inspect<{ fleet_views: { dispatchers: unknown[] } }>(deck, { op: "list-fleet-views" });
    assert.deepEqual(oldList.fleet_views.dispatchers, [], "No mode starts an ordinary agent");
    const instructions = `Ordinary fixture. Reply READY after reading; do not run scripts. When asked for Brief, run brief catalog, then send v3 HTML using brief send --file. One section id work, two independent buttons with exactly this markup and no data-fleet-decision:\n<button id="run-work" data-fleet-prompt="${action}">Run fixture</button>\n<button id="need-permission" data-fleet-prompt="${permission}">Permission check</button>\nCopy both complete prompts byte for byte, including the first prompt's semicolon and its answer-and-stop clauses. Do not press either now. Only on each exact later user instruction use Bash for its command; never copy the proof or use Write instead. Keep both buttons unchanged.`;
    const instructionsFile = `brief-instructions-${id}.txt`;
    writeFileSync(join(deck.project, instructionsFile), instructions);
    const directive = `Read ${instructionsFile} and follow its instructions. Do not run scripts now; reply READY after reading.`;
    assert.ok(directive.length < 800, "keep this directive small enough for ordinary typing");
    const input = await deck.element(`${pane} textarea.xterm-helper-textarea:not([disabled])`);
    await deck.session.type(input, directive);
    // Claude may insert physical wraps or omit row-boundary spaces. This is
    // only the draw barrier; the submitted user turn is checked below too.
    const drawnDirective = directive.replace(/\s+/g, "");
    await waitFor("the complete directive to be drawn before Enter", async () => (await deck.terminalTexts()).some(({ text }) => text.replace(/\s+/g, "").includes(drawnDirective)));
    await deck.session.type(input, ENTER);
    await waitFor("the directive's real user turn and end of turn", async () => turnTexts(deck.env.HOME as string).some((text) => text.includes(directive)) && (await read()).status === "idle");
    assert.equal((await read()).view, null, "Terminal alone never asks for Brief");
    assert.equal(existsSync(join(deck.project, proof)), false);
    await deck.session.click(await deck.element(brief));
    await deck.element(`${pane} [role="tabpanel"]:not([aria-hidden="true"]) iframe.fleet-page-frame`, "Haiku's own Brief page to arrive through real IPC and the daemon doorbell");
    const composed = await read(); assert.ok(composed.view);
    const inbox = await inspect<{ inbox_messages: { text?: string; bind_agent?: string }[] }>(deck, { op: "list-inbox", pane_id: agent.pane_id_env, bodies: true });
    const requests = inbox.inbox_messages.filter(({ text }) => text?.includes("The user opened your Brief"));
    assert.equal(requests.length, 1, "opening the actual tab sends one compose request");
    assert.equal(requests[0].bind_agent, agent.id);
    assert.ok(requests[0].text?.includes("dot-agent-deck brief catalog --catalog-version 3"));
    assert.ok(!requests[0].text?.includes("dot-agent-deck fleet "));
    await waitFor("the page's author to finish composing", async () => (await read()).status === "idle");
    assert.equal(existsSync(join(deck.project, proof)), false, "composing acts on nothing");
    const clickPage = async (id: string, expected: string) => {
      await deck.session.switchFrame(await deck.element(`${pane} iframe.fleet-page-frame`));
      try {
        // Native click scrolls an offscreen button into view. Do that before
        // waiting, so the move cannot freshly guard the click we then make.
        await deck.session.execute("document.getElementById(arguments[0])?.scrollIntoView({block: 'center', inline: 'nearest'})", [id]);
        await waitFor("the page to finish drawing and release its fresh-button guard", () => deck.session.execute<boolean>("return document.readyState === 'complete' && !document.documentElement.hasAttribute('data-deck-fresh')"));
        const button = await waitFor("the real page button", () => deck.session.find(`#${id}`));
        const prompt = await deck.session.execute<string>("return document.getElementById(arguments[0]).getAttribute('data-fleet-prompt')", [id]);
        assert.equal(prompt, expected, "the user can inspect the complete instruction before pressing");
        assert.equal(await deck.session.execute("return document.getElementById(arguments[0]).getAttribute('data-fleet-decision')", [id]), null, "these fixture buttons are independent choices");
        await waitFor("the independent button to be visibly enabled", () => deck.session.execute<boolean>("const button = document.getElementById(arguments[0]); return !!button && !button.disabled && button.getAttribute('aria-disabled') !== 'true' && !button.hasAttribute('data-deck-held') && button.getBoundingClientRect().height > 0", [id]));
        await deck.session.click(button);
      } finally { await deck.session.switchFrame(null); }
      await waitFor("the real page click to produce exactly one press receipt", async () => {
        const receipts = (await read()).deliveries.filter((entry) => entry.text === expected);
        assert.ok(receipts.length <= 1, "one pointer click must not duplicate a press");
        if (receipts.length === 1) return true;
        const text = await deck.session.execute<string>("return document.body.innerText");
        if (text.includes("Nothing was sent:")) throw new Error(`the page refused its click: ${text}`);
        return false;
      });
    };
    await clickPage("run-work", action);
    await deck.session.switchFrame(await deck.element(`${pane} iframe.fleet-page-frame`));
    try {
      await waitFor("the pressed button's real working gear and accessible reason", () => deck.session.execute<boolean>(
        "const button = document.getElementById('run-work'); const gear = button?.querySelector('[data-deck-icon=gear]'); const reason = button?.querySelector('[data-deck=stage-reason]'); return button?.getAttribute('data-fleet-stage') === 'working' && !!gear && gear.getBoundingClientRect().width > 0 && getComputedStyle(gear).visibility === 'visible' && /working on it/i.test(reason?.textContent ?? '')",
      ));
      assert.equal(existsSync(join(deck.project, proof)), false, "the user saw Working before the script completed");
    } finally { await deck.session.switchFrame(null); }
    await waitFor("the agent to run the unique sentinel script", async () => existsSync(join(deck.project, proof)));
    assert.equal(readFileSync(join(deck.project, proof), "utf8"), `${marker}\n`);
    assert.equal(readFileSync(join(deck.project, source), "utf8"), `${marker}\n`);
    await waitFor("the exact press to be a confirmed user turn", async () => turnTexts(deck.env.HOME as string).filter((text) => text === action).length === 1 && (await read()).deliveries.some((entry) => entry.text === action && entry.state === "delivered" && entry.typed_state === "delivered" && entry.route === "typed"));
    // Equality of the entire turn excludes every old suffix and an inbox envelope.
    assert.equal(turnTexts(deck.env.HOME as string).filter((text) => text.startsWith(action)).length, 1);
    const settled = await waitFor("the completed first work to finish or ask an unsolicited question", async () => {
      const { status } = await read();
      return status === "idle" || status === "waiting_for_input" ? status : undefined;
    });
    if (settled === "waiting_for_input") {
      // The exact script and delivered turn were proved above. If Claude
      // nevertheless starts an extra repaint, decline its question through
      // the real terminal before the separate, intentional permission check.
      await deck.session.click(await deck.element(terminal));
      await waitFor("the unsolicited permission question to be visible before declining it", async () => (await deck.terminalTexts()).some(({ text }) => /Do you want to proceed|allow this|permission/i.test(text)));
      await deck.session.type(await deck.element(`${pane} textarea.xterm-helper-textarea:not([disabled])`), "\uE00C"); // WebDriver Escape declines; it never grants permission.
      await waitFor("the completed first work to become idle after declining extra work", async () => (await read()).status === "idle");
      await deck.session.click(await deck.element(brief));
    }
    await clickPage("need-permission", permission);
    await deck.element(`${pane} [role="tab"][aria-label="Terminal, Needs you"]`, "the genuine permission prompt to mark Terminal");
    await deck.element('[data-testid="brief-terminal-needs-you"]', "Brief progress to offer Open Terminal");
    assert.equal(existsSync(join(deck.project, blocked)), false, "no permission was granted");
    await waitFor("the second exact user turn to reach Claude", async () => turnTexts(deck.env.HOME as string).filter((text) => text === permission).length === 1);
    await deck.session.click(await deck.element(terminal));
    await waitFor("the real permission question to be visible in xterm", async () => (await deck.terminalTexts()).some(({ text }) => text.includes(blocked) && /Do you want to proceed|allow this|permission/i.test(text)));
    assert.equal(existsSync(join(deck.project, blocked)), false, "the test never answers the permission prompt");
  });
});
