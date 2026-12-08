// Issue #2379 — local, opt-in real-agent coverage of a card action in the real
// desktop window. Desktop-driver CI leaves it skipped: it reaches a real agent,
// which lane 2 keeps off every CI runner (CLAUDE.md rule 5).
//
// Run after scripts/driver-test.sh builds the app, with DAD_DRIVER_REAL_AGENT=1
// (or DOT_AGENT_DECK_REQUIRE_REAL_E2E=1, which also turns every "cannot run"
// below into a failure instead of a skip).
//
// The Rust lane-2 tests (`agent-report/live/*`) press card actions through the
// `card act` CLI and the batch request; the desktop's own rendering is covered
// by jsdom fixtures (`desktop/agent-cards/*`). This test reads and acts on a
// real agent's card through the window a user clicks in. It
// uses the Table view's row menu, not the Cards view, which PRD #2557 plans to
// remove when Fleet graduates (issue #2608).
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { test } from "node:test";
import { type Deck, WAIT_MS, waitFor, withDeck } from "./harness.ts";

const exec = promisify(execFile);
const required = process.env.DOT_AGENT_DECK_REQUIRE_REAL_E2E === "1";
const enabled = process.env.DAD_DRIVER_REAL_AGENT === "1" || required;

/** The cheap model every lane-2 Claude test runs on. */
const MODEL = "claude-haiku-4-5-20251001";
/** Uniquely named, so no other run or test can have created it. */
const SENTINEL = `AGENT_CARD_DESKTOP_LIVE_7B2E4F_${process.pid}.sentinel`;
const ACTION = "touch-sentinel";
const ACTION_LABEL = "Touch sentinel";
const ACTION_PROMPT = `Use Bash to create an empty file named ${SENTINEL} in the current directory, then stop and wait without doing anything else.`;
/** One agent turn: Haiku starting, reading a prompt and running one Bash command. */
const TURN_MS = Math.max(WAIT_MS, 180_000);

const connected = '[data-testid="daemon-group"][data-deck-connected="yes"]';
const pane = '[data-testid="agent-pane-overlay"]';
const review = '[data-testid="agent-card-confirm"]';

type CardAction = { id: string; label: string; prompt?: string; enabled: boolean };
type CardDelivery = { action_id: string; message_id: string; state: string; text: string };
type CardEntry = {
  key: string;
  primary_action_id: string;
  needs_you: boolean;
  report?: { status?: string; source?: string };
  actions: CardAction[];
  recent_deliveries?: CardDelivery[];
};

