// Issue #2663 follow-up (reported 2026-12-07) — Add a deck in the real window
// against a real daemon. The report: pressing Add a deck at the foot of the
// Dashboard showed a dialog that vanished before it could be read, and no
// `add a deck` agent appeared anywhere, neither a row nor a pane.
//
// The jsdom tests beside the component (`desktop/add-deck/00*`) stub the
// runtime, so they cannot see what the daemon does with the agent after it
// accepted the start, nor what the Dashboard shows afterwards. These do: each
// scenario presses the real button and asserts what the user is left looking
// at.
//
// Which agents count as installed is decided by the daemon from the sandbox's
// HOME and PATH (`installed_agents` in `src/new_agent_options.rs`), so each
// scenario builds both: a PATH with every directory that holds a real agent
// binary removed, plus a directory of stand-ins named after the agents it
// wants installed. A stand-in runs a plain shell, because what is under test
// is the deck's start and what the window shows of it, not the agent.

import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { test } from "node:test";
import { type Deck, waitFor, withDeck } from "./harness.ts";
import { ENTER } from "./webdriver.ts";

const connected = '[data-testid="daemon-group"][data-deck-connected="yes"]';
const dialog = '[data-testid="add-deck-dialog"]';
const pane = '[data-testid="agent-pane-overlay"]';

/** The binaries `installed_agents` looks for on PATH, or whose presence a directory under HOME decides. */
const AGENT_BINARIES = ["claude", "opencode", "codex", "pi", "devin", "agy"];

/**
 * A directory of stand-in executables, and a PATH that finds them and no real
 * agent: the inherited PATH minus every directory holding one of
 * `AGENT_BINARIES`, with the stand-ins first.
 */
function standIns(scripts: Record<string, string>): { dir: string; path: string; remove: () => void } {
  const dir = mkdtempSync(join(tmpdir(), "dad-driver-bin-"));
  for (const [name, body] of Object.entries(scripts)) {
    const file = join(dir, name);
    writeFileSync(file, `#!/bin/sh\n${body}\n`);
    chmodSync(file, 0o755);
  }
  const inherited = (process.env.PATH ?? "").split(delimiter).filter((entry) => entry && !AGENT_BINARIES.some((name) => existsSync(join(entry, name))));
  return { dir, path: [dir, ...inherited].join(delimiter), remove: () => rmSync(dir, { recursive: true, force: true }) };
}

/** A stand-in agent: an interactive shell that announces itself, so its pane has something to show. */
const shellAgent = (name: string) => `echo "${name}-stand-in-ready"\nexec bash --noprofile --norc -i`;

/** What the user is looking at after pressing Add a deck, read in one go so a failure can say it. */
type Seen = {
  dialog: string | null;
  pane: boolean;
  terminalFocused: boolean;
  rows: string[];
};

async function seen(deck: Deck): Promise<Seen> {
  return deck.session.execute<Seen>(
    `const d = document.querySelector('${dialog}');
     const p = document.querySelector('${pane}');
     const a = document.activeElement;
     return {
       dialog: d ? d.innerText : null,
       pane: p !== null,
       terminalFocused: !!(p && a && p.contains(a) && a.classList.contains("xterm-helper-textarea")),
       rows: Array.from(document.querySelectorAll('[data-testid^="overview-agent-"]')).map((row) => row.innerText),
     };`,
  );
}

/** Wait until what the user sees satisfies `accept`, failing with what it last showed. */
async function until(deck: Deck, description: string, accept: (view: Seen) => boolean, timeoutMs?: number): Promise<Seen> {
  let last: Seen | undefined;
  try {
    return await waitFor(
      description,
      async () => {
        last = await seen(deck);
        return accept(last) ? last : undefined;
      },
      timeoutMs,
    );
  } catch (error) {
    throw new Error(`${(error as Error).message}; last seen: ${JSON.stringify(last)}`);
  }
}

async function pressAddDeck(deck: Deck): Promise<void> {
  await deck.element(connected, "the deck group to report connected");
  await deck.session.click(await deck.element('[data-testid="overview-add-deck"]', "the Dashboard's Add a deck button"));
  // PRD #2662 M9d: the first step opens on the cluster; these tests add a deck on another machine.
  await deck.session.click(await deck.element('[data-testid="add-deck-where-ssh"]', "the first step's Another machine (SSH)"));
}

