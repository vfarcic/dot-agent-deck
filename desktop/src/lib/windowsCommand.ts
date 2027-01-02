import { plainPath } from "./displayText";

/** Whether `path` is a Windows deck's: it starts with a drive or a share. */
export function isWindowsPath(path: string): boolean {
  return /^(?:[A-Za-z]:\\|\\\\)/.test(path);
}

/** Whether `path` is a whole path rather than some other text, on either platform. */
export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || isWindowsPath(path);
}

/**
 * The last component of a path a deck reported, by the rules of the deck's
 * platform, which the path itself shows (PRD #2829): `C:\Users\me\app` is
 * `app` in an app on Linux, and a `\` in a Linux folder's name stays part of
 * it. Empty for a root, a drive or a share. The same rule as the Rust
 * `base_name`.
 */
export function pathName(path: string): string {
  if (!/^(?:[A-Za-z]:[\\/]|\\\\)/.test(path)) return path.split("/").filter(Boolean).at(-1) ?? "";
  const plain = plainPath(path);
  const parts = plain.split(/[\\/]+/).filter(Boolean);
  const root = plain.startsWith("\\\\") ? 2 : 1;
  return parts.length > root ? parts[parts.length - 1] : "";
}

/**
 * `word`, which a project brought, as one argument of a command a person pastes
 * into `cmd.exe` or PowerShell on a Windows deck's host, or `undefined` when one
 * of them could take part of it for something else: the same rule as the Rust
 * `pasted_untrusted_word` (`src/platform/paths.rs`), which says why.
 */
export function windowsCommandWord(word: string): string | undefined {
  if (/[%!$`"\u201c-\u201e\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u.test(word)) return undefined;
  if (/^[\\/._:A-Za-z0-9][\\/._\-+=:@~A-Za-z0-9]*$/.test(word)) return word;
  return `"${word}${/\\*$/.exec(word)?.[0] ?? ""}"`;
}
