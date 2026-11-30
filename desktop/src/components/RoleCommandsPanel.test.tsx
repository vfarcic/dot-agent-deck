import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { modeScopedKey } from "../lib/bridge";
import type { ProjectTrust } from "../lib/projectTrust";
import { RoleCommandsPanel, type RoleCommandsRuntime } from "./RoleCommandsPanel";
import type { DaemonResolvedProject } from "../types";

const LEGACY_KEY = modeScopedKey("dot-agent-deck.desktop.agent-profiles.v1");
const DECK = "deck-0000000000000824";
const PROJECT: DaemonResolvedProject = {
  path: "/home/dev/code/deck",
  displayPath: "/home/dev/code/deck",
  displayName: "deck",
  orchestrations: [{ name: "team", displayName: "team", default: true, roles: [{ name: "planner", displayName: "planner", start: true }, { name: "builder", displayName: "builder", start: false }] }],
  configRevision: "revision-1",
};
const TARGET = { deckId: DECK, path: PROJECT.path, orchestration: "team" };

function review(overrides: Partial<Extract<ProjectTrust, { kind: "review" }>> = {}): ProjectTrust {
  return {
    kind: "review",
    project: PROJECT.path,
    orchestration: "team",
    state: "approved",
    roles: [
      { name: "planner", command: "claude", start: true, clear: false },
      { name: "builder", command: "codex", start: false, clear: true },
    ],
    removedRoles: [],
    digest: "digest-1",
    configRevision: "revision-1",
    ...overrides,
  };
}

function runtimeWith(overrides: Partial<RoleCommandsRuntime> = {}): Required<RoleCommandsRuntime> {
  return {
    projectTrustState: vi.fn(async () => review()),
    projectRoleCommandsSupport: vi.fn(async () => undefined),
    setProjectRoleCommands: vi.fn(async () => review({ state: "changed", digest: "digest-2", configRevision: "revision-2", roles: [{ name: "planner", command: "claude", start: true, clear: false }, { name: "builder", command: "codex --fast", start: false, clear: true, change: "changed" }] })),
    ...overrides,
  } as Required<RoleCommandsRuntime>;
}

function renderPanel(runtime: RoleCommandsRuntime, extra: { liveDirectories?: string[]; onReapprove?: (target: typeof TARGET) => void } = {}) {
  return render(<RoleCommandsPanel open onClose={vi.fn()} runtime={runtime} deckId={DECK} project={PROJECT} onChooseProject={vi.fn()} liveDirectories={extra.liveDirectories ?? []} onReapprove={extra.onReapprove ?? vi.fn()} />);
}

async function commandField(role: string) {
  return (await screen.findByLabelText(`Command for ${role}`)) as HTMLTextAreaElement;
}

beforeEach(() => window.localStorage.clear());
afterEach(() => window.localStorage.clear());

describe("RoleCommandsPanel", () => {
  /**
   * Scenario: open the sheet on a project whose orchestration is approved,
   * change the builder's command and press Save to project. The deck is
   * asked to write only that role, from the revision the sheet read; the
   * sheet then says the save is written and offers the review of the new
   * text, which names the same project and orchestration on the same deck.
   */
  it("saves only the changed role from the revision it read, then offers the review", async () => {
    const runtime = runtimeWith();
    const onReapprove = vi.fn();
    renderPanel(runtime, { onReapprove });
    expect(screen.getByTestId("role-commands-writes-file")).toHaveTextContent("writes these commands into the project's .dot-agent-deck.toml");
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));

    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "builder", command: "codex --fast" }]));
    expect(await screen.findByTestId("role-commands-saved")).toHaveTextContent("need your approval before they run");
    fireEvent.click(screen.getByTestId("role-commands-reapprove"));
    expect(onReapprove).toHaveBeenCalledWith(TARGET);
    expect(await commandField("builder")).toHaveValue("codex --fast");
  });

  /**
   * Scenario: the project's file changed after the sheet read it, so the deck
   * refuses the save as stale. The sheet says so in a sentence, keeps the
   * user's edit, and offers Reload; Reload reads the file again and keeps the
   * edit over the new text, so it can be saved again from the new revision.
   */
  it("keeps the edit and offers Reload when the revision is stale", async () => {
    const runtime = runtimeWith({
      setProjectRoleCommands: vi.fn(async () => { throw new Error("stale-revision: the project config changed since it was read, so nothing was written; read it again and redo the change"); }),
    });
    renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));

    const refused = await screen.findByTestId("role-commands-refused");
    expect(refused).toHaveTextContent("changed since it was read, so nothing was saved");
    expect(refused).not.toHaveTextContent("stale-revision");
    expect(await commandField("builder")).toHaveValue("codex --fast");

    vi.mocked(runtime.projectTrustState).mockResolvedValueOnce(review({ configRevision: "revision-9", roles: [{ name: "planner", command: "claude --new", start: true, clear: false }, { name: "builder", command: "codex", start: false, clear: true }] }));
    fireEvent.click(within(refused).getByTestId("role-commands-reload"));
    await waitFor(() => expect(runtime.projectTrustState).toHaveBeenCalledTimes(2));
    await waitFor(async () => expect(await commandField("planner")).toHaveValue("claude --new"));
    expect(await commandField("builder")).toHaveValue("codex --fast");
    vi.mocked(runtime.setProjectRoleCommands).mockResolvedValueOnce(review({ state: "changed", configRevision: "revision-10" }));
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenLastCalledWith(TARGET, "revision-9", [{ name: "builder", command: "codex --fast" }]));
  });

  /**
   * Scenario: each refusal the deck answers with is said as a sentence, never
   * as its code, and the edit stays in the form.
   */
  it.each([
    ["not-approved: orchestration 'team' is not approved", "are not approved as the file now reads"],
    ["role-not-in-block: builder", "role builder is not written in team's own section"],
    ["config-write-failed: the project folder can be changed by other users", "could not write the project's .dot-agent-deck.toml (the project folder can be changed by other users)"],
    ["unresolved: that project's config could not be read", "could not read this project's .dot-agent-deck.toml"],
    ["invalid: command for builder contains a control character", "Nothing was saved: command for builder contains a control character"],
    ["ambiguous-orchestration: two blocks", "more than one orchestration in the file is named team"],
    ["no-such-orchestration: team", "the project no longer defines team"],
  ])("says the %s refusal in words", async (refusal, words) => {
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(async () => { throw new Error(refusal); }) });
    renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    expect(await screen.findByTestId("role-commands-refused")).toHaveTextContent(words);
    expect(await commandField("builder")).toHaveValue("codex --fast");
  });

  /**
   * Scenario: the deck predates project-role-commands. The sheet shows the
   * commands read-only with the sentence saying this daemon cannot write
   * project config, and Save is unavailable.
   */
  it("is read-only on a daemon that cannot write project config", async () => {
    const runtime = runtimeWith({ projectRoleCommandsSupport: vi.fn(async () => "This daemon cannot write project config, so the commands here are read-only.") });
    renderPanel(runtime);
    expect(await screen.findByTestId("role-commands-read-only")).toHaveTextContent("This daemon cannot write project config");
    expect(await commandField("builder")).toHaveAttribute("readonly");
    expect(screen.getByTestId("role-commands-save")).toBeDisabled();
    expect(runtime.setProjectRoleCommands).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the project runs an orchestration on this daemon now. The sheet
   * warns that saving needs the commands approved again before its roles can
   * be restarted.
   */
  it("warns when the project runs an orchestration on this daemon", async () => {
    renderPanel(runtimeWith(), { liveDirectories: [PROJECT.path] });
    expect(await screen.findByTestId("role-commands-live-warning")).toHaveTextContent("until you approve them again its roles cannot be restarted");
  });
});

