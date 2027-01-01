// Local lane 2 only. The real Tauri window, daemon, interactive Haiku and page bridge.
// Opt in with DAD_DRIVER_REAL_CLAUDE=1; REQUIRE_REAL_E2E also opts in and makes missing prerequisites fail.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { accessSync, constants, existsSync, mkdirSync, openSync, readFileSync, readdirSync, readSync, closeSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { connect } from "node:net";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { test } from "node:test";
import { steady } from "./brief-page.ts";
import { type Deck, WAIT_MS, waitFor, withDeck } from "./harness.ts";
import { ENTER } from "./webdriver.ts";
import { claudeScratchLogin, CredentialEvidence } from "./credential-evidence.ts";
import { answerQuestion, newAgent, questionText } from "./brief-page.ts";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const daemon = process.env.DAD_DRIVER_DAEMON ?? join(root, "target/debug/dot-agent-deck");
const required = process.env.DOT_AGENT_DECK_REQUIRE_REAL_E2E === "1";
const enabled = required || process.env.DAD_DRIVER_REAL_CLAUDE === "1";
const run = promisify(execFile);
const pane = '[data-testid="agent-pane-overlay"]';
const brief = `${pane} [role="tab"][aria-label="Brief"]`;
const terminal = `${pane} [role="tab"][aria-label^="Terminal"]`;
const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;

type Json = Record<string, unknown>;
type Delivery = { request_id: string; text: string; state: string; typed_state?: string; route?: string };
type Row = { agent_id: string; status: string; view: { messages: Json[]; revision: number } | null; deliveries: Delivery[] };
type Auth = { key?: string; credentials?: Json; account?: Json };

type Accessible = { role: string; name: string; text?: string; showing: boolean; attributes: Record<string, string>; rect?: { x: number; y: number; width: number; height: number }; children: Accessible[] };
async function nativeTree(deck: Deck): Promise<Accessible[]> {
  const { stdout } = await run("/usr/bin/python3", [join(root, "tests/fixtures/fleet_view/native_page_accessibility.py"), deck.env.HOME as string], { env: deck.env, timeout: 15_000, maxBuffer: 2 * 1024 * 1024 });
  const tree = JSON.parse(stdout) as Accessible[];
  writeFileSync(join(deck.project, "native-accessibility.json"), JSON.stringify(tree, null, 2));
  const flatten = (nodes: Accessible[]): Accessible[] => nodes.flatMap(node => [node, ...flatten(node.children)]);
  return flatten(tree);
}

/** Read the daemon's styled terminal snapshot without attaching or sending input. */
async function terminalSnapshot(deck: Deck, id: string): Promise<string> {
  return new Promise((resolveReply, reject) => {
    const socket = connect(deck.env.DOT_AGENT_DECK_ATTACH_SOCKET as string);
    let bytes = Buffer.alloc(0); const screen: Buffer[] = [];
    let ended = false;
    socket.setTimeout(10_000, () => socket.destroy(new Error("terminal snapshot timed out")));
    socket.on("error", reject);
    socket.on("close", () => { if (!ended) reject(new Error("terminal snapshot closed before its end frame")); });
    socket.on("connect", () => {
      const body = Buffer.from(JSON.stringify({ op: "snapshot", id }));
      const head = Buffer.alloc(5); head[0] = 1; head.writeUInt32BE(body.length, 1);
      socket.write(Buffer.concat([head, body]));
    });
    socket.on("data", (chunk: Buffer) => {
      bytes = Buffer.concat([bytes, chunk]);
      while (bytes.length >= 5 && bytes.length >= 5 + bytes.readUInt32BE(1)) {
        const kind = bytes[0], size = bytes.readUInt32BE(1), body = bytes.subarray(5, 5 + size);
        bytes = bytes.subarray(5 + size);
        if (kind === 0x10) screen.push(body);
        if (kind === 0x12) { ended = true; socket.destroy(); resolveReply(Buffer.concat(screen).toString()); }
        if (kind === 2 && JSON.parse(body.toString()).ok !== true) socket.destroy(new Error("terminal snapshot refused"));
      }
    });
  });
}