/// Scenario: start an interactive Haiku from the real window's New agent dialog, told to publish a waiting card that offers the user catalog's Touch sentinel action, and wait for the card.
/// On the Dashboard's Table view, open the agent row's ⋯ menu, press the card's primary action, read the exact text in its review and press Send.
/// Haiku creates the uniquely named sentinel file, its pane shows it working, and the card records the delivery as delivered.
test("agent_card_action_001 a real agent's card action pressed in the window makes the agent act", { skip: !enabled }, async () => {
  const ready = await claudeOrSkip();
  if (!ready) return;
  const { claude, auth, oauth } = ready;
  const daemonBinary = process.env.DAD_DRIVER_DAEMON ?? resolve(dirname(fileURLToPath(import.meta.url)), "..", "..", "target", "debug", "dot-agent-deck");
  // The agent's first prompt rides on its command line, so no keystroke into
  // its terminal is needed to start it: the only input the test sends through
  // the window is the card action. The binary is named by absolute path: the
  // agent's PATH can reach an installed deck of another version first.
  // Each path is quoted for the shell it reaches: the binary inside the
  // command Haiku runs, then the whole prompt inside the launch command.
  const publish = `Use Bash to run exactly this one command, then stop and wait without doing anything else: ${shellQuote(daemonBinary)} card publish --status waiting --summary Ready --action ${ACTION}`;
  const command = `${shellQuote(claude)} ${shellQuote(publish)} --ax-screen-reader --model ${MODEL} --allowedTools Bash Read Write`;
  let home: string | undefined;
  let secrets: string[] = [];
  let failed = true;
  try {
    await withDeck("agent_card_action_001", { daemonFirst: false, defaultCommand: command, env: { PATH: pathWithoutDeckShims() } }, async (deck) => {
      home = deck.env.HOME as string;
      const sentinel = join(deck.project, SENTINEL);
      // The user's catalog, in the sandbox deck's own config.toml (the harness
      // wrote `default_dir` and `default_command` there).
      const config = join(deck.sandbox, "config.toml");
      writeFileSync(config, `${readFileSync(config, "utf8")}\n[[catalog.actions]]\nname = "${ACTION}"\ndescription = "Offer when the user may want the sentinel file."\nlabel = "${ACTION_LABEL}"\nprompt = ${JSON.stringify(ACTION_PROMPT)}\n`);
      secrets = seedClaudeHome(home, deck.project, oauth);
      console.log(`agent_card_action_001: Claude authenticates with ${auth}`);
      // The daemon, and so the agent with Bash allowed, gets only what it needs:
      // not the developer's other credentials. The window is already open, under
      // the harness's environment, and starts no agent itself.
      for (const name of Object.keys(deck.env)) if (!AGENT_ENV.test(name)) delete deck.env[name];
      if (auth === "api-key") deck.env.ANTHROPIC_API_KEY = process.env.ANTHROPIC_API_KEY;
      // The deck's hooks into the sandbox HOME, as the TUI's startup install
      // would leave it: they carry Haiku's status, and the card action's
      // delivery, to the sandbox daemon.
      await exec(daemonBinary, ["hooks", "refresh"], { env: deck.env, cwd: deck.project, timeout: WAIT_MS });
      await deck.startDaemon();
      await deck.element(connected, "the deck group to report connected");

      await deck.session.click(await deck.element('[data-testid="overview-new-agent"]'));
      await deck.textOf('[data-testid="new-agent-current-path"]', (text) => text.trim() === deck.project, "the sandbox project");
      await deck.session.click(await deck.element('[data-testid="new-agent-use-directory"]'));
      await waitFor("the Command field to carry the Haiku command", async () => await deck.session.property(await deck.element('[data-testid="new-agent-command"]'), "value") === command);
      await deck.session.click(await deck.element('[data-testid="new-agent-start"]'));
      await deck.element(pane, "the started agent's pane");

      const card = await waitFor("Haiku's published card to offer Touch sentinel as its primary action", async () => {
        const entry = (await cards(deck, daemonBinary)).find((candidate) => candidate.actions.some((action) => action.id === ACTION));
        return entry?.report?.status === "waiting" && entry.primary_action_id === ACTION ? entry : undefined;
      }, TURN_MS);
      assert.equal(card.report?.source, "agent", "the report is the agent's own");
      assert.equal(existsSync(sentinel), false, "no sentinel before the user pressed anything");

      // Back to the Dashboard, on the Table view.
      await deck.session.click(await deck.element(`${pane} [aria-label="Back to dashboard"]`));
      await waitFor("the agent pane to close", async () => (await deck.session.find(pane)) === null);
      const table = await deck.session.find('[data-testid="overview-mode-table"]');
      if (table) await deck.session.click(table);

      await deck.session.click(await deck.element('[data-testid="overview-row-menu"]', "the agent row's card menu"));
      await deck.textOf('[data-testid="overview-row-primary"]', (text) => text.trim() === ACTION_LABEL, "the menu's primary action to read Touch sentinel");
      await deck.session.click(await deck.element('[data-testid="overview-row-primary"]'));

      // The review shows exactly what Send sends, and sends nothing by itself.
      await deck.element(review, "the action's review");
      await deck.textOf('[data-testid="agent-card-confirm-prompt"]', (text) => text.trim() === ACTION_PROMPT, "the review to show the action's exact text");
      assert.equal(existsSync(sentinel), false, "the review alone must not make the agent act");
      const before = (await cards(deck, daemonBinary)).find((candidate) => candidate.key === card.key);
      assert.deepEqual(before?.recent_deliveries?.filter((delivery) => delivery.action_id === ACTION) ?? [], [], "opening the review must send nothing");
      await deck.session.click(await deck.element('[data-testid="agent-card-confirm-send"]'));
      const result = await deck.textOf('[data-testid="agent-card-action-result"]', (text) => text.startsWith("Sent"), "the review to say the action was sent");
      const messageId = /message ([^)\s]+)\)/.exec(result)?.[1];
      assert.ok(messageId, `the result names the delivered message: ${result}`);

      await waitFor(`Haiku to create ${SENTINEL}`, async () => existsSync(sentinel), TURN_MS);
      // Exactly one delivery of the action: the one Send made, of the text the review showed.
      const delivered = await waitFor("the card to record the delivery as delivered", async () => {
        const entry = (await cards(deck, daemonBinary)).find((candidate) => candidate.key === card.key);
        const ours = entry?.recent_deliveries?.filter((delivery) => delivery.action_id === ACTION) ?? [];
        return ours.length > 0 && ours.every((delivery) => delivery.state === "delivered") ? ours : undefined;
      });
      assert.deepEqual(delivered.map(({ message_id, text }) => ({ message_id, text })), [{ message_id: messageId, text: ACTION_PROMPT }], "one delivery, the one Send made, of the reviewed text");
      // What the user sees: the agent's pane, opened by the action, shows it at work.
      if (await deck.session.find(review)) await deck.session.click(await deck.element('[data-testid="agent-card-confirm-close"]'));
      await deck.element(pane, "the agent's pane, which the action opened");
      await waitFor("the agent's terminal to show the sentinel", async () => (await deck.terminalTexts()).some(({ text }) => text.includes(SENTINEL)));
    });
    failed = false;
  } finally {
    // The copied login ends with the test, passed or failed: a failed run
    // keeps its sandbox for diagnosis, and that must not keep a usable token.
    if (home) for (const file of [join(home, ".claude", ".credentials.json"), join(home, ".claude.json")]) rmSync(file, { force: true });
    if (failed) redactEvidence(secrets, auth === "api-key");
  }
});