describe("RoleCommandsPanel migration banner", () => {
  const STORED = [
    { id: "profile-planner", roleId: "planner", role: "Planner", provider: "Custom", cli: "sh", model: "", effort: "medium", commandMode: "custom", command: "my-planner --go", customCommand: "my-planner --go", permissionMode: "default", enabled: true, savedToProject: false },
    { id: "release", roleId: "release", role: "Release", provider: "Custom", cli: "sh", model: "", effort: "medium", commandMode: "custom", command: "ship-it", customCommand: "ship-it", permissionMode: "default", enabled: true, savedToProject: false },
  ];

  /**
   * Scenario: an earlier version kept agent profiles on this device. The
   * banner lists the saved command of each role this orchestration has next to
   * the file's current one, and names the others as not used here. Write to
   * this orchestration sends only the matching role's saved command and keeps
   * the saved profiles, which may be meant for another project.
   */
  it("lists only the matching roles, writes them, and keeps the saved profiles", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify(STORED));
    const runtime = runtimeWith();
    renderPanel(runtime);
    const banner = await screen.findByTestId("role-commands-migration");
    const rows = within(banner).getAllByTestId("role-commands-migration-row");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent("planner");
    expect(rows[0]).toHaveTextContent("my-planner --go");
    expect(rows[0]).toHaveTextContent("claude");
    expect(within(banner).getByTestId("role-commands-migration-unused")).toHaveTextContent("Not used here: release");

    fireEvent.click(within(banner).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "my-planner --go" }]));
    expect(await screen.findByTestId("role-commands-saved")).toBeVisible();
    expect(window.localStorage.getItem(LEGACY_KEY)).not.toBeNull();
  });

  /** Scenario: Forget saved commands removes the profiles from this device and the banner with them. */
  it("removes the saved profiles on Forget", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify(STORED));
    const runtime = runtimeWith();
    renderPanel(runtime);
    fireEvent.click(within(await screen.findByTestId("role-commands-migration")).getByTestId("role-commands-forget"));
    expect(window.localStorage.getItem(LEGACY_KEY)).toBeNull();
    expect(screen.queryByTestId("role-commands-migration")).toBeNull();
    expect(runtime.setProjectRoleCommands).not.toHaveBeenCalled();
  });

  /** Scenario: a write of the saved commands the deck refuses keeps them on this device, and the refusal is said. */
  it("keeps the saved profiles when the write fails", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify(STORED));
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(async () => { throw new Error("not-approved: orchestration 'team' is not approved"); }) });
    renderPanel(runtime);
    fireEvent.click(within(await screen.findByTestId("role-commands-migration")).getByTestId("role-commands-write-saved"));
    expect(await screen.findByTestId("role-commands-refused")).toHaveTextContent("are not approved as the file now reads");
    expect(window.localStorage.getItem(LEGACY_KEY)).not.toBeNull();
    expect(screen.getByTestId("role-commands-migration")).toBeVisible();
  });

  /** Scenario: with no profiles kept on this device, there is no banner. */
  it("shows no banner when nothing was kept", async () => {
    renderPanel(runtimeWith());
    await commandField("builder");
    expect(screen.queryByTestId("role-commands-migration")).toBeNull();
  });
});
