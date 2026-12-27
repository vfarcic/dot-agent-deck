import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import * as identity from "./agentIdentity";

const sentences: Record<string, string> = {
  AUTO_RESTORE_RUNNING: "Bringing agents back after the restart…",
  AUTO_RESTORE_HELD: "The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.",
  AUTO_RESTORE_CONVERSATIONS: "Back with their conversations, waiting for you",
  AUTO_RESTORE_STARTED_OVER: "Started over without their conversations",
  AUTO_RESTORE_WAITING: "Started, and waiting for your answer in their panes before they continue",
  AUTO_RESTORE_NOT_RESTORED: "Not brought back",
  FORECAST_CONVERSATION: "back with its conversation, waiting for you",
  FORECAST_START_OVER: "starts over without its conversation; its saved task is not sent",
  FORECAST_NONE: "will not come back",
};

describe("automatic restore wording", () => {
  /** Scenario: the desktop notice and restart dialogs use the same sentences as the Rust TUI, including the crash-loop hold. */
  it.each(Object.entries(sentences))("mirrors Rust's %s", (name, sentence) => {
    const rust = readFileSync(resolve("../src/interrupted_work.rs"), "utf8");
    const strings = new Map(Array.from(rust.matchAll(/pub const ([A-Z_]+): &str =\s*"((?:[^"\\]|\\.)*)";/g),
      (match) => [match[1], JSON.parse(`"${match[2]}"`) as string]));
    expect(strings.get(name), `shared Rust constant ${name}`).toBe(sentence);
    expect((identity as unknown as Record<string, unknown>)[name]).toBe(sentence);
  });
});
