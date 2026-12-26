/** Whether `path` is a Windows deck's: it starts with a drive or a share. */
export function isWindowsPath(path: string): boolean {
  return /^(?:[A-Za-z]:\\|\\\\)/.test(path);
}

/**
 * `word` as one argument of a command a person pastes into `cmd.exe` or
 * PowerShell on a Windows deck's host: the same rule as the Rust
 * `pasted_command_word` (`src/platform/paths.rs`), which says why.
 */
export function windowsCommandWord(word: string): string {
  if (/[$`"\u201c-\u201e]/.test(word)) return `'${word.replace(/['\u2018-\u201b]/g, "$&$&")}'`;
  if (/^[\\/._:A-Za-z0-9][\\/._\-+=:@~A-Za-z0-9]*$/.test(word)) return word;
  return `"${word}${/\\*$/.exec(word)?.[0] ?? ""}"`;
}
