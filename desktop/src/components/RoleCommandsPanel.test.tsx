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
      { name: "planner", command: "claude", edit: { name: "planner", command: "claude" }, start: true, clear: false },
      { name: "builder", command: "codex", edit: { name: "builder", command: "codex" }, start: false, clear: true },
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
    setProjectRoleCommands: vi.fn(async () => review({ state: "changed", digest: "digest-2", configRevision: "revision-2", roles: [{ name: "planner", command: "claude", edit: { name: "planner", command: "claude" }, start: true, clear: false }, { name: "builder", command: "codex --fast", edit: { name: "builder", command: "codex --fast" }, start: false, clear: true, change: "changed" }] })),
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

    vi.mocked(runtime.projectTrustState).mockResolvedValueOnce(review({ configRevision: "revision-9", roles: [{ name: "planner", command: "claude --new", edit: { name: "planner", command: "claude --new" }, start: true, clear: false }, { name: "builder", command: "codex", edit: { name: "builder", command: "codex" }, start: false, clear: true }] }));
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

describe("RoleCommandsPanel across renders and targets (issue #824 review)", () => {
  /**
   * Scenario: the user changes the builder's command, saves, and the deck
   * refuses; then they type into the planner's field. The app re-renders with
   * a new runtime object holding the same calls (any fleet update does that).
   * The typed command and the refusal stay on screen, and the sheet does not
   * read the orchestration again.
   */
  it("keeps the draft and the outcome when the runtime object is replaced, and reads nothing again", async () => {
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(async () => { throw new Error("not-approved: orchestration 'team' is not approved"); }) });
    const { rerender } = renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    expect(await screen.findByTestId("role-commands-refused")).toHaveTextContent("are not approved as the file now reads");
    fireEvent.change(await commandField("planner"), { target: { value: "claude --model opus" } });

    rerender(<RoleCommandsPanel open onClose={vi.fn()} runtime={{ ...runtime }} deckId={DECK} project={{ ...PROJECT }} onChooseProject={vi.fn()} liveDirectories={[]} onReapprove={vi.fn()} />);
    await new Promise((settle) => setTimeout(settle, 0));

    expect(await commandField("planner")).toHaveValue("claude --model opus");
    expect(await commandField("builder")).toHaveValue("codex --fast");
    expect(screen.getByTestId("role-commands-refused")).toBeVisible();
    expect(runtime.projectTrustState).toHaveBeenCalledTimes(1);
  });

  /**
   * Scenario: a save to project /a is still on its way when the user chooses
   * project /b, whose commands the sheet reads and shows. When /a's save then
   * answers, nothing on /b's sheet changes: its command, its Save button and
   * the absence of any saved notice are as /b's read left them.
   */
  it("drops a save's answer that arrives after another project was chosen", async () => {
    const projectB: DaemonResolvedProject = { ...PROJECT, path: "/home/dev/code/other", displayPath: "/home/dev/code/other", displayName: "other", configRevision: "revision-b" };
    let answerA: (trust: ProjectTrust) => void = () => {};
    const onSaved = vi.fn();
    const runtime = runtimeWith({
      projectTrustState: vi.fn(async (target) => target.path === projectB.path
        ? review({ project: projectB.path, configRevision: "revision-b", roles: [{ name: "planner", command: "command-b", start: true, clear: false, edit: { name: "planner", command: "command-b" } }] })
        : review()),
      setProjectRoleCommands: vi.fn(() => new Promise<ProjectTrust>((resolve) => { answerA = resolve; })),
    });
    const panel = (project: DaemonResolvedProject, open = true) => <RoleCommandsPanel open={open} onClose={vi.fn()} runtime={runtime} deckId={DECK} project={project} onChooseProject={vi.fn()} liveDirectories={[]} onReapprove={vi.fn()} onSaved={onSaved} />;
    const { rerender } = render(panel(PROJECT));
    fireEvent.change(await commandField("planner"), { target: { value: "edited-a" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledTimes(1));

    rerender(panel(projectB));
    await waitFor(async () => expect(await commandField("planner")).toHaveValue("command-b"));
    answerA(review({ state: "changed", configRevision: "revision-a2", roles: [{ name: "planner", command: "edited-a", start: true, clear: false, edit: { name: "planner", command: "edited-a" } }] }));
    await new Promise((settle) => setTimeout(settle, 0));

    expect(await commandField("planner")).toHaveValue("command-b");
    expect(screen.queryByTestId("role-commands-saved")).toBeNull();
    expect(screen.getByTestId("role-commands-save")).toHaveTextContent("Save to project");
    expect(onSaved).not.toHaveBeenCalled();
  });

  /**
   * Scenario: a save is on its way when the user closes the sheet and opens
   * it again on the same orchestration. The save's refusal, arriving then,
   * is not shown on the reopened sheet, which shows what it read on opening.
   */
  it("drops a save's answer that arrives after the sheet was closed and reopened", async () => {
    let refuse: (cause: Error) => void = () => {};
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(() => new Promise<ProjectTrust>((_resolve, reject) => { refuse = reject; })) });
    const panel = (open: boolean) => <RoleCommandsPanel open={open} onClose={vi.fn()} runtime={runtime} deckId={DECK} project={PROJECT} onChooseProject={vi.fn()} liveDirectories={[]} onReapprove={vi.fn()} />;
    const { rerender } = render(panel(true));
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledTimes(1));

    rerender(panel(false));
    rerender(panel(true));
    await waitFor(() => expect(runtime.projectTrustState).toHaveBeenCalledTimes(2));
    await waitFor(async () => expect(await commandField("builder")).toHaveValue("codex"));
    refuse(new Error("stale-revision: changed"));
    await new Promise((settle) => setTimeout(settle, 0));

    expect(screen.queryByTestId("role-commands-refused")).toBeNull();
    expect(screen.getByTestId("role-commands-save")).toHaveTextContent("Save to project");
  });

  /** Scenario: a save the deck writes tells the app, so it can resolve the project's new revision. */
  it("tells the app once a save is written", async () => {
    const onSaved = vi.fn();
    const runtime = runtimeWith();
    render(<RoleCommandsPanel open onClose={vi.fn()} runtime={runtime} deckId={DECK} project={PROJECT} onChooseProject={vi.fn()} liveDirectories={[]} onReapprove={vi.fn()} onSaved={onSaved} />);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(onSaved).toHaveBeenCalledWith(TARGET));
  });
});

