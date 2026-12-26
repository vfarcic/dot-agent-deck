/** Whether `path` is a Windows deck's: it starts with a drive or a share. */
export function isWindowsPath(path: string): boolean {
  return /^(?:[A-Za-z]:\\|\\\\)/.test(path);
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
