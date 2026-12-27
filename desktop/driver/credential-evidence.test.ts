// File-only regression coverage for credentialed driver failure retention.
// No native driver, browser, daemon, real agent or host login is involved.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { chmodSync, existsSync, linkSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { after, test } from "node:test";
import type { DeckOptions } from "./harness.ts";
import type { Session } from "./webdriver.ts";
import { claudeScratchLogin } from "./credential-evidence.ts";

// Set the harness's captured results path before importing its runtime. These
// regressions must never create or modify the operator's unnamed evidence.
const results = mkdtempSync(join(tmpdir(), "dad-credential-evidence-"));
after(() => rmSync(results, { recursive: true, force: true }));
const previousResults = process.env.DAD_DRIVER_RESULTS;
process.env.DAD_DRIVER_RESULTS = results;
const { Deck, withDeck } = await import("./harness.ts");
if (previousResults === undefined) delete process.env.DAD_DRIVER_RESULTS;
else process.env.DAD_DRIVER_RESULTS = previousResults;

function files(dir: string): string[] {
  if (!existsSync(dir)) return [];
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => entry.isDirectory() ? files(join(dir, entry.name)) : entry.isFile() ? [join(dir, entry.name)] : []);
}

function containsPrivate(text: string, values: readonly string[]): boolean {
  const unwrapped = text.replace(/(?:\\r\\n|\\n|\r?\n)[ \t]*/g, "");
  return values.some((value) => text.includes(value) || text.includes(JSON.stringify(value).slice(1, -1)) || text.includes(encodeURIComponent(value)) || unwrapped.includes(value));
}

function fixture(protectedRun = true) {
  const name = `credential-evidence-${randomUUID()}`;
  const account = { emailAddress: `${randomUUID()}@example.invalid`, accountUuid: randomUUID(), accountNumber: 1_000_000_000_000 + parseInt(randomUUID().slice(0, 8), 16), displayName: `fixture-${randomUUID()}-\"name` };
  const token = randomUUID() + randomUUID();
  const key = randomUUID() + randomUUID();
  const hostOauth = { accessToken: token, expiresAt: 4_102_444_800_000, refreshToken: randomUUID() + randomUUID(), refreshTokenExpiresAt: 4_105_036_800_000 };
  const auth = { credentials: { claudeAiOauth: claudeScratchLogin(hostOauth) }, key, account };
  const secrets = [token, key, key.slice(-20), ...Object.values(account).map(String)];
  const payload = JSON.stringify({ auth, approval: key.slice(-20) });
  const options: DeckOptions = { daemonFirst: false, ...(protectedRun ? { privateEvidence: [auth, key.slice(-20)] } : {}) };
  const deck = Deck.createSandbox(options);
  const sandbox = deck.sandbox;
  const home = deck.env.HOME as string;
  const login = join(home, ".claude", ".credentials.json");
  const accountFile = join(home, ".claude.json");
  mkdirSync(dirname(login), { recursive: true });
  writeFileSync(login, JSON.stringify(auth.credentials));
  writeFileSync(`${login}.backup`, JSON.stringify(auth.credentials));
  writeFileSync(accountFile, payload);
  writeFileSync(`${accountFile}.backup`, payload);
  mkdirSync(join(home, ".claude", "projects", "fixture"), { recursive: true });
  writeFileSync(join(home, ".claude", "projects", "fixture", "session.jsonl"), payload);
  const wrapped = `${key.slice(0, 17)}\n  ${key.slice(17)}`;
  writeFileSync(join(deck.project, "notes.txt"), [payload, wrapped, JSON.stringify({ wrapped }), encodeURIComponent(account.emailAddress)].join("\n"));
  writeFileSync(join(deck.project, "unredactable.bin"), Buffer.concat([Buffer.from([0]), Buffer.from(payload)]));
  const unreadable = join(deck.project, "unreadable.txt");
  writeFileSync(unreadable, payload);
  chmodSync(unreadable, 0);
  deck.env.ANTHROPIC_API_KEY = key;
  for (const log of ["daemon.out", "driver.log", "deck.log", join("state", "daemon.log")]) writeFileSync(join(sandbox, log), payload);
  let stopped = false;
  let screenshots = 0;
  deck.session = {
    execute: async (script: string) => script.includes("terminalTexts") || script.includes("terminalScreens") ? [{ key: "fixture", text: payload }] : payload,
    screenshot: async () => { screenshots++; return Buffer.from(payload).toString("base64"); },
    close: async () => { assert.equal(existsSync(login), true, "authentication must remain until the session stops"); stopped = true; },
  } as unknown as Session;
  return { deck, options, sandbox, name, login, accountFile, secrets, payload, hostOauth, stopped: () => stopped, screenshots: () => screenshots, evidence: join(results, name) };
}

