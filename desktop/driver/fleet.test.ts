// Issue #1356 — the fleet view against two real daemons: the local deck, and a
// second daemon the window reaches as a configured remote deck through its own
// `ssh -N -L` tunnel to a loopback `sshd` the harness runs (`FarDeck` in
// `harness.ts` says how, and why the window runs under `nss_wrapper`).
//
// Every other multi-deck assertion in the repository is against fixtures
// (`?fixture=1&state=fleet` in the browser tier); this is the one that watches
// the real window fold two real daemons' snapshots into one screen.
// `docs/develop/desktop-gui-driver-tier.md` has what it covers and
// what it does not.

import assert from "node:assert/strict";
import { test } from "node:test";
import { type Deck, FarDeck, waitFor, withDeck } from "./harness.ts";
import { ENTER } from "./webdriver.ts";

/** One deck's section on the overview, as the page renders it. */
type Section = {
  daemonId: string;
  connected: string;
  identity: string;
  lamp: string;
  rows: string[];
};

/** Every deck section on the overview, in page order. */
function sections(deck: Deck): Promise<Section[]> {
  return deck.session.execute<Section[]>(
    `return Array.from(document.querySelectorAll('[data-testid="daemon-group"]')).map((group) => ({
       daemonId: group.getAttribute("data-daemon-id") || "",
       connected: group.getAttribute("data-deck-connected") || "",
       identity: (group.querySelector('[data-testid="daemon-identity"]') || {}).innerText || "",
       lamp: (group.querySelector(".daemon-group-header .connection-lamp") || {}).className || "",
       rows: Array.from(group.querySelectorAll('[data-testid^="overview-agent-"]')).map((row) => row.innerText),
     }));`,
  );
}

/** The deck counter's figure, e.g. `2/2`. */
async function deckCount(deck: Deck): Promise<string> {
  return deck.session.execute<string>(
    `const e = document.querySelector('[data-testid="overview-count-decks"] strong'); return e ? e.innerText.trim() : "";`,
  );
}

/** Wait until the overview's sections satisfy `accept`, failing with what it last showed. */
async function sectionsWhere(deck: Deck, description: string, accept: (seen: Section[], count: string) => boolean): Promise<Section[]> {
  let last: unknown;
  try {
    return await waitFor(description, async () => {
      const seen = await sections(deck);
      const count = await deckCount(deck);
      last = { count, seen };
      return accept(seen, count) ? seen : undefined;
    });
  } catch (error) {
    throw new Error(`${(error as Error).message}; last seen: ${JSON.stringify(last)}`);
  }
}

const holds = (section: Section | undefined, label: string) => !!section?.rows.some((row) => row.includes(label));

