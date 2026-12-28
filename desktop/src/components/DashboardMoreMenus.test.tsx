import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureFleet, createFixtureStartedAgent, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID } from "../data/fixture";
import { OVERVIEW_MODE_STORAGE_KEY, readOverviewMode } from "../lib/overviewMode";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { deckName, domIdentity } from "../lib/displayText";
import { DEFAULT_DESKTOP_FEATURES, type AgentSession, type DeckRuntimeState } from "../types";
import { AgentOverview } from "./AgentOverview";
import { dashboardMore, needsYouOnlyChecked, pressNeedsYouOnly } from "../test/needsYouMenu";

/*
 * PR #2491 decision 2026-11-25 — the top bar's ⋯ menu holds Needs you only,
 * and a chip beside Filter says while it is on. An agent needs you when its
 * status is needs input or blocked (issue #3013).
 */

type Listed = Record<string, AgentSession["status"]>;
const LOCAL: Listed = { lead: "running", coder: "needs_input", tester: "running", deep: "blocked", lone: "idle" };

function runtime({ local = LOCAL, remote, remoteAnswers = true }: { local?: Listed; remote?: Listed; remoteAnswers?: boolean } = {}): DeckRuntimeState {
  const [near, far] = createFixtureFleet("fleet");
  const agentsOf = (listed: Listed, daemonId: string) => Object.entries(listed).map(([name, status], at) => ({ ...createFixtureStartedAgent({ id: String(at + 1), daemonId, displayName: name, command: "claude", cwd: "/w" }), status }));
  const fleet = [{ ...near, agents: agentsOf(local, FIXTURE_DAEMON_ID) }];
  if (remote) fleet.push({ ...far, connection: { ...far.connection, status: remoteAnswers ? far.connection.status : "disconnected" }, agents: agentsOf(remote, FIXTURE_REMOTE_DAEMON_ID) });
  return {
    mode: "fixture", snapshot: fleet[0], fleet, terminalData: {}, clearError: vi.fn(), runAction: vi.fn(),
    sendTerminalInput: vi.fn(async () => undefined), resizeTerminal: vi.fn(async () => undefined), setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    getSettings: vi.fn(), saveSettings: vi.fn(), testEndpoint: vi.fn(),
    setZoom: vi.fn(async (level: number) => level), desktopFeatures: { ...DEFAULT_DESKTOP_FEATURES },
  } as unknown as DeckRuntimeState;
}

/** The Table's rows on screen, by agent name, sorted. */
const tableRows = () => screen.queryAllByRole("row", { name: /^Open .* agent$/ }).map((row) => row.getAttribute("aria-label")!.replace(/^Open (.*) agent$/, "$1")).sort();
const daemonSection = (deckId: string) => screen.getAllByTestId("daemon-group").find((node) => node.getAttribute("data-daemon-id") === domIdentity(deckId))!;

beforeEach(() => {
  window.localStorage.clear();
  act(() => setDashboardFilter(clearDashboardFilter()));
});
afterEach(() => {
  cleanup();
  window.localStorage.clear();
  act(() => setDashboardFilter(clearDashboardFilter()));
});

