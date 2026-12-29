// Opt-in protection for a driver scenario that imports a real login.
import { existsSync, lstatSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { basename, isAbsolute, join, relative, resolve, sep } from "node:path";

const marker = "[REDACTED]";
const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const wrap = String.raw`(?:\r?\n[ \t]*|(?:\\r\\n|\\n)[ \t]*)?`;

/** Build the non-renewing login copied into a credentialed driver's HOME. */
export function claudeScratchLogin(oauth: Record<string, unknown>): Record<string, unknown> {
  // Match the Rust harness's access-only copy without altering the host login.
  return Object.fromEntries(Object.entries(oauth).filter(([key]) => key === "last_refresh" || !key.toLowerCase().includes("refresh")));
}

function below(root: string, path: string): boolean {
  const rest = relative(root, path);
  return rest !== "" && rest !== ".." && !rest.startsWith(`..${sep}`) && !isAbsolute(rest);
}

/** Values never enter errors or inspection output; only sanitized text leaves this object. */
export class CredentialEvidence {
  #patterns: RegExp[];
  #home: string;
  #root: string;

  constructor(sandbox: string, home: string, imported: readonly unknown[]) {
    this.#home = realpathSync(home);
    this.#root = realpathSync(sandbox);
    if (!below(this.#root, this.#home)) throw new Error("a credentialed driver needs a private HOME inside its sandbox");
    const values = new Set<string>();
    const seen = new WeakSet<object>();
    const collect = (value: unknown) => {
      if (typeof value === "number" && Number.isFinite(value)) collect(String(value));
      else if (typeof value === "string" && value.length > 0) {
        values.add(value);
        if (value.length > 20) values.add(value.slice(-20));
      } else if (value !== null && typeof value === "object" && !seen.has(value)) {
        seen.add(value);
        Object.values(value).forEach(collect);
      }
    };
    imported.forEach(collect);
    for (const value of [...values]) {
      values.add(JSON.stringify(value).slice(1, -1));
      try { values.add(encodeURIComponent(value)); } catch { /* Raw and JSON forms still apply. */ }
    }
    // Both raw terminal wraps and JSON-escaped line breaks may split a value.
    this.#patterns = [...values].sort((a, b) => b.length - a.length).map((value) => new RegExp(Array.from(value, escape).join(wrap), "g"));
  }

  redact(text: string): string {
    for (const pattern of this.#patterns) text = text.replace(pattern, marker);
    return text;
  }

  failure(error: unknown): Error {
    const safe = new Error(this.redact(error instanceof Error ? error.message : String(error)));
    if (error instanceof Error) {
      safe.name = this.redact(error.name);
      if (error.stack) safe.stack = this.redact(error.stack);
    }
    return safe;
  }

  /** Do not turn a fixture's log link into a read of an operator-owned file. */
  sandboxText(path: string): string {
    const stat = lstatSync(path);
    if (!below(this.#root, realpathSync(path)) || !stat.isFile() || stat.nlink > 1) throw new Error("withheld a log outside the owned sandbox");
    return this.redact(readFileSync(path, "utf8"));
  }

  /** After processes stop, remove auth documents/backups and sanitize every retained text file. */
  scrub(sandbox: string): void {
    const root = resolve(sandbox);
    if (!existsSync(root)) return;
    let failed = false;
    const visit = (path: string) => {
      try {
        const stat = lstatSync(path);
        // Never follow a link into the operator's files or rewrite another link's contents.
        if (stat.isSymbolicLink() || (stat.isFile() && stat.nlink > 1)) { rmSync(path, { force: true }); return; }
        if (stat.isDirectory()) { for (const entry of readdirSync(path)) visit(join(path, entry)); return; }
        if (!stat.isFile()) return;
        const leaf = basename(path);
        if (below(this.#home, path) && (leaf.startsWith(".credentials.json") || leaf.startsWith(".claude.json"))) {
          rmSync(path, { force: true }); return;
        }
        let text: string;
        try {
          const bytes = readFileSync(path);
          if (bytes.includes(0)) throw new Error("binary material");
          text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
        } catch {
          // Unreadable text and binary material cannot be safely retained.
          rmSync(path, { force: true }); return;
        }
        const safe = this.redact(text);
        if (safe !== text) writeFileSync(path, safe);
      } catch {
        // One unreadable entry must not prevent removing the remaining login files.
        failed = true;
      }
    };
    visit(root);
    if (failed) throw new Error("could not sanitize every retained driver file");
  }
}