/// Scenario: start two real daemons, the local deck and a second one the window
/// reaches as a remote deck over its own ssh tunnel, with one bash agent on
/// each that both daemons number the same; open the window with All Decks
/// selected and see one section per deck, each holding only its own deck's
/// row, and the deck counter read 2/2. Then stop the far daemon and see that
/// deck degrade on its own: its section stays on screen, reads disconnected
/// and lists no agents, the local deck keeps its own row and its connected
/// lamp, and the counter reads 1/2.
test("fleet_001 All Decks shows two real daemons apart, and one stopping is that deck's problem alone", async () => {
  const command = "bash --noprofile --norc";
  // Labels distinctive enough that finding one in the other deck's section is
  // unambiguous.
  const nearLabel = "tango-near-19";
  const farLabel = "sierra-far-73";
  await withDeck("fleet_001", { daemonFirst: true, farDeck: true }, async (deck) => {
    const far = deck.far as FarDeck;
    await deck.startAgent(command, deck.project, nearLabel);
    await far.startAgent(command, far.project, farLabel);

    // Agent ids are per-daemon and monotonic, so each daemon's first agent
    // carries the same id. Required rather than assumed: a pass must not come
    // from two ids that happened not to collide.
    const [near] = await deck.daemonAgents();
    const [remote] = await far.daemonAgents();
    assert.ok(near && remote, "each daemon runs its agent");
    assert.equal(near.agent_id, remote.agent_id, "the two daemons gave their agents the same id");

    const both = await sectionsWhere(
      deck,
      "both decks connected, each section holding its own agent's row and the counter at 2/2",
      (seen, count) =>
        count === "2/2" &&
        seen.length === 2 &&
        seen.every((section) => section.connected === "yes" && section.rows.length === 1) &&
        seen.some((section) => holds(section, nearLabel)) &&
        seen.some((section) => holds(section, farLabel)),
    );
    const nearSection = both.find((section) => holds(section, nearLabel)) as Section;
    const farSection = both.find((section) => holds(section, farLabel)) as Section;
    assert.notEqual(nearSection, farSection, `one section holds both rows: ${JSON.stringify(both)}`);
    assert.ok(!holds(nearSection, farLabel), `the local deck's section holds the far deck's row: ${JSON.stringify(both)}`);
    assert.ok(!holds(farSection, nearLabel), `the far deck's section holds the local deck's row: ${JSON.stringify(both)}`);
    assert.equal(farSection.identity, FarDeck.NAME, "the far deck's section is named after its deck-list row");
    assert.match(nearSection.daemonId, /\S/, "the local deck's section names its deck");
    assert.match(farSection.daemonId, /\S/, "the far deck's section names its deck");
    assert.notEqual(nearSection.daemonId, farSection.daemonId, "the two sections name the same deck");
    for (const section of both) assert.match(section.lamp, /\bconnection-connected\b/, `${section.identity}'s lamp`);

    const tunnels = far.sshProcesses();
    assert.ok(tunnels.some(({ argv }) => argv.includes("-N") && argv.includes("-L")), `Unix deck has its SSH tunnel: ${JSON.stringify(tunnels)}`);
    assert.ok(tunnels.every(({ argv }) => !argv.some((arg) => arg.includes("proxy-stdio"))), `Unix deck opened a proxy: ${JSON.stringify(tunnels)}`);

    await far.stopDaemon();

    // The far deck's problem, on its own: its section stays (it is still in
    // the fleet's denominator), reads disconnected and lists no agents — what
    // it runs is unknown now, not its last list — while the local deck keeps
    // exactly its own row and its lamp, and the counter says 1 of 2 rather
    // than dropping the silent deck to read 1/1.
    const after = await sectionsWhere(deck, "the far deck alone to degrade and the counter to read 1/2", (seen, count) => {
      const nearNow = seen.find((section) => section.daemonId === nearSection.daemonId);
      const farNow = seen.find((section) => section.daemonId === farSection.daemonId);
      return (
        count === "1/2" &&
        seen.length === 2 &&
        nearNow?.connected === "yes" &&
        nearNow.rows.length === 1 &&
        holds(nearNow, nearLabel) &&
        /\bconnection-connected\b/.test(nearNow.lamp) &&
        farNow?.connected === "no" &&
        farNow.rows.length === 0 &&
        /\bconnection-disconnected\b/.test(farNow.lamp)
      );
    });
    const farAfter = after.find((section) => section.daemonId === farSection.daemonId) as Section;
    assert.equal(farAfter.identity, FarDeck.NAME, "the degraded section is still the far deck's");
    const nearAfter = after.find((section) => section.daemonId === nearSection.daemonId) as Section;
    assert.ok(!holds(nearAfter, farLabel), `the local deck's section took the stopped deck's row: ${JSON.stringify(after)}`);
    const commands = far.commands();
    assert.ok(commands.includes("true"), "the SSH recorder saw the preflight command");
    assert.ok(commands.every((command) => !command.includes("proxy-stdio")), `Unix deck ran proxy-stdio: ${JSON.stringify(commands)}`);
  });
});

const pane = '[data-testid="agent-pane-overlay"]';