/// Scenario: a credentialed Brief driver copies a fabricated login without its refresh fields, leaving the source unchanged, then fails while its page, terminal and logs contain private values. After teardown, the failed sandbox and useful text evidence remain without the login, account identity or approval identifier, and no screenshot is retained.
test("brief_credentials_001 a failed driver keeps sanitized evidence without its copied login (desktop/fleet-view/016)", async (t) => {
  const run = fixture();
  t.mock.method(Deck, "open", async () => run.deck);
  const closeSession = run.deck.session.close.bind(run.deck.session);
  t.mock.method(run.deck.session, "close", async () => {
    // A late file in this run's own evidence must still be removed.
    writeFileSync(join(run.evidence, "screenshot.png"), Buffer.from(run.payload));
    await closeSession();
  });
  let failure = "";
  try {
    const copied = JSON.parse(readFileSync(run.login, "utf8")).claudeAiOauth as Record<string, unknown>;
    assert.equal(Object.hasOwn(copied, "refreshToken"), false, "the scratch login must omit its refresh token field");
    assert.equal(Object.hasOwn(copied, "refreshTokenExpiresAt"), false, "the scratch login must omit refresh expiry metadata");
    assert.equal(copied.accessToken === run.hostOauth.accessToken && copied.expiresAt === run.hostOauth.expiresAt, true, "the access token and its original expiry are preserved");
    assert.equal(run.hostOauth.refreshToken.length > 0 && Object.hasOwn(run.hostOauth, "refreshTokenExpiresAt"), true, "the source login is never changed");
    try { await withDeck(run.name, run.options, async () => { throw new Error(`deliberate fixture failure ${run.payload}`); }); }
    catch (error) { failure = error instanceof Error ? error.stack ?? error.message : String(error); }
    assert.equal(run.stopped(), true, "the session stopped before authentication was removed");
    assert.equal(existsSync(run.login), false, "the retained sandbox must not keep the copied login");
    assert.equal(existsSync(run.accountFile), false, "the retained sandbox must not keep the account document");
    assert.equal(run.deck.env.ANTHROPIC_API_KEY === undefined, true, "the closed fixture no longer carries the imported key");
    assert.equal(existsSync(`${run.login}.backup`) || existsSync(`${run.accountFile}.backup`), false, "authentication backups must be removed too");
    assert.equal(existsSync(run.sandbox), true, "the failed sandbox remains available for diagnosis");
    assert.equal(existsSync(join(run.evidence, "failure.txt")), true, "useful failure text is retained");
    assert.equal(run.screenshots(), 0, "a credentialed screenshot is never captured");
    assert.equal(existsSync(join(run.evidence, "screenshot.png")), false, "no credentialed screenshot is retained");
    assert.equal(existsSync(join(run.deck.project, "unredactable.bin")), false, "material that cannot be text-redacted is withheld");
    const retained = [...files(run.sandbox), ...files(run.evidence)].map((path) => readFileSync(path, "utf8")).join("\n") + failure;
    assert.equal(containsPrivate(retained, run.secrets), false, "retained files and the reported failure must contain no private value");
    assert.equal(retained.includes("[REDACTED]"), true, "redacted diagnostics remain understandable");
    assert.equal(failure.includes("deliberate fixture failure"), true, "the original failure still reaches the caller safely");
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(run.evidence, { recursive: true, force: true });
  }
});

/// Scenario: a credentialed driver completes normally with a fabricated login while an isolated results root contains another run's unnamed text and screenshot evidence. The session stops before its private sandbox is removed, and the unrelated evidence remains byte for byte unchanged.
test("brief_credentials_002 successful teardown removes its private login and sandbox (desktop/fleet-view/016)", async (t) => {
  const run = fixture();
  const unrelated = join(results, "unnamed");
  mkdirSync(unrelated);
  const screenshot = Buffer.concat([Buffer.from([0]), Buffer.from(run.payload)]);
  writeFileSync(join(unrelated, "screenshot.png"), screenshot);
  writeFileSync(join(unrelated, "notes.txt"), run.payload);
  t.mock.method(Deck, "open", async () => run.deck);
  try {
    await withDeck(run.name, run.options, async () => {});
    assert.equal(run.stopped(), true);
    assert.equal(existsSync(run.sandbox), false, "successful teardown removes the sandbox");
    assert.equal(run.deck.env.ANTHROPIC_API_KEY === undefined, true);
    assert.equal(existsSync(join(unrelated, "screenshot.png")), true, "successful cleanup must leave unrelated unnamed evidence intact");
    assert.equal(readFileSync(join(unrelated, "screenshot.png")).equals(screenshot), true);
    assert.equal(readFileSync(join(unrelated, "notes.txt"), "utf8") === run.payload, true, "another run's evidence must not be redacted");
    assert.deepEqual(readdirSync(unrelated).sort(), ["notes.txt", "screenshot.png"]);
    assert.equal(existsSync(run.evidence), false, "success creates no failure evidence");
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(unrelated, { recursive: true, force: true });
  }
});

