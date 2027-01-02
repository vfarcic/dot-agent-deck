import { afterEach, describe, expect, it } from "vitest";

import { commandsHere, commandsOnDeck } from "./cliProgram";
import { STOP_ANYWAY_HINT, stopRefusalFrom } from "./stopDaemon";
import { StopRefusedError } from "./actionError";
import { inboxNotice, INBOX_WORDS } from "./inboxWords";
import type { AgentInbox } from "../types";

const PROGRAM = String.raw`C:\"Users\me\AppData\Local\DOT Deck\dot-agent-deck.exe"`;

afterEach(() => { delete window.__DOT_AGENT_DECK_CLI__; });

describe("the command a person is told to run", () => {
  /** Scenario: only the app is installed, so a sentence names the app's own copy of the command, and nothing else in it changes. */
  it("names the app's own copy where the command is not on PATH", () => {
    window.__DOT_AGENT_DECK_CLI__ = { program: PROGRAM, deckId: "here" };
    expect(commandsHere(STOP_ANYWAY_HINT)).toBe(`To stop anyway, run: ${PROGRAM} daemon stop --force`);
    expect(commandsHere("run `dot-agent-deck remote add` or `dot-agent-deck remote upgrade`")).toBe(`run \`${PROGRAM} remote add\` or \`${PROGRAM} remote upgrade\``);
    for (const untouched of [
      "the project's .dot-agent-deck.toml on that host",
      "github.com/vfarcic/dot-agent-deck to star",
      "/usr/bin/dot-agent-deck hooks install",
      "upgrade dot-agent-deck, then restart the agent",
    ]) expect(commandsHere(untouched)).toBe(untouched);
  });

  /** Scenario: the path has a dollar sign and an ampersand, which stay as they are. */
  it("takes the path as it is", () => {
    window.__DOT_AGENT_DECK_CLI__ = { program: "'/opt/$&/dot-agent-deck'", deckId: "here" };
    expect(commandsHere("dot-agent-deck daemon stop")).toBe("'/opt/$&/dot-agent-deck' daemon stop");
  });

  /** Scenario: the command is on PATH, or the page runs outside the app: the bare name stays. */
  it("keeps the bare name where it runs", () => {
    expect(commandsHere(STOP_ANYWAY_HINT)).toBe(STOP_ANYWAY_HINT);
    window.__DOT_AGENT_DECK_CLI__ = { program: "dot-agent-deck", deckId: "here" };
    expect(commandsHere(STOP_ANYWAY_HINT)).toBe(STOP_ANYWAY_HINT);
  });

  /** Scenario: the same refusal and the same card notice from this machine's deck and from another machine's: only the first names this machine's copy. */
  it("leaves another machine's commands alone", () => {
    window.__DOT_AGENT_DECK_CLI__ = { program: PROGRAM, deckId: "here" };
    expect(commandsOnDeck("dot-agent-deck daemon stop", "there")).toBe("dot-agent-deck daemon stop");
    expect(commandsOnDeck("dot-agent-deck daemon stop", undefined)).toBe("dot-agent-deck daemon stop");

    const refused = new StopRefusedError("refused", "refused", []);
    expect(stopRefusalFrom(refused, "here")?.hint).toContain(PROGRAM);
    expect(stopRefusalFrom(refused, "there")?.hint).toBe(STOP_ANYWAY_HINT);

    const inbox = { queued: 0, fetched: 0, integration: "refresh_failed" } as AgentInbox;
    expect(inboxNotice(inbox, "here")).toContain(`${PROGRAM} hooks install --agent opencode`);
    expect(inboxNotice(inbox, "there")).toBe(INBOX_WORDS.refreshFailed);
  });
});