/**
 * What the daemon, and through it the agent, keeps of the harness's
 * environment: the sandbox's own variables, the display, locale and
 * certificate settings. Everything else, a developer's tokens included, is
 * dropped before the daemon starts.
 */
const AGENT_ENV = /^(PATH|HOME|USER|LOGNAME|SHELL|LANG|LANGUAGE|TERM|TMPDIR|TZ|DISPLAY|WAYLAND_DISPLAY|XAUTHORITY|DBUS_SESSION_BUS_ADDRESS|SSL_CERT_FILE|NIX_SSL_CERT_FILE|LC_[A-Z]+|XDG_[A-Z_]+|DOT_AGENT_DECK_[A-Z_]+)$/;

/** `value` as one word for a POSIX shell. */
function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

/**
 * Scrub a failed run's kept evidence (`Deck.preserve`, under the results
 * directory) of every credential value and the API key's 20-character
 * suffix, which Claude's approval prompt shows. With an API key, the
 * screenshot is dropped too: a picture cannot be scrubbed.
 */
function redactEvidence(secrets: string[], apiKey: boolean): void {
  const dir = join(process.env.DAD_DRIVER_RESULTS ?? resolve(dirname(fileURLToPath(import.meta.url)), "..", "driver-results"), "agent-card-action-001");
  if (!existsSync(dir)) return;
  for (const name of readdirSync(dir)) {
    const file = join(dir, name);
    if (name.endsWith(".png")) {
      if (apiKey) rmSync(file, { force: true });
      continue;
    }
    let text = readFileSync(file, "utf8");
    for (const secret of secrets) text = text.replaceAll(secret, "[REDACTED]");
    writeFileSync(file, text);
  }
}

/** The real `claude`'s path, or a skip (a failure under DOT_AGENT_DECK_REQUIRE_REAL_E2E=1) naming why it cannot run. */
async function claudeOrSkip(): Promise<{ claude: string; auth: "oauth" | "api-key"; oauth?: Record<string, unknown> } | undefined> {
  const auth = hostClaudeAuth();
  if ("skip" in auth) return skipOrFail(auth.skip);
  for (const dir of pathWithoutDeckShims().split(delimiter)) {
    const candidate = join(dir, "claude");
    if (!existsSync(candidate)) continue;
    try {
      await exec(candidate, ["--version"], { timeout: WAIT_MS });
      return { claude: candidate, ...auth };
    } catch {
      // Not runnable; keep looking.
    }
  }
  return skipOrFail("Claude Code CLI not found on PATH");
}

function skipOrFail(reason: string): undefined {
  if (required) assert.fail(`UNVERIFIED: agent_card_action_001 cannot run: ${reason}`);
  console.log(`SKIP: agent_card_action_001: ${reason}`);
  return undefined;
}

/**
 * PATH without the directories a running deck puts its launch shims in. Run
 * from a deck pane, the inherited PATH finds the HOST deck's `claude` shim
 * first, and that shim applies the host deck's launch additions.
 */
function pathWithoutDeckShims(): string {
  return (process.env.PATH ?? "").split(delimiter).filter((entry) => entry && !entry.includes(`${join("dot-agent-deck", "telemetry", "bin")}`)).join(delimiter);
}

