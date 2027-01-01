import { describe, expect, it } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import words from "../../../tests/fixtures/inbox-display.json";
import type { AgentSession, SendResult } from "../types";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { agentStatusInputReason, SANDBOX_KEPT_NOTICE, SANDBOX_LOST_NOTICE, START_AGAIN_NOTICE, START_FAILED_NOTICE, START_LARGER_NOTICE, terminalInputState, unreachableDeckTerminalState } from "./terminalInput";
import { displayActivity } from "./displayText";

/** A real fixture agent with only the two fields this derivation reads moved. */
function pane(writeLease: AgentSession["writeLease"], status: AgentSession["status"] = "running"): AgentSession {
  return { ...createFixtureSnapshot("connected").agents[0], writeLease, status };
}

describe("terminalInputState", () => {
  /**
   * Scenario: an agent on a cluster deck whose start failed for good (PRD
   * #2662 M9a) is listed with its card line, though its lease still reads
   * live. Its terminal takes no input and says, in the TUI pane's own words,
   * that the agent did not start and that closing it starts over.
   */
  it("reads an agent whose start failed as not started, in the TUI's words", () => {
    const agent = { ...pane("write"), startFailedLine: "Did not start: the cluster has no room for the agent" };
    expect(terminalInputState(agent)).toEqual({ state: undefined, readOnly: true, tone: "blocked", notice: START_FAILED_NOTICE });
    const tui = readFileSync(resolve("../src/embedded_pane.rs"), "utf8");
    expect(tui.replace(/\s+/g, " ")).toContain(`pub const START_FAILED_MESSAGE: &str = ${JSON.stringify(START_FAILED_NOTICE)};`);
  });

  /**
   * Scenario: the same agent, where the window offers to start it again (PRD
   * #2662 M9h). Its terminal names Start again and its key, in the TUI pane's
   * own words, instead of closing it to start over.
   */
  it("names Start again and its key where it is offered, in the TUI's words", () => {
    const agent = { ...pane("write"), startFailedLine: "Did not start: the cluster has no room for the agent" };
    expect(terminalInputState(agent, true)).toEqual({ state: undefined, readOnly: true, tone: "blocked", notice: START_AGAIN_NOTICE });
    const words = /pub const START_AGAIN_MESSAGE: &str = "([^"]+)";/.exec(readFileSync(resolve("../src/embedded_pane.rs"), "utf8").replace(/\s+/g, " "));
    expect(words?.[1].replace("{key}", "t")).toBe(START_AGAIN_NOTICE);
  });

  /**
   * Scenario: an agent on a cluster deck ended without being closed and its
   * sandbox was kept (PRD #2662 M9b), though its lease still reads live. Its
   * terminal takes no input and says, in the TUI pane's own words, that the
   * agent ended, its sandbox was kept, and closing it deletes the sandbox.
   */
  it("reads an agent that ended with its sandbox kept as over, in the TUI's words", () => {
    const agent = { ...pane("write"), keptLine: "Ended: the agent exited by itself. Its sandbox was kept, with its clone and files. Close the agent to delete it." };
    expect(terminalInputState(agent)).toEqual({ state: undefined, readOnly: true, tone: "blocked", notice: SANDBOX_KEPT_NOTICE });
    const tui = readFileSync(resolve("../src/embedded_pane.rs"), "utf8");
    expect(tui.replace(/\s+/g, " ")).toContain(`pub const SANDBOX_KEPT_MESSAGE: &str = ${JSON.stringify(SANDBOX_KEPT_NOTICE)};`);
  });

  /**
   * Scenario: an agent ended with its sandbox (PRD #2662 M9i). Its terminal
   * takes no input and says, in the TUI pane's own words, that the sandbox is
   * gone; where it may be started again with more memory, it names that and
   * its key instead.
   */
  it("reads an agent whose sandbox ended with it as over, in the TUI's words", () => {
    const agent = { ...pane("write"), keptLine: "Stopped: it used more than its 8Gi of memory. What it had not pushed is lost.", sandboxLost: true };
    const over = { state: undefined, readOnly: true, tone: "blocked" };
    expect(terminalInputState(agent)).toEqual({ ...over, notice: SANDBOX_LOST_NOTICE });
    expect(terminalInputState(agent, true)).toEqual({ ...over, notice: START_LARGER_NOTICE });
    const tui = readFileSync(resolve("../src/embedded_pane.rs"), "utf8").replace(/\s+/g, " ");
    expect(tui).toContain(`pub const SANDBOX_LOST_MESSAGE: &str = ${JSON.stringify(SANDBOX_LOST_NOTICE)};`);
    expect(tui).toContain(`pub const START_LARGER_MESSAGE: &str = ${JSON.stringify(START_LARGER_NOTICE.replace("Press t on", "Press {key} on"))};`);
  });

  /**
   * Scenario: a running agent whose daemon-reported lease says the pane is
   * live. The terminal accepts input, claims the delivered state, and says
   * nothing — an input that works needs no sentence beside it.
   */
  it("accepts input on a live pane and shows no notice", () => {
    expect(terminalInputState(pane("write"))).toEqual({ state: "applied", readOnly: false, tone: "open" });
  });

  /**
   * Scenario: the daemon declared no `live_target` at all, so the desktop crate
   * omits the key and the bridge reads it as `unknown`. That is the LEGACY LIVE
   * default — every native PTY historically declared none — so the input stays
   * open rather than being blocked on a missing field.
   */
  it("treats an unknown lease as writable, because absence is the legacy live default", () => {
    expect(terminalInputState(pane("unknown"))).toEqual({ state: "applied", readOnly: false, tone: "open" });
  });

  /**
   * Scenario: the two conditions the snapshot alone proves. Each disables the
   * terminal and states the reason in the words the TUI shows when you try to
   * type into the same card: the shared fixture's `inputUnavailable`
   * (CLAUDE.md rule 22, merge review U3-2).
   */
  it.each([
    ["read", "history-only", words.inputUnavailable["history-only"]],
    ["none", "no-live-target", words.inputUnavailable.none],
  ] satisfies [AgentSession["writeLease"], SendResult, string][])(
    "blocks a %s lease as %s with the TUI's words",
    (writeLease, state, notice) => {
      expect(terminalInputState(pane(writeLease))).toEqual({
        state,
        readOnly: true,
        tone: "blocked",
        notice,
      });
    },
  );

  /**
   * Scenario: the three agent statuses that had no work in progress to type at
   * before this change, and still do not. The terminal is disabled and carries
   * the status sentence, and no `data-input-state` is claimed — nothing here
   * says anything about the pane's lease.
   */
  it.each([
    ["queued", "This agent has not started yet."],
    ["passed", "This agent has finished its work."],
    ["stopped", "This agent is stopped."],
  ] satisfies [AgentSession["status"], string][])("blocks a %s agent on the status gate alone", (status, notice) => {
    expect(terminalInputState(pane("write", status))).toEqual({ state: undefined, readOnly: true, tone: "blocked", notice });
    expect(agentStatusInputReason(pane("write", status))).toBe(notice);
  });

  /**
   * Scenario: an agent that is both finished and paneless. The pane's own fact
   * wins, because "this agent has no live terminal" is what explains why typing
   * cannot work — which is what #1042 asked the terminal to say.
   */
  it("prefers the pane's reason over the status gate when both apply", () => {
    expect(terminalInputState(pane("read", "passed"))).toMatchObject({ state: "history-only", readOnly: true });
  });

  /**
   * Scenario: a running agent nothing has been submitted to. `needs_input`,
   * `idle` and `failed` are not gate statuses — an agent that failed a check still owns a
   * live pane the operator may want to talk to.
   */
  it.each(["running", "needs_input", "idle", "failed"] satisfies AgentSession["status"][])("leaves a %s agent's input open", (status) => {
    expect(terminalInputState(pane("write", status))).toMatchObject({ readOnly: false });
  });
});

