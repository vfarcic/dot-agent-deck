import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import * as identity from "./agentIdentity";
import { VOICE_ACTIONS } from "./voiceActions";

const sentences: Record<string, string> = {
  AUTO_RESTORE_RUNNING: "Bringing agents back after the restart…",
  AUTO_RESTORE_HELD: "The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.",
  AUTO_RESTORE_CONVERSATIONS: "Back with their conversations, waiting for you",
  AUTO_RESTORE_STARTED_OVER: "Started over without their conversations",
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

describe("saved task voice action", () => {
  /** Scenario: saying Send saved task invokes the same action the card button uses, with the selected agent as its target. */
  it("dispatches the saved task and registers a voice phrase", () => {
    type Entry = { voice: boolean; run: (context: unknown, target: unknown) => unknown };
    const entry = (VOICE_ACTIONS as unknown as Record<string, Entry>).sendSavedTask;
    expect(entry, "Send saved task must be in VOICE_ACTIONS").toBeDefined();
    expect(entry.voice).toBe(true);
    const sendSavedTask = vi.fn();
    const target = { deckId: "deck-a", agentId: "restored-unit-050", incarnation: "process-a" };
    entry.run({ sendSavedTask }, target);
    expect(sendSavedTask).toHaveBeenCalledWith(target);
    const commands = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
    expect(commands).toMatch(/id\s*=\s*"send_saved_task"/);
    expect(commands).toMatch(/invoke\s*=\s*"sendSavedTask"/);
    const fixtures = readFileSync(resolve("src-tauri/src/voice/phrase_fixtures.toml"), "utf8");
    const phrase = fixtures.split("[[fixtures]]").find((row) => row.includes('utterance = "send saved task"') && row.includes('screen = "overview"'));
    expect(phrase, "the spoken Send saved task phrase must have a fixture").toBeDefined();
    expect(phrase).toContain('action = "send_saved_task"');
    expect(phrase).toContain('outcome = "dispatch"');
  });
});