function jsonFile(path: string): Json | undefined {
  try { const value: unknown = JSON.parse(readFileSync(path, "utf8")); return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Json : undefined; } catch { return undefined; }
}

/** Use a live file login first, just as the Rust harness does; never copy a refresh token. */
function authForRun(): Auth {
  const credentials = jsonFile(join(homedir(), ".claude/.credentials.json"));
  const oauth = credentials?.claudeAiOauth as Json | undefined;
  if (oauth && typeof oauth.accessToken === "string" && oauth.accessToken.length > 0 && typeof oauth.expiresAt === "number" && oauth.expiresAt > Date.now() + 20 * 60_000) {
    return { credentials: { claudeAiOauth: claudeScratchLogin(oauth) }, account: jsonFile(join(homedir(), ".claude.json"))?.oauthAccount as Json | undefined };
  }
  const key = process.env.ANTHROPIC_API_KEY?.trim();
  if (key && key.length > 20) {
    const responses = jsonFile(join(homedir(), ".claude.json"))?.customApiKeyResponses as Json | undefined;
    if (!required && Array.isArray(responses?.rejected) && responses.rejected.includes(key.slice(-20))) throw new Error("the host declined this API key; REQUIRE_REAL_E2E=1 is needed to override that choice for this run");
    return { key };
  }
  throw new Error("Brief driver needs a Claude OAuth file valid for at least 20 minutes, or ANTHROPIC_API_KEY; refresh the login first (no Keychain importer in this Linux-only driver)");
}

function realClaude(): string {
  const dirs = [...(process.env.DAD_AGENT_BIN ? [process.env.DAD_AGENT_BIN] : []), ...(process.env.PATH ?? "").split(delimiter)];
  for (const dir of dirs) {
    const candidate = resolve(dir, "claude");
    try {
      accessSync(candidate, constants.X_OK);
      // Read only a script-sized prefix, rather than loading a native Claude binary into memory.
      const fd = openSync(candidate, "r");
      let head: string;
      try { const buffer = Buffer.alloc(16_384); head = buffer.subarray(0, readSync(fd, buffer, 0, buffer.length, 0)).toString(); } finally { closeSync(fd); }
      if (head.startsWith("#!") && head.includes(" __telemetry-shim ")) continue;
      return candidate;
    } catch { /* Try the next real installation. */ }
  }
  throw new Error("no real Claude executable; set DAD_AGENT_BIN to its directory");
}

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

function turnTexts(home: string): string[] {
  const texts: string[] = [];
  const visit = (dir: string) => {
    if (!existsSync(dir)) return;
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) { visit(path); continue; }
      if (!entry.name.endsWith(".jsonl")) continue;
      for (const line of readFileSync(path, "utf8").split("\n")) {
        let value: Json; try { value = JSON.parse(line) as Json; } catch { continue; }
        const message = value.message as Json | undefined;
        if (value.type !== "user" || message?.role !== "user") continue;
        const content = message.content;
        if (typeof content === "string") texts.push(content);
        else if (Array.isArray(content)) for (const item of content as Json[]) if (item.type === "text" && typeof item.text === "string") texts.push(item.text);
      }
    }
  };
  visit(join(home, ".claude/projects"));
  return texts.map((text) => {
    const wrapper = /^\s{0,16}<pasted_content id="[^"\n]{1,16}">\n?([\s\S]*?)\n?<\/pasted_content>\s*$/.exec(text);
    return (wrapper?.[1] ?? text).trimEnd();
  });
}

