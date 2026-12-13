import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { VOICE_ACTIONS } from "./voiceActions";

const source = readFileSync(resolve("src-tauri/src/voice/commands.toml"), "utf8");
const rows = source.split(/^\[\[commands\]\]\s*$/m).slice(1).map((chunk) => {
  const value = (key: string) => chunk.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"))?.[1] ?? "";
  const list = (key: string) => [...(chunk.match(new RegExp(`^${key}\\s*=\\s*\\[([^\\]]*)\\]`, "m"))?.[1] ?? "").matchAll(/"([^"]*)"/g)].map((match) => match[1]);
  return { id: value("id"), invoke: value("invoke"), description: value("description"), requires: list("requires"), mustName: list("must_name") };
});

describe("desktop/control-plane — one-time stop permission", () => {
  /// Scenario: Read the shipping voice table and registry for each answer to the open stop-deck question. Both choices have a callable voice action and require the open permission dialog, so their buttons can be spoken.
  it.each(["keep_deck_stop_to_me", "let_agents_stop_deck"])("desktop/control-plane/001: %s is a voice-enabled dialog answer", (id) => {
    const row = rows.find((candidate) => candidate.id === id);
    expect(row, "the design's answer row must exist").toBeDefined();
    expect(row!.requires, "answers require the displayed question").not.toHaveLength(0);
    const action = (VOICE_ACTIONS as unknown as Record<string, { voice?: boolean; run?: unknown }>)[row!.invoke];
    expect(action, `${id} must resolve to the shared action registry`).toBeDefined();
    expect(action!.voice).toBe(true);
    expect(action!.run).toBeTypeOf("function");
    expect(action).not.toHaveProperty("no_voice");
  });

  /// Scenario: Inspect the two consent rows' conjunctive word guards. Neither a bare stop nor a bare close satisfies either answer guard, preserving stop-agent and dismiss-without-answer behavior.
  it.each(["keep_deck_stop_to_me", "let_agents_stop_deck"])("desktop/control-plane/002: bare stop or close cannot answer %s", (id) => {
    const row = rows.find((candidate) => candidate.id === id);
    expect(row, "the consent row must exist").toBeDefined();
    expect(row!.mustName.length, "a consent answer must name its object").toBeGreaterThan(0);
    expect(`${id} ${row!.description}`).toMatch(/deck/i);
    expect(`${id} ${row!.description}`).toMatch(/agents?/i);
    for (const bare of ["stop", "close"]) {
      expect(row!.mustName.some((phrase) => bare.includes(phrase.toLowerCase())), `${bare} must not satisfy the answer guard`).toBe(false);
    }
  });
});