describe("the Dashboard's ⋯ menu", () => {
  /// Scenario: look at the top bar, open its ⋯ menu and press Needs you only. The ⋯ counts the two agents that need you; the Table then lists only the one that needs input and the one that is blocked, and a chip beside Filter says so. Pressing the chip brings every row back.
  it("desktop/dashboard-view/001: Needs you only keeps the agents that need input or are blocked, and the chip turns it off", () => {
    render(<AgentOverview runtime={runtime()} onNavigate={vi.fn()} />);
    const more = dashboardMore();
    expect(more).toHaveAttribute("aria-haspopup", "menu");
    expect(more.closest(".more-menu")!.previousElementSibling, "right of Refresh").toBe(screen.getByTestId("overview-refresh"));
    expect(screen.getByTestId("overview-needs-you-count").textContent).toBe("2");
    expect(more).toHaveAccessibleDescription("2 agents need you");
    const all = Object.keys(LOCAL).sort();
    expect(tableRows()).toEqual(all);

    expect(screen.queryByTestId("needs-you-chip")).toBeNull();
    pressNeedsYouOnly();
    expect(needsYouOnlyChecked()).toBe(true);
    expect(tableRows()).toEqual(["coder", "deep"]);
    const chip = screen.getByTestId("needs-you-chip");
    expect(chip).toHaveAccessibleName("Needs you only: show every agent");
    expect(chip.closest(".top-actions")).not.toBeNull();

    fireEvent.click(chip);
    expect(screen.queryByTestId("needs-you-chip")).toBeNull();
    expect(needsYouOnlyChecked()).toBe(false);
    expect(tableRows()).toEqual(all);
  });

  /// Scenario: a cluster deck lists an agent that did not start, one that ended with its sandbox kept, one with an ordinary error, and a team role that did not start. The ⋯ counts the first two and the role, and Needs you only shows them and leaves the ordinary error out. A role that ended on a deck on a machine is not counted.
  it("desktop/dashboard-view/007: agents that did not start or ended in the cluster need you", () => {
    const { snapshot, ...rest } = runtime({ local: { lead: "running", refused: "failed", gone: "failed", broken: "failed" } });
    const agents = snapshot.agents.map((agent) => ({
      ...agent,
      ...(agent.displayName === "refused" ? { startFailedLine: "Did not start: the cluster has no room for the agent" } : {}),
      ...(agent.displayName === "gone" ? { keptLine: "Ended: the agent exited by itself. Its sandbox was kept, with its clone and files. Close the agent to delete it." } : {}),
    }));
    const role = (roleIndex: number, roleName: string, placement?: string) => ({
      paneId: `ended-${roleIndex}`, agentId: `9${roleIndex}`, roleIndex, roleName, orchestrationId: "team-1", orchestrationName: "feature",
      reason: "its command exited (code 1)", headline: `${roleName} exited: its command exited (code 1)`, lastOutput: [], ...(placement ? { placement } : {}),
    });
    const deck = { ...snapshot, agents, endedRoles: [role(0, "planner", "Substrate · start failed"), role(1, "reviewer")] };
    render(<AgentOverview runtime={{ ...rest, snapshot: deck, fleet: [deck] }} onNavigate={vi.fn()} />);
    const endedRows = () => screen.queryAllByTestId("overview-ended-role").map((row) => row.querySelector(".overview-ended-name")?.textContent);
    expect(screen.getByTestId("overview-needs-you-count").textContent).toBe("3");
    expect(endedRows()).toEqual(["planner", "reviewer"]);

    pressNeedsYouOnly();
    expect(tableRows()).toEqual(["gone", "refused"]);
    expect(endedRows()).toEqual(["planner"]);
    expect(screen.getAllByTestId("overview-over-line").map((line) => line.textContent?.split(":")[0]).sort()).toEqual(["Did not start", "Ended"]);
  });

  /// Scenario: with Needs you only on, the last agent that needed you goes back to work. The daemon's section says in one line that no agent needs you, and the ⋯ carries no count.
  it("desktop/dashboard-view/002: with Needs you only on and nobody needing you, the daemon says so", () => {
    const view = render(<AgentOverview runtime={runtime()} onNavigate={vi.fn()} />);
    pressNeedsYouOnly();
    view.rerender(<AgentOverview runtime={runtime({ local: { lead: "running", coder: "running" } })} onNavigate={vi.fn()} />);
    expect(tableRows()).toEqual([]);
    expect(within(daemonSection(FIXTURE_DAEMON_ID)).getByTestId("overview-needs-you-empty")).toHaveTextContent(/no agent needs you/);
    expect(screen.queryByTestId("overview-needs-you-count")).toBeNull();
    expect(dashboardMore()).not.toHaveAttribute("aria-describedby");
  });

  /// Scenario: two daemons are on the dashboard and one stops answering. The ⋯ counts the other's agents and says which daemon is not counted.
  it("desktop/dashboard-view/003: a daemon that is not answering is named as not counted", () => {
    render(<AgentOverview runtime={runtime({ remote: { far: "needs_input" }, remoteAnswers: false })} onNavigate={vi.fn()} />);
    const name = deckName(createFixtureFleet("fleet")[1].connection);
    expect(screen.getByTestId("overview-needs-you-count").textContent).toBe("2");
    expect(dashboardMore()).toHaveAccessibleDescription(`2 agents need you. ${name} is not answering, so its agents are not counted.`);
  });

  /// Scenario: a window that last showed the removed Cards view opens the dashboard. It shows the Table, with no view switch, because only one view is offered, and the view's record of open cards is deleted.
  it("desktop/dashboard-view/004: a remembered Cards view reads as the Table", () => {
    window.localStorage.setItem(OVERVIEW_MODE_STORAGE_KEY, "cards");
    window.localStorage.setItem("dot-agent-deck.cards.open", '["deck/pane-1"]');
    render(<AgentOverview runtime={runtime()} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("overview-mode-switch")).toBeNull();
    expect(tableRows()).toEqual(Object.keys(LOCAL).sort());
    expect(readOverviewMode()).toBe("table");
    expect(window.localStorage.getItem("dot-agent-deck.cards.open")).toBeNull();
  });
});