async function seed(deck: Deck, auth: Auth, extraTools: string[] = []): Promise<void> {
  const home = deck.env.HOME as string;
  const folder = join(home, ".claude"); mkdirSync(folder, { recursive: true, mode: 0o700 });
  deck.env.CLAUDE_CONFIG_DIR = undefined;
  deck.env.ANTHROPIC_API_KEY = auth.key;
  deck.env.ANTHROPIC_AUTH_TOKEN = undefined;
  deck.env.CLAUDE_CODE_OAUTH_TOKEN = undefined;
  deck.env.DOT_AGENT_DECK_TEST_CONFIG_WRITE = "1";
  deck.env.DOT_AGENT_DECK_TEST_CONFIG_ROOT = deck.sandbox;
  const permissions = { defaultMode: "default", allow: ["Read", "Write", "Edit", "Bash(sh:*)", "Bash(dot-agent-deck:*)", `Bash(${daemon}:*)`, ...extraTools], ask: ["Bash(touch:*)"] };
  writeFileSync(join(folder, "settings.json"), JSON.stringify({ permissions }), { mode: 0o600 });
  const config: Json = { hasCompletedOnboarding: true, theme: "dark", projects: { [deck.project]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true, projectOnboardingSeenCount: 1 } } };
  if (auth.account) config.oauthAccount = auth.account;
  if (auth.key) config.customApiKeyResponses = { approved: [auth.key.slice(-20)], rejected: [] };
  writeFileSync(join(home, ".claude.json"), JSON.stringify(config), { mode: 0o600 });
  if (auth.credentials) writeFileSync(join(folder, ".credentials.json"), JSON.stringify(auth.credentials), { mode: 0o600 });
  await run(daemon, ["hooks", "install", "--agent", "claude-code"], { env: deck.env, cwd: deck.project, timeout: WAIT_MS });
}

