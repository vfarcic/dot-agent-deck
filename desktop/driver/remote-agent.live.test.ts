// Local lane 2 only: a real interactive Haiku in a deck the window reaches over
// `ssh <host> dot-agent-deck daemon proxy-stdio`. Opt in with DAD_DRIVER_REAL_CLAUDE=1;
// DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 also opts in and makes missing prerequisites fail.
import assert from "node:assert/strict";
import { randomInt, randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { delimiter, dirname, join } from "node:path";
import { test } from "node:test";
import { type Deck, FarDeck, waitFor, withDeck } from "./harness.ts";
import { type Auth, authForRun, daemon, enabled, HAIKU, quote, realClaude, required, seedClaude, turnTexts } from "./real-claude.ts";
import { ENTER } from "./webdriver.ts";

const pane = '[data-testid="agent-pane-overlay"]';
const farRow = `[data-deck-connected="yes"] [data-testid^="overview-agent-"]`;

/** The status the open pane shows beside the agent's name. */
const paneStatus = (deck: Deck) => deck.session.execute<string>(
  "return document.querySelector(arguments[0])?.innerText.trim().toLowerCase() ?? ''", [`${pane} .agent-title-line .status-label`],
);

/// Scenario: a Windows deck, reached over `daemon proxy-stdio`, runs a real interactive Claude Haiku. In the real window, click the agent, open its Terminal and type a prompt that asks for the sum of two numbers only a script on that deck prints. The pane shows the agent working, then its own answer with the sum, then idle.
test("remote_windows_002 a real Haiku answers a typed prompt in the terminal of a Windows deck (desktop/remote-windows/002)", { skip: !enabled, timeout: 600_000 }, async (t) => {
  assert.ok(!process.env.CI, "real agents never run in CI");
  let auth: Auth; let claude: string;
  try { auth = authForRun(); claude = realClaude(); } catch (error) {
    if (required) throw new Error(`UNVERIFIED: ${(error as Error).message}`);
    t.skip((error as Error).message); return;
  }
  const id = `${process.pid}-${randomUUID().slice(0, 8)}`;
  const script = `numbers-${id}.sh`;
  const [first, second] = [randomInt(200, 500), randomInt(200, 500)];
  const answer = `TOTAL=${first + second}`;
  const prompt = `Run sh ${script} once. It prints two numbers. Reply with only TOTAL= followed by their sum, without spaces.`;
  const label = "windows-haiku";
  await withDeck(`remote-windows-live-${id}`, {
    daemonFirst: true,
    farDeck: "windows",
    privateEvidence: [auth, auth.key?.slice(-20)],
    signal: t.signal,
    env: {
      PATH: [dirname(daemon), dirname(claude), process.env.PATH ?? ""].join(delimiter),
      // The far daemon is running before the test can seed it, so it gets a key here.
      ANTHROPIC_API_KEY: auth.key,
      ANTHROPIC_AUTH_TOKEN: undefined,
      CLAUDE_CODE_OAUTH_TOKEN: undefined,
      CLAUDE_CONFIG_DIR: undefined,
    },
  }, async (deck) => {
    const far = deck.far as FarDeck;
    await seedClaude(far, auth, { sandbox: deck.sandbox, allow: ["Bash(sh:*)"] });
    writeFileSync(join(far.project, script), `#!/bin/sh\nsleep 8\necho ${first}\necho ${second}\n`);
    await far.startAgent(`${quote(claude)} --model ${HAIKU} --permission-mode default --allowedTools 'Bash(sh:*)'`, far.project, label);

    await waitFor("the Windows deck's agent on the dashboard", () => deck.session.execute<boolean>(
      `const row = document.querySelector(arguments[0]); return !!row && row.innerText.includes(arguments[1]);`, [farRow, label],
    ));
    await deck.session.click(await deck.element(`${farRow} .overview-agent-name`, "the agent's name"));
    await deck.session.click(await deck.element(`${pane} [role="tab"][aria-label^="Terminal"]`, "the agent's Terminal tab"));
    await deck.element(`${pane} .agent-terminal-stack[data-terminal-state="attached"]`);
    const clients = far.sshProcesses().map(({ argv }) => argv);
    assert.ok(clients.some((argv) => argv.some((arg) => arg.includes("daemon proxy-stdio"))), `the terminal comes over proxy-stdio: ${JSON.stringify(clients)}`);
    assert.ok(clients.every((argv) => !argv.includes("-L")), "no socket tunnel is open");

    const screen = async () => (await deck.terminalTexts()).map(({ text }) => text).join("\n");
    await waitFor("interactive Claude's input prompt", async () => {
      const text = await screen();
      return text.includes("Claude Code v") && text.includes("? for shortcuts") && /^\s*❯/m.test(text);
    });
    const input = await deck.element(`${pane} textarea.xterm-helper-textarea:not([disabled])`);
    await deck.session.type(input, prompt);
    // Claude wraps what is typed, so the comparison leaves whitespace out.
    await waitFor("the typed prompt to be drawn before Enter", async () => (await screen()).replace(/\s+/g, "").includes(prompt.replace(/\s+/g, "")));
    assert.ok(!(await screen()).includes(answer), "the answer is not on the screen before it is asked for");
    await deck.session.type(input, ENTER);

    await waitFor("the pane to show the agent working", async () => (await paneStatus(deck)) === "working");
    await waitFor(`the agent's own answer ${answer} in the terminal`, async () => (await screen()).includes(answer));
    await waitFor("the pane to show the agent idle again", async () => (await paneStatus(deck)) === "idle");
    assert.deepEqual(turnTexts(far.env.HOME as string).filter((text) => text.includes(script)), [prompt], "Claude got the typed prompt once, whole");
  });
});
