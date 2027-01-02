// The harness's own teardown: it opens no window and starts no daemon.
import assert from "node:assert/strict";
import { type ChildProcess, spawn } from "node:child_process";
import { existsSync, mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { Deck, FarDeck } from "./harness.ts";
import type { Session } from "./webdriver.ts";

const ended = (child: ChildProcess) => child.exitCode !== null || child.signalCode !== null;

/** A child in its own process group that runs until it is stopped, with `args` in its command line. */
const sleeper = (env: NodeJS.ProcessEnv, ...args: string[]) =>
  spawn("bash", ["-c", "sleep 300; :", "bash", ...args], { env, stdio: "ignore", detached: true });

/** End what is left of a {@link sleeper}, its `sleep` included. */
const end = (child: ChildProcess) => { try { process.kill(-(child.pid as number), "SIGKILL"); } catch { /* Gone. */ } };

/// Scenario: a scenario's sandbox has a process left when the remote deck's teardown step fails. Closing the deck reports that failure, and still ends the process, which would otherwise keep the test runner from ending.
test("teardown_001 a failed teardown step does not leave the scenario's processes running", { timeout: 60_000 }, async (t) => {
  const deck = Deck.createSandbox({ daemonFirst: false });
  t.after(() => rmSync(deck.sandbox, { recursive: true, force: true }));
  deck.session = { close: async () => {} } as unknown as Session;
  const left = sleeper(deck.env);
  t.after(() => end(left));
  deck.far = { close: async () => { throw new Error("the far deck would not close"); } } as unknown as FarDeck;
  await assert.rejects(deck.close(), /the far deck would not close/);
  await new Promise((settle) => setTimeout(settle, 200));
  assert.ok(ended(left), "the sandbox's process was ended");
  assert.ok(existsSync(deck.sandbox), "the sandbox stays for whoever looks into the failure");
});

/// Scenario: other programs on the machine have command lines of more than a mebibyte together, as linkers do. Closing a remote deck ends its SSH client, its daemon and its sshd all the same.
test("teardown_002 a remote deck closes on a machine with very long command lines", { timeout: 60_000 }, async (t) => {
  const deck = Deck.createSandbox({ daemonFirst: false });
  t.after(() => rmSync(deck.sandbox, { recursive: true, force: true }));
  const ssh = join(deck.sandbox, "ssh"); mkdirSync(ssh);
  const others = Array.from({ length: 12 }, () => sleeper(process.env, "x".repeat(100_000)));
  t.after(() => others.forEach(end));
  const client = spawn("bash", ["-c", "sleep 300; :", join(ssh, "clientkey")], { env: process.env, argv0: "ssh", stdio: "ignore", detached: true });
  const daemon = sleeper(process.env); const sshd = sleeper(process.env);
  t.after(() => [client, daemon, sshd].forEach(end));
  const far: FarDeck = Object.assign(Object.create(FarDeck.prototype), { ssh, daemon, sshd, deckEnv: deck.env });
  await new Promise((settle) => setTimeout(settle, 300));
  assert.ok(![...others, client, daemon, sshd].some(ended), "every stand-in is running");
  assert.equal(far.sshProcesses().length, 1, "the client is recognised by its key");
  await far.close();
  await new Promise((settle) => setTimeout(settle, 200));
  assert.deepEqual([client, daemon, sshd].map(ended), [true, true, true], "client, daemon and sshd have ended");
});