/// Scenario: a real interactive Haiku starts through New agent and reads the requested catalog to compose a ScriptPage with a percentage form and Mermaid, without supplied HTML. Accessibility must expose the drawn diagram and form; the user points at the field, types with display keys and confirms its exact text once outside the page, then the agent writes a unique proof file and the receipt stays visible.
test("brief_017 Haiku composes its own form and Mermaid and acts on the confirmed answer (desktop/fleet-view/016, desktop/agent-page/028)", { skip: !enabled, timeout: 900_000 }, async (t) => {
  assert.ok(!process.env.CI, "real agents never run in CI");
  let auth: Auth; let claude: string;
  try { auth = authForRun(); claude = realClaude(); } catch (error) {
    if (required) throw new Error(`UNVERIFIED: ${(error as Error).message}`);
    t.skip((error as Error).message); return;
  }
  const id = `${process.pid}-${randomUUID().slice(0, 8)}`;
  const proof = `scripted-proof-${id}.txt`; const marker = `SCRIPTED_RESULT_${id}`;
  // Composition includes the catalog's JSON-generation program; permit its
  // shell invocation in this sandbox instead of testing a tool approval here.
  const command = `${quote(claude)} --model claude-haiku-4-5-20251001 --permission-mode default --allowedTools Bash Read Write Edit`;
  await withDeck(`brief-scripted-live-${id}`, {
    daemonFirst: false, sessionBus: true, defaultCommand: command, privateEvidence: [auth, auth.key?.slice(-20)], signal: t.signal,
    env: { PATH: [dirname(daemon), dirname(claude), process.env.PATH ?? ""].join(delimiter), ANTHROPIC_API_KEY: undefined, ANTHROPIC_AUTH_TOKEN: undefined, CLAUDE_CODE_OAUTH_TOKEN: undefined, CLAUDE_CONFIG_DIR: undefined, RUST_LOG: "composer_probe=trace,doorbell=debug" },
  }, async (deck) => {
    await seed(deck, auth, ["Bash"]); await deck.startDaemon(); await newAgent(deck); await deck.setWindowFocus(true);
    await waitFor("interactive Haiku's real empty input prompt", async () => (await deck.terminalTexts()).some(({ text }) => text.includes("Claude Code v") && /^\s*❯[ \t\u00a0]*$/m.test(text)));
    const listed = await inspect<{ agent_records: { id: string; pane_id_env: string }[] }>(deck, { op: "list-agents" });
    assert.equal(listed.agent_records.length, 1); const agent = listed.agent_records[0];
    const read = async () => (await inspect<{ brief: Row }>(deck, { op: "get-brief", pane_id: agent.pane_id_env, agent_id: agent.id })).brief;
    const privateEvidence = new CredentialEvidence(deck.sandbox, deck.env.HOME as string, [auth, auth.key?.slice(-20)]);
    const evidence: Json = { id, samples: [] };
    const evidenceDirectory = process.env.DAD_DRIVER_RESULTS ?? join(root, "desktop/driver-results");
    mkdirSync(evidenceDirectory, { recursive: true });
    const save = () => writeFileSync(join(evidenceDirectory, `brief-scripted-live-${id}-evidence.json`), privateEvidence.redact(JSON.stringify(evidence, null, 2)));
    const sample = async (label: string, row?: Row) => {
      (evidence.samples as Json[]).push({ label, at: new Date().toISOString(), brief: row ?? await read(), terminals: await deck.terminalTexts(), ansi: await terminalSnapshot(deck, agent.id) });
      const transcripts = (folder: string): string[] => existsSync(folder) ? readdirSync(folder, { withFileTypes: true }).flatMap(entry => entry.isDirectory() ? transcripts(join(folder, entry.name)) : entry.name.endsWith(".jsonl") ? [readFileSync(join(folder, entry.name), "utf8")] : []) : [];
      evidence.transcripts = transcripts(join(deck.env.HOME as string, ".claude/projects"));
      save();
    };
    const instructions = `Reply READY after reading. Do not write the proof yet. When asked for Brief, read the exact catalog version that request names, and use its guidance to compose your own ScriptPage: a form asking for a rollout percentage and a Mermaid diagram with two nodes, Canary leading to Production. Use the bundled Mermaid library and wait for its SVG to be drawn. Do not use network assets. The first focusable element must be a percentage input initially 10, followed by a submit button labelled Propose. The form proposes exactly Roll out to N% with N taken from what the user typed, and the decision name rollout. Keep that HTML in a file you send with brief send --file. After a later user answer exactly Roll out to 25%, use Write to create ${proof} containing exactly ${marker} and reply DONE; do not repaint Brief. Any other text does not authorize that file. Compose and act only when requested.`;
    const file = `scripted-instructions-${id}.txt`; writeFileSync(join(deck.project, file), instructions);
    const input = await deck.element(`${pane} textarea.xterm-helper-textarea:not([disabled])`);
    const directive = `Read ${file}, follow it, and reply READY without composing or acting yet.`;
    await deck.session.type(input, directive);
    await waitFor("the complete setup directive before Enter", async () => (await deck.terminalTexts()).some(({ text }) => text.replace(/\s+/g, "").includes(directive.replace(/\s+/g, ""))));
    await deck.session.type(input, ENTER);
    await waitFor("Haiku's setup turn to finish with READY", async () => turnTexts(deck.env.HOME as string).includes(directive) && (await deck.terminalTexts()).some(({ text }) => /●\s*READY/.test(text)) && (await read()).status === "idle");
    assert.equal(existsSync(join(deck.project, proof)), false);
    await deck.session.click(await deck.element(brief));
    const composed = await waitFor("Haiku's ScriptPage to arrive", async () => { const row = await read(); return row.view?.messages.some(message => ((message.updateComponents as Json | undefined)?.components as Json[] | undefined)?.some(component => component.component === "ScriptPage")) ? row : false; });
    // Keep what it composed as ordinary, sanitized harness evidence on failure.
    writeFileSync(join(deck.project, "composed-script-page.json"), JSON.stringify(composed.view?.messages, null, 2));
    evidence.composed = composed.view; save();
    await deck.element(`${pane} .agent-page`);
    const drawn = await waitFor("the native form and drawn Mermaid diagram", async () => {
      const tree = await nativeTree(deck);
      const errors = tree.filter(node => /(?:syntax|parse) error|no diagram|mermaid.*error|error.*mermaid/i.test([node.name, node.text].join(" ")));
      if (errors.length > 0) return { errors };
      evidence.native = tree.filter(node => node.attributes.tag === "svg" || node.name === "Propose" || node.text === "10"); save();
      const diagram = tree.find(node => node.attributes.tag === "svg" && node.showing && node.rect && node.rect.width > 0 && node.rect.height > 0);
      const diagramText = JSON.stringify(diagram?.children ?? []);
      return diagram !== undefined && /flowchart/i.test(diagram.attributes.roledescription ?? "") && /Canary/.test(diagramText) && /Production/.test(diagramText) && tree.some(node => node.role === "button" && node.name === "Propose" && node.showing && node.rect && node.rect.width > 0 && node.rect.height > 0) ? { errors } : false;
    });
    assert.deepEqual(drawn.errors, [], "Mermaid drawing errors must fail the page");
    await waitFor("the page's author to finish composing", async () => (await read()).status === "idle");
    assert.equal(existsSync(join(deck.project, proof)), false, "composing acts on nothing");
    const window = await deck.session.windowRect();
    const field = await steady("the page's percentage field", async () => (await nativeTree(deck)).find(node => ["entry", "spin button", "text"].includes(node.role) && node.text === "10" && node.rect && node.rect.width > 0)?.rect);
    assert.ok(field, "the page exposes its percentage field at its initial value");
    await deck.onScreen({ press: { x: Math.round(field.x + field.width / 2 - window.x), y: Math.round(field.y + field.height / 2 - window.y) } });
    await deck.onScreen({ keys: "ctrl+a" }); await deck.onScreen({ keys: "2" }); await deck.onScreen({ keys: "5" }); await deck.onScreen({ keys: "Tab" }); await deck.onScreen({ keys: "Return" });
    assert.equal(await questionText(deck), "Roll out to 25%", "the form uses what the user typed");
    assert.equal(existsSync(join(deck.project, proof)), false, "the form cannot send before the deck's question");
    await sample("before Send");
    await answerQuestion(deck, "Send");
    let lastReading = "";
    await waitFor("Haiku to act on the confirmed form answer", async () => {
      const row = await read(), reading = JSON.stringify([row.status, row.deliveries]);
      if (reading !== lastReading) { lastReading = reading; await sample("answer delivery changed", row); }
      try { return readFileSync(join(deck.project, proof), "utf8").trimEnd() === marker; } catch { return false; }
    });
    await sample("proof written");
    const texts = turnTexts(deck.env.HOME as string).filter(text => text === "Roll out to 25%");
    assert.equal(texts.length, 1, "one exact answer reaches the interactive agent");
    await waitFor("the form's receipt to remain visible under the page", () => deck.session.execute<boolean>("const d=document.querySelector('.fleet-dock'); return !!d && d.getBoundingClientRect().height>0 && d.innerText.includes('Roll out to 25%')"));
  });
});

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
  const command = `${quote(claude)} --model claude-haiku-4-5-20251001 --permission-mode default --allowedTools 'Bash(sh:*)' 'Bash(dot-agent-deck:*)' ${quote(`Bash(${daemon}:*)`)} Read Write Edit`;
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
    // The catalog's generator may combine cd, jq/Python and redirection.
    // The explicit Bash(touch:*) ask in seed still tests genuine permission.
    await seed(deck, auth, ["Bash"]);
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
    await waitFor("interactive Claude's actual empty input prompt before typing fixture instructions", async () => (await deck.terminalTexts()).some(({ text }) => text.includes("Claude Code v") && /^\s*❯[ \t\u00a0]*$/m.test(text)));
    const listed = await inspect<{ agent_records: { id: string; pane_id_env: string }[] }>(deck, { op: "list-agents" });
    assert.equal(listed.agent_records.length, 1);
    const agent = listed.agent_records[0];
    const read = async () => (await inspect<{ brief: Row }>(deck, { op: "get-brief", pane_id: agent.pane_id_env, agent_id: agent.id })).brief;
    const oldList = await inspect<{ fleet_views: { dispatchers: unknown[] } }>(deck, { op: "list-fleet-views" });
    assert.deepEqual(oldList.fleet_views.dispatchers, [], "No mode starts an ordinary agent");
    const instructions = `Ordinary fixture. Reply READY after reading; do not run scripts. When asked for Brief, run the exact brief catalog version the request names, then send a static HtmlPage for that catalog using brief send --file. One section id work, two independent buttons with exactly this markup and no data-fleet-decision:\n<button id="run-work" data-fleet-prompt="${action}">Run fixture</button>\n<button id="need-permission" data-fleet-prompt="${permission}">Permission check</button>\nCopy both complete prompts byte for byte, including the first prompt's semicolon and its answer-and-stop clauses. Do not press either now. Only on each exact later user instruction use Bash for its command; never copy the proof or use Write instead. Keep both buttons unchanged.`;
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
    assert.ok(requests[0].text?.includes("dot-agent-deck brief catalog --catalog-version 4"));
    assert.ok(!requests[0].text?.includes("dot-agent-deck fleet "));
    await waitFor("the page's author to finish composing", async () => (await read()).status === "idle");
    assert.equal(existsSync(join(deck.project, proof)), false, "composing acts on nothing");
    const clickPage = async (id: string, expected: string) => {
      await deck.setWindowFocus(true);
      await deck.session.execute("document.querySelector(arguments[0]).scrollIntoView({block:'nearest'})", [`${pane} iframe.fleet-page-frame`]);
      const frameAt = () => deck.session.execute<{ x: number; y: number }>("const f=document.querySelector(arguments[0]);const r=f.getBoundingClientRect();return {x:r.x+f.clientLeft,y:r.y+f.clientTop}", [`${pane} iframe.fleet-page-frame`]);
      const pointAt = () => deck.session.execute<{ x: number; y: number }>("const b=document.getElementById(arguments[0]);const r=b.getBoundingClientRect();const x=r.x+r.width/2,y=r.y+r.height/2;if(document.elementFromPoint(x,y)?.closest('button')!==b) throw new Error('the intended page button is covered');return {x,y}", [id]);
      await deck.session.switchFrame(await deck.element(`${pane} iframe.fleet-page-frame`));
      try {
        // Scroll before waiting for the page's fresh-button guard.
        await deck.session.execute("document.getElementById(arguments[0])?.scrollIntoView({block: 'center', inline: 'nearest'})", [id]);
        await waitFor("the page to finish drawing and release its fresh-button guard", () => deck.session.execute<boolean>("return document.readyState === 'complete' && !document.documentElement.hasAttribute('data-deck-fresh')"));
        await waitFor("the real page button", () => deck.session.find(`#${id}`));
        const prompt = await deck.session.execute<string>("return document.getElementById(arguments[0]).getAttribute('data-fleet-prompt')", [id]);
        assert.equal(prompt, expected, "the user can inspect the complete instruction before pressing");
        assert.equal(await deck.session.execute("return document.getElementById(arguments[0]).getAttribute('data-fleet-decision')", [id]), null, "these fixture buttons are independent choices");
        await waitFor("the independent button to be visibly enabled", () => deck.session.execute<boolean>("const button = document.getElementById(arguments[0]); return !!button && !button.disabled && button.getAttribute('aria-disabled') !== 'true' && !button.hasAttribute('data-deck-held') && button.getBoundingClientRect().height > 0", [id]));
      } finally { await deck.session.switchFrame(null); }
      const at = await steady("the page's button", async () => {
        const frame = await frameAt();
        await deck.session.switchFrame(await deck.element(`${pane} iframe.fleet-page-frame`));
        try {
          const point = await pointAt();
          return { x: Math.round(frame.x + point.x), y: Math.round(frame.y + point.y) };
        } finally { await deck.session.switchFrame(null); }
      });
      assert.equal(await deck.session.execute<boolean>("return document.elementFromPoint(arguments[0],arguments[1])===document.querySelector(arguments[2])", [at.x, at.y, `${pane} iframe.fleet-page-frame`]), true, "the display press must land on the actual page iframe");
      await deck.onScreen({ press: at });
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
    assert.equal(turnTexts(deck.env.HOME as string).filter((text) => text === action).length, 1, "the second button must not repeat the first instruction");
    await deck.session.click(await deck.element(terminal));
    await waitFor("the real permission question to be visible in xterm", async () => (await deck.terminalTexts()).some(({ text }) => text.includes(blocked) && /Do you want to proceed|allow this|permission/i.test(text)));
    assert.equal(existsSync(join(deck.project, blocked)), false, "the test never answers the permission prompt");
  });
});
