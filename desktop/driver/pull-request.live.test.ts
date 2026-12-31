// Local, opt-in native/network coverage. Desktop-driver CI leaves it disabled.
// Run after scripts/driver-test.sh builds the app, with DAD_DRIVER_REAL_GITHUB=1.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { connect } from "node:net";
import { join } from "node:path";
import { promisify } from "node:util";
import { test } from "node:test";
import { WAIT_MS, waitFor, withDeck } from "./harness.ts";

const exec = promisify(execFile);
const run = (file: string, args: string[]) => exec(file, args, { timeout: WAIT_MS });
const enabled = process.env.DAD_DRIVER_REAL_GITHUB === "1";
const prUrl = "https://github.com/vfarcic/dot-agent-deck/pull/1601";
const scenario = `pull-request-live-${process.pid}`;
const pane = '[data-testid="agent-pane-overlay"]';

/// Scenario: in the real Tauri app, click a real GitHub PR's badge in a shell agent's pane, then on its overview row.
/// Each click hands the system browser that PR's address once, and the pane stays open under the first.
test("pull_request_001 a real pull request opens in the system browser from agent and overview", { skip: !enabled }, async () => {
  const { stdout } = await run("gh", ["pr", "view", "1601", "--repo", "vfarcic/dot-agent-deck", "--json", "headRefName,headRefOid,title"]);
  const pr = JSON.parse(stdout) as { headRefName: string; headRefOid: string };
  const recorder = mkdtempSync(join(tmpdir(), "dad-pr-live-"));
  const opener = join(recorder, "record-browser.py");
  const opened = join(recorder, "opened.txt");
  writeFileSync(opened, "");
  writeFileSync(opener, `#!/usr/bin/python3\nimport sys\nopen(${JSON.stringify(opened)}, "a").write(sys.argv[1] + "\\n")\n`, { mode: 0o755 });
  try {
  await withDeck(scenario, { daemonFirst: false, sessionBus: true, defaultCommand: "bash --noprofile --norc", env: { BROWSER: opener } }, async (deck) => {
    // A real gh lookup on the PR's branch name in a synthetic repository.
    // Point gh at its existing configuration without copying credentials.
    deck.env.GH_CONFIG_DIR = process.env.GH_CONFIG_DIR ?? join(homedir(), ".config", "gh");
    deck.env.DOT_AGENT_DECK_HOOK_PROVENANCE = "warn";
    await run("git", ["init", "-b", pr.headRefName, deck.project]);
    await run("git", ["-C", deck.project, "remote", "add", "origin", "https://github.com/vfarcic/dot-agent-deck.git"]);
    // The branch's tip must be the PR's own head commit: #1601 is merged, and
    // since issue #2510 a merged PR is the branch's only when its head (or one
    // of its commits) is the branch's tip, so an empty commit gets no badge.
    // One commit, depth 1: about 3 seconds and 70 MB when this was written.
    await run("git", ["-C", deck.project, "fetch", "--quiet", "--depth=1", "origin", pr.headRefOid]);
    await run("git", ["-C", deck.project, "reset", "--quiet", "--hard", "FETCH_HEAD"]);
    await run("git", ["-C", deck.project, "update-ref", "refs/remotes/origin/main", "HEAD"]);
    await run("git", ["-C", deck.project, "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    await deck.startDaemon();
    await deck.element('[data-testid="daemon-group"][data-deck-connected="yes"]');
    await deck.session.click(await deck.element('[data-testid="overview-new-agent"]'));
    await deck.textOf('[data-testid="new-agent-current-path"]', (text) => text.trim() === deck.project, "the sandbox project");
    await deck.session.click(await deck.element('[data-testid="new-agent-use-directory"]'));
    await waitFor("the name field to be seeded", async () => await deck.session.property(await deck.element('[data-testid="new-agent-name"]'), "value") === "driver-project");
    await deck.session.click(await deck.element('[data-testid="new-agent-start"]'));
    await deck.element(pane);
    const [agent] = await deck.daemonAgents() as { agent_id: string; pane_id: string }[];
    // The shell has no agent hooks. Seed the existing synthetic-session seam
    // exactly as tests/e2e_pull_request_badge.rs does; gh remains real. This
    // test covers the badge, not agent execution.
    await new Promise<void>((resolve, reject) => {
      const socket = connect(deck.env.DOT_AGENT_DECK_SOCKET as string);
      socket.setTimeout(WAIT_MS, () => socket.destroy(new Error("the synthetic session hook timed out")));
      socket.once("error", reject);
      socket.once("connect", () => socket.end(`${JSON.stringify({session_id:"native-pr-session", agent_type:"claude_code", event_type:"session_start", timestamp:new Date().toISOString(), agent_id:agent.agent_id, pane_id:agent.pane_id, cwd:deck.project})}\n`));
      socket.once("close", () => resolve());
    });
    const agentBadge = `${pane} [data-testid^="pr-badge-"]`;
    await deck.textOf(agentBadge, (text) => text.includes("1601"), "the real PR #1601 badge on the agent screen");
    const count = async (clicks: number, origin: string) => {
      await waitFor(`${origin}: the system browser receives the URL`, async () => readFileSync(opened, "utf8").split("\n").length > clicks);
      assert.equal(readFileSync(opened, "utf8"), `${prUrl}\n`.repeat(clicks), `${origin}: one hand-off of the PR's URL per click`);
      assert.equal(await deck.session.find('[data-testid="link-toast"]'), null, `${origin}: no failure notice`);
    };
    await deck.session.click(await deck.element(agentBadge));
    await count(1, "agent");
    assert.notEqual(await deck.session.find(pane), null, "the agent's pane stays open");

    await deck.session.click(await deck.element(`${pane} [aria-label="Back to dashboard"]`));
    await waitFor("the agent pane to close", async () => (await deck.session.find(pane)) === null);
    await deck.session.click(await deck.element('[data-testid="overview-pr-badge"]'));
    await count(2, "overview");
  });
  } finally {
    rmSync(recorder, { recursive: true, force: true });
  }
});
