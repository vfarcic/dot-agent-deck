import { expect, it } from "vitest";
import { RESTORE_WARNING_LEAD, restoreWarningText } from "./restoreWarning";

/// Scenario: the tile's restore-warning row is built from the daemon's reason: the TUI card's lead and the reason, and nothing for an absent or blank reason (PRD #1790 PR C).
it("words a restore warning as the TUI card does, and nothing without a reason", () => {
  expect(RESTORE_WARNING_LEAD).toBe("Won't come back after a restart:");
  expect(restoreWarningText("it was started outside the deck's launcher.")).toBe("Won't come back after a restart: it was started outside the deck's launcher.");
  expect(restoreWarningText(undefined)).toBeUndefined();
  expect(restoreWarningText("  ")).toBeUndefined();
});