/// Scenario: an ordinary driver without credential protection fails while its stub page and logs contain fixture text. It keeps its original error, screenshot and unchanged text evidence, just as before the opt-in policy was added.
test("brief_credentials_003 unprotected drivers retain their existing evidence behavior (desktop/fleet-view/016)", async (t) => {
  const run = fixture(false);
  t.mock.method(Deck, "open", async () => run.deck);
  const original = new Error("ordinary fixture failure");
  let caught: unknown;
  try {
    try { await withDeck(run.name, run.options, async () => { throw original; }); } catch (error) { caught = error; }
    assert.equal(caught === original, true, "the ordinary driver's error object is unchanged");
    assert.equal(run.screenshots(), 1);
    assert.equal(existsSync(run.sandbox), true);
    assert.equal(existsSync(run.login), true, "the opt-in policy does not alter other scenarios");
    assert.equal(readFileSync(join(run.evidence, "page.txt"), "utf8") === run.payload, true);
    assert.equal(readFileSync(join(run.evidence, "screenshot.png")).equals(Buffer.from(run.payload)), true);
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(run.evidence, { recursive: true, force: true });
  }
});

/// Scenario: a failed credentialed driver's page capture itself throws with fabricated private data. Its capture error and logs remain useful but sanitized, and its copied authentication is still removed after teardown.
test("brief_credentials_004 capture errors are sanitized without bypassing cleanup (desktop/fleet-view/016)", async () => {
  const run = fixture();
  run.deck.session.execute = async () => { throw new Error(`capture failed ${run.payload}`); };
  try {
    await run.deck.close(new Error("deliberate capture failure"), run.name);
    assert.equal(run.stopped(), true);
    assert.equal(existsSync(run.login) || existsSync(run.accountFile), false);
    const text = readFileSync(join(run.evidence, "capture-error.txt"), "utf8");
    assert.equal(text.includes("capture failed"), true);
    assert.equal(containsPrivate(text, run.secrets), false);
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(run.evidence, { recursive: true, force: true });
  }
});

/// Scenario: preserving a credentialed failure encounters another run's evidence or fails partway through its own capture. Teardown still removes the copied login and sanitizes its owned files, while the unrelated evidence remains unchanged.
test("brief_credentials_005 a preservation error still removes copied authentication (desktop/fleet-view/016)", async () => {
  for (const stage of ["file", "directory", "partial"]) {
    const partial = stage === "partial";
    const run = fixture();
    const screenshot = Buffer.concat([Buffer.from([0]), Buffer.from(run.payload)]);
    if (partial) {
      run.deck.session.execute = async () => {
        writeFileSync(join(run.evidence, "partial.txt"), run.payload);
        writeFileSync(join(run.evidence, "screenshot.png"), screenshot);
        mkdirSync(join(run.evidence, "capture-error.txt"));
        throw new Error(`capture failed ${run.payload}`);
      };
    } else if (stage === "directory") {
      mkdirSync(run.evidence);
      writeFileSync(join(run.evidence, "notes.txt"), run.payload);
      writeFileSync(join(run.evidence, "screenshot.png"), screenshot);
    } else writeFileSync(run.evidence, run.payload);
    let rejected = false;
    try {
      try { await run.deck.close(new Error("deliberate preservation failure"), run.name); } catch { rejected = true; }
      assert.equal(rejected, true);
      assert.equal(run.stopped(), true);
      assert.equal(existsSync(run.login) || existsSync(run.accountFile), false);
      const retained = [...files(run.sandbox), ...(partial ? files(run.evidence) : [])].map((path) => readFileSync(path, "utf8")).join("\n");
      assert.equal(containsPrivate(retained, run.secrets), false);
      if (partial) {
        assert.equal(readFileSync(join(run.evidence, "partial.txt"), "utf8").includes("[REDACTED]"), true);
        assert.equal(existsSync(join(run.evidence, "screenshot.png")), false);
      } else if (stage === "directory") {
        assert.equal(readFileSync(join(run.evidence, "notes.txt"), "utf8") === run.payload, true);
        assert.equal(readFileSync(join(run.evidence, "screenshot.png")).equals(screenshot), true);
        assert.deepEqual(readdirSync(run.evidence).sort(), ["notes.txt", "screenshot.png"]);
      } else assert.equal(readFileSync(run.evidence, "utf8") === run.payload, true, "a pre-existing evidence path belongs to another run");
    } finally {
      rmSync(run.sandbox, { recursive: true, force: true });
      rmSync(run.evidence, { recursive: true, force: true });
    }
  }
});