/**
 * PRD #1105's no-terminal sentence, and issue #1143's staleness clause on the
 * end of it.
 *
 * # Why the clause is asserted here rather than only through the pane
 *
 * `AgentPaneNoTerminal.test.tsx` drives the real pane and proves a real instant
 * reaches this function — it reads the ISO hover off the DOM — but it cannot
 * pin the WORDING to an exact age without freezing the clock around a render,
 * which is a second thing to keep true for no gain. The age is injected here
 * instead, so the sentence is asserted verbatim at three ages and once with no
 * held record at all.
 */
describe("unreachableDeckTerminalState", () => {
  const DECK = "dev@build-box";

  /**
   * Scenario: the pane's deck has no live link and nothing is being held for
   * it — the app has never had a record for this agent. The sentence names the
   * deck, repeats that daemon's own account of the failure, and says what would
   * change it. It claims nothing about a record, because there is none.
   */
  it("names the daemon and repeats its own failure, with no staleness clause", () => {
    const state = unreachableDeckTerminalState(DECK, "No daemon is listening on the configured socket.");

    expect(state.reason).toBe("unreachable-deck");
    expect(state.notice).toBe(
      "No terminal here: the desktop has no live connection to dev@build-box, so there is nothing to attach to. " +
        "No daemon is listening on the configured socket. The terminal appears on its own once that daemon answers again.",
    );
    // No age to date, so no hover either: a `title` with nothing behind it is a
    // hover that opens on an empty tooltip.
    expect(state.noticeTitle).toBeUndefined();
    expect(state.notice).not.toMatch(/last reported/);
  });

  /**
   * Scenario: the daemon reported nothing at all about why it is not answering.
   * The sentence drops the detail rather than leaving a dangling gap, and the
   * rest is unchanged.
   */
  it("drops the daemon's detail when it gave none", () => {
    expect(unreachableDeckTerminalState(DECK).notice).toBe(
      "No terminal here: the desktop has no live connection to dev@build-box, so there is nothing to attach to. " +
        "The terminal appears on its own once that daemon answers again.",
    );
  });

  /**
   * Scenario: the pane is rendering a record the daemon gave at three different
   * distances in the past. Each reads as a past report in the app's own
   * relative vocabulary — the same buckets the overview's last-activity column
   * uses, rather than a second set — and carries the exact instant for the
   * hover.
   *
   * `just now` is in the table on purpose: it is the reading a daemon that has
   * only this second stopped answering produces, and the sentence has to parse
   * for it as well as for `2h ago`.
   */
  it.each([
    [0, "just now"],
    [4 * 60_000, "4m ago"],
    [2 * 60 * 60_000, "2h ago"],
  ])("dates a held record reported %dms ago as %s", (elapsed, label) => {
    const now = 1_700_000_000_000;
    const state = unreachableDeckTerminalState(DECK, "Deck stopped answering.", displayActivity(now - elapsed, now));

    expect(state.notice).toContain(
      `The rest of this pane is what dev@build-box last reported ${label}, and nothing in it is being updated.`,
    );
    expect(state.noticeTitle).toBe(new Date(now - elapsed).toISOString());
  });
});