describe("RoleCommandsPanel edits the raw text (issue #824 review)", () => {
  /** The review as the crate sends it: escaped display strings, and each role's raw `edit`. */
  const RAW_REVIEW = review({
    roles: [
      { name: "planner", command: "claude\\t--model sonnet", start: true, clear: false, edit: { name: "planner", command: "claude\t--model sonnet" } },
      { name: "builder", command: "echo a\\tb", start: false, clear: false, edit: { name: "builder", command: "echo a\\tb" } },
      { name: "quoter", command: `sh -c 'echo "it is"'`, start: false, clear: false, edit: { name: "quoter", command: `sh -c 'echo "it is"'` } },
      { name: "notes", command: "first\\nsecond", start: false, clear: false, edit: { name: "notes" } },
      { name: "r\\u{202e}x \"y\"", command: "cat", start: false, clear: false, edit: { name: "r‮x \"y\"", command: "cat" } },
    ],
  });

  /**
   * Scenario: the planner's command holds a tab and the builder's a literal
   * backslash followed by t, which the review shows the same way. The fields
   * hold each command as the file does; appending an option to each and
   * saving sends the tab as a tab and the backslash-t as written.
   */
  it("round-trips a tab and keeps a literal backslash-t literal", async () => {
    const runtime = runtimeWith({ projectTrustState: vi.fn(async () => RAW_REVIEW) });
    renderPanel(runtime);
    expect(await commandField("planner")).toHaveValue("claude\t--model sonnet");
    expect(await commandField("builder")).toHaveValue("echo a\\tb");
    fireEvent.change(await commandField("planner"), { target: { value: "claude\t--model sonnet --effort high" } });
    fireEvent.change(await commandField("builder"), { target: { value: "echo a\\tb c" } });
    fireEvent.change(await commandField("quoter"), { target: { value: `sh -c 'echo "it is" now'` } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [
      { name: "planner", command: "claude\t--model sonnet --effort high" },
      { name: "builder", command: "echo a\\tb c" },
      { name: "quoter", command: `sh -c 'echo "it is" now'` },
    ]));
  });

  /**
   * Scenario: a role's command spans two lines, which the editor cannot show
   * as written. Its field shows the review's escaped text, read-only, with a
   * sentence saying to edit it in the file, and a save of another role never
   * sends it.
   */
  it("shows a multi-line command read-only and never sends it", async () => {
    const runtime = runtimeWith({ projectTrustState: vi.fn(async () => RAW_REVIEW) });
    renderPanel(runtime);
    const notes = await commandField("notes");
    expect(notes).toHaveValue("first\\nsecond");
    expect(notes).toHaveAttribute("readonly");
    expect(within(notes.closest("label") as HTMLElement).getByTestId("role-commands-edit-in-file")).toHaveTextContent("Edit it in the project's .dot-agent-deck.toml");
    fireEvent.change(notes, { target: { value: "first\nsecond --changed" } });
    fireEvent.change(await commandField("planner"), { target: { value: "claude" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "claude" }]));
  });

  /**
   * Scenario: a role's name holds quotes and a text-direction character. The
   * sheet labels it with the review's escaped name, and a save names the
   * role as the config spells it, so the deck finds it.
   */
  it("names a role with unusual characters by its raw name", async () => {
    const runtime = runtimeWith({ projectTrustState: vi.fn(async () => RAW_REVIEW) });
    renderPanel(runtime);
    fireEvent.change(await commandField("r\\u{202e}x \"y\""), { target: { value: "cat -n" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "r‮x \"y\"", command: "cat -n" }]));
  });

  /**
   * Issue #824 re-review N1. Scenario: an orchestration's roles are named
   * `constructor`, `toString` and `__proto__`, next to an ordinary `builder`.
   * Each field opens on its own command with nothing marked changed; edits
   * count, Undo changes puts them back, a stale save's Reload keeps them over
   * the new text, and the save sends exactly the edited roles' commands.
   */
  it("keeps roles named like Object's own properties apart from them", async () => {
    const role = (name: string, command: string) => ({ name, command, start: name === "constructor", clear: false, edit: { name, command } });
    const PROTO = review({ roles: [role("constructor", "c1"), role("toString", "t1"), role("__proto__", "p1"), role("builder", "codex")] });
    const runtime = runtimeWith({
      projectTrustState: vi.fn(async () => PROTO),
      setProjectRoleCommands: vi.fn(async () => { throw new Error("stale-revision: changed"); }),
    });
    renderPanel(runtime);
    expect(await commandField("constructor")).toHaveValue("c1");
    expect(await commandField("toString")).toHaveValue("t1");
    expect(await commandField("__proto__")).toHaveValue("p1");
    expect(screen.getByText("No changes")).toBeVisible();
    expect(screen.getByTestId("role-commands-save")).toBeDisabled();

    fireEvent.change(await commandField("__proto__"), { target: { value: "p2" } });
    fireEvent.change(await commandField("constructor"), { target: { value: "c2" } });
    expect(await commandField("__proto__")).toHaveValue("p2");
    expect(screen.getByText("2 changed")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: /Undo changes/ }));
    expect(await commandField("__proto__")).toHaveValue("p1");
    expect(await commandField("constructor")).toHaveValue("c1");
    expect(screen.getByText("No changes")).toBeVisible();

    fireEvent.change(await commandField("__proto__"), { target: { value: "p2" } });
    fireEvent.change(await commandField("toString"), { target: { value: "t2" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "toString", command: "t2" }, { name: "__proto__", command: "p2" }]));
    const refused = await screen.findByTestId("role-commands-refused");

    vi.mocked(runtime.projectTrustState).mockResolvedValueOnce(review({ configRevision: "revision-2", roles: [role("constructor", "c3"), role("toString", "t1"), role("__proto__", "p1"), role("builder", "codex")] }));
    fireEvent.click(within(refused).getByTestId("role-commands-reload"));
    await waitFor(async () => expect(await commandField("constructor")).toHaveValue("c3"));
    expect(await commandField("toString")).toHaveValue("t2");
    expect(await commandField("__proto__")).toHaveValue("p2");
    vi.mocked(runtime.setProjectRoleCommands).mockResolvedValueOnce(review({ state: "changed", configRevision: "revision-3" }));
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenLastCalledWith(TARGET, "revision-2", [{ name: "toString", command: "t2" }, { name: "__proto__", command: "p2" }]));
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

  /**
   * Issue #824 re-review N2. Scenario: a profile kept by an earlier version
   * names a role with a text-direction character, and its saved command holds
   * one and a control character; another names a role this orchestration
   * lacks, also with one. The banner shows each as an escape, never the
   * character itself, and Write to this orchestration still sends the raw
   * name and command.
   */
  it("shows saved names and commands escaped, and writes them raw", async () => {
    const name = "r\u202ex";
    const stored = "run\u202e\u0007 it";
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify([
      { ...STORED[0], id: "profile-bidi", roleId: name, role: name, command: stored, customCommand: stored },
      { ...STORED[1], id: "gone", roleId: "g\u2066one", role: "Gone" },
    ]));
    const runtime = runtimeWith({ projectTrustState: vi.fn(async () => review({ roles: [{ name: "r\\u{202e}x", command: "claude", start: true, clear: false, edit: { name, command: "claude" } }] })) });
    renderPanel(runtime);
    const banner = await screen.findByTestId("role-commands-migration");
    const row = within(banner).getByTestId("role-commands-migration-row");
    expect(row.querySelector("strong")?.textContent).toBe("r\\u{202e}x");
    expect(row).toHaveTextContent("Saved: run\\u{202e}\\u{7} it");
    expect(within(banner).getByTestId("role-commands-migration-unused").textContent).toBe("Not used here: g\\u{2066}one.");
    expect(banner.textContent).not.toMatch(/[\u202e\u2066\u0007]/);

    fireEvent.click(within(banner).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name, command: stored }]));
  });

  /**
   * Issue #824 re-review N1. Scenario: profiles kept for roles named
   * `constructor` and `__proto__` match those roles of the orchestration,
   * and one for `hasOwnProperty`, which it lacks, is listed as not used.
   * Writing sends exactly the two matching commands.
   */
  it("matches saved profiles to roles named like Object's own properties", async () => {
    const profile = (roleId: string, command: string) => ({ ...STORED[0], id: `profile-${roleId}`, roleId, role: roleId, command, customCommand: command });
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify([profile("constructor", "my-c"), profile("__proto__", "my-p"), profile("hasOwnProperty", "my-h")]));
    const role = (name: string, command: string) => ({ name, command, start: name === "constructor", clear: false, edit: { name, command } });
    const runtime = runtimeWith({ projectTrustState: vi.fn(async () => review({ roles: [role("constructor", "c1"), role("__proto__", "p1"), role("toString", "t1")] })) });
    renderPanel(runtime);
    const banner = await screen.findByTestId("role-commands-migration");
    const rows = within(banner).getAllByTestId("role-commands-migration-row");
    expect(rows.map((row) => row.querySelector("strong")?.textContent)).toEqual(["constructor", "__proto__"]);
    expect(within(banner).getByTestId("role-commands-migration-unused")).toHaveTextContent("Not used here: hasOwnProperty");
    expect(screen.getByText("No changes")).toBeVisible();

    fireEvent.click(within(banner).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "constructor", command: "my-c" }, { name: "__proto__", command: "my-p" }]));
  });

  /** Scenario: with no profiles kept on this device, there is no banner. */
  it("shows no banner when nothing was kept", async () => {
    renderPanel(runtimeWith());
    await commandField("builder");
    expect(screen.queryByTestId("role-commands-migration")).toBeNull();
  });
});

