/**
 * PRD #2828 — a start the deck refused, in the deck's own sentence, as the TUI
 * shows it (`start_refusal_words` in `src/daemon_client.rs`, CLAUDE.md rule
 * 22). A core test reads this file to keep the two lists equal.
 */

/** What stands in front of a refusal's sentence: the request it answers, or a code. */
const START_REFUSAL_LABELS = [
  "start-agent",
  "start-prepared-agent",
  "deny-trust-request",
  "invalid-path",
  "task-rejected",
  "unimplemented",
  "stale-revision",
  "no-such-orchestration",
  "ambiguous-orchestration",
  "not-approved",
  "preparation-expired",
  "publish-failed",
  "stale-token",
  "stale-preparation",
  "preparation-mismatch",
  "wrong-start-verb",
  "orchestration-title-in-use",
  "orchestration-id-required",
  "cwd-not-a-directory",
  "unsupported-platform",
  "unresolved",
  "busy",
  "trust-text-changed",
];

const SERVER_ERROR = "daemon returned error: ";

/** `message` without the client library's words and the labels in front of the deck's sentence; any other error as it is. */
export function startRefusalWords(message: string): string {
  if (!message.startsWith(SERVER_ERROR)) return message;
  let words = message.slice(SERVER_ERROR.length);
  for (;;) {
    const label = START_REFUSAL_LABELS.find((candidate) => words.startsWith(`${candidate}: `));
    if (label === undefined) return words;
    words = words.slice(label.length + 2);
  }
}