/** Start the agent chosen for the user (PRD #2662 M9d: nothing starts by itself). */
async function pressStart(deck: Deck): Promise<void> {
  await deck.session.click(await deck.element('[data-testid="add-deck-start"]:not([disabled])', "Start the agent, enabled"));
}

/**
 * The success the docs promise ("it starts an agent in a pane on this
 * machine's daemon"): the dialog is gone, the started agent's pane is open
 * with the keyboard in its terminal, as New agent leaves it (issue #2685), and
 * the daemon runs one `add a deck` agent in HOME. Then, back on the
 * Dashboard, the agent is listed under that name.
 */
async function assertAgentOpened(deck: Deck, ready: string): Promise<void> {
  await until(deck, "the add-a-deck agent's pane to open with the keyboard in its terminal", (view) => view.dialog === null && view.pane && view.terminalFocused);
  await waitFor(`the stand-in's ${ready} line to reach the pane's terminal`, async () => (await deck.terminalTexts()).some(({ text }) => text.includes(ready)));
  // Typed with nothing clicked first, to wherever the app left the keyboard:
  // the stand-in's shell computes 6*7 itself, so `-42-` reaches the screen
  // only through keystrokes → daemon → PTY → bash and back.
  await deck.session.keys(`echo add-deck-typed-$((6*7))-ok${ENTER}`);
  await waitFor("what was typed to run in the agent's terminal", async () => (await deck.terminalTexts()).some(({ text }) => text.includes("add-deck-typed-42-ok")));
  const agents = await deck.daemonAgents();
  assert.equal(agents.length, 1, `the daemon runs exactly one agent: ${JSON.stringify(agents)}`);
  assert.equal(agents[0].cwd, join(deck.sandbox, "home"), "the agent runs in the daemon's home directory");
  await deck.session.click(await deck.element(`${pane} button.agent-pane-control[aria-label="Back to dashboard"]`, "the pane's Back to dashboard control"));
  await until(deck, "the Dashboard to list the add a deck agent", (view) => !view.pane && view.rows.some((row) => row.includes("add a deck")));
}

/// Scenario: the reporter's configuration: `default_command` set to a launcher
/// that only works inside a project (`devbox run agent`, played by a stand-in
/// `devbox` that fails without a devbox.json, as the real one does) and two
/// agents installed (Claude Code and Codex, as stand-ins). Press Add a deck on
/// the Dashboard, then Start the agent with the launcher chosen: the daemon
/// accepts the start, and the agent it started in HOME exits a moment later.
/// The dialog must not vanish: it goes back to the agent picker, says the agent
/// stopped as soon as it started and names the command, so another agent can
/// be chosen. No pane is open.
test("add_deck_012_1 an add-a-deck agent that stops at once sends the dialog back to the picker saying so", async () => {
  // The second of sleep stands in for a launch that is slower to fail than
  // this box's `sh` running a stub: on the reporter's Mac, a zsh login shell
  // and devbox. A stub that fails within milliseconds dies before the daemon
  // posts the agent its briefing, and the daemon then refuses the start
  // itself, which the dialog already showed; the reported flash was the start
  // the daemon accepted.
  const bin = standIns({
    devbox: `sleep 1\nif [ ! -f devbox.json ]; then echo "Error: no devbox.json found in the current directory" >&2; exit 1; fi\n${shellAgent("devbox")}`,
    claude: shellAgent("claude"),
    codex: shellAgent("codex"),
  });
  try {
    await withDeck("add_deck_012_1", { daemonFirst: true, defaultCommand: "devbox run agent", env: { PATH: bin.path } }, async (deck) => {
      mkdirSync(join(deck.sandbox, "home", ".claude"));
      await pressAddDeck(deck);
      await pressStart(deck);
      const view = await until(
        deck,
        "the dialog to say the agent stopped",
        (v) => v.dialog !== null && /stopped/i.test(v.dialog),
      );
      assert.ok(!view.pane, "no pane is open for an agent that is gone");
      assert.match(view.dialog ?? "", /devbox run agent/, "the dialog names the command that stopped");
      await deck.element('[data-testid="add-deck-picker"] [data-testid="add-deck-agent-codex"]', "the picker, offering another agent");
      assert.deepEqual(await deck.daemonAgents(), [], "nothing is left running");
    });
  } finally {
    bin.remove();
  }
});

