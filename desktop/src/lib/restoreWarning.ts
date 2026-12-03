/**
 * PRD #1790 PR C — the sentence a running agent's tile shows when its daemon
 * saw it start outside the deck's launcher, so a restart will not bring it
 * back. The TUI card prints the same words (`launch_mark::RESTORE_WARNING_LEAD`
 * in the core crate, CLAUDE.md rule 22); a core test reads this file to keep
 * the two leads equal.
 */
export const RESTORE_WARNING_LEAD = "Won't come back after a restart:";

/** The tile's row for `reason` (the daemon's reason alone), or `undefined`. */
export function restoreWarningText(reason: string | undefined): string | undefined {
  const trimmed = reason?.trim();
  return trimmed ? `${RESTORE_WARNING_LEAD} ${trimmed}` : undefined;
}