/** The deck's agents, as `newAgentOptions` answers them. */
const DECK_AGENTS = { kind: "deck" as const, authoringKinds: [], agents: [{ id: "claude", displayName: "Claude Code" }, { id: "opencode", displayName: "OpenCode" }, { id: "codex", displayName: "Codex" }] };

/** A review whose planner declares `claude` and whose builder declares none. */
function reviewWithAgents(): ProjectTrust {
  return review({
    roles: [
      { name: "planner", command: "claude", agent: "claude", edit: { name: "planner", command: "claude" }, start: true, clear: false },
      { name: "builder", command: "codex", edit: { name: "builder", command: "codex" }, start: false, clear: true },
    ],
  });
}

async function agentField(role: string) {
  return (await screen.findByLabelText(`Agent for ${role}`)) as HTMLSelectElement;
}

describe("RoleCommandsPanel agent selector (issue #824, Greptile P1)", () => {
  /**
   * Scenario: open the sheet on an orchestration whose planner declares
   * claude. Each role's Agent selector offers the deck's agents and shows the
   * declared one (or Not declared). Change the planner's command to a codex
   * command and its agent to Codex, and Save: the planner is sent with
   * `agent = "codex"` beside its new command.
   */
  it("sends the role's agent when the user chose another one", async () => {
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => DECK_AGENTS) };
    renderPanel(runtime);
    const planner = await agentField("planner");
    await waitFor(() => expect(within(planner).getAllByRole("option").map((option) => option.getAttribute("value"))).toEqual(["claude", "opencode", "codex"]));
    expect(planner).toHaveValue("claude");
    expect(await agentField("builder")).toHaveValue("");
    expect(within(await agentField("builder")).getByRole("option", { name: "Not declared" })).toBeInTheDocument();
    expect(runtime.newAgentOptions).toHaveBeenCalledWith(DECK);

    fireEvent.change(await commandField("planner"), { target: { value: "codex --full-auto" } });
    fireEvent.change(planner, { target: { value: "codex" } });
    expect(screen.getByText("1 changed")).toBeVisible();
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "codex --full-auto", agent: "codex" }]));
  });

  /** Scenario: a role whose agent alone changed is saved with its command as it is, and the agent. */
  it("saves a changed agent with the unchanged command", async () => {
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => DECK_AGENTS) };
    renderPanel(runtime);
    const builder = await agentField("builder");
    await waitFor(() => expect(within(builder).getAllByRole("option")).toHaveLength(4));
    fireEvent.change(builder, { target: { value: "codex" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "builder", command: "codex", agent: "codex" }]));
  });

  /**
   * Scenario: the user picks another agent, then picks the declared one
   * again, and changes only the command. Nothing about the agent is sent.
   */
  it("sends no agent when the choice is the declared one", async () => {
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => DECK_AGENTS) };
    renderPanel(runtime);
    const planner = await agentField("planner");
    await waitFor(() => expect(within(planner).getAllByRole("option")).toHaveLength(3));
    fireEvent.change(planner, { target: { value: "opencode" } });
    fireEvent.change(planner, { target: { value: "claude" } });
    expect(screen.getByText("No changes")).toBeVisible();
    fireEvent.change(await commandField("planner"), { target: { value: "claude --model opus" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "claude --model opus" }]));
  });

  /** Scenario: without the deck's agent list the selector offers only what the role declares, and is still read. */
  it("offers only the declared agent when the deck's agents cannot be read", async () => {
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => { throw new Error("no answer"); }) };
    renderPanel(runtime);
    await commandField("planner");
    await waitFor(() => expect(runtime.newAgentOptions).toHaveBeenCalled());
    expect(within(await agentField("planner")).getAllByRole("option").map((option) => option.getAttribute("value"))).toEqual(["claude"]);
  });
});