async function connectedWindowsDeck(deck: Deck, label: string): Promise<Section> {
  const far = deck.far as FarDeck;
  await far.startAgent("bash --noprofile --norc -i", far.project, label);
  const seen = await sectionsWhere(deck, "the Windows deck connected with its agent", (seen, count) =>
    count === "2/2" && seen.some((section) => section.identity === FarDeck.NAME && section.connected === "yes" && holds(section, label)),
  );
  const section = seen.find((section) => section.identity === FarDeck.NAME) as Section;
  assert.match(section.lamp, /\bconnection-connected\b/, "the Windows deck's connected lamp");
  return section;
}

async function openRemoteTerminal(deck: Deck, section: Section): Promise<void> {
  await deck.session.click(await deck.element(`[data-daemon-id="${section.daemonId}"] [data-testid^="overview-agent-"] .overview-agent-name`, "the Windows agent's name"));
  await deck.session.click(await deck.element(`${pane} [role="tab"][aria-label^="Terminal"]`, "the agent's Terminal tab"));
  await deck.element(`${pane} .xterm-helper-textarea`, "the remote terminal's keyboard input");
}

async function typeRemoteCalculation(deck: Deck, value: number): Promise<void> {
  await deck.session.type(await deck.element(`${pane} .xterm-helper-textarea`), `remote_window_value=$((6*${value})); printf 'remote-answer-%s-ok\\n' "$remote_window_value"${ENTER}`);
  await waitFor("the remote shell's computed answer to reach the terminal", async () =>
    (await deck.terminalTexts()).some(({ text }) => text.includes(`remote-answer-${6 * value}-ok`)),
  );
}

async function closeRemoteTerminal(deck: Deck): Promise<void> {
  await deck.session.click(await deck.element(`${pane} button[aria-label="Back to dashboard"]`));
  await waitFor("the remote pane to close", async () => (await deck.session.find(pane)) === null);
}

async function chooseFarDeckInSettings(deck: Deck): Promise<string> {
  await deck.session.click(await deck.element('[data-testid="open-settings"]'));
  await deck.session.click(await deck.element('[data-testid="settings-section-decks"]'));
  const id = await waitFor("the Windows deck in the Daemons settings list", () => deck.session.execute<string | undefined>(
    `const label = Array.from(document.querySelectorAll('.deck-choice label')).find((e) => e.innerText.includes(arguments[0]));
     return label?.querySelector('input')?.value;`, [FarDeck.NAME],
  ));
  await deck.session.click(await deck.element(`.deck-choice input[value="${id}"]`));
  return id;
}

/// Scenario: a real window lists a Windows deck reached through the cmd.exe SSH fixture and opens its agent's terminal. Typed calculations return through that terminal; closing and reopening the pane preserves the agent, and removing the deck releases its SSH clients while the remote daemon and agent keep running.
test("fleet_001_windows_terminal_lifecycle a Windows deck's terminal works and its SSH clients are released", async () => {
  await withDeck("fleet_001_windows_terminal_lifecycle", { daemonFirst: true, farDeck: "windows" }, async (deck) => {
    const far = deck.far as FarDeck;
    const section = await connectedWindowsDeck(deck, "windows-terminal-agent");
    const [agent] = await far.daemonAgents();
    assert.ok(agent, "the remote daemon runs the agent");
    const baseline = new Set(far.sshProcesses().map(({ pid }) => pid));
    assert.ok(baseline.size > 0, "the Windows deck has an SSH connection");
    assert.ok(far.sshProcesses().every(({ argv }) => !argv.includes("-L")), "the Windows deck uses no Unix socket tunnel");
    assert.ok(far.sshProcesses().some(({ argv }) => argv.some((arg) => arg.includes("daemon proxy-stdio"))), "the Windows deck has a live proxy-stdio stream");

    await openRemoteTerminal(deck, section);
    await typeRemoteCalculation(deck, 7);
    const opened = far.sshProcesses().filter(({ pid }) => !baseline.has(pid)).map(({ pid }) => pid);
    assert.ok(opened.length > 0, "opening the terminal adds its own SSH stream");
    await closeRemoteTerminal(deck);
    await waitFor("closing the pane to release its SSH clients", async () => far.sshProcesses().every(({ pid }) => !opened.includes(pid)));
    await openRemoteTerminal(deck, section);
    await deck.session.type(await deck.element(`${pane} .xterm-helper-textarea`), `printf 'retained-shell-%s-ok\\n' "$remote_window_value"${ENTER}`);
    await waitFor("the reopened pane to show the same shell's variable", async () =>
      (await deck.terminalTexts()).some(({ text }) => text.includes("retained-shell-42-ok")),
    );
    await typeRemoteCalculation(deck, 8);
    await closeRemoteTerminal(deck);

    const id = await chooseFarDeckInSettings(deck);
    await deck.session.click(await deck.element(`[data-testid="remove-deck-${id}"]`));
    await waitFor("the removed deck to leave settings", async () => (await deck.session.find(`[data-testid="deck-choice-${id}"]`)) === null);
    await deck.session.click(await deck.element('[aria-label="Close settings"]'));
    await sectionsWhere(deck, "the removed deck to leave the overview", (seen, count) => count === "1/1" && seen.every((s) => s.identity !== FarDeck.NAME));
    await waitFor("removing the deck to reap its SSH clients", async () => far.sshProcesses().length === 0);
    const remaining = await far.daemonAgents();
    assert.deepEqual(remaining.map((row) => row.agent_id), [agent.agent_id], "removing the deck leaves the same remote agent running and its daemon answering");
  });
});

