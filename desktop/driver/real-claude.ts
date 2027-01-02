// A real, interactive Claude on a cheap model for the driver's opt-in scenarios
// (`*.live.test.ts`): whether to run one, its login, and what it needs to start
// without a question. None of them runs in CI, which holds no agent credential.
import { execFile } from "node:child_process";
import { accessSync, closeSync, constants, existsSync, mkdirSync, openSync, readFileSync, readdirSync, readSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { claudeScratchLogin } from "./credential-evidence.ts";
import { WAIT_MS } from "./harness.ts";

export const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
export const daemon = process.env.DAD_DRIVER_DAEMON ?? join(root, "target/debug/dot-agent-deck");
/** A missing prerequisite fails the scenario instead of skipping it. */
export const required = process.env.DOT_AGENT_DECK_REQUIRE_REAL_E2E === "1";
export const enabled = required || process.env.DAD_DRIVER_REAL_CLAUDE === "1";
export const HAIKU = "claude-haiku-4-5-20251001";
export const run = promisify(execFile);
export const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;

export type Json = Record<string, unknown>;
export type Auth = { key?: string; credentials?: Json; account?: Json };

export function jsonFile(path: string): Json | undefined {
  try { const value: unknown = JSON.parse(readFileSync(path, "utf8")); return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Json : undefined; } catch { return undefined; }
}

/** Use a live file login first, just as the Rust harness does; never copy a refresh token. */
export function authForRun(): Auth {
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
  throw new Error("this scenario needs a Claude OAuth file valid for at least 20 minutes, or ANTHROPIC_API_KEY; refresh the login first (no Keychain importer in this Linux-only driver)");
}

export function realClaude(): string {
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

export function turnTexts(home: string): string[] {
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

/**
 * Give the deck `target` (the window's own, or a `FarDeck`) a Claude that starts
 * without a question: the login, the onboarding, the folder's trust, `allow` and
 * `ask` as its permissions, and the deck's hooks.
 */
export async function seedClaude(
  target: { env: NodeJS.ProcessEnv; project: string },
  auth: Auth,
  options: { sandbox: string; allow: string[]; ask?: string[] },
): Promise<void> {
  const home = target.env.HOME as string;
  const folder = join(home, ".claude"); mkdirSync(folder, { recursive: true, mode: 0o700 });
  target.env.CLAUDE_CONFIG_DIR = undefined;
  target.env.ANTHROPIC_API_KEY = auth.key;
  target.env.ANTHROPIC_AUTH_TOKEN = undefined;
  target.env.CLAUDE_CODE_OAUTH_TOKEN = undefined;
  target.env.DOT_AGENT_DECK_TEST_CONFIG_WRITE = "1";
  target.env.DOT_AGENT_DECK_TEST_CONFIG_ROOT = options.sandbox;
  const permissions = { defaultMode: "default", allow: options.allow, ask: options.ask ?? [] };
  writeFileSync(join(folder, "settings.json"), JSON.stringify({ permissions }), { mode: 0o600 });
  const config: Json = { hasCompletedOnboarding: true, theme: "dark", projects: { [target.project]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true, projectOnboardingSeenCount: 1 } } };
  if (auth.account) config.oauthAccount = auth.account;
  if (auth.key) config.customApiKeyResponses = { approved: [auth.key.slice(-20)], rejected: [] };
  writeFileSync(join(home, ".claude.json"), JSON.stringify(config), { mode: 0o600 });
  if (auth.credentials) writeFileSync(join(folder, ".credentials.json"), JSON.stringify(auth.credentials), { mode: 0o600 });
  await run(daemon, ["hooks", "install", "--agent", "claude-code"], { env: target.env, cwd: target.project, timeout: WAIT_MS });
}