/// Scenario: with a working `default_command` (a stand-in shell), press Add a
/// deck on the Dashboard and Start the agent, with that command chosen; then
/// the started agent's pane opens with the keyboard in its terminal, and the
/// Dashboard lists the `add a deck` agent once the pane is closed.
test("add_deck_012_2 a configured default_command starts the agent and opens its pane", async () => {
  const bin = standIns({ "deck-agent": shellAgent("default") });
  try {
    await withDeck("add_deck_012_2", { daemonFirst: true, defaultCommand: "deck-agent", env: { PATH: bin.path } }, async (deck) => {
      await pressAddDeck(deck);
      await pressStart(deck);
      await assertAgentOpened(deck, "default-stand-in-ready");
    });
  } finally {
    bin.remove();
  }
});

/// Scenario: with no `default_command` and exactly one supported agent
/// installed (Claude Code: its ~/.claude directory and a stand-in `claude` on
/// PATH), press Add a deck and Start the agent, with that agent chosen. Its
/// pane opens with the keyboard in its terminal, and the Dashboard lists it.
test("add_deck_012_3 the one installed agent starts and its pane opens", async () => {
  const bin = standIns({ claude: shellAgent("claude") });
  try {
    await withDeck("add_deck_012_3", { daemonFirst: true, env: { PATH: bin.path } }, async (deck) => {
      mkdirSync(join(deck.sandbox, "home", ".claude"));
      await pressAddDeck(deck);
      await pressStart(deck);
      await assertAgentOpened(deck, "claude-stand-in-ready");
    });
  } finally {
    bin.remove();
  }
});

/// Scenario: with two supported agents installed (Claude Code and Codex, as
/// stand-ins) and no `default_command`, press Add a deck: the dialog stays
/// open on the picker, nothing is started, and no agent is pre-selected. Close
/// it, remember Codex as the last choice, and press Add a deck again: the
/// picker shows Codex pre-selected, still without starting anything; pressing
/// Start starts it and opens its pane with the keyboard in its terminal.
test("add_deck_012_4 with several agents installed the picker waits, pre-selects the remembered one, and Start opens its pane", async () => {
  const bin = standIns({ claude: shellAgent("claude"), codex: shellAgent("codex") });
  try {
    await withDeck("add_deck_012_4", { daemonFirst: true, env: { PATH: bin.path } }, async (deck) => {
      mkdirSync(join(deck.sandbox, "home", ".claude"));
      await pressAddDeck(deck);
      await deck.element('[data-testid="add-deck-agent-codex"]', "the picker's Codex choice");
      await deck.element('[data-testid="add-deck-agent-claude"]', "the picker's Claude Code choice");
      assert.equal(await deck.session.find('[data-testid="add-deck-agent-codex"][aria-pressed="true"]'), null, "nothing is pre-selected without a remembered choice");
      assert.deepEqual(await deck.daemonAgents(), [], "the picker starts nothing on its own");
      await deck.session.click(await deck.element('[data-testid="add-deck-cancel"]'));
      await until(deck, "the dialog to close on Cancel", (view) => view.dialog === null);

      await deck.session.execute("window.localStorage.setItem('dot-agent-deck.add-deck.agent', 'codex')");
      await pressAddDeck(deck);
      await deck.element('[data-testid="add-deck-agent-codex"][aria-pressed="true"]', "the remembered Codex to be pre-selected");
      assert.deepEqual(await deck.daemonAgents(), [], "a remembered choice starts nothing on its own");
      await deck.session.click(await deck.element('[data-testid="add-deck-start"]'));
      await assertAgentOpened(deck, "codex-stand-in-ready");
    });
  } finally {
    bin.remove();
  }
});

/// Scenario: with no supported agent installed and no `default_command`,
/// press Add a deck: the dialog stays open and says no supported agent is
/// installed, with Other… to type a command, and nothing is started.
test("add_deck_012_5 with no agent installed the dialog stays open and says so", async () => {
  const bin = standIns({});
  try {
    await withDeck("add_deck_012_5", { daemonFirst: true, env: { PATH: bin.path } }, async (deck) => {
      await pressAddDeck(deck);
      await deck.textOf('[data-testid="add-deck-none"]', (text) => text.includes("No supported agent is installed"), "the dialog to say no agent is installed");
      await deck.element('[data-testid="add-deck-other"]', "the Other… choice");
      assert.deepEqual(await deck.daemonAgents(), [], "nothing is started");
    });
  } finally {
    bin.remove();
  }
});
