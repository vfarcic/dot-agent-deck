/**
 * PRD #2829 — how the user runs `dot-agent-deck` on this machine.
 *
 * The app brings its own copy of the command, which is not on `PATH` where only
 * the app is installed, on Windows and macOS: a sentence that says "run
 * `dot-agent-deck daemon stop --force`" then names a command that does not
 * exist. The app's Rust side (`src-tauri/src/cli_program.rs`) looks once at
 * start and says, before this bundle runs, which word runs it here: the bare
 * name where `PATH` has one, or the path of the app's own copy, quoted for the
 * shell of this machine. A sentence about another machine keeps the bare name,
 * because nothing here knows how it is spelled there.
 */
interface LocalCli {
  /** The program word(s) of a command pasted into a terminal on this machine. */
  program: string;
  /** The id of this machine's own deck. */
  deckId: string;
}

declare global {
  interface Window {
    __DOT_AGENT_DECK_CLI__?: LocalCli;
  }
}

/** The command's own name, which every text is written with. */
const BARE = "dot-agent-deck";

/** The name where it starts a command: a word of its own, with a subcommand or an option after it. */
const COMMAND = /(?<![\w./\\-])dot-agent-deck(?= (?:--)?[a-z])/g;

/** `text`'s commands spelled so that they run in a terminal on this machine. Only for a text whose commands all belong to this machine. */
export function commandsHere(text: string): string {
  const program = typeof window === "undefined" ? undefined : window.__DOT_AGENT_DECK_CLI__?.program;
  if (!program || program === BARE) return text;
  // A function, so that no `$` in the path is read as a replacement pattern.
  return text.replace(COMMAND, () => program);
}

/** {@link commandsHere} for a text about the deck `deckId`: unchanged unless that deck is this machine's. */
export function commandsOnDeck(text: string, deckId: string | undefined): string {
  if (typeof window === "undefined" || deckId === undefined || deckId !== window.__DOT_AGENT_DECK_CLI__?.deckId) return text;
  return commandsHere(text);
}