/// Scenario: with a Windows deck connected in a real window, its SSH clients die while the host refuses new commands. That deck shows disconnected; once the host answers again, pressing its Reconnect restores the same agent and its terminal still runs a typed calculation.
test("fleet_001_windows_reconnect a dead SSH connection is shown and Reconnect restores the Windows deck", async () => {
  await withDeck("fleet_001_windows_reconnect", { daemonFirst: true, farDeck: "windows" }, async (deck) => {
    const far = deck.far as FarDeck;
    const before = await connectedWindowsDeck(deck, "windows-reconnect-agent");
    const [agent] = await far.daemonAgents();
    far.setUnavailable(true);
    await far.killSshConnections();
    await sectionsWhere(deck, "the Windows deck to show disconnected after SSH dies", (seen) =>
      seen.some((section) => section.daemonId === before.daemonId && section.connected === "no" && /\bconnection-disconnected\b/.test(section.lamp)),
    );
    far.setUnavailable(false);
    await deck.session.click(await deck.element(`[data-daemon-id="${before.daemonId}"] [data-testid="overview-disconnected"] button`, "the Windows deck's Reconnect button"));
    const seen = await sectionsWhere(deck, "Reconnect to restore the Windows deck and its agent", (seen, count) =>
      count === "2/2" && seen.some((section) => section.daemonId === before.daemonId && section.connected === "yes" && holds(section, "windows-reconnect-agent")),
    );
    assert.deepEqual((await far.daemonAgents()).map((row) => row.agent_id), [agent.agent_id], "SSH loss preserved the remote agent");
    await openRemoteTerminal(deck, seen.find((section) => section.daemonId === before.daemonId) as Section);
    await typeRemoteCalculation(deck, 9);
  });
});

/// Scenario: a Windows deck is configured in the real window's Daemons settings, using the cmd.exe SSH fixture backed by a sandbox daemon. Choosing it and pressing Test connection succeeds and offers no warning that the desktop app cannot use the deck.
test("remote_windows_001 Test connection succeeds for a Windows deck", async () => {
  await withDeck("remote_windows_001", { daemonFirst: true, farDeck: "windows" }, async (deck) => {
    await chooseFarDeckInSettings(deck);
    await deck.session.click(await deck.element('[data-testid="test-connection"]'));
    const result = await waitFor("Test connection's result for the Windows deck", () => deck.session.execute<{ state: string; text: string } | undefined>(
      `const result = document.querySelector('[data-testid="deck-result"]');
       return result ? { state: result.getAttribute('data-state'), text: result.innerText } : undefined;`,
    ));
    assert.equal(result.state, "reachable", `Windows Test connection should succeed: ${result.text}`);
    assert.doesNotMatch(result.text, /desktop app cannot|cannot reach a Windows deck|not supported/i);
  });
});