describe("RoleCommandsPanel when the save's outcome is not known (issue #824, Qodo)", () => {
  /**
   * Scenario: the save gets no answer the editor can read — the app gave up
   * waiting, or the connection was lost. The sheet does not say nothing was
   * saved: it says the outcome is not known, keeps the edit and offers Reload.
   */
  it.each([
    "SetProjectRoleCommands: the deck did not answer within 15 s",
    "the connection to the daemon was lost",
  ])("says the outcome of %s is not known and offers Reload", async (message) => {
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(async () => { throw new Error(message); }) });
    renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    const said = await screen.findByTestId("role-commands-refused");
    expect(said).toHaveTextContent("It is not known whether the commands were saved");
    expect(said).not.toHaveTextContent("Nothing was saved");
    expect(within(said).getByTestId("role-commands-reload")).toBeVisible();
    expect(await commandField("builder")).toHaveValue("codex --fast");
  });

  /**
   * Scenario: the daemon wrote the file but could not read the new text
   * back. The sheet says it was saved and needs approving, tells the app, and
   * reads the project again for the new text.
   */
  it("says a write the daemon could not read back was saved, and reads the file again", async () => {
    const onSaved = vi.fn();
    const runtime = runtimeWith({ setProjectRoleCommands: vi.fn(async () => { throw new Error("saved-unread: the deck wrote the file but could not read it back"); }) });
    render(<RoleCommandsPanel open onClose={vi.fn()} runtime={runtime} deckId={DECK} project={PROJECT} onChooseProject={vi.fn()} onReapprove={vi.fn()} onSaved={onSaved} />);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    vi.mocked(runtime.projectTrustState).mockResolvedValueOnce(review({ state: "changed", configRevision: "revision-2", roles: [{ name: "planner", command: "claude", edit: { name: "planner", command: "claude" }, start: true, clear: false }, { name: "builder", command: "codex --fast", edit: { name: "builder", command: "codex --fast" }, start: false, clear: true }] }));
    fireEvent.click(screen.getByTestId("role-commands-save"));
    expect(await screen.findByTestId("role-commands-saved")).toHaveTextContent("could not read the new text back");
    expect(screen.queryByTestId("role-commands-refused")).toBeNull();
    expect(onSaved).toHaveBeenCalledWith(TARGET);
    await waitFor(() => expect(runtime.projectTrustState).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.getByText("No changes")).toBeVisible());
    expect(screen.getByTestId("role-commands-saved")).toBeVisible();
  });
});

