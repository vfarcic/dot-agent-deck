import { describe, expect, it } from "vitest";
import { startRefusalWords } from "./startRefusal";

describe("a refused start's words (PRD #2828)", () => {
  /** Scenario: the deck refuses a start with a request's name or a code in front of its sentence. Only the sentence is shown, and an error that is not the deck's answer is shown whole. */
  it("shows the deck's sentence alone", () => {
    expect(startRefusalWords("daemon returned error: start-agent: This agent is already back.")).toBe("This agent is already back.");
    expect(startRefusalWords("daemon returned error: publish-failed: /p/.dot-agent-deck could not be created")).toBe("/p/.dot-agent-deck could not be created");
    expect(startRefusalWords("daemon returned error: spawn failed: no such file")).toBe("spawn failed: no such file");
    expect(startRefusalWords("start-agent: no answer from the daemon")).toBe("start-agent: no answer from the daemon");
  });
});
