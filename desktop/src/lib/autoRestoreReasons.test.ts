import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import * as identity from "./agentIdentity";
import * as words from "./interruptedWork";

/**
 * PRD #1790 review R12 — the automatic restore says why, in both clients, in
 * the same words: each reason's sentence, the notice's reasons, a forecast
 * line's reason and an item's details. The desktop's copies are pinned to
 * `src/interrupted_work.rs`, which the TUI and the CLI read (CLAUDE.md rule
 * 22).
 */
const rust = readFileSync(resolve("../src/interrupted_work.rs"), "utf8");

function rustStrings(): Map<string, string> {
  const found = new Map<string, string>();
  for (const match of rust.matchAll(/pub const ([A-Z_]+): &str =\s*"((?:[^"\\]|\\.)*)";/g)) {
    found.set(match[1], JSON.parse(`"${match[2]}"`) as string);
  }
  return found;
}

const kebab = (variant: string) => variant.replace(/([a-z])([A-Z])/g, "$1-$2").toLowerCase();

describe("the automatic restore's reasons", () => {
  /** Scenario: every automatic-restore wording constant the desktop shows is read from the Rust module and compared with the desktop's copy. */
  it("copies each Rust constant word for word", () => {
    const strings = rustStrings();
    for (const name of [
      "AUTO_RESTORE_HELD", "AUTO_RESTORE_OFF", "AUTO_RESTORE_TOO_MANY", "AUTO_RESTORE_STORE_UNREADABLE", "AUTO_RESTORE_CONFIG_UNREADABLE",
      "AUTO_RESTORE_COMPUTER_RESTARTED", "AUTO_RESTORE_OUTCOME_STARTED_OVER", "AUTO_RESTORE_OUTCOME_NOT_RESTORED",
    ]) {
      expect(strings.has(name), `src/interrupted_work.rs defines ${name}`).toBe(true);
      expect((words as unknown as Record<string, string>)[name], name).toBe(strings.get(name));
    }
    expect(identity.SAVED_TASK_OTHER_PROCESS).toBe(strings.get("SAVED_TASK_OTHER_PROCESS"));
    expect(identity.AUTO_RESTORE_HELD).toBe(strings.get("AUTO_RESTORE_HELD"));
  });

  /** Scenario: every restore reason Rust names, the automatic restore's included, reads in the desktop with Rust's sentence, whether Rust writes it inline or through a constant. */
  it("gives every restore reason Rust's sentence", () => {
    const strings = rustStrings();
    const body = rust.split("pub fn restore_reason_sentence(")[1]?.split("\n}\n")[0] ?? "";
    const arms = [...body.matchAll(/RestoreReason::([A-Za-z]+)\s*=>\s*\{?\s*(?:"((?:[^"\\]|\\.)*)"|([A-Z_]+))/g)];
    const enumBody = rust.split("pub enum RestoreReason {")[1]?.split("\n}\n")[0] ?? "";
    const variants = [...enumBody.matchAll(/^\s{4}([A-Z][A-Za-z]+),?$/gm)].map((match) => match[1]);
    expect(variants).toContain("AutoTooMany");
    expect(arms.map((arm) => arm[1]).sort()).toEqual([...variants].sort());
    for (const [, variant, literal, constant] of arms) {
      const sentence = literal !== undefined ? JSON.parse(`"${literal}"`) as string : strings.get(constant);
      expect(sentence, variant).toBeDefined();
      expect(words.restoreReasonSentence(variant === "Unknown" ? "a-newer-reason" : kebab(variant)), variant).toBe(sentence);
    }
  });

  /** Scenario: the after-restart notice names why each agent was started over or left, one sentence per reason, as the TUI's does; a held notice says why it held. */
  it("builds the notice with each outcome's reason", () => {
    const status = {
      phase: "settled",
      outcomes: [
        { attempt: "r/planner", name: "planner", outcome: "restored" },
        { attempt: "r/helper", name: "helper", outcome: "started_over", reason: "agent-cannot-resume" },
        { attempt: "r/coder", name: "coder", outcome: "not_restored", reason: "computer-restarted" },
        { attempt: "r/tester", name: "tester", outcome: "not_restored", reason: "computer-restarted" },
        { attempt: "r/reviewer", name: "reviewer", outcome: "not_restored", reason: "not-resumed" },
        { attempt: "r/newer", name: "newer", outcome: "not_restored", reason: "a-newer-reason", message: "A newer daemon's sentence." },
      ],
    };
    expect(identity.autoRestoreNotice(status)).toBe(
      `${identity.AUTO_RESTORE_DECK_RESTARTED} ${identity.AUTO_RESTORE_CONVERSATIONS}: planner. `
      + `${identity.AUTO_RESTORE_STARTED_OVER}: helper. helper: ${words.restoreReasonSentence("agent-cannot-resume")} `
      + `${identity.AUTO_RESTORE_NOT_RESTORED}: coder, tester, reviewer, newer — ${identity.AUTO_RESTORE_SEE_LIST}. `
      + `coder, tester: ${words.AUTO_RESTORE_COMPUTER_RESTARTED} reviewer: ${words.restoreReasonSentence("not-resumed")} newer: A newer daemon's sentence.`,
    );
    // Issue #3029: an agent waiting for an answer is named in a list of its own, with no reason.
    expect(identity.autoRestoreNotice({ phase: "settled", outcomes: [{ attempt: "r/asks", name: "asks", outcome: "waiting", reason: "ignored" }] }))
      .toBe(`${identity.AUTO_RESTORE_DECK_RESTARTED} ${identity.AUTO_RESTORE_WAITING}: asks.`);
    // The Rust notice joins names and sentence the same way.
    expect(rust).toContain('parts.push(format!("{}: {sentence}", who.join(", ")));');
    expect(identity.autoRestoreNotice({ phase: "held", reason: "auto-held" })).toBe(words.AUTO_RESTORE_HELD);
    expect(identity.autoRestoreNotice({ phase: "held" })).toBe(words.AUTO_RESTORE_HELD);
    expect(identity.autoRestoreNotice({ phase: "held", reason: "auto-store-unreadable" })).toBe(words.AUTO_RESTORE_STORE_UNREADABLE);
    expect(identity.autoRestoreNotice({ phase: "held", reason: "auto-config-unreadable" })).toBe(words.AUTO_RESTORE_CONFIG_UNREADABLE);
  });

  /** Scenario: a restart's forecast line says why an agent starts over or does not come back, and nothing more for one that comes back, as the TUI's does. */
  it("builds a forecast line with its reason", () => {
    expect(identity.forecastLine("coder", { kind: "conversation" })).toBe(`coder — ${identity.FORECAST_CONVERSATION}`);
    expect(identity.forecastLine("coder", { kind: "start_over", reason: "agent-cannot-resume" }))
      .toBe(`coder — ${identity.FORECAST_START_OVER}. ${words.restoreReasonSentence("agent-cannot-resume")}`);
    expect(identity.forecastLine("coder", { kind: "none", reason: "auto-too-many" })).toBe(`coder — ${identity.FORECAST_NONE}. ${words.AUTO_RESTORE_TOO_MANY}`);
    expect(identity.forecastLine("coder", undefined)).toBe("coder");
    expect(rust).toContain('Some(reason) => format!("{label} — {said}. {}", restore_reason_sentence(reason)),');
  });

  /** Scenario: an agent whose card warns it was started outside the deck's launcher forecasts that it will not come back, for the reason its card gives (PRD #1790 PR C). */
  it("journal/restore/141 forecasts a launcher-warned agent as not coming back, for its card's reason", () => {
    expect(identity.forecastLine("coder", { kind: "none", reason: "outside-launcher" }))
      .toBe(`coder — ${identity.FORECAST_NONE}. It was not started through the deck's launcher.`);
    expect(rust).toContain('pub const FORECAST_OUTSIDE_LAUNCHER: &str = "It was not started through the deck\'s launcher.";');
  });

  /** Scenario: an agent left because another account can change its folder is told with the daemon's own sentence, which names the folder, as the TUI does. */
  it("names the folder another account can change", () => {
    const message = "`C:\\shop` can be changed by Authenticated Users, so the deck did not bring this agent back on its own.";
    const left = { attempt: "r/coder", outcome: "not_restored", reason: "folder-open" };
    expect(words.autoOutcomeReason({ ...left, message })).toBe(message);
    expect(words.autoOutcomeReason(left)).toBe(words.AUTO_RESTORE_FOLDER_OPEN);
    expect(rust).toContain(`pub const AUTO_RESTORE_REASON_FOLDER_OPEN: &str = "${left.reason}";`);
  });

  /** Scenario: an agent of a team left on a FAT disk is told with the daemon's own sentence, as the TUI does, and never to restore it, which the deck refuses there. */
  it("does not send a person to restore a team's agent on a FAT disk", () => {
    const message = "Refused: move the project to a disk formatted with NTFS: E:\\proj";
    const left = { attempt: "r/coder", outcome: "not_restored", reason: "team-folder" };
    expect(words.autoOutcomeReason({ ...left, message })).toBe(message);
    expect(words.autoOutcomeReason(left)).toBe(words.RESTORE_TEAM_FOLDER);
    expect(words.restoreReasonSentence(left.reason)).toBe(words.RESTORE_TEAM_FOLDER);
    expect(words.RESTORE_TEAM_FOLDER).not.toContain("Restore it");
    expect(rust).toContain(`pub const RESTORE_REASON_TEAM_FOLDER: &str = "${left.reason}";`);
    expect(rust).toContain(`pub const RESTORE_TEAM_FOLDER: &str = "${words.RESTORE_TEAM_FOLDER}";`);
  });

  /** Scenario: an item's details say what the automatic restore did with an agent it did not bring back with its conversation, and why, as the TUI's do. */
  it("builds an item's detail line", () => {
    const outcomes = [
      { attempt: "r/planner", outcome: "restored" },
      { attempt: "r/coder", outcome: "not_restored", reason: "auto-too-many" },
      { attempt: "r/helper", outcome: "started_over", reason: "agent-cannot-resume" },
    ];
    expect(words.autoOutcomeDetail(outcomes, "r/coder")).toBe(`${words.AUTO_RESTORE_OUTCOME_NOT_RESTORED} ${words.AUTO_RESTORE_TOO_MANY}`);
    expect(words.autoOutcomeDetail(outcomes, "r/helper")).toBe(`${words.AUTO_RESTORE_OUTCOME_STARTED_OVER} ${words.restoreReasonSentence("agent-cannot-resume")}`);
    expect(words.autoOutcomeDetail(outcomes, "r/planner")).toBeUndefined();
    expect(words.autoOutcomeDetail(undefined, "r/coder")).toBeUndefined();
  });
});