describe("RoleCommandsPanel keeps the user's edits (issue #824, Greptile P2)", () => {
  const STORED_PLANNER = [
    { id: "profile-planner", roleId: "planner", role: "Planner", provider: "Custom", cli: "sh", model: "", effort: "medium", commandMode: "custom", command: "my-planner --go", customCommand: "my-planner --go", permissionMode: "default", enabled: true, savedToProject: false },
  ];

  /**
   * Scenario: the user types a new builder command, then writes a saved
   * planner command from the migration banner. The write names only the
   * planner; once it is written the builder's typed command is still in the
   * form, laid over the new text, and can be saved next.
   */
  it("keeps typed commands of roles a migration write did not name", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify(STORED_PLANNER));
    const runtime = runtimeWith({
      setProjectRoleCommands: vi.fn(async () => review({ state: "changed", configRevision: "revision-2", roles: [{ name: "planner", command: "my-planner --go", edit: { name: "planner", command: "my-planner --go" }, start: true, clear: false }, { name: "builder", command: "codex", edit: { name: "builder", command: "codex" }, start: false, clear: true }] })),
    });
    renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --typed" } });
    fireEvent.click(within(await screen.findByTestId("role-commands-migration")).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "my-planner --go" }]));
    expect(await screen.findByTestId("role-commands-saved")).toBeVisible();
    expect(await commandField("planner")).toHaveValue("my-planner --go");
    expect(await commandField("builder")).toHaveValue("codex --typed");
    expect(screen.getByText("1 changed")).toBeVisible();

    vi.mocked(runtime.setProjectRoleCommands).mockResolvedValueOnce(review({ state: "changed", configRevision: "revision-3" }));
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenLastCalledWith(TARGET, "revision-2", [{ name: "builder", command: "codex --typed" }]));
  });

  /**
   * Scenario: a save is refused as stale and Reload's read fails. The sheet
   * keeps the text it showed and the user's edit, says the read failed, and
   * offers Retry; Retry reads again, and the edit is laid over the new text.
   */
  it("keeps the last text and the edits when Reload fails, and offers Retry", async () => {
    const runtime = runtimeWith({
      setProjectRoleCommands: vi.fn(async () => { throw new Error("stale-revision: the project config changed since it was read"); }),
    });
    renderPanel(runtime);
    fireEvent.change(await commandField("builder"), { target: { value: "codex --fast" } });
    fireEvent.click(screen.getByTestId("role-commands-save"));
    const refused = await screen.findByTestId("role-commands-refused");

    vi.mocked(runtime.projectTrustState).mockRejectedValueOnce(new Error("the connection to the daemon was lost"));
    fireEvent.click(within(refused).getByTestId("role-commands-reload"));
    const failed = await screen.findByTestId("role-commands-reload-failed");
    expect(failed).toHaveTextContent("could not be read again");
    expect(failed).toHaveTextContent("the connection to the daemon was lost");
    expect(screen.queryByTestId("role-commands-unavailable")).toBeNull();
    expect(await commandField("builder")).toHaveValue("codex --fast");
    expect(await commandField("planner")).toHaveValue("claude");

    vi.mocked(runtime.projectTrustState).mockResolvedValueOnce(review({ configRevision: "revision-9", roles: [{ name: "planner", command: "claude --new", edit: { name: "planner", command: "claude --new" }, start: true, clear: false }, { name: "builder", command: "codex", edit: { name: "builder", command: "codex" }, start: false, clear: true }] }));
    fireEvent.click(within(failed).getByTestId("role-commands-retry"));
    await waitFor(async () => expect(await commandField("planner")).toHaveValue("claude --new"));
    expect(screen.queryByTestId("role-commands-reload-failed")).toBeNull();
    expect(await commandField("builder")).toHaveValue("codex --fast");
    vi.mocked(runtime.setProjectRoleCommands).mockResolvedValueOnce(review({ state: "changed", configRevision: "revision-10" }));
    fireEvent.click(screen.getByTestId("role-commands-save"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenLastCalledWith(TARGET, "revision-9", [{ name: "builder", command: "codex --fast" }]));
  });
});

