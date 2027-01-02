import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { actionErrorFrom, StopRefusedError } from "./actionError";
import { STOP_ANYWAY_HINT, STOP_REFUSED_TITLE, stopRefusalFrom } from "./stopDaemon";

/**
 * PRD #1790 review R10 — a refused Stop reads the same in both clients
 * (CLAUDE.md rule 22). The TUI's Stop dialog and the desktop's Stop daemon
 * dialog show the daemon's summary and each agent's line, built once in
 * `src/daemon_stop.rs`; the title and the way to stop anyway are copied here
 * and pinned to that file.
 */
const rust = readFileSync(resolve("../src/daemon_stop.rs"), "utf8");

function rustString(name: string): string | undefined {
  const match = rust.match(new RegExp(`pub const ${name}: &str =\\s*"((?:[^"\\\\]|\\\\.)*)";`));
  return match === null ? undefined : JSON.parse(`"${match[1]}"`) as string;
}

describe("a refused Stop in the TUI's words", () => {
  /** Scenario: the title and the stop-anyway line the desktop shows for a refused Stop daemon are read from the Rust module the TUI's Stop dialog uses, and match word for word. */
  it("copies the title and the stop-anyway line from the Rust module", () => {
    expect(rustString("STOP_REFUSED_TITLE"), "src/daemon_stop.rs defines STOP_REFUSED_TITLE").toBeDefined();
    expect(rustString("STOP_ANYWAY_HINT"), "src/daemon_stop.rs defines STOP_ANYWAY_HINT").toBeDefined();
    expect(STOP_REFUSED_TITLE).toBe(rustString("STOP_REFUSED_TITLE"));
    expect(STOP_ANYWAY_HINT).toBe(rustString("STOP_ANYWAY_HINT"));
    expect(STOP_ANYWAY_HINT).toContain("dot-agent-deck daemon stop --force");
  });

  /** Scenario (PRD #2829): the daemon that refused is on another machine, where the command has to run: here it would stop this machine's daemon. The hint names that machine before the command, which stays as it is. */
  it("says where to run the command for a daemon on another machine", () => {
    const hint = stopRefusalFrom(new StopRefusedError("refused", "refused", []), "deck-1", "build-box")?.hint;
    expect(hint).toBe(`This daemon is not on this machine, so run the command on build-box. ${STOP_ANYWAY_HINT}`);
  });

  /** Scenario (PRD #2829): the daemon on another machine did not answer whether a stop is safe, so the refusal brings a hint of its own. That machine is named before it too, and the hint stays whole. */
  it("says where to run the command of a hint the refusal brings", () => {
    const own = rustString("STOP_UNCHECKED_HINT")!;
    const refused = new StopRefusedError("refused", "refused", [], own);
    expect(stopRefusalFrom(refused, "deck-1", "build-box")?.hint).toBe(`This daemon is not on this machine, so run the command on build-box. ${own}`);
    expect(stopRefusalFrom(refused, "deck-1")?.hint).toBe(own);
  });

  /** Scenario: the crate rejects a refused Stop daemon with its summary and agent lines as data; the webview turns that into the dialog's refusal, and any other rejection stays what it was. */
  it("turns the crate's refusal into the dialog's, and nothing else", () => {
    const summary = "daemon has 1 managed agent(s) running; pass --force to terminate them";
    const cause = actionErrorFrom({ message: `${summary}\ncoder — will not come back\n${STOP_ANYWAY_HINT}`, summary, stopHeldBy: ["coder — will not come back", 7] });
    expect(cause).toBeInstanceOf(StopRefusedError);
    expect((cause as StopRefusedError).message).toContain(STOP_ANYWAY_HINT);
    expect(stopRefusalFrom(cause)).toEqual({ title: STOP_REFUSED_TITLE, summary, lines: ["coder — will not come back"], hint: STOP_ANYWAY_HINT });

    expect(actionErrorFrom("deck refused")).toBe("deck refused");
    expect(stopRefusalFrom(new Error("daemon returned error: no such agent"))).toBeUndefined();
    expect(stopRefusalFrom("deck refused")).toBeUndefined();
  });
});
