import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import * as words from "./interruptedWork";

/**
 * PRD #1790 review R1, R7 and audit A4 — the sentences the automatic restore
 * adds for a command that gives its agent a task, an old process the deck
 * cannot account for, and a saved workspace's start of an agent the deck is
 * bringing back or already brought back. The desktop's copies are pinned to
 * `src/interrupted_work.rs`, which the TUI and the CLI read (CLAUDE.md
 * rule 22).
 */
const rust = readFileSync(resolve("../src/interrupted_work.rs"), "utf8");

function rustString(name: string): string | undefined {
  const match = rust.match(new RegExp(`pub const ${name}: &str =\\s*"((?:[^"\\\\]|\\\\.)*)";`));
  return match === null ? undefined : JSON.parse(`"${match[1]}"`) as string;
}

describe("the automatic restore's later sentences", () => {
  /** Scenario: each sentence the automatic restore added for prompts, unknown old processes and duplicate starts is read from the Rust module and compared with the desktop's copy. */
  it("copies each Rust constant word for word", () => {
    for (const name of [
      "AUTO_RESTORE_COMMAND_PROMPT", "AUTO_RESTORE_OLD_PROCESS_UNKNOWN", "AUTO_RESTORE_PENDING", "AUTO_RESTORE_ALREADY_BACK",
      "AUTO_RESTORE_NO_LONGER_LISTED",
    ]) {
      expect(rustString(name), `src/interrupted_work.rs defines ${name}`).toBeDefined();
      expect((words as unknown as Record<string, string>)[name], name).toBe(rustString(name));
    }
    expect(words.AUTO_RESTORE_ALREADY_BACK).toBe("This agent is already back after the deck restarted.");
  });

  /** Scenario: an agent the automatic restore left because its command gives it a task, or because its old process could not be accounted for, reads in an item's details with the automatic sentence, not the manual action's. */
  it("explains a prompt and an unknown old process in an item's details", () => {
    const outcomes = [
      { attempt: "r/prompted", outcome: "not_restored", reason: "command-prompt" },
      { attempt: "r/legacy", outcome: "not_restored", reason: "old-process-unknown" },
    ];
    expect(words.autoOutcomeDetail(outcomes, "r/prompted")).toBe(`${words.AUTO_RESTORE_OUTCOME_NOT_RESTORED} ${words.AUTO_RESTORE_COMMAND_PROMPT}`);
    expect(words.autoOutcomeDetail(outcomes, "r/legacy")).toBe(`${words.AUTO_RESTORE_OUTCOME_NOT_RESTORED} ${words.AUTO_RESTORE_OLD_PROCESS_UNKNOWN}`);
    expect(words.restoreRefusalSentence("command-prompt")).toContain("gives it a task");
  });

  /** Scenario: a team member the automatic restore left because its item was no longer listed (issue #2780) reads in the restart notice and an item's details with the sentence saying why and what to do, not the lookup error "No interrupted item has that id, name or branch". */
  it("explains a member whose item left the list before the restore came to it", () => {
    const outcomes = [{ attempt: "r/coder", name: "coder", outcome: "not_restored", reason: "no-longer-listed", message: "ignored" }];
    expect(words.autoOutcomeReason(outcomes[0])).toBe(words.AUTO_RESTORE_NO_LONGER_LISTED);
    expect(words.autoOutcomeDetail(outcomes, "r/coder")).toBe(`${words.AUTO_RESTORE_OUTCOME_NOT_RESTORED} ${words.AUTO_RESTORE_NO_LONGER_LISTED}`);
    expect(words.AUTO_RESTORE_NO_LONGER_LISTED).not.toContain(words.REFUSED_NOT_LISTED);
  });

  /** Scenario: a dismissal the daemon refuses because it is still bringing that item back after its restart (issue #2780) says so, for Dismiss and for Dismiss all. */
  it("says a dismissal waits for the agents the deck is bringing back", () => {
    const refused = { dismissed: [], refused: [{ id: "w-team", refusal: { reason: "being-restored", message: "ignored" } }] };
    expect(words.dismissMessage(refused)).toBe(words.REFUSED_BEING_RESTORED);
  });
});
