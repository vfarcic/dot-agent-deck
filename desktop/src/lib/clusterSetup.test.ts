import { describe, expect, it } from "vitest";
import COMMANDS from "./cluster-setup-commands.json";
import { fixtureStartsKnownAgent } from "./clusterSetup";

describe("the browser preview's reader of a start command (PRD #2662)", () => {
  /// Scenario: Ask the preview's reader about each command of the file the deck's own reader is tested with, as macOS and Linux read it and as Windows does. It accepts the ones that start an agent, package runners included, and refuses the rest.
  it.each([["posix", false], ["windows", true]] as const)("desktop/cluster-setup/011: gives the deck's own answer for the shared cases (%s)", (system, windows) => {
    for (const command of COMMANDS[system].starts) expect(fixtureStartsKnownAgent(command, windows), command).toBe(true);
    for (const command of COMMANDS[system].refused) expect(fixtureStartsKnownAgent(command, windows), command).toBe(false);
  });
});