/** The host's Claude login, as the access token alone, when it lasts the run. */
function hostOauth(): Record<string, unknown> | undefined {
  try {
    const document = JSON.parse(readFileSync(join(homedir(), ".claude", ".credentials.json"), "utf8")) as { claudeAiOauth?: Record<string, unknown> };
    const oauth = document.claudeAiOauth;
    const lasts = typeof oauth?.expiresAt === "number" && oauth.expiresAt > Date.now() + 20 * 60_000;
    if (!oauth || typeof oauth.accessToken !== "string" || oauth.accessToken === "" || !lasts) return undefined;
    // Never the refresh token: a refresh from the test's copy would rotate the
    // host's login out from under it (the Rust harness's issue #1731 rule).
    return Object.fromEntries(Object.entries(oauth).filter(([key]) => !/refresh/i.test(key)));
  } catch {
    return undefined;
  }
}

/** How the sandboxed Claude will authenticate (with the login the preflight accepted), or why it cannot. */
function hostClaudeAuth(): { auth: "oauth"; oauth: Record<string, unknown> } | { auth: "api-key" } | { skip: string } {
  const oauth = hostOauth();
  if (oauth) return { auth: "oauth", oauth };
  const key = process.env.ANTHROPIC_API_KEY;
  if (!key) return { skip: "no Claude login that lasts the run in ~/.claude/.credentials.json (log in with `claude login`) and no ANTHROPIC_API_KEY" };
  // A key this machine's Claude Code records as REJECTED is one the developer
  // declined: approving it in the sandbox would bill against that refusal.
  // DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 is the caller saying this run must reach
  // a real agent, and so overrides it, as the Rust harness's
  // `check_claude_available` does.
  if (hostRejectedKey(key) && !required) {
    return { skip: "this machine's ~/.claude.json records ANTHROPIC_API_KEY as REJECTED and no usable Claude login is available; approve the key once in an interactive `claude`, log in with `claude login`, or set DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 to override the refusal for this run" };
  }
  return { auth: "api-key" };
}

/** Whether the host's `~/.claude.json` lists `key` (by its last 20 characters) as rejected. */
function hostRejectedKey(key: string): boolean {
  try {
    const config = JSON.parse(readFileSync(join(homedir(), ".claude.json"), "utf8")) as { customApiKeyResponses?: { rejected?: unknown } };
    const rejected = config.customApiKeyResponses?.rejected;
    return Array.isArray(rejected) && rejected.includes(key.slice(-20));
  } catch {
    return false;
  }
}

/**
 * Seed the sandbox HOME the way `tests/common`'s `import_claude_credentials`
 * and `seed_claude_project_trust` do for the Rust lane-2 tests: an access-only
 * copy of the login (or none, when an API key authorises the run), onboarding
 * done, the project trusted, and the API-key prompt pre-answered — it defaults
 * to No, and an unattended agent would wait on it for ever.
 */
function seedClaudeHome(home: string, project: string, oauth: Record<string, unknown> | undefined): string[] {
  // The login `hostClaudeAuth` accepted before the deck opened, not a second
  // read of the host, which could cross the 20-minute cutoff during startup.
  // With a login, the key is not used at all.
  const key = oauth ? undefined : process.env.ANTHROPIC_API_KEY;
  mkdirSync(join(home, ".claude"), { recursive: true });
  if (oauth) writeFileSync(join(home, ".claude", ".credentials.json"), JSON.stringify({ claudeAiOauth: oauth }), { mode: 0o600 });
  let config: Record<string, unknown> = {};
  try {
    config = JSON.parse(readFileSync(join(homedir(), ".claude.json"), "utf8")) as Record<string, unknown>;
  } catch {
    // No host config: start from nothing.
  }
  // The host's projects, MCP servers and editor settings are none of the sandbox's business.
  for (const name of ["projects", "mcpServers", "env", "VISUAL", "EDITOR"]) delete config[name];
  config.hasCompletedOnboarding = true;
  config.projects = { [project]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true, projectOnboardingSeenCount: 1 } };
  if (key && key.length > 20) config.customApiKeyResponses = { approved: [key.slice(-20)], rejected: [] };
  writeFileSync(join(home, ".claude.json"), JSON.stringify(config), { mode: 0o600 });
  const secrets = oauth
    ? [oauth.accessToken as string]
    : key ? [key, key.slice(-20)] : [];
  return secrets.filter((value) => value.length >= 16);
}

/** `card list` as the user runs it: the sandbox deck's sockets, no pane identity. */
async function cards(deck: Deck, binary: string): Promise<CardEntry[]> {
  const { stdout } = await exec(binary, ["card", "list"], { env: deck.env, cwd: deck.project, timeout: WAIT_MS });
  return (JSON.parse(stdout) as { entries?: CardEntry[] }).entries ?? [];
}