/// Scenario: a credentialed driver receives a termination signal after a fabricated login has been copied. Its handler stops teardown work, removes authentication, keeps sanitized logs without requesting a screenshot, and requests the expected interrupted exit status.
test("brief_credentials_006 handled interruption scrubs authentication before exit (desktop/fleet-view/016)", async (t) => {
  const run = fixture();
  const evidence = join(results, `credentialed-driver-interrupted-${basename(run.sandbox)}`);
  let status: number | string | null | undefined;
  t.mock.method(process, "exit", (code?: number | string | null) => { status = code; return undefined as never; });
  try {
    process.emit("SIGTERM", "SIGTERM");
    await run.deck.close();
    assert.equal(status === 143, true, "the signal requests an interrupted exit after cleanup");
    assert.equal(existsSync(run.login) || existsSync(run.accountFile), false);
    assert.equal(run.screenshots(), 0);
    const retained = [...files(run.sandbox), ...files(evidence)].map((path) => readFileSync(path, "utf8")).join("\n");
    assert.equal(containsPrivate(retained, run.secrets), false);
    assert.equal(existsSync(join(evidence, "screenshot.png")), false);
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(evidence, { recursive: true, force: true });
  }
});

/// Scenario: a credentialed failure leaves links from its sandbox to an unrelated fixture file. Preserving and sanitizing the failure neither copies nor rewrites that outside file, and the links themselves are removed from the retained sandbox.
test("brief_credentials_007 cleanup never follows links into unrelated files (desktop/fleet-view/016)", async () => {
  const run = fixture();
  const outside = mkdtempSync(join(tmpdir(), "dad-outside-evidence-"));
  const file = join(outside, "unrelated.txt");
  writeFileSync(file, run.payload);
  const log = join(run.sandbox, "deck.log");
  rmSync(log);
  symlinkSync(file, log);
  const hardlink = join(run.deck.project, "unrelated-link.txt");
  linkSync(file, hardlink);
  try {
    await run.deck.close(new Error("deliberate linked-file failure"), run.name);
    assert.equal(readFileSync(file, "utf8") === run.payload, true, "outside contents remain untouched");
    assert.equal(existsSync(log) || existsSync(hardlink), false, "only the sandbox's links were removed");
    assert.equal(existsSync(join(run.evidence, "deck.log")), false, "an outside log is not copied into evidence");
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(run.evidence, { recursive: true, force: true });
    rmSync(outside, { recursive: true, force: true });
  }
});

/// Scenario: node:test cancels a credentialed scenario while its body is still waiting. Cancellation tears down the scratch session and removes its fabricated login without waiting for that body to finish, while preserving sanitized failure evidence.
test("brief_credentials_008 cancellation removes authentication from an unfinished scenario (desktop/fleet-view/016)", async (t) => {
  const run = fixture();
  const controller = new AbortController();
  t.mock.method(Deck, "open", async () => run.deck);
  let rejected = false;
  try {
    try {
      await withDeck(run.name, { ...run.options, signal: controller.signal }, async () => {
        controller.abort();
        await new Promise<void>(() => {});
      });
    } catch { rejected = true; }
    assert.equal(rejected, true);
    assert.equal(run.stopped(), true);
    assert.equal(existsSync(run.login) || existsSync(run.accountFile), false);
    assert.equal(existsSync(run.sandbox), true);
    assert.equal(existsSync(join(run.evidence, "page.txt")), false, "cancellation does not wait on window capture");
    const retained = [...files(run.sandbox), ...files(run.evidence)].map((path) => readFileSync(path, "utf8")).join("\n");
    assert.equal(containsPrivate(retained, run.secrets), false);
  } finally {
    rmSync(run.sandbox, { recursive: true, force: true });
    rmSync(run.evidence, { recursive: true, force: true });
  }
});
