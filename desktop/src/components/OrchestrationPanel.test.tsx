import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { OrchestrationPanel } from "./ConfigurationPanels";
import type { DaemonResolvedProject } from "../types";

const PROJECT: DaemonResolvedProject = {
  path: "/home/dev/code/deck",
  displayPath: "/home/dev/code/deck",
  displayName: "deck",
  orchestrations: [{ name: "loop", displayName: "loop", default: true, roles: [{ name: "orchestrator", displayName: "orchestrator", start: true }] }],
  configRevision: "revision-1",
};

function panel(deckId: string, liveTitles: string[], onLaunch = vi.fn()) {
  return (
    <OrchestrationPanel
      open
      mode="live"
      project={PROJECT}
      onChooseProject={vi.fn()}
      onClose={vi.fn()}
      onLaunch={onLaunch}
      deckId={deckId}
      liveTitles={liveTitles}
    />
  );
}

describe("OrchestrationPanel run name", () => {
  /**
   * PR #1333 review. Scenario: the sheet is open on deck A, which runs
   * `deck-orchestrator-1`, so it suggests `-2`. A fleet tick on the SAME deck
   * that adds `-2` leaves the suggestion alone — the TUI suggests from one
   * snapshot, and the collision check covers the rest. Switching to deck B,
   * which runs nothing, recomputes the untouched suggestion against B's titles.
   */
  it("recomputes an untouched suggestion when the selected deck changes, not on every fleet tick", () => {
    const { rerender } = render(panel("deck-a", ["deck-orchestrator-1"]));
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-2");

    rerender(panel("deck-a", ["deck-orchestrator-1", "deck-orchestrator-2"]));
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-2");
    expect(screen.getByTestId("orchestration-title-taken")).toBeVisible();

    rerender(panel("deck-b", []));
    expect(screen.getByLabelText("Run name")).toHaveValue("deck-orchestrator-1");
    expect(screen.queryByTestId("orchestration-title-taken")).toBeNull();
  });
});

describe("OrchestrationPanel launch", () => {
  /**
   * Issue #824. Scenario: the sheet shows the orchestration's one role from
   * the project's config, and Activate hands the screen a launch that names
   * the orchestration, the project and how many roles it starts — no command
   * and no role list of its own, since the deck runs the configured ones.
   */
  it("launches the orchestration with no commands of its own", () => {
    const onLaunch = vi.fn();
    render(panel("deck-a", [], onLaunch));
    expect(screen.getByTestId("orchestration-roles")).toHaveTextContent("orchestratorSTART");
    fireEvent.click(screen.getByTestId("activate-orchestration"));
    expect(onLaunch).toHaveBeenCalledWith({ name: "loop", cwd: "/home/dev/code/deck", displayName: "loop", displayPath: "/home/dev/code/deck", displayTitle: "deck-orchestrator-1", roleCount: 1, rows: 32, cols: 120, configRevision: "revision-1" });
  });
});
