import { describe, expect, it } from "vitest";
import { actionErrorFrom, UnsavedWorkError } from "./actionError";
import { workFromDto, workLine } from "./agentWork";

describe("substrate/work/002: the line about an agent's work", () => {
  const now = new Date(2026, 11, 12, 12, 0, 0).getTime();
  const at = (secondsAgo: number) => Math.floor(now / 1000) - secondsAgo;

  /** Scenario: the line is worked out for work saved just now, minutes, hours and days ago, for work that stopped being saved today and the day before, and for an agent with no work. Its words are the TUI card's (`work_002_the_cards_line_says_what_became_of_the_work` in `src/agent_pty.rs`). */
  it("words it as the TUI's card does", () => {
    expect(workLine({ workSavedAt: at(5) }, now)).toEqual({ text: "Work saved just now", failed: false });
    expect(workLine({ workSavedAt: at(150) }, now)?.text).toBe("Work saved 2m ago");
    expect(workLine({ workSavedAt: at(7300) }, now)?.text).toBe("Work saved 2h ago");
    expect(workLine({ workSavedAt: at(200_000) }, now)?.text).toBe("Work saved 2d ago");
    expect(workLine({ workSavedAt: at(1200), workError: "the link is down" }, now)).toEqual({ text: "Work not saved since 11:40: the link is down", failed: true });
    expect(workLine({ workSavedAt: at(86_400), workError: "x" }, now)?.text).toBe("Work not saved since 2026-12-11 12:00: x");
    expect(workLine({ workError: "x" }, now)?.text).toBe("Work not saved: x");
    expect(workLine({}, now)).toBeUndefined();
  });

  it("takes only a time and a reason from the deck", () => {
    expect(workFromDto(12, "why")).toEqual({ workSavedAt: 12, workError: "why" });
    expect(workFromDto(null, null)).toEqual({});
    expect(workFromDto("12", "  ")).toEqual({});
    expect(workFromDto(-1, undefined)).toEqual({});
  });

  it("reads the crate's refusal of a close that would lose work", () => {
    const refusal = actionErrorFrom({ message: "A. B.", unsavedWork: ["A.", "B."], lostBy: ["a", "b"] });
    expect(refusal).toBeInstanceOf(UnsavedWorkError);
    expect((refusal as UnsavedWorkError).lost).toEqual(["A.", "B."]);
    expect((refusal as UnsavedWorkError).lostBy).toEqual(["a", "b"]);
    expect((refusal as UnsavedWorkError).alsoFailed).toBeUndefined();
    expect(actionErrorFrom({ message: "A.", unsavedWork: [] })).not.toBeInstanceOf(UnsavedWorkError);
  });

  /** Scenario: the crate refuses an orchestration's close for one role's unsaved work while another role's stop failed otherwise. The app reads both: the question about the work, and the other failure for its error line. */
  it("keeps what else failed beside the unsaved work", () => {
    const refusal = actionErrorFrom({ message: "A. could not confirm stop for 1 of 2 role(s): b (gone)", unsavedWork: ["A."], lostBy: ["a"], alsoFailed: "could not confirm stop for 1 of 2 role(s): b (gone)" });
    expect(refusal).toBeInstanceOf(UnsavedWorkError);
    expect((refusal as UnsavedWorkError).lostBy).toEqual(["a"]);
    expect((refusal as UnsavedWorkError).alsoFailed).toBe("could not confirm stop for 1 of 2 role(s): b (gone)");
  });
});