describe("RoleCommandsPanel migration agent (issue #824, Greptile P1)", () => {
  const codexProfile = { id: "profile-planner", roleId: "planner", role: "Planner", provider: "OpenAI", cli: "codex", model: "gpt-5", effort: "medium", commandMode: "custom", command: "codex --full-auto", customCommand: "codex --full-auto", permissionMode: "default", enabled: true, savedToProject: false };

  /**
   * Scenario: a saved planner profile launched codex, and the planner
   * declares claude. The banner row says the agent will be codex and the
   * write sends it beside the command.
   */
  it("writes the agent a saved profile names when the role declares another", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify([codexProfile]));
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => DECK_AGENTS) };
    renderPanel(runtime);
    const banner = await screen.findByTestId("role-commands-migration");
    await waitFor(() => expect(within(banner).getByTestId("role-commands-migration-agent")).toHaveTextContent("Agent: codex (the file declares claude)."));
    fireEvent.click(within(banner).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "codex --full-auto", agent: "codex" }]));
  });

  /**
   * Scenario: the saved profile's CLI and provider name two different
   * agents, so it names no one agent: the row says the agent stays as
   * declared, and the write sends none.
   */
  it("leaves the agent alone when the saved profile names none or two", async () => {
    window.localStorage.setItem(LEGACY_KEY, JSON.stringify([{ ...codexProfile, provider: "Anthropic" }]));
    const runtime = { ...runtimeWith({ projectTrustState: vi.fn(async () => reviewWithAgents()) }), newAgentOptions: vi.fn(async () => DECK_AGENTS) };
    renderPanel(runtime);
    const banner = await screen.findByTestId("role-commands-migration");
    await waitFor(() => expect(runtime.newAgentOptions).toHaveBeenCalled());
    expect(within(banner).getByTestId("role-commands-migration-agent")).toHaveTextContent("Agent stays claude: the saved profile does not name one agent.");
    fireEvent.click(within(banner).getByTestId("role-commands-write-saved"));
    await waitFor(() => expect(runtime.setProjectRoleCommands).toHaveBeenCalledWith(TARGET, "revision-1", [{ name: "planner", command: "codex --full-auto" }]));
  });
});
