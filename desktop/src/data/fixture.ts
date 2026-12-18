import type { VoiceCommandDto, VoiceReadingStateDto, VoiceResolvedParamDto, VoiceResultDto, VoiceScreen, VoiceStatusDto, VoiceTranscriptionDto } from "../lib/bridge";
import type { AgentCardAction, AgentCardEntry, AgentCardsSnapshot, CardActionInput, CardCatalogEdit, EditableCardAction, EditableCardCatalog, AgentSession, AuthoringKind, AgentStatus, AgentTab, AgentTypeId, DaemonOrchestration, DeckDirectoryEntry, DeckSnapshot, EndedRole, EvidenceItem, FleetViews, HostLevel, HostMetricsReport, NewAgentOption, PromptKeys, WorkflowStage } from "../types";
import type { PendingQuestionDto, QuestionResultDto } from "../lib/voiceQuestion";
import type { ProjectTrustRole } from "../lib/projectTrust";
import type { SelfCopy, SelfUpgradeApi, SelfUpgradeCheck, SelfUpgradePlan, SelfUpgradeResult } from "../lib/selfUpgrade";
import PROMPT_KEYS_JSON from "./prompt-keys.json";
import { voicePagesFleet } from "./fixtureCrowded";

/**
 * The fixture's stand-in for a deck identity — used as BOTH `deckId` and
 * `socketPath`, which is the one place the fixture deliberately differs from
 * live mode.
 *
 * Live mode's two values are different things since PRD #742 M5: `deckId` is an
 * opaque `deck-<16 hex>` token minted from `EndpointIdentity`, and `socketPath`
 * is the `Endpoint::describe()` label beside it. The fixture keeps one readable
 * string in both because every deck here is distinct by its label anyway, and a
 * fake hash would make each of these decks harder to recognise in a DOM dump for
 * no property gained. The collision case the id exists for — two decks the label
 * cannot tell apart — is exercised where it belongs, against the real mapping,
 * in `bridge.test.ts`.
 */
export const FIXTURE_DAEMON_ID = "/tmp/dot-agent-deck.sock";

/**
 * The remote decks the `fleet` scenario adds (PRD #742 M4), named the way the
 * desktop crate names a remote one: `Endpoint::describe()` renders a remote
 * deck as `user@host[:port]`, never as a socket path, so the fixture's ids are
 * the shape a real fleet's are.
 */
export const FIXTURE_REMOTE_DAEMON_ID = "dev@build-box";
export const FIXTURE_UNREACHABLE_DAEMON_ID = "ci@runner-7";

/**
 * The deck that is in the fleet and has not reported yet (PRD #742 M14).
 *
 * A remote deck, because that is the only kind the state lasts long enough to
 * see: a local deck is resolved by the bootstrap itself, while a remote one is
 * a tunnel, a handshake and a `ListAgents` away — bounded by the crate's
 * reconcile interval for a quiet deck and by `FORWARD_READY_TIMEOUT` (30s) for
 * one whose tunnel never comes up.
 *
 * It stays pending forever in the fixture, which a live deck does not. That is
 * the same licence the unreachable deck above takes: a fixture is one instant
 * held still, and holding still is exactly what lets this tier assert that the
 * instant reads as a deck on its way rather than as a deck that failed.
 */
export const FIXTURE_PENDING_DAEMON_ID = "ops@edge-3";

/** Which scenario `createFixtureFleet` builds; selected by `?state=`. */
export type FixtureState = "connected" | "disconnected" | "error" | "empty" | "crowded" | "fleet" | "docs" | "docs-pr" | "docs-generate" | "docs-fleet" | "docs-added" | "voice-pages" | "upgrade" | "upgrade-error" | "hook-notice" | "docs-question" | "docs-restart" | "docs-antigravity";

/**
 * PRD #1487 M5 — the versions the `upgrade` scenarios play: this app's, and the
 * older one their remote daemons run. Live mode reads both from the crate
 * (`daemon_upgrade::upgrade_offer`); the fixture only has to be consistent.
 */
export const FIXTURE_APP_VERSION = "0.45.0";
export const FIXTURE_DAEMON_VERSION = "0.44.0";
/** How long each fixture upgrade stage lasts — long enough to see, short enough for a browser test. */
export const FIXTURE_UPGRADE_STEP_MS = 250;
const FIXTURE_OLDER: { kind: "offered"; from: string; to: string } = { kind: "offered", from: FIXTURE_DAEMON_VERSION, to: FIXTURE_APP_VERSION };

const stages: WorkflowStage[] = [
  { id: "plan", label: "Plan", agentId: "planner", status: "passed", attempt: 1, enabled: true },
  { id: "build", label: "Build", agentId: "builder", status: "passed", attempt: 2, enabled: true },
  { id: "validate", label: "Validate", agentId: "builder", status: "passed", attempt: 2, enabled: true },
  { id: "review", label: "Review", agentId: "reviewer", status: "active", attempt: 1, enabled: true },
  { id: "test", label: "Test", agentId: "tester", status: "queued", attempt: 1, enabled: true },
  { id: "approve", label: "Human", status: "waiting", attempt: 1, enabled: true },
];

const evidence: EvidenceItem[] = [
  {
    id: "ev-review",
    verdict: "INFO",
    title: "Review in progress",
    summary: "Reviewer is tracing the terminal bridge and checking the retry patch against the acceptance contract.",
    from: "Builder",
    to: "Reviewer",
    at: "14:42:18",
    reason: "Build and validation passed after the second attempt, so the review edge opened.",
    acknowledged: true,
  },
  {
    id: "ev-pass",
    verdict: "PASS",
    title: "Validation recovered",
    summary: "The focused test and the complete frontend suite pass after the stale subscription cleanup was fixed.",
    from: "Validation",
    to: "Reviewer",
    at: "14:41:52",
    command: "pnpm test --run",
    exitCode: 0,
    reason: "Required checks are green and the retry budget remains within policy.",
    acknowledged: true,
  },
  {
    id: "ev-fix",
    verdict: "FIX",
    title: "Fixture exposed stale listener",
    summary: "The first build retained a Tauri listener after terminal detach and duplicated output on reconnect.",
    from: "Validation",
    to: "Builder",
    at: "14:37:09",
    command: "pnpm test -- bridge",
    exitCode: 1,
    reason: "A failed transition returns to the owning role with precise events, not a pasted transcript.",
    acknowledged: true,
  },
  {
    id: "ev-plan",
    verdict: "PASS",
    title: "Implementation contract accepted",
    summary: "The plan limits this milestone to the daemon client, terminal grid, agent profiles, and observable loop.",
    from: "Planner",
    to: "Builder",
    at: "14:32:44",
    reason: "Scope, file ownership, and exit criteria were explicit before write access transferred.",
    acknowledged: true,
  },
];

/**
 * PRD #1541 — the agent identity a deck reports beside the binary: its type,
 * whether it is mid-turn, and its prompt keys.
 *
 * The keys come from `prompt-keys.json`, which the desktop crate's
 * `the_browser_fixture_prompt_keys_match_the_registry` pins to what a deck
 * built from this tree serves, so the preview presses the real keys. Devin
 * and an unrecognised binary get no keys, as from a real deck.
 */
export const FIXTURE_PROMPT_KEYS = PROMPT_KEYS_JSON as Partial<Record<AgentTypeId, PromptKeys>>;

const FIXTURE_AGENT_TYPES: Record<string, AgentTypeId> = {
  claude: "claude_code",
  opencode: "open_code",
  codex: "codex",
  pi: "pi",
  devin: "devin",
  agy: "antigravity",
};

export function fixtureAgentIdentity(cli: string | undefined, status: AgentStatus): Pick<AgentSession, "agentType" | "turn" | "promptKeys"> {
  const agentType = (cli && FIXTURE_AGENT_TYPES[cli]) || "none";
  const promptKeys = FIXTURE_PROMPT_KEYS[agentType];
  // What `agentTurn` makes of the daemon status each fixture status stands for.
  const turn = status === "running" ? "working" : status === "needs_input" || status === "waiting" || status === "idle" ? "idle" : undefined;
  return {
    agentType,
    ...(turn ? { turn } : {}),
    ...(promptKeys ? { promptKeys } : {}),
  };
}

function withAgentIdentity(agent: AgentSession): AgentSession {
  return { ...agent, ...fixtureAgentIdentity(agent.cli, agent.status) };
}

const agents: AgentSession[] = ([
  {
    id: "planner",
    daemonId: FIXTURE_DAEMON_ID,
    tab: { kind: "dashboard" },
    role: "Planner",
    displayName: "Plan / architecture",
    cli: "claude",
    model: "opus-5",
    status: "passed",
    task: "Define the smallest observable coding loop and its acceptance contract.",
    cwd: "/dev/active/dot-agent-deck-gui",
    duration: "04:18",
    tokens: 18240,
    cost: 0.82,
    contextPercent: 38,
    worktree: "codex/visual-control-deck",
    writeLease: "read",
    rows: 32,
    cols: 110,
    toolCount: 6,
    transcript: "\u001b[2m14:28:32\u001b[0m  reading repository contract\r\n\u001b[2m14:29:16\u001b[0m  mapping daemon/client seams\r\n\u001b[32mPASS\u001b[0m  plan accepted · 6 exit criteria · 0 unresolved decisions\r\n\r\nHandoff → Builder\r\n  Implement the Tauri client as a second daemon surface.\r\n  Keep terminal bytes out of structured event state.\r\n",
  },
  {
    id: "builder",
    daemonId: FIXTURE_DAEMON_ID,
    tab: { kind: "dashboard" },
    role: "Builder",
    displayName: "Desktop implementation",
    cli: "codex",
    model: "gpt-5.6-sol",
    status: "passed",
    task: "Build the visual control room and bridge it to the existing daemon.",
    cwd: "/dev/active/dot-agent-deck-gui",
    duration: "09:44",
    tokens: 28612,
    cost: 1.34,
    contextPercent: 52,
    worktree: "codex/visual-control-deck",
    writeLease: "write",
    rows: 32,
    cols: 110,
    activeTool: "cargo check",
    toolCount: 18,
    transcript: "\u001b[2m14:34:02\u001b[0m  added desktop workspace scaffold\r\n\u001b[2m14:36:41\u001b[0m  wired daemon snapshot + terminal events\r\n\u001b[31mFAIL\u001b[0m  bridge test: listener disposed twice\r\n\u001b[33mRETRY 2/3\u001b[0m  isolating failed subscription case\r\n\u001b[2m14:40:58\u001b[0m  fixed idempotent detach cleanup\r\n\u001b[32mPASS\u001b[0m  24 tests · 0 warnings\r\n\r\nWaiting for reviewer events…\r\n",
  },
  {
    id: "reviewer",
    daemonId: FIXTURE_DAEMON_ID,
    tab: { kind: "dashboard" },
    role: "Reviewer",
    displayName: "Contract review",
    cli: "codex",
    model: "gpt-5.6-sol",
    status: "running",
    task: "Audit terminal lifecycle, unsafe actions, and event integrity.",
    cwd: "/dev/active/dot-agent-deck-gui",
    duration: "02:26",
    tokens: 9568,
    cost: 0.41,
    contextPercent: 21,
    worktree: "codex/visual-control-deck",
    writeLease: "read",
    rows: 32,
    cols: 110,
    activeTool: "rg",
    toolCount: 8,
    transcript: "\u001b[2m14:42:02\u001b[0m  reviewing frontend bridge DTOs\r\n\u001b[2m14:42:13\u001b[0m  checking destructive action gates\r\n\u001b[36mACTIVE\u001b[0m  tracing terminal detach → listener cleanup\r\n\r\n$ rg \"desktop_terminal\" desktop/src desktop/src-tauri\r\n",
  },
  {
    id: "tester",
    daemonId: FIXTURE_DAEMON_ID,
    tab: { kind: "dashboard" },
    role: "Tester",
    displayName: "User-path verification",
    cli: "codex",
    model: "gpt-5.6-sol",
    status: "queued",
    task: "Exercise fixture, live disconnect, terminal input, and approval paths.",
    cwd: "/dev/active/dot-agent-deck-gui",
    duration: "00:00",
    tokens: 0,
    cost: 0,
    contextPercent: 0,
    worktree: "codex/visual-control-deck",
    writeLease: "none",
    rows: 32,
    cols: 110,
    toolCount: 0,
    transcript: "\u001b[2mQueued\u001b[0m\r\n\r\nStarts after Reviewer returns PASS.\r\n",
  },
] satisfies AgentSession[]).map(withAgentIdentity);

/** One agent in the crowded scenario, described only by what a daemon reports. */
interface CrowdedSeed {
  id: string;
  displayName: string;
  role: string;
  /** The daemon's own agent-type vocabulary, exactly as live mode renders it. */
  cli: string;
  status: AgentStatus;
  cwd: string;
  tab: AgentTab;
  activeTool?: string;
  activeToolDetail?: string;
  toolCount: number;
  /**
   * `SessionSnapshot.last_user_prompt`, which live mode reports as of M8.
   * Deliberately absent on some seeds: an agent that has emitted no prompt
   * event is the ordinary case, and the screen has to look right for it.
   */
  lastUserPrompt?: string;
  /**
   * `SessionSnapshot.live_target`, likewise reported as of M8. Omitted where
   * the daemon would declare no live target — which the fixture keeps as
   * `"unknown"`, the same sentinel `agentFromDto` writes.
   */
  writeLease?: AgentSession["writeLease"];
  /**
   * `SessionSnapshot.last_activity_ms`, reported as of M9. Given as an AGE in
   * minutes rather than an absolute instant so a fixture capture reads the same
   * on any day, and left off some seeds because a daemon with no live session
   * for an agent reports none — the blank case the screen has to look right for.
   */
  quietForMinutes?: number;
  /**
   * `AgentRecord.spawned_at_ms`, reported as of M11. Given as an AGE in minutes
   * for the same reason `quietForMinutes` is, and left off some seeds because a
   * daemon that did not spawn an agent reports no spawn time — the blank case
   * the screen has to look right for.
   *
   * Every seed that has one has it at or above its `quietForMinutes`: an agent
   * cannot have last done something before it existed, and a fixture that
   * showed otherwise would be previewing a state no daemon can produce.
   */
  upForMinutes?: number;
}

/**
 * Builds a crowded-scenario agent whose every non-daemon-reported field carries
 * the SAME placeholder `agentFromDto` hardcodes in live mode, rather than a
 * plausible-looking number. That makes `?fixture=1&state=crowded` a faithful
 * preview of a real daemon at fifteen agents on both screens, instead of a demo
 * that flatters a design with data the daemon cannot supply (PRD #745 M1).
 */
function crowdedAgent(seed: CrowdedSeed): AgentSession {
  const orchestration = seed.tab.kind === "orchestration" ? seed.tab : undefined;
  return {
    id: seed.id,
    daemonId: FIXTURE_DAEMON_ID,
    role: seed.role,
    displayName: seed.displayName,
    cli: seed.cli,
    ...fixtureAgentIdentity(seed.cli, seed.status),
    model: "Unavailable",
    status: seed.status,
    task: seed.lastUserPrompt
      ?? (seed.activeTool
        ? `Active tool: ${seed.activeTool}${seed.activeToolDetail ? ` · ${seed.activeToolDetail}` : ""}`
        : "Task metadata unavailable from the daemon"),
    cwd: seed.cwd,
    // No attempt: live mode reports none, and the crowded scenario is meant to
    // be a faithful preview of a real daemon (PRD #745 M8).
    duration: "—",
    tokens: 0,
    cost: 0,
    contextPercent: 0,
    worktree: "Unavailable",
    writeLease: seed.writeLease ?? "unknown",
    lastUserPrompt: seed.lastUserPrompt,
    // Relative to the moment the fixture is built, so `?fixture=1&state=crowded`
    // shows a spread of ages — "just now" through days — instead of one frozen
    // instant that reads as a fleet nobody has touched since the fixture was
    // written.
    lastActivityMs: seed.quietForMinutes === undefined ? undefined : Date.now() - seed.quietForMinutes * 60_000,
    // Likewise relative, so the uptime column shows a spread — minutes through
    // days — rather than one frozen instant (PRD #745 M11).
    spawnedAtMs: seed.upForMinutes === undefined ? undefined : Date.now() - seed.upForMinutes * 60_000,
    rows: 40,
    cols: 132,
    activeTool: seed.activeTool,
    activeToolDetail: seed.activeToolDetail,
    toolCount: seed.toolCount,
    transcript: "",
    tab: seed.tab,
    inOrchestration: Boolean(orchestration),
    isStartRole: orchestration?.isStartRole ?? false,
  };
}

/** What the preview was asked to start — `start_agent`'s fields plus the id the fixture deck minted. */
export interface FixtureStartedAgent {
  id: string;
  daemonId: string;
  displayName?: string;
  command?: string;
  cwd?: string;
  rows?: number;
  cols?: number;
  /** Issue #1496: recorded on the agent, as the live daemon records it. */
  authoringKind?: AuthoringKind;
}

/**
 * The agent a fixture deck gains when the preview starts one (PRD #1223 M3).
 *
 * Shaped the way `agentFromDto` shapes a freshly spawned LIVE agent, by the
 * convention {@link crowdedAgent} set: an agent that has emitted no hook event
 * yet is `running` (the crate maps a record with no hook state to `running`),
 * every field the daemon does not report carries live mode's placeholder, and
 * there is no tool, prompt or activity to show. The CLI is the command's first
 * word and absent when no command was given — the daemon then starts its
 * default shell and names no binary, and absence is the honest rendering.
 */
export function createFixtureStartedAgent(started: FixtureStartedAgent): AgentSession {
  const cli = started.command?.trim().split(/\s+/)[0] || undefined;
  const role = cli ? cli.charAt(0).toUpperCase() + cli.slice(1) : "Agent";
  return {
    id: started.id,
    daemonId: started.daemonId,
    role,
    displayName: started.displayName || role,
    cli,
    // None: the tile prints the model in fixture mode, and a live tile has
    // none to print (issue #2001), so an empty one previews it faithfully.
    model: "",
    status: "running",
    task: "Task metadata unavailable from the daemon",
    cwd: started.cwd,
    duration: "—",
    tokens: 0,
    cost: 0,
    contextPercent: 0,
    worktree: "Unavailable",
    writeLease: "unknown",
    spawnedAtMs: Date.now(),
    ...(started.authoringKind ? { authoringKind: started.authoringKind } : {}),
    rows: started.rows ?? 24,
    cols: started.cols ?? 80,
    toolCount: 0,
    transcript: "",
    tab: { kind: "dashboard" },
    inOrchestration: false,
    isStartRole: false,
  };
}

/**
 * The next id a fixture deck mints: the lowest positive integer none of its
 * agents already uses. A daemon mints per-daemon monotonic integers, so two
 * decks answering the same id is the ordinary case the preview must show too.
 */
export function nextFixtureAgentId(agents: readonly AgentSession[]): string {
  let next = 1;
  while (agents.some((agent) => agent.id === String(next))) next += 1;
  return String(next);
}

/**
 * PRD #1223 M4 — each connected fixture deck's home directory, which is where
 * the New agent dialog's directory step opens on it.
 *
 * Different per deck on purpose: a preview that listed the wrong deck's tree
 * would show the wrong home, where two identical trees would hide it.
 */
export const FIXTURE_HOMES: Readonly<Record<string, string>> = {
  [FIXTURE_DAEMON_ID]: "/home/dev",
  [FIXTURE_REMOTE_DAEMON_ID]: "/home/build",
};

/** One directory of a fixture deck's tree, shaped the way a deck lists one. */
export interface FixtureDirectory {
  path: string;
  parent?: string;
  entries: DeckDirectoryEntry[];
}

/**
 * The filesystem a fixture deck lists, rooted at `/`: a home holding a project
 * directory (it carries the marker) and an ordinary one, and a directory one
 * level deeper inside the ordinary one — enough to browse into, confirm a
 * directory with no subdirectories, and go back up through every parent.
 *
 * Issue #1240: `scratch/notes` also holds a hidden directory (`.drafts`) and a
 * symlink (`latest`, leading to `demo-project`), which a deck lists only when
 * asked — so by default `notes` still has no subdirectories.
 *
 * Every path here is the fixture DECK's answer, the way a daemon answers with
 * its own canonical spelling. The dialog never builds one of these itself.
 */
export function fixtureDirectoryTree(home: string): Map<string, FixtureDirectory> {
  const user = home.split("/").filter(Boolean).at(-1) ?? "dev";
  const entry = (path: string, isProject = false): DeckDirectoryEntry => ({ path, displayName: path.split("/").at(-1) ?? path, isProject });
  const tree: FixtureDirectory[] = [
    { path: "/", entries: [entry("/home")] },
    { path: "/home", parent: "/", entries: [entry(`/home/${user}`)] },
    { path: home, parent: "/home", entries: [entry(`${home}/demo-project`, true), entry(`${home}/scratch`)] },
    { path: `${home}/demo-project`, parent: home, entries: [] },
    { path: `${home}/scratch`, parent: home, entries: [entry(`${home}/scratch/notes`), entry(`${home}/scratch/twin-project`, true)] },
    { path: `${home}/scratch/notes`, parent: `${home}/scratch`, entries: [entry(`${home}/scratch/notes/.drafts`), { path: `${home}/demo-project`, displayName: "latest", isProject: true, isSymlink: true }] },
    { path: `${home}/scratch/notes/.drafts`, parent: `${home}/scratch/notes`, entries: [] },
    { path: `${home}/scratch/twin-project`, parent: `${home}/scratch`, entries: [] },
  ];
  return new Map(tree.map((directory) => [directory.path, directory]));
}

/**
 * PRD #1223 M6 — the orchestrations a fixture deck's `demo-project` defines, as
 * that deck's `ResolveProject` answers them: one, `demo-loop`, whose
 * `planner` starts the run and whose `builder` works for it.
 *
 * `scratch/twin-project` is the audit F2 case: it defines `twin-loop` TWICE —
 * which a real config may, since validation only warns — and `solo-loop` once,
 * so the preview shows namesakes disabled beside an orchestration that can be
 * chosen. Every other directory in {@link fixtureDirectoryTree} is an ordinary
 * one.
 */
export function fixtureProjectOrchestrations(home: string, path: string): DaemonOrchestration[] | undefined {
  if (path === `${home}/scratch/twin-project`) {
    const single = (name: string, role: string): DaemonOrchestration => ({ name, displayName: name, default: false, roles: [{ name: role, displayName: role, start: true }] });
    return [single("twin-loop", "planner"), single("solo-loop", "planner"), single("twin-loop", "builder")];
  }
  if (path !== `${home}/demo-project`) return undefined;
  return [
    {
      name: "demo-loop",
      displayName: "demo-loop",
      default: true,
      roles: [
        { name: "planner", displayName: "planner", start: true },
        { name: "builder", displayName: "builder", start: false },
      ],
    },
  ];
}

/**
 * PRD #1885 — the `project-trust` docs scene (`?fixture=1&state=docs&trust=changed`):
 * `demo-project` defines `team` instead of `demo-loop`, and its review reads
 * `changed since you approved it`. The TUI capture
 * (`docs_screenshot_project_trust` in `tests/e2e_docs_screenshots.rs`) writes
 * the same roles into its project and approves the earlier text, so the two
 * images show one state: `orchestrator` unchanged, `coder` changed, `tester`
 * new and `reviewer` removed. Change the two together.
 */
export const DOCS_TRUST_ORCHESTRATION: DaemonOrchestration = {
  name: "team",
  displayName: "team",
  default: true,
  roles: [
    { name: "orchestrator", displayName: "orchestrator", start: true },
    { name: "coder", displayName: "coder", start: false },
    { name: "tester", displayName: "tester", start: false },
  ],
};

/** The review the `project-trust` scene's deck answers for `team`, in the TUI capture's words. */
export const DOCS_TRUST_ROLES: ProjectTrustRole[] = [
  { name: "orchestrator", command: "claude", start: true, clear: false, prompt: ["Break the task into steps and delegate each one."] },
  { name: "coder", change: "changed", command: "claude --model opus", start: false, clear: true, prompt: ["Implement the task you are given and run the tests."] },
  { name: "tester", change: "new", command: "codex", start: false, clear: true, prompt: ["Write a failing test for the task, then report it."] },
];

/** The role the `project-trust` scene's approval had and its config no longer defines. */
export const DOCS_TRUST_REMOVED_ROLES: readonly string[] = ["reviewer"];

/**
 * The commands `demo-loop`'s roles are configured with on a fixture deck — the
 * deck's own config, which never crosses the wire. The fixture deck starts each
 * role with its command the way a live deck does for a launch from the New
 * agent dialog, so the preview's role panes are labelled by what they run.
 */
export const FIXTURE_ROLE_COMMANDS: Readonly<Record<string, string>> = {
  planner: "claude",
  builder: "codex",
};

/** The `agent` each of `demo-loop`'s roles declares on a fixture deck (issue #824's Agent selector). */
export const FIXTURE_ROLE_AGENTS: Readonly<Record<string, string>> = {
  planner: "claude",
  builder: "codex",
};

/**
 * The agent registry a fixture deck reports, shaped as `new-agent-options`
 * reports the real one: each entry's first basename as the id, its display name, its
 * default command, in registry order. The fixture has no Rust to ask, so this
 * is preview data — a live deck answers with its own build's list, and an
 * older live deck's fallback comes from this app's Rust build, never from here.
 */
export function fixtureAgentRegistry(): NewAgentOption[] {
  return [
    { id: "claude", displayName: "Claude Code", defaultCommand: "claude" },
    { id: "opencode", displayName: "OpenCode", defaultCommand: "opencode" },
    { id: "pi", displayName: "Pi", defaultCommand: "pi" },
    { id: "codex", displayName: "Codex", defaultCommand: "codex" },
    { id: "devin", displayName: "Devin", defaultCommand: "devin" },
    { id: "agy", displayName: "Antigravity", defaultCommand: "agy" },
  ];
}

/**
 * The `default_command` each fixture deck's host configures, if any. The remote
 * deck has one and the local deck does not, so the preview shows both halves
 * of the Command prefill order.
 */
export const FIXTURE_DEFAULT_COMMANDS: Readonly<Record<string, string>> = {
  [FIXTURE_REMOTE_DAEMON_ID]: "claude",
};

/**
 * PRD #2662 M2 — the preview's Substrate: with `?substrate=1` every fixture
 * deck is one installed in a cluster, so an agent started there wears the
 * badge the crate sends (`Substrate`); `?substrate=reconnecting` (or
 * `starting`) shows that link state instead, for the docs' screenshots.
 */
export function fixtureSubstrateBadge(): string | undefined {
  const requested = typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("substrate");
  if (requested === null || requested.trim() === "" || requested === "0") return undefined;
  const state = requested.trim().toLowerCase();
  if (state === "start-failed") return "Substrate · start failed";
  return state === "reconnecting" || state === "starting" ? `Substrate · ${state}` : "Substrate";
}

/**
 * PRD #2662 M9a — why the preview's cluster has no room for an agent
 * (`?substrate=start-failed`): the reason the TUI's `substrate-start-failed`
 * capture stages on the direct test host, in the daemon's words.
 */
export const FIXTURE_NO_ROOM = "the cluster has no room for the agent: no worker has room for the actor";

/**
 * PRD #2662 M9a — the deck message the preview's agent had not confirmed when
 * the deck restarted (`?substrate=restarted`).
 */
export const FIXTURE_UNCONFIRMED_ID = "m-oj4hazfz-5d1c2e7a90b34f61";

/**
 * PRD #2662 M9a — what an agent started under `?substrate=start-failed` or
 * `?substrate=restarted` shows: a start the cluster had no room for, which
 * ended for good, its pane's last line and its card saying why; or an agent
 * taken back after the deck restarted, whose pane header says so and names a
 * message it had not confirmed, while its terminal shows only what the agent
 * drew, a full-screen repaint. The words are the crate's (`START_FAILED_LEAD`,
 * `RESTARTED_LINE` and `UNCONFIRMED_LEAD` in `src/agent_pty.rs`).
 */
export function fixtureSubstrateStart(): Pick<AgentSession, "transcript"> & Partial<Pick<AgentSession, "startFailedLine" | "restartLines" | "status" | "daemonStatus">> | undefined {
  const requested = typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("substrate");
  const line = (sentence: string) => `\r\n[dot-agent-deck] ${sentence}\r\n`;
  if (requested === "start-failed") {
    // The daemon's status for a start that failed for good (`map_agent` in
    // `desktop/src-tauri/src/dto.rs`): Error, as the TUI's card reads it.
    return { transcript: line(FIXTURE_NO_ROOM), startFailedLine: `Did not start: ${FIXTURE_NO_ROOM}`, status: "failed", daemonStatus: "error" };
  }
  if (requested === "restarted") {
    return {
      // A full-screen agent's repaint: the alternate screen, cleared.
      transcript: "\x1b[?1049h\x1b[H\x1b[2JReady for a task.\r\n",
      restartLines: [
        "DOT Deck restarted: earlier output is gone; check your last input arrived.",
        `May not have arrived, not sent again: ${FIXTURE_UNCONFIRMED_ID}`,
      ],
    };
  }
  return undefined;
}

/** Whether the fixture's decks are installed in a cluster: the URL names a Substrate scene (`substrate=…`, or any `substrate-…`). */
function fixtureClusterDeck(): boolean {
  if (fixtureSubstrateBadge() !== undefined) return true;
  return typeof window !== "undefined" && [...new URLSearchParams(window.location.search).keys()].some((key) => key.startsWith("substrate-"));
}

/**
 * Issue #2663: the agents a fixture deck reports installed on its host — Add a
 * deck's picker. Claude Code and Codex unless the URL's `installed` names
 * others (`installed=claude,codex,opencode`), or none (`installed=`).
 */
export function fixtureInstalledAgents(): string[] {
  const requested = typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("installed");
  if (requested === null) return ["claude", "codex"];
  return requested.split(",").map((id) => id.trim()).filter((id) => id.length > 0);
}

function orchestrationTab(orchestrationId: string, name: string, displayTitle: string, roleName: string, roleIndex: number, isStartRole = false, cwd?: string): AgentTab {
  return { kind: "orchestration", orchestrationId, name, displayTitle, roleName, roleIndex, isStartRole, cwd };
}

/*
 * Neutral home paths: a fixture capture is what ends up in a screenshot or a
 * demo recording, so it carries no real machine's username or directory layout.
 * They stay home-SHAPED on purpose, because that is what exercises the
 * overview's home-relative rendering (`~/code/...`) in the very captures where
 * an absolute home path would be the thing worth hiding.
 */
const DECK_CWD = "/home/dev/code/dot-agent-deck";
const PRD_CWD = "/home/dev/code/dot-agent-deck-dispatch-prd-745";

/**
 * Fifteen agents across two orchestrations, one mode bucket and three
 * standalone panes — the scale the overview exists for. Ids are per-daemon
 * monotonic integers because that is what the daemon mints, which is also why
 * nothing may key an agent by the bare id alone.
 *
 * Deliberately declared out of role order, and orchestration `dot-ai`'s start
 * role is deliberately NOT its first role, so grouping, ordering and
 * coordinator identification are three separate things a screen has to get
 * right rather than one accident of declaration order.
 */
const crowdedAgents: AgentSession[] = [
  crowdedAgent({ id: "2", displayName: "coder", role: "Coder", cli: "claude", status: "running", cwd: PRD_CWD, toolCount: 132, upForMinutes: 41, quietForMinutes: 0, activeTool: "edit", activeToolDetail: "desktop/src/components/AgentOverview.tsx", writeLease: "write", lastUserPrompt: "Surface the honest fields and stop presenting attempt and branch as facts.", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "coder", 1, false, PRD_CWD) }),
  crowdedAgent({ id: "7", displayName: "writer", role: "Writer", cli: "claude", status: "running", cwd: DECK_CWD, toolCount: 19, upForMinutes: 96, quietForMinutes: 2, activeTool: "write", activeToolDetail: "docs/develop/desktop-gui.md", writeLease: "write", lastUserPrompt: "Document the overview screen and the demand-driven attach model.", tab: orchestrationTab("orc-dot-ai", "dot-ai", "dot-ai · docs refresh", "writer", 0, false, DECK_CWD) }),
  // No prompt and no lease: a pane the daemon adopted but that has emitted no
  // prompt event yet. Both columns stay blank, which is the case the screen has
  // to look right for.
  crowdedAgent({ id: "13", displayName: "Scratch shell", role: "Codex", cli: "codex", status: "idle", cwd: DECK_CWD, toolCount: 2, tab: { kind: "dashboard" } }),
  crowdedAgent({ id: "1", displayName: "orchestrator", role: "Orchestrator", cli: "claude", status: "running", cwd: PRD_CWD, toolCount: 47, upForMinutes: 194, quietForMinutes: 0, activeTool: "read", activeToolDetail: "prds/done/745-desktop-agent-overview-landing-screen.md", writeLease: "write", lastUserPrompt: "Run PRD 745 to done: delegate each milestone and verify the gates yourself.", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "orchestrator", 0, true, PRD_CWD) }),
  // History-only: a wrapped session the deck can replay but cannot type into.
  crowdedAgent({ id: "11", displayName: "Second opinion", role: "Open code", cli: "opencode", status: "running", cwd: DECK_CWD, toolCount: 33, upForMinutes: 12, quietForMinutes: 1, activeTool: "read", activeToolDetail: "src/state.rs", writeLease: "read", lastUserPrompt: "Read the daemon state module and tell me which fields never reach the desktop.", tab: { kind: "mode", name: "review" } }),
  crowdedAgent({ id: "5", displayName: "docs", role: "Docs", cli: "codex", status: "idle", cwd: PRD_CWD, toolCount: 0, upForMinutes: 58, quietForMinutes: 34, writeLease: "write", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "docs", 4, false, PRD_CWD) }),
  crowdedAgent({ id: "9", displayName: "orchestrator", role: "Orchestrator", cli: "claude", status: "idle", cwd: DECK_CWD, toolCount: 12, upForMinutes: 213, quietForMinutes: 8, writeLease: "write", lastUserPrompt: "Refresh the docs set for the release and hand each page to a reviewer.", tab: orchestrationTab("orc-dot-ai", "dot-ai", "dot-ai · docs refresh", "orchestrator", 2, true, DECK_CWD) }),
  crowdedAgent({ id: "4", displayName: "reviewer", role: "Reviewer", cli: "codex", status: "running", cwd: PRD_CWD, toolCount: 24, upForMinutes: 47, quietForMinutes: 3, activeTool: "grep", activeToolDetail: "attachAgents", writeLease: "write", lastUserPrompt: "Audit the attach path: prove the overview opens no socket, report findings only.", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "reviewer", 3, false, PRD_CWD) }),
  crowdedAgent({ id: "14", displayName: "Changelog sweep", role: "Claude code", cli: "claude", status: "running", cwd: DECK_CWD, toolCount: 15, upForMinutes: 3, quietForMinutes: 0, activeTool: "bash", activeToolDetail: "git log --oneline -20", writeLease: "write", lastUserPrompt: "Collect every changelog fragment merged since the last tag and group them.", tab: { kind: "dashboard" } }),
  crowdedAgent({ id: "6", displayName: "release", role: "Release", cli: "claude", status: "failed", cwd: PRD_CWD, toolCount: 8, upForMinutes: 88, quietForMinutes: 71, activeTool: "bash", activeToolDetail: "cargo test-fast", writeLease: "write", lastUserPrompt: "Cut the release once the fast tier is green.", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "release", 5, false, PRD_CWD) }),
  crowdedAgent({ id: "3", displayName: "tester", role: "Tester", cli: "codex", status: "needs_input", cwd: PRD_CWD, toolCount: 61, upForMinutes: 33, quietForMinutes: 17, writeLease: "write", lastUserPrompt: "Write the failing test first, then hand it back without fixing it.", tab: orchestrationTab("orc-745", "dot-agent-deck", "PRD 745 · agent dashboard", "tester", 2, false, PRD_CWD) }),
  crowdedAgent({ id: "10", displayName: "publisher", role: "Publisher", cli: "codex", status: "idle", cwd: DECK_CWD, toolCount: 0, tab: orchestrationTab("orc-dot-ai", "dot-ai", "dot-ai · docs refresh", "publisher", 3, false, DECK_CWD) }),
  // View-only: the daemon knows the session but holds nothing it can write to.
  crowdedAgent({ id: "15", displayName: "pi-extension spike", role: "Pi", cli: "pi", status: "idle", cwd: `${DECK_CWD}/pi-extension`, toolCount: 0, quietForMinutes: 2760, writeLease: "none", tab: { kind: "dashboard" } }),
  crowdedAgent({ id: "8", displayName: "reviewer", role: "Reviewer", cli: "codex", status: "idle", cwd: DECK_CWD, toolCount: 5, upForMinutes: 168, quietForMinutes: 128, writeLease: "write", lastUserPrompt: "Review the docs refresh for accuracy against the current CLI flags.", tab: orchestrationTab("orc-dot-ai", "dot-ai", "dot-ai · docs refresh", "reviewer", 1, false, DECK_CWD) }),
  crowdedAgent({ id: "12", displayName: "Security pass", role: "Claude code", cli: "claude", status: "needs_input", cwd: DECK_CWD, toolCount: 7, upForMinutes: 27, quietForMinutes: 9, tab: { kind: "mode", name: "review" } }),
];

/**
 * The `?fixture=1&state=docs` scenario: the four agents the TUI half of the
 * docs screenshots opens in dashboard panes and describes with synthetic hook
 * events (`DASHBOARD_AGENTS` in `tests/e2e_docs_screenshots.rs`, issue #1322), so the
 * TUI and desktop images of the `dashboard` scenario depict ONE state. Names,
 * agent types, directory, prompts, tools and ages are the TUI's; each status is
 * what live mode maps the TUI's hook state to (`DAEMON_STATUS` in
 * `lib/bridge.ts`), which keeps the TUI's Idle and Needs Input as `idle` and
 * `needs_input` and folds its Working into `running`. Keep the two lists in step when either moves.
 *
 * Separate from `agents` on purpose: the `connected` scenario is what the unit
 * and snapshot tests are written against, and a docs image must not be able to
 * move them.
 */
const DOCS_CWD = "/home/dev/storefront";
/*
 * Each docs agent's uptime in minutes: `up_for_minutes` of the same-named agent
 * in `DASHBOARD_AGENTS` (`tests/e2e_docs_screenshots.rs`), which stamps that
 * agent's `session_start` this far back. The TUI capture's status events are
 * stamped seconds before the capture (`quiet_for_secs`, the cards' `Last:`
 * labels: a TUI card's last activity cannot read older than its pane, and the
 * capture opens the panes), so every docs agent's last activity here is
 * `DOCS_QUIET_MINUTES` — under a minute, which the overview reads as `just now`.
 * The depicted state is one fleet: agents up for hours, each active seconds
 * ago. Change a value here and in the test together.
 */
const DOCS_UP_MINUTES = {
  plan: 135,
  impl: 65,
  review: 70,
  verify: 80,
} as const;
const DOCS_QUIET_MINUTES = 0;
/**
 * What the docs `agent-pane` screenshot shows in the open agent's terminal.
 * The browser fixture has no PTY, so the pane shows the transcript the
 * terminal writes on mount; without one the image is a blank terminal. Fixed
 * text only: no timestamps, pids or host paths, so the capture is stable.
 */
const DOCS_IMPL_TRANSCRIPT = [
  "\u001b[1m›\u001b[0m Add the retry action to the checkout view.",
  "",
  "\u001b[36m•\u001b[0m Read src/components/CheckoutView.tsx",
  "\u001b[36m•\u001b[0m Read src/api/payments.ts",
  "\u001b[36m•\u001b[0m Edit src/components/RetryPayment.tsx",
  "    \u001b[32m+ export function RetryPayment({ onRetry, pending }: RetryPaymentProps) {\u001b[0m",
  "    \u001b[32m+   return <button disabled={pending} onClick={onRetry}>Retry payment</button>;\u001b[0m",
  "    \u001b[32m+ }\u001b[0m",
  "\u001b[36m•\u001b[0m Ran npm test -- checkout",
  "    \u001b[32mPASS\u001b[0m  src/components/RetryPayment.test.tsx (3 tests)",
  "",
  "The retry button renders and disables itself while a payment is pending.",
  "Next: wire it into CheckoutView and cover the failed-payment path.",
  "",
].join("\r\n");
/*
 * PR #2491 review J7 — Contract review's terminal in the `cards=tree` scenes,
 * whose Card tab screenshots show it: the reviewer comparing the payment
 * API's responses and running the checkout tests, as its card reports, so the
 * pane beside the panel reads as an agent at work rather than one that failed
 * to load. Deterministic: no clock, no paths outside the scene's project.
 */
const DOCS_REVIEW_TRANSCRIPT = [
  "\u001b[1m›\u001b[0m Check the payment API for breaking changes.",
  "\u001b[36m•\u001b[0m Compared v2 and v3 responses",
  "    \u001b[33m~ payment.status\u001b[0m  new value \"retrying\"",
  "    \u001b[32m= payment.amount\u001b[0m  unchanged",
  "\u001b[36m•\u001b[0m Ran cargo test checkout_retry",
  "    \u001b[32mok\u001b[0m  14 passed; 1 ignored",
  "",
  "One breaking change: the new status.",
  "Asked on the card: ship it behind a flag?",
  "",
].join("\r\n");
const docsAgents: AgentSession[] = [
  crowdedAgent({ id: "1", displayName: "Plan / architecture", role: "Claude code", cli: "claude", status: "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: DOCS_UP_MINUTES.plan, quietForMinutes: DOCS_QUIET_MINUTES, lastUserPrompt: "Map the checkout flow and propose a retry design.", tab: { kind: "dashboard" } }),
  { ...crowdedAgent({ id: "2", displayName: "Desktop implementation", role: "Codex", cli: "codex", status: "running", cwd: DOCS_CWD, toolCount: 0, upForMinutes: DOCS_UP_MINUTES.impl, quietForMinutes: DOCS_QUIET_MINUTES, activeTool: "Edit", activeToolDetail: "src/components/RetryPayment.tsx", lastUserPrompt: "Add the retry action to the checkout view.", tab: { kind: "dashboard" } }), transcript: DOCS_IMPL_TRANSCRIPT },
  crowdedAgent({ id: "3", displayName: "Contract review", role: "Claude code", cli: "claude", status: "running", cwd: DOCS_CWD, toolCount: 0, upForMinutes: DOCS_UP_MINUTES.review, quietForMinutes: DOCS_QUIET_MINUTES, activeTool: "Bash", activeToolDetail: "cargo test checkout_retry", lastUserPrompt: "Check the payment API for breaking changes.", tab: { kind: "dashboard" } }),
  crowdedAgent({ id: "4", displayName: "User-path verification", role: "Open code", cli: "opencode", status: "needs_input", cwd: DOCS_CWD, toolCount: 0, upForMinutes: DOCS_UP_MINUTES.verify, quietForMinutes: DOCS_QUIET_MINUTES, lastUserPrompt: "Walk the checkout path and report failures.", tab: { kind: "dashboard" } }),
];

/**
 * PRD #1886 part B — the one-time "Let agents stop the deck?" question a
 * `coder` agent raised (`stop-question=ask`), the state the TUI's
 * `agent-permission-prompt` image shows.
 */
const docsStopQuestion = {
  revision: 1,
  requests: [{ requestId: "0123456789abcdef0123456789abcdef", key: "stop-deck", paneId: "coder", paneName: "coder", folder: "/home/dev/storefront", askedAt: "2026-09-01T12:00:00Z" }],
};

/**
 * PRD #1886 audit A5 — the same question from a pane whose name and folder
 * are as long as the dialog shows (`stop-question=long`), in wide characters,
 * so a screenshot shows each label cut on its own line with the warning and
 * both choices in place.
 */
const longStopQuestion = {
  revision: 1,
  requests: [{ requestId: "fedcba9876543210fedcba9876543210", key: "stop-deck", paneId: "coder", paneName: "長いペイン名".repeat(11).slice(0, 64), folder: `/home/dev/${"ＷＩＤＥ".repeat(30)}`.slice(0, 96), askedAt: "2026-09-01T12:00:00Z" }],
};

/**
 * PRD #1886 — whether `requestId` is the stop question this scene's deck asks
 * (`stop-question=ask` or `long`), so the preview can answer it as a deck
 * would and the app shows the sentence an answer leaves behind.
 */
export function fixtureStopQuestionAsked(requestId: string): boolean {
  const scene = sceneParam("stop-question", "ask") ? docsStopQuestion : sceneParam("stop-question", "long") ? longStopQuestion : undefined;
  return scene?.requests.some((request) => request.requestId === requestId) ?? false;
}

/** Whether the page was opened with `name=value` in its URL. */
function sceneParam(name: string, value: string): boolean {
  return typeof window !== "undefined" && new URLSearchParams(window.location.search).get(name) === value;
}

/**
 * PRD #1790 — the `docs` agents just after the deck brought them back on its
 * own (`interrupted=auto-docs`), each idle and up a minute: the Claude Code
 * and Codex agents in their conversations, and the unit started over, a Devin
 * because the deck cannot resume one.
 */
function autoRestoredDocsAgents(): AgentSession[] {
  return docsAgents.map((agent) => {
    const cli = agent.displayName === "User-path verification" ? "devin" : agent.cli;
    return {
      ...agent,
      cli,
      ...(cli === "devin" ? { role: "Devin" } : {}),
      ...fixtureAgentIdentity(cli, "idle"),
      status: "idle",
      activeTool: undefined,
      activeToolDetail: undefined,
      spawnedAtMs: Date.now() - 60_000,
    };
  });
}

/**
 * PRD #1790 Stage 4 — a team the deck brought back on its own after a restart
 * (`interrupted=auto-team`): the three roles of `release-team` in
 * `storefront`, each back in its seat, idle and up a minute: the
 * orchestrator with its conversation, the two workers started over. The
 * TUI's `team-restore` image runs the same team.
 */
function autoRestoredTeamAgents(): AgentSession[] {
  const roles = [
    { id: "1", role: "Orchestrator", name: "orchestrator", prompt: "Ship the checkout retry: plan it, build it, review it." },
    { id: "2", role: "Coder", name: "coder", prompt: "Add the retry action to the checkout view." },
    { id: "3", role: "Reviewer", name: "reviewer", prompt: "Review the checkout retry change." },
  ];
  return roles.map((seat, index) => ({
    ...crowdedAgent({ id: seat.id, displayName: seat.name, role: seat.role, cli: "claude", status: "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: 1, quietForMinutes: DOCS_QUIET_MINUTES, lastUserPrompt: seat.prompt, tab: orchestrationTab("release-team-instance", "release-team", "release-team", seat.name, index, index === 0, DOCS_CWD) }),
    spawnedAtMs: Date.now() - 60_000,
  }));
}

/** The on-demand orchestration the `on-demand=` scenes show: its id, config name and title, the TUI captures' own. */
const ON_DEMAND_ID = "on-demand-instance";
const ON_DEMAND_NAME = "on-demand";
const ON_DEMAND_TITLE = "checkout-review";

/** Which on-demand scene the page was opened with (`on-demand=open`, `instances` or `crashed`), if any. */
function onDemandScene(): "open" | "instances" | "crashed" | undefined {
  return (["open", "instances", "crashed"] as const).find((scene) => sceneParam("on-demand", scene));
}

/**
 * PRD #929 — the agents a deck lists for an on-demand orchestration: the
 * orchestrator alone when it was just opened, then the open instances of its
 * `reviewer` role, which share the role's index under names of their own.
 * `instances` lists reviewer-10 before reviewer-2, so the order on screen is
 * the dashboard's; `crashed` leaves reviewer-2 out, which
 * {@link onDemandEndedRoles} reports as exited.
 */
function onDemandAgents(scene: "open" | "instances" | "crashed"): AgentSession[] {
  const tab = (name: string, index: number): AgentTab => ({ ...orchestrationTab(ON_DEMAND_ID, ON_DEMAND_NAME, ON_DEMAND_TITLE, name, index, index === 0, DOCS_CWD), ...(index === 0 ? {} : { onDemandInstance: true }) }) as AgentTab;
  const orchestrator = crowdedAgent({ id: "1", displayName: "orchestrator", role: "Orchestrator", cli: "claude", status: "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: scene === "open" ? 1 : 48, quietForMinutes: scene === "open" ? 0 : 1, ...(scene === "open" ? {} : { lastUserPrompt: "Review the checkout changes, one reviewer per area." }), tab: tab("orchestrator", 0) });
  if (scene === "open") return [orchestrator];
  const first = crowdedAgent({ id: "2", displayName: "reviewer-1", role: "Reviewer", cli: "claude", status: "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: 31, quietForMinutes: 6, lastUserPrompt: "Review the checkout retry flow.", tab: tab("reviewer-1", 1) });
  if (scene === "crashed") return [orchestrator, first];
  const second = crowdedAgent({ id: "3", displayName: "reviewer-2", role: "Reviewer", cli: "claude", status: "running", cwd: DOCS_CWD, toolCount: 0, upForMinutes: 24, quietForMinutes: 0, activeTool: "Read", activeToolDetail: "src/payments/errors.ts", lastUserPrompt: "Review the payment API error handling.", tab: tab("reviewer-2", 1) });
  const tenth = crowdedAgent({ id: "11", displayName: "reviewer-10", role: "Reviewer", cli: "claude", status: "running", cwd: DOCS_CWD, toolCount: 0, upForMinutes: 3, quietForMinutes: 0, activeTool: "Grep", activeToolDetail: "retryPayment", lastUserPrompt: "Review the checkout tests.", tab: tab("reviewer-10", 1) });
  return [orchestrator, tenth, first, second];
}

/** PRD #929 — the instance the `on-demand=crashed` scene's deck reports as exited, worded as the daemon words it (`tests/fixtures/ended-role.json`). */
function onDemandEndedRoles(): EndedRole[] {
  return [{
    paneId: "on-demand-reviewer-2",
    agentId: "3",
    roleIndex: 1,
    roleName: "reviewer-2",
    orchestrationId: ON_DEMAND_ID,
    orchestrationName: ON_DEMAND_NAME,
    displayTitle: ON_DEMAND_TITLE,
    reason: "its command exited (code 1)",
    headline: "reviewer-2 exited: its command exited (code 1)",
    lastOutput: ["Reading src/payments/errors.ts", "error: connection to the API was lost"],
  }];
}

/**
 * PRD #1790 PR C — two of the `docs` agents as the `launcher-warning` scene
 * runs them (`launcher=bypassed`): Plan / architecture started by its name,
 * and Contract review started by its full path, which its daemon saw, so a
 * restart would not bring it back. The TUI image runs the same two.
 */
function launcherBypassedDocsAgents(): AgentSession[] {
  return docsAgents
    .filter((agent) => agent.displayName === "Plan / architecture" || agent.displayName === "Contract review")
    .map((agent) => ({
      ...agent,
      /* Both idle at their prompts, as the TUI image's stand-ins are. */
      ...fixtureAgentIdentity(agent.cli, "idle"),
      status: "idle" as const,
      activeTool: undefined,
      activeToolDetail: undefined,
      ...(agent.displayName === "Contract review" ? { restoreWarning: "it was started outside the deck's launcher." } : {}),
    }));
}

/**
 * PRD #2662 M3 — the cluster deck's team the `substrate-team*` docs scenes show
 * (`substrate-team=reconnecting` or `substrate-team=starting` in the URL):
 * `checkout-team` in `storefront`, whose three roles run in Substrate. With
 * `reconnecting`, all three are at work, the coder while the deck reconnects
 * to its sandbox; with `starting`, the deck has not reached any of their
 * sandboxes yet, so none has an agent to report; with `link-lost`, each
 * sandbox's host restarted, taking its agent with it, so all three ended; with `asleep` (PRD #2662 M4), the
 * orchestrator and the coder are at work and the reviewer, idle with nobody
 * viewing it, sleeps; with `blocked`
 * (PRD #2662 M5a), all three are at work and the coder's network refused two
 * sites; with `missed`, the reviewer's refused one, and a deck-wide allow of
 * it does not reach the coder. The TUI's images run the same team (`SUBSTRATE_TEAM_CONFIG` in
 * `tests/e2e_docs_screenshots.rs`); change the two together.
 */
export type SubstrateTeamScene = "reconnecting" | "starting" | "link-lost" | "asleep" | "blocked" | "missed";

/** PRD #2662 M3 — the `substrate-team` scene this page shows, if any. */
export function substrateTeamScene(): SubstrateTeamScene | undefined {
  if (sceneParam("substrate-team", "reconnecting")) return "reconnecting";
  if (sceneParam("substrate-team", "starting")) return "starting";
  if (sceneParam("substrate-team", "link-lost")) return "link-lost";
  if (sceneParam("substrate-team", "asleep")) return "asleep";
  if (sceneParam("substrate-team", "blocked")) return "blocked";
  if (sceneParam("substrate-team", "missed")) return "missed";
  return undefined;
}

/**
 * PRD #2662 M3 — the `link-lost` scene's ended roles: every role, each
 * ended when its sandbox's host restarted, in the daemon's words, and
 * marked as the daemon marks them. A restarted host ends the remote pane's
 * command with code 1, so the daemon's reason and headline are the
 * command-exited ones, and the host restart is in the last output: the
 * record `substrate/pane/002` lists, and its TUI card shows the same.
 */
function substrateTeamEndedRoles(): EndedRole[] {
  return SUBSTRATE_TEAM_ROLES.map((seat, index) => ({
    paneId: `docs-pane-${seat.id}`,
    agentId: seat.id,
    roleIndex: index,
    roleName: seat.name,
    orchestrationId: "checkout-team-instance",
    orchestrationName: "checkout-team",
    displayTitle: "checkout-team",
    reason: "its command exited (code 1)",
    headline: `${seat.name} exited: its command exited (code 1)`,
    lastOutput: ["[dot-agent-deck] the agent host restarted, and the agent with it"],
    placement: "Substrate · link lost",
  }));
}

const SUBSTRATE_TEAM_ROLES = [
  { id: "1", name: "orchestrator", role: "Orchestrator", cli: "claude", agentType: "claude_code", prompt: "Ship the checkout retry: plan it, build it, review it.", tool: "Read", detail: "src/checkout/flow.ts", transcript: "Planning the checkout retry\r\n" },
  { id: "2", name: "coder", role: "Coder", cli: "claude", agentType: "claude_code", prompt: "Implement the checkout retry flow.", tool: "Read", detail: "src/checkout/RetryPayment.tsx", transcript: "Implementing the checkout retry\r\n" },
  { id: "3", name: "reviewer", role: "Reviewer", cli: "claude", agentType: "claude_code", prompt: "Review the checkout retry flow.", tool: "Read", detail: "tests/checkout_retry_test.rs", transcript: "Reviewing the checkout retry\r\n" },
] as const;

/** PRD #2662 M5a — the hosts the coder's network refused in the `blocked` scene, the most recent first; the reviewer's refused the second alone in `missed`. */
const SUBSTRATE_TEAM_BLOCKED = [
  { host: "docs.rs", count: 3, last: Math.floor(Date.now() / 1000) - 40 },
  { host: "docs.example.com", count: 1, last: Math.floor(Date.now() / 1000) - 300 },
];

/** PRD #2662 M5a — what `role`'s row says about its network in the scene. */
function substrateTeamBlocked(scene: SubstrateTeamScene, role: string): Pick<AgentSession, "blockedHosts" | "blockedLine"> {
  if (scene === "blocked" && role === "coder") return { blockedHosts: SUBSTRATE_TEAM_BLOCKED, blockedLine: "Blocked: docs.rs (+1 more)" };
  if (scene === "missed" && role === "reviewer") return { blockedHosts: SUBSTRATE_TEAM_BLOCKED.slice(1), blockedLine: "Blocked: docs.example.com" };
  return {};
}

/** Each role's badge in the scene. */
function substrateTeamPlacement(scene: SubstrateTeamScene, role: string): string {
  if (scene === "starting") return "Substrate · starting";
  if (scene === "asleep") return role === "reviewer" ? "Substrate · asleep" : "Substrate";
  if (scene === "blocked" || scene === "missed") return substrateTeamBlocked(scene, role).blockedHosts ? "Substrate · blocked" : "Substrate";
  return role === "coder" ? "Substrate · reconnecting" : "Substrate";
}

/** Whether the roles have agents to report in the scene: none has before the deck reaches its sandbox. */
function substrateTeamStarted(scene: SubstrateTeamScene): boolean {
  return scene !== "starting" && scene !== "link-lost";
}

/** Whether `role` is idle at its prompt in the scene: the sleeping reviewer. */
function substrateTeamRoleIdle(scene: SubstrateTeamScene, role: string): boolean {
  return scene === "asleep" && role === "reviewer";
}

function substrateTeamAgents(scene: SubstrateTeamScene): AgentSession[] {
  /* With the link lost, every role has ended: the deck lists no agent of the team. */
  if (scene === "link-lost") return [];
  return SUBSTRATE_TEAM_ROLES.map((seat, index) => {
    const started = substrateTeamStarted(scene);
    const idle = substrateTeamRoleIdle(scene, seat.name);
    const placement = substrateTeamPlacement(scene, seat.name);
    const agent = crowdedAgent({
      id: seat.id, displayName: seat.name, role: seat.role, cli: started ? seat.cli : "", status: started && !idle ? "running" : "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: 30, quietForMinutes: DOCS_QUIET_MINUTES,
      ...(started && !idle ? { activeTool: seat.tool, activeToolDetail: seat.detail } : {}),
      ...(started ? { lastUserPrompt: seat.prompt } : {}),
      tab: orchestrationTab("checkout-team-instance", "checkout-team", "checkout-team", seat.name, index, index === 0, DOCS_CWD),
    });
    return { ...agent, worktree: "storefront", ...(started ? { transcript: seat.transcript } : {}), placement, ...substrateTeamBlocked(scene, seat.name) };
  });
}

/** PRD #2662 M3 — the scene's cards: one per role, grouped under the orchestrator. */
export function substrateTeamCards(scene: SubstrateTeamScene): AgentCardsSnapshot {
  const group = { id: "orchestration:checkout-team", kind: "orchestration", label: "checkout-team" };
  const entries = SUBSTRATE_TEAM_ROLES.map((seat, index) => {
    const started = substrateTeamStarted(scene);
    const idle = substrateTeamRoleIdle(scene, seat.name);
    /* With the link lost, the roles' cards are kept, stopped, as the daemon keeps an ended role's card. */
    const ended = scene === "link-lost";
    const counts: Record<string, number> = scene === "reconnecting" || scene === "blocked" || scene === "missed" ? { working: 2 } : scene === "asleep" ? { working: 1, idle: 1 } : scene === "link-lost" ? { stopped: 2 } : { idle: 2 };
    return docsCard(seat.id, seat.name, {
      agent_type: started || ended ? seat.agentType : null,
      status: ended ? "stopped" : started && !idle ? "working" : "idle",
      group,
      ...(index === 0 ? { rollup: { total: 2, worst: scene === "link-lost" ? "stopped" : started ? "working" : "idle", counts, needs_you: 0 } } : { parent: "docs-pane-1/1" }),
      relations: { orchestration: { id: "checkout-team-instance", label: "checkout-team", role: seat.name, is_orchestrator: index === 0 } },
      ...(started && !idle ? { fields: [{ name: "progress", label: "Progress", description: "What you are doing now, in a few words.", type: "text", icon: "activity", placement: "card", custom: false, source: "agent", value: `${seat.tool} ${seat.detail}` }] } : {}),
    });
  });
  return { deckId: FIXTURE_DAEMON_ID, instanceId: DOCS_CARDS_INSTANCE, revision: 1, entries, catalogErrors: [], tree: true };
}

/** PRD #2557 — whether the `docs` scene is Fleet's (`fleet-view=1` in the URL). */
export function fleetViewScene(): boolean {
  return typeof window !== "undefined" && new URLSearchParams(window.location.search).get("fleet-view") === "1";
}

/** PRD #2557 — the Fleet scene's dispatcher pane, and the pane of the agent that belongs to no dispatcher. */
const FIXTURE_FLEET_DISPATCHER_PANE = "docs-pane-1";
const FIXTURE_FLEET_UNOWNED_PANE = "docs-pane-4";

/**
 * PRD #2557 — the `docs` agents as the Fleet scene's deck runs them: the
 * first is a dispatcher, the next two its units, and the last an agent the
 * user started on their own. Each carries its pane, which is how the deck's
 * fleet listing names the agents that belong to no dispatcher.
 */
function fleetViewAgents(): AgentSession[] {
  return docsAgents.map((agent) => ({
    ...agent,
    paneId: `docs-pane-${agent.id}`,
    ...(agent.id === "1" ? { displayName: "dispatcher", authoringKind: "dispatcher" as const } : {}),
  }));
}

/**
 * PRD #2557 — the Fleet scene's listing: the dispatcher with the round-three
 * view a real dispatcher composed (`fleet-view.dispatcher.json`), revision 3,
 * and the agent that belongs to no dispatcher.
 */
export function fixtureFleetViews(messages: unknown[]): FleetViews {
  return {
    deckId: FIXTURE_DAEMON_ID,
    dispatchers: [{
      dispatcherPaneId: FIXTURE_FLEET_DISPATCHER_PANE,
      agentId: "1",
      name: "dispatcher",
      status: "idle",
      view: { revision: 3, viewId: "fixture-dispatcher-3-0123456789abcdef", composedAt: "2026-11-27T20:40:00Z", messages },
      checkedRefs: {},
      askedAt: null,
      notAnswering: false,
      deliveries: [],
    }],
    unownedAgents: [FIXTURE_FLEET_UNOWNED_PANE],
  };
}

/**
 * PRD #1666 part 2: the two agents the `restart-notice` scenario's deck runs
 * before it restarts, the names the TUI capture gives its two agents. Both are
 * listed by the process `docs-before`; {@link restartedFixtureSnapshot} is the
 * same deck after the restart, running none.
 */
const docsRestartAgents: AgentSession[] = [
  { ...crowdedAgent({ id: "1", displayName: "api-fix", role: "Claude code", cli: "claude", status: "running", cwd: "/home/dev/demo-project", toolCount: 0, upForMinutes: 12, quietForMinutes: 0, activeTool: "Edit", activeToolDetail: "src/api/retry.rs", lastUserPrompt: "Fix the retry handling in the API client.", tab: { kind: "dashboard" } }), incarnation: "docs-before" },
  { ...crowdedAgent({ id: "2", displayName: "docs-review", role: "Claude code", cli: "claude", status: "idle", cwd: "/home/dev/demo-project", toolCount: 0, upForMinutes: 9, quietForMinutes: 2, lastUserPrompt: "Review the retry section of the docs.", tab: { kind: "dashboard" } }), incarnation: "docs-before" },
];

/** How long after the app subscribes the `docs-restart` deck restarts. A delay counted from the subscription, not from any frame: it waits for nothing to be drawn, and the shot waits for the notice instead. */
export const FIXTURE_RESTART_AFTER_MS = 1000;

/**
 * PRD #1666 part 2: the `docs-restart` deck after its daemon restarted — the
 * same deck, listed by another process (`docs-after`) that runs no agents, so
 * the app removes the two rows and names them in its restart notice.
 */
export function restartedFixtureSnapshot(): DeckSnapshot {
  const before = createFixtureSnapshot("docs-restart");
  return { ...before, connection: { ...before.connection, incarnation: "docs-after", message: "Daemon responding · no agents running" }, agents: [] };
}

/**
 * PRD #1666: a Pi agent whose first prompt may not have reached it, matching
 * the TUI's inbox-attention capture.
 */
const docsAttentionAgents: AgentSession[] = [
  {
    ...crowdedAgent({ id: "1", displayName: "builder", role: "builder", cli: "pi", status: "idle", cwd: "/home/dev/demo-project", toolCount: 0, upForMinutes: 4, quietForMinutes: 3, tab: { kind: "dashboard" } }),
    paneId: "pi-builder",
    inbox: {
      queued: 0,
      fetched: 1,
      undeliverable: 0,
      wake: "native",
      component: "pi_extension",
      attention: [{ messageId: "m-k3xzq2ab-0000000000000001", revision: 1, kind: "not_started", fromLabel: "dot-agent-deck (the prompt this session was started with)", subject: "first prompt" }],
    },
    transcript: "",
  },
];

/** Synthetic pair matching the TUI's agent-messaging capture. */
const docsMessagingAgents: AgentSession[] = [
  { ...crowdedAgent({ id: "1", displayName: "planner", role: "Planner", cli: "claude", status: "running", cwd: "/home/dev/demo-project", toolCount: 0, upForMinutes: 30, quietForMinutes: 0, activeTool: "Read", activeToolDetail: "src/checkout/flow.ts", lastUserPrompt: "Plan the checkout retry flow.", tab: orchestrationTab("docs-messaging", "demo-loop", "demo-loop", "planner", 0, true, "/home/dev/demo-project") }), inbox: { queued: 1, fetched: 0, undeliverable: 0, wake: "doorbell" }, transcript: "Planning the checkout retry flow\r\n" },
  { ...crowdedAgent({ id: "2", displayName: "builder", role: "Builder", cli: "codex", status: "running", cwd: "/home/dev/demo-project", toolCount: 0, upForMinutes: 30, quietForMinutes: 0, activeTool: "Edit", activeToolDetail: "src/checkout/RetryPayment.tsx", lastUserPrompt: "Implement the checkout retry flow.", tab: orchestrationTab("docs-messaging", "demo-loop", "demo-loop", "builder", 1, false, "/home/dev/demo-project") }), inbox: { queued: 1, fetched: 0, undeliverable: 0, wake: "doorbell" }, transcript: "Ready to implement the checkout plan\r\n" },
];

/**
 * PRD #1631 — the docs fleet with the Desktop implementation agent (Codex)
 * stopped on a command approval, as the daemon would project it: Codex's three
 * options from its per-version table, answered by keys. Its pane shows the
 * prompt Codex draws, so the `voice-question` screenshot pairs the question the
 * voice row answers with the one on screen.
 */
const DOCS_QUESTION_COMMAND = "npm install --save-dev msw";
const DOCS_QUESTION_TRANSCRIPT = [
  // The pane's first two rows sit under its header in the preview, as the
  // typing-mode image shows of the docs transcript; keep the prompt below them.
  "",
  "",
  "  Would you like to run the following command?",
  "",
  "  Reason: install msw to mock the payments API in tests",
  "",
  `  $ ${DOCS_QUESTION_COMMAND}`,
  "",
  "\u001b[36m› 1. Yes, proceed (y)\u001b[0m",
  "  2. Yes, and don't ask again for commands that start with `npm install` (p)",
  "  3. No, and tell Codex what to do differently (esc)",
  "",
  "  Press enter to confirm or esc to cancel",
].join("\r\n");
const DOCS_PENDING_QUESTION: PendingQuestionDto = {
  id: "q-docs-question",
  kind: "permission",
  channel: "keys",
  questions: [{
    prompt: "Allow Bash?",
    multiSelect: false,
    options: [
      { index: 1, label: "Yes, proceed", role: "allow_once", answerable: true },
      { index: 2, label: "Yes, and don't ask again for commands that start with the prefix shown", role: "allow_always", answerable: true, scope: `commands that start with the prefix Codex shows for \`${DOCS_QUESTION_COMMAND}\`` },
      { index: 3, label: "No, and tell Codex what to do differently", role: "deny", answerable: true },
    ],
  }],
  tool: { name: "Bash", detail: DOCS_QUESTION_COMMAND },
  answerable: true,
  // Issue #2075: asked twelve minutes before the page loads, so the tile's
  // badge reads `QUESTION 12m`.
  raisedAtMs: Date.now() - 12 * 60 * 1000,
};
/*
 * PRD #2374 — the `agent-cards` docs scene: the cards the daemon would send
 * for the `docs` state's four agents, as one orchestration and one standalone
 * agent. Issue #2418: as a daemon that builds the card tree sends them — the
 * orchestrator a root with its two roles under it and their roll-up, in the
 * tree's order, and the reviewer's pull request as the deck checked it.
 * Served by the fixture bridge only for `/?fixture=1&state=docs&cards=1`,
 * so no other fixture scene grows a needs-you bell or a row menu.
 */
const DOCS_CARDS_INSTANCE = "docs-cards";
const DOCS_CARDS_TEAM = { id: "orchestration:docs-checkout", kind: "orchestration", label: "checkout-retry" };

function docsCardAction(id: string, overrides: Partial<AgentCardAction>): AgentCardAction {
  return {
    id, label: id, kind: "prompt", prompt: null, prompt_source: null, text_input: false, confirm: false, confirm_detail: null, icon: null,
    placement: "card", custom: false, source: "catalog", enabled: true, disabled_reason: null, last_delivery: null, token: `docs-${id}`, ...overrides,
  };
}

function docsDeckActions(): AgentCardAction[] {
  return [
    docsCardAction("reply", { label: "Reply", text_input: true, source: "deck", placement: "detail", icon: "message-square" }),
    docsCardAction("open", { label: "Open", kind: "open", source: "deck", placement: "detail", icon: "terminal" }),
    docsCardAction("close", { label: "Close", kind: "close", confirm: true, source: "deck", placement: "detail", icon: "x" }),
  ];
}

function docsCard(agentId: string, name: string, overrides: Partial<AgentCardEntry>): AgentCardEntry {
  return {
    key: `docs-pane-${agentId}/${agentId}`, instance_id: DOCS_CARDS_INSTANCE, pane_id: `docs-pane-${agentId}`, agent_id: agentId, agent_type: "claude_code", name,
    status: "working", needs_you: false, needs_you_reasons: [], group: { id: "standalone", kind: "standalone", label: null }, relations: {},
    report: null, fields: [], questions: [], actions: docsDeckActions(), primary_action_id: "open",
    facts: { source: "deck", pull_request: null }, revision: 1, updated_at: "2026-09-01T12:00:00Z", ...overrides,
  };
}

const DOCS_REPORTED_AT = "2026-09-01T11:58:00Z";

/**
 * Issue #2620 — the `card-press=typed` docs scene: Contract review's card
 * lists, under Sent from this card, the answer the user pressed while the
 * agent was working, typed into its input box once it is idle, so it waits
 * with its reason and a Cancel.
 */
function docsCardPressScene(): boolean {
  return typeof window !== "undefined" && new URLSearchParams(window.location.search).get("card-press") === "typed";
}

/** Issue #2620 — the press the `card-press=typed` scene's Contract review card lists. */
const DOCS_TYPED_CARD_PRESS = {
  action_id: "question/flag/yes", label: "Yes, behind a flag", text: "Answer to your question \"Ship the change behind a version flag?\": Yes, behind a flag",
  token: "docs-question/flag/yes", outcome: "sent", message_id: "t-docs-card-1", state: "queued" as const, detail: null, at: "2026-09-01T11:59:00Z",
  route: "typed", typed_state: "waiting", wait_reason: "agent_busy",
};

/** PRD #2374 — the daemon's card list for the `docs` state, as the `agent-cards` docs scene shows it. */
export function docsAgentCards(): AgentCardsSnapshot {
  const entries: AgentCardEntry[] = [
    docsCard("1", "Plan / architecture", {
      status: "idle", needs_you: true, needs_you_reasons: ["waiting"], group: DOCS_CARDS_TEAM,
      rollup: { total: 2, worst: "working", counts: { working: 2 }, needs_you: 1 },
      relations: { orchestration: { id: "docs-checkout", label: "checkout-retry", role: "planner", is_orchestrator: true } },
      report: { source: "agent", status: "waiting", summary: "Retry design is written up and ready for the builder.", published_at: DOCS_REPORTED_AT, revision: 3 },
      fields: [{ name: "next-step", label: "Next step", description: "What you will do next, or what you are waiting for.", type: "text", icon: "arrow-right", placement: "card", custom: false, source: "agent", value: "Waiting for your go-ahead" }],
      actions: [docsCardAction("go-ahead", { label: "Go ahead", prompt: "Go ahead.", prompt_source: "catalog", icon: "play" }), ...docsDeckActions()],
      primary_action_id: "go-ahead",
    }),
    docsCard("3", "Contract review", {
      status: "working", needs_you: true, needs_you_reasons: ["question"], group: DOCS_CARDS_TEAM, parent: "docs-pane-1/1",
      checked_refs: [{
        field: "pull-request", kind: "pull_request", claim: "#18421", repo: "acme/checkout", number: 18421, url: "https://github.com/acme/checkout/pull/18421",
        result: { status: "checked", state: "open", ci: { state: "passing", passing: 14, failing: 0, pending: 0, skipped: 1 }, review: "review_required", title: "Retry failed payments", checked_at: DOCS_REPORTED_AT, stale: false },
      }],
      relations: { orchestration: { id: "docs-checkout", label: "checkout-retry", role: "reviewer", is_orchestrator: false } },
      report: { source: "agent", status: "waiting", summary: "One breaking change in the payment API response.", published_at: DOCS_REPORTED_AT, revision: 2 },
      fields: [
        { name: "progress", label: "Progress", description: "What you are doing now, in a few words.", type: "text", icon: "activity", placement: "card", custom: false, source: "agent", value: "Compared v2 and v3 responses" },
        { name: "pull-request", label: "Pull request", description: "The pull request you opened or are working on.", type: "pull_request", icon: "git-pull-request", placement: "compact", custom: false, source: "agent", value: "#18421" },
      ],
      questions: [{ id: "flag", text: "Ship the change behind a version flag?", source: "agent", answered: null, options: [
        { id: "yes", label: "Yes, behind a flag", action_id: "question/flag/yes" },
        { id: "no", label: "No, ship it", action_id: "question/flag/no" },
      ] }],
      // As the daemon projects a question's options: offered by the agent
      // (`source`), and the answer the deck composed quotes the agent's
      // question and label, so its text is the agent's too (`prompt_source`).
      actions: [
        docsCardAction("question/flag/yes", { label: "Yes, behind a flag", prompt: "Answer to your question \"Ship the change behind a version flag?\": Yes, behind a flag", source: "agent", prompt_source: "agent" }),
        docsCardAction("question/flag/no", { label: "No, ship it", prompt: "Answer to your question \"Ship the change behind a version flag?\": No, ship it", source: "agent", prompt_source: "agent" }),
        ...docsDeckActions(),
      ],
      primary_action_id: "question/flag/yes",
      ...(docsCardPressScene() ? { recent_deliveries: [DOCS_TYPED_CARD_PRESS] } : {}),
    }),
    docsCard("2", "Desktop implementation", {
      agent_type: "codex", status: "working", group: DOCS_CARDS_TEAM, parent: "docs-pane-1/1",
      checked_refs: [{
        field: "issue", kind: "issue", claim: "#18436", repo: "acme/checkout", number: 18436, url: "https://github.com/acme/checkout/issues/18436",
        result: { status: "checked", state: "open", title: "Let customers retry a failed payment", checked_at: DOCS_REPORTED_AT, stale: false, labels: [
          { name: "enhancement", color: "a2eeef" }, { name: "payments", color: "0e8a16" }, { name: "needs design", color: "d876e3" }, { name: "frontend", color: "1d76db" },
        ] },
      }],
      relations: { orchestration: { id: "docs-checkout", label: "checkout-retry", role: "builder", is_orchestrator: false } },
      report: { source: "agent", status: "working", summary: "Adding the retry button to the checkout view.", published_at: DOCS_REPORTED_AT, revision: 5 },
      fields: [
        { name: "progress", label: "Progress", description: "What you are doing now, in a few words.", type: "text", icon: "activity", placement: "card", custom: false, source: "agent", value: "3 of 5 payment states" },
        { name: "next-step", label: "Next step", description: "What you will do next, or what you are waiting for.", type: "text", icon: "arrow-right", placement: "card", custom: false, source: "agent", value: "Wire it to the payment client" },
      ],
    }),
    docsCard("4", "User-path verification", {
      agent_type: "opencode", status: "waiting_for_input", needs_you: true, needs_you_reasons: ["native_question"],
    }),
  ];
  return { deckId: FIXTURE_DAEMON_ID, instanceId: DOCS_CARDS_INSTANCE, revision: 12, entries, catalogErrors: [], tree: true };
}

/*
 * Issue #2399 — the `agent-cards-select`, `agent-card-panel`,
 * `agent-cards-batch` and `agent-cards-batch-results` docs scenes
 * (`/?fixture=1&state=docs&cards=batch`): the `agent-cards` scene's cards from
 * a daemon that does batch actions, with the deck's default Go ahead
 * (`go-ahead`, `default_actions` in `src/card_catalog.rs`) offered by the
 * orchestration's three cards and not by the standalone agent's, so a batch
 * to all four previews three included agents and one skipped. Every card
 * keeps the deck's Close, so the selection offers Go ahead and Close. Its
 * execution fails for one agent, as a daemon refuses a press on an agent that
 * stopped after the preview, so the results show a partial failure. PR #2491
 * review: the reviewer (Contract review), whose pull request is open, also
 * offers the deck's Merge it, so the cards show both kinds of icon. Served
 * only for `cards=batch`, so no other scene shows a checkbox.
 */
const DOCS_BATCH_OFFERED = new Set(["1", "2", "3"]);
const DOCS_BATCH_MERGE = "3";
/** The agent whose press the scene's daemon refuses at Send, and the sentence it refuses with (the daemon's `action_disabled` wording, `invoke_once` in `src/agent_cards.rs`). */
const DOCS_BATCH_EXECUTE_FAILURES: Readonly<Record<string, { code: string; message: string }>> = {
  "2": { code: "action_disabled", message: "Go ahead is disabled: the agent is not running" },
};

/** Issue #2399 — the `cards=batch` scene's cards: `docsAgentCards()` from a daemon that does batches. */
export function docsBatchAgentCards(): AgentCardsSnapshot {
  const snapshot = docsAgentCards();
  const merge = docsCardAction("merge", { label: "Merge it", prompt: "Merge it, following this project's own merge procedure, then update your card.", prompt_source: "catalog", icon: "git-merge" });
  const entries = snapshot.entries.map((entry) => {
    const goAhead = DOCS_BATCH_OFFERED.has(entry.agent_id) && !entry.actions.some((action) => action.id === "go-ahead")
      ? [docsCardAction("go-ahead", { label: "Go ahead", prompt: "Go ahead.", prompt_source: "catalog", icon: "play" })]
      : [];
    const merging = entry.agent_id === DOCS_BATCH_MERGE ? [merge] : [];
    return goAhead.length + merging.length > 0 ? { ...entry, actions: [...goAhead, ...merging, ...entry.actions] } : entry;
  });
  return { ...snapshot, entries, batch: true };
}

/**
 * PR #2491 (2026-11-25) — the `cards=fleet` scene
 * (`/?fixture=1&state=docs-fleet&cards=fleet`): the two daemons of the
 * `docs-fleet` state both show cards and do batches, so a selection can span
 * them. The local daemon's are the `cards=batch` scene's; the build box's
 * are its two agents, each offering Go ahead. Both advertise the Card
 * actions editor. `undefined` for any other deck.
 */
export function fleetAgentCards(deckId: string): AgentCardsSnapshot | undefined {
  if (deckId === FIXTURE_DAEMON_ID) return { ...docsBatchAgentCards(), catalogEdit: true };
  if (deckId !== FIXTURE_REMOTE_DAEMON_ID) return undefined;
  const instance = "docs-fleet-cards";
  const goAhead = () => docsCardAction("go-ahead", { label: "Go ahead", prompt: "Go ahead.", prompt_source: "catalog", icon: "play" });
  const card = (agentId: string, name: string, overrides: Partial<AgentCardEntry>): AgentCardEntry => docsCard(agentId, name, {
    key: `remote-pane-${agentId}/${agentId}`, pane_id: `remote-pane-${agentId}`, instance_id: instance,
    actions: [goAhead(), ...docsDeckActions()], primary_action_id: "go-ahead", ...overrides,
  });
  const entries = [
    card("1", "API implementation", { agent_type: "codex", status: "working" }),
    card("2", "API review", { status: "idle", needs_you: true, needs_you_reasons: ["waiting"] }),
  ];
  return { deckId: FIXTURE_REMOTE_DAEMON_ID, instanceId: instance, revision: 3, entries, catalogErrors: [], tree: true, batch: true, catalogEdit: true };
}

/** Issue #2399 — how the `cards=batch` scene's daemon refuses `agentId` at Send, if it does. */
export function docsBatchExecuteFailure(agentId: string): { code: string; message: string } | undefined {
  return DOCS_BATCH_EXECUTE_FAILURES[agentId];
}

/** Issue #2418 — one card of the `cards=tree` scene: its name, status and kind, and the cards it started. */
interface TreeSceneCard {
  name: string;
  status: string;
  needsYou?: boolean;
  kind: "dispatcher" | "orchestrator" | "role" | "agent";
  children?: TreeSceneCard[];
}

const TREE_SCENE: readonly TreeSceneCard[] = [
  { name: "issue-queue", status: "idle", kind: "dispatcher", children: [
    { name: "issue-2301", status: "working", kind: "agent" },
    { name: "prd-2374", status: "idle", kind: "orchestrator", children: [
      { name: "coder", status: "working", kind: "role" },
      { name: "tester", status: "waiting_for_input", needsYou: true, kind: "role" },
      { name: "reviewer", status: "thinking", kind: "role" },
    ] },
    { name: "issue-2310", status: "error", needsYou: true, kind: "agent" },
  ] },
  { name: "prd-queue", status: "waiting", kind: "dispatcher", children: ["prd-1", "prd-2", "prd-3", "prd-4", "prd-5", "prd-6", "prd-7"].map((name, at) => ({ name, status: at % 3 === 0 ? "working" : "idle", kind: "agent" as const })) },
  { name: "scratch", status: "idle", kind: "agent" },
  { name: "docs-site", status: "working", kind: "orchestrator", children: [
    { name: "writer", status: "working", kind: "role" },
    { name: "editor", status: "blocked", needsYou: true, kind: "role" },
  ] },
  { name: "spike", status: "compacting", kind: "agent" },
  { name: "triage", status: "idle", kind: "dispatcher", children: [
    { name: "issue-2320", status: "idle", kind: "agent" },
    { name: "issue-2321", status: "working", kind: "agent" },
  ] },
  { name: "bench", status: "idle", kind: "agent" },
  { name: "release", status: "idle", kind: "orchestrator", children: [
    { name: "packager", status: "working", kind: "role" },
    { name: "notes", status: "idle", kind: "role" },
  ] },
];

/**
 * Issue #2418 review — the `cards=tree-nested` scene: a root whose only child
 * has nine cards under it, so that child's level is wider than the frame at
 * every width the browser tier uses, and
 * one plain root beside it.
 */
const TREE_NESTED_SCENE: readonly TreeSceneCard[] = [
  { name: "deep-queue", status: "idle", kind: "dispatcher", children: [
    { name: "prd-2400", status: "working", kind: "orchestrator", children: ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"].map((name) => ({ name, status: "working", kind: "role" as const })) },
  ] },
  { name: "scratch", status: "idle", kind: "agent" },
];

/** The card statuses from the most severe down, as the daemon orders a roll-up's worst. */
const TREE_SCENE_SEVERITY = ["waiting_for_input", "blocked", "error", "waiting", "working", "thinking", "compacting", "idle", "stopped", "unknown"];

/**
 * Issue #2418 — the `cards=tree` scene (`/?fixture=1&state=docs&cards=tree`):
 * eight root agents, some with a tree under them — a dispatcher with an
 * orchestration in it, one with seven units side by side, orchestrators with
 * roles — linked and summed up as a daemon that builds the tree sends them.
 * The browser tier lays it out at every width.
 */
export function treeAgentCards(scene: "tree" | "tree-nested" = "tree"): AgentCardsSnapshot {
  const entries: AgentCardEntry[] = [];
  let next = 100;
  const add = (card: TreeSceneCard, parent: string | undefined, dispatcher: { key: string; name: string } | undefined, orchestration: string | undefined): AgentCardEntry[] => {
    next += 1;
    const id = String(next);
    const key = `docs-pane-${id}/${id}`;
    const relations: AgentCardEntry["relations"] = {
      ...(dispatcher && card.kind !== "role" ? { dispatcher } : {}),
      ...(card.kind === "orchestrator" || card.kind === "role" ? { orchestration: { id: `o-${orchestration ?? card.name}`, label: orchestration ?? card.name, role: card.kind === "orchestrator" ? "lead" : card.name, is_orchestrator: card.kind === "orchestrator" } } : {}),
    };
    const entry = docsCard(id, card.name, { status: card.status, needs_you: card.needsYou === true, needs_you_reasons: card.needsYou ? ["waiting"] : [], relations, kind: card.kind, ...(parent ? { parent } : {}) });
    entries.push(entry);
    const below = (card.children ?? []).flatMap((child) => add(child, key, card.kind === "dispatcher" ? { key, name: card.name } : undefined, card.kind === "orchestrator" ? card.name : orchestration));
    if (below.length) {
      const counts: Record<string, number> = {};
      for (const under of below) counts[under.status] = (counts[under.status] ?? 0) + 1;
      const worst = TREE_SCENE_SEVERITY.find((status) => counts[status]) ?? "unknown";
      entry.rollup = { total: below.length, worst, counts, needs_you: below.filter((under) => under.needs_you).length };
    }
    return [entry, ...below];
  };
  for (const root of scene === "tree-nested" ? TREE_NESTED_SCENE : TREE_SCENE) add(root, undefined, undefined, undefined);
  return { deckId: FIXTURE_DAEMON_ID, instanceId: DOCS_CARDS_INSTANCE, revision: 1, entries, catalogErrors: [], tree: true, catalogEdit: true };
}

const docsQuestionAgents: AgentSession[] = docsAgents.map((agent) =>
  agent.id === "2"
    ? { ...agent, status: "needs_input", activeTool: "Bash", activeToolDetail: DOCS_QUESTION_COMMAND, transcript: DOCS_QUESTION_TRANSCRIPT, pendingQuestion: DOCS_PENDING_QUESTION }
    : agent,
);

/**
 * PRD #1631 — the preview's answer to an utterance said over a pane with a
 * question waiting. The preview has no Commands model, so it knows the three
 * replies a permission prompt is given most ("yes" / "go ahead" / "allow it",
 * "no" / "deny", "always allow") and calls anything else not an answer, which
 * hands it on to the preview's ordinary vocabulary.
 */
export function resolveFixtureQuestion(question: PendingQuestionDto | undefined, utterance: string): QuestionResultDto {
  const notAnswer: QuestionResultDto = { verdict: { kind: "not_answer" }, resolveMs: null, backend: "fixture" };
  const said = utterance.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
  const role = ["yes", "go ahead", "allow it", "allow"].includes(said)
    ? "allow_once"
    : ["no", "deny", "deny it"].includes(said)
      ? "deny"
      : said === "always allow" ? "allow_always" : undefined;
  const option = role && question?.questions.length === 1 ? question.questions[0].options.find((candidate) => candidate.role === role && candidate.answerable) : undefined;
  if (!question || !option) return notAnswer;
  const what = question.tool?.detail ?? question.tool?.name ?? question.questions[0].prompt;
  const summary = role === "allow_once" ? `“${option.label}” (allow once) — ${what}` : role === "deny" ? `“${option.label}” (deny) — ${what}` : `“${option.label}” (always allow) — ${option.scope ?? what}`;
  return {
    verdict: {
      kind: "answered",
      form: [{ questionIndex: 0, optionIndices: [option.index] }],
      complete: true,
      ...(role === "allow_always" ? { always: `This will always allow ${option.scope ?? what}. Confirm?` } : {}),
      summary,
    },
    resolveMs: 1,
    backend: "fixture",
  };
}

const FIXTURE_GIB = 1024 ** 3;

/**
 * PRD #1258 M4 — a deck's host as its daemon reports it, so fixture-mode
 * screens (and the docs screenshots taken from them) show the host button and
 * its popover. The numbers are fixed: a screenshot must not change between
 * runs. `local` is this machine's deck, `remote` a smaller build box.
 *
 * The levels are what a daemon with the default thresholds serves for these
 * numbers — written out, because the app never computes a level itself: the
 * local temp root at 9% free is a warning; the remote disks at 15% free are a
 * warning, its load of 1.35 per core too, and its memory at 7% available is
 * critical.
 */
export function fixtureHostMetrics(host: "local" | "remote"): HostMetricsReport {
  const local = host === "local";
  const disk = (role: string, free: number, total: number, level: HostLevel) => ({ role, freeBytes: free * FIXTURE_GIB, totalBytes: total * FIXTURE_GIB, level });
  return {
    status: "available",
    metrics: {
      disks: local
        ? [disk("working_root", 128, 512, "ok"), disk("worktree_parent", 128, 512, "ok"), disk("temp_root", 6, 64, "warn")]
        : [disk("working_root", 37.5, 256, "warn"), disk("worktree_parent", 37.5, 256, "warn"), disk("temp_root", 9.5, 32, "ok")],
      loadPerCpu: local ? 0.42 : 1.35,
      cpuCount: local ? 16 : 8,
      memoryUsedBytes: (local ? 18.5 : 12) * FIXTURE_GIB,
      memoryAvailableBytes: (local ? 43.5 : 1) * FIXTURE_GIB,
      loadLevel: local ? "ok" : "warn",
      memoryLevel: local ? "ok" : "critical",
      sampledAtMs: 1_700_000_000_000,
      // The local deck's figures are the TUI `host-metrics` capture's
      // (`HOST_SAMPLE` in `tests/e2e_docs_screenshots.rs`): change the two together.
      sampleAgeMs: local ? 0 : 1200,
    },
  };
}

/** Two answering daemons with synthetic projects and no demo-run paths. */
function docsFleet(): DeckSnapshot[] {
  const local = createFixtureSnapshot("docs");
  const remote: DeckSnapshot = {
    ...createFixtureSnapshot("docs"),
    runId: "run_docs_service",
    repo: "service-api",
    worktree: "/home/dev/service-api",
    connection: { status: "connected", deckId: FIXTURE_REMOTE_DAEMON_ID, socketPath: FIXTURE_REMOTE_DAEMON_ID, message: "Daemon responding", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine." },
    hostMetrics: fixtureHostMetrics("remote"),
    agents: [
      crowdedAgent({ id: "1", displayName: "API implementation", role: "Codex", cli: "codex", status: "running", cwd: "/home/dev/service-api", toolCount: 2, upForMinutes: 44, quietForMinutes: 0, activeTool: "Edit", activeToolDetail: "src/routes.rs", lastUserPrompt: "Add the checkout endpoint.", tab: { kind: "dashboard" } }),
      crowdedAgent({ id: "2", displayName: "API review", role: "Claude code", cli: "claude", status: "idle", cwd: "/home/dev/service-api", toolCount: 0, upForMinutes: 19, quietForMinutes: 0, lastUserPrompt: "Review the endpoint contract.", tab: { kind: "dashboard" } }),
    ].map((agent) => ({ ...agent, daemonId: FIXTURE_REMOTE_DAEMON_ID })),
    totalNodes: 2,
  };
  return [local, remote];
}

/** Issue #2663: the deck `docs-added` shows as just added, by `remote add staging dev@staging.example`. */
export const FIXTURE_ADDED_DAEMON_ID = "dev@staging.example";

/**
 * Issue #2663 — `?fixture=1&state=docs-added`: the Dashboard once Add a deck
 * has finished. This machine's deck carries the `docs` agents and the briefed
 * setup agent, idle now that it has registered the deck; below it is the deck
 * it added, `staging` (dev@staging.example), answering with no agents yet. The
 * settings that list it in Settings → Daemons are the scenario's to seed, as
 * `remote add` writes them to `remotes.toml` and the deck-list watch delivers
 * them; this fleet is the Dashboard half.
 */
function docsAddedFleet(): DeckSnapshot[] {
  const local = createFixtureSnapshot("docs");
  const setup: AgentSession = {
    ...crowdedAgent({ id: String(local.agents.length + 1), displayName: ADD_DECK_FIXTURE_AGENT_NAME, role: "Claude", cli: "claude", status: "idle", cwd: "/home/dev", toolCount: 9, upForMinutes: 6, quietForMinutes: 0, lastUserPrompt: "staging.example, log in as dev, call it staging", tab: { kind: "dashboard" } }),
    authoringKind: "add-deck",
  };
  const added: DeckSnapshot = {
    ...createFixtureSnapshot("docs"),
    runId: "run_docs_staging",
    repo: "staging",
    worktree: "/home/dev",
    connection: { status: "connected", deckId: FIXTURE_ADDED_DAEMON_ID, socketPath: FIXTURE_ADDED_DAEMON_ID, name: "staging", message: "Daemon responding · no agents running", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine." },
    hostMetrics: fixtureHostMetrics("remote"),
    agents: [],
    totalNodes: 0,
  };
  return [{ ...local, agents: [...local.agents, setup] }, added];
}

/** The name the setup agent's card carries (`ADD_DECK_AGENT_NAME` in `AddDeck.tsx`). */
const ADD_DECK_FIXTURE_AGENT_NAME = "add a deck";

/**
 * `empty` means CONNECTED WITH ZERO AGENTS — the first-run experience — and
 * not a daemon that is down. It used to fall through to the `disconnected`
 * branch, so `?fixture=1&state=empty` rendered a disconnected banner over an
 * empty deck and the genuine first-run screen had no fixture at all (PRD #745
 * M2). `disconnected` is the state that means nothing is listening.
 *
 * `crowded` is the same healthy connection carrying the fifteen-agent fleet.
 * It is opt-in rather than the default because changing the default would
 * churn the existing `App.test.tsx` suite for no gain.
 */

/**
 * The three decks `?fixture=1&state=fleet` shows, and the shape of the fleet is
 * the point of it (PRD #742 M4).
 *
 * Two connected and one not, because **partial connectivity is the state this
 * whole PRD is about**: a fixture where every deck answers would let a header
 * that sums over all decks look correct, and summing is exactly the failure to
 * avoid — a disconnected deck's fleet is unknown, not zero.
 *
 * The remote decks' agents deliberately reuse the local deck's agent **ids**.
 * Ids are per-daemon monotonic values, so two decks minting the same one is the
 * ORDINARY case rather than a contrived one, and a fixture that avoided the
 * collision would make every `(daemonId, agentId)` assertion pass for the wrong
 * reason.
 */
const remoteAgents: AgentSession[] = [
  {
    ...(agents[0] as AgentSession),
    daemonId: FIXTURE_REMOTE_DAEMON_ID,
    displayName: "Nightly build watch",
    role: "Builder",
    status: "running",
    task: "Keep the release branch green across the arm64 matrix.",
    cwd: "/home/dev/code/dot-agent-deck",
    transcript: "",
    tab: orchestrationTab("orc-release", "release-train", "Release train · arm64", "builder", 0, true, "/home/dev/code/dot-agent-deck"),
    inOrchestration: true,
    isStartRole: true,
  },
  {
    ...(agents[1] as AgentSession),
    daemonId: FIXTURE_REMOTE_DAEMON_ID,
    displayName: "Matrix reviewer",
    role: "Reviewer",
    status: "needs_input",
    task: "Read the failing arm64 job and say whether it is the change or the runner.",
    cwd: "/home/dev/code/dot-agent-deck",
    transcript: "",
    tab: orchestrationTab("orc-release", "release-train", "Release train · arm64", "reviewer", 1, false, "/home/dev/code/dot-agent-deck"),
    inOrchestration: true,
    isStartRole: false,
  },
  {
    ...(agents[2] as AgentSession),
    daemonId: FIXTURE_REMOTE_DAEMON_ID,
    displayName: "Scratch shell",
    role: "Claude code",
    status: "failed",
    task: "Task metadata unavailable from the daemon",
    cwd: "/home/dev/code/scratch",
    transcript: "",
    tab: { kind: "dashboard" },
    inOrchestration: false,
    isStartRole: false,
  },
];

/**
 * What the unreachable deck was running when it last answered — see the comment
 * at its `fleetDeck` call, which is where the reason lives.
 */
const staleAgents: AgentSession[] = [
  {
    ...(agents[0] as AgentSession),
    daemonId: FIXTURE_UNREACHABLE_DAEMON_ID,
    displayName: "Integration sweep",
    role: "Tester",
    status: "running",
    task: "Run the integration tier against the staging cluster.",
    cwd: "/home/ci/code/dot-agent-deck",
    transcript: "",
    tab: { kind: "dashboard" },
  },
  {
    ...(agents[1] as AgentSession),
    daemonId: FIXTURE_UNREACHABLE_DAEMON_ID,
    displayName: "Flake triage",
    role: "Reviewer",
    status: "idle",
    task: "Classify last night's flakes by whether they touch the PTY harness.",
    cwd: "/home/ci/code/dot-agent-deck",
    transcript: "",
    tab: { kind: "mode", name: "review" },
  },
];

/**
 * One deck of the fleet, built from the `connected` scenario so every field the
 * screens read is present and only the things that genuinely differ per deck —
 * identity, reachability and the agents — are overridden.
 */
function fleetDeck(
  daemonId: string,
  connection: DeckSnapshot["connection"],
  fleetAgents: AgentSession[],
  worktree: string,
): DeckSnapshot {
  const base = createFixtureSnapshot("connected");
  return {
    ...base,
    runId: `run_${daemonId.replace(/[^a-z0-9]+/gi, "_")}`,
    repo: worktree.split("/").filter(Boolean).at(-1) ?? worktree,
    worktree,
    connection,
    health: connection.status === "connected" ? (fleetAgents.some((agent) => agent.status === "failed") ? "failed" : "healthy") : "idle",
    agents: fleetAgents.map((agent) => ({ ...agent })),
    totalNodes: fleetAgents.length,
    // A deck nobody can reach has nothing to say about a run, and a screen that
    // showed one deck's stages under another deck's name would be the mislabel
    // the whole milestone is about.
    stages: connection.status === "connected" ? base.stages : [],
    evidence: connection.status === "connected" ? base.evidence : [],
    handoffs: connection.status === "connected" ? base.handoffs : [],
    // Only an answering deck reports its host, as in live mode.
    ...(connection.status === "connected" ? { hostMetrics: fixtureHostMetrics(connection.deckKind === "remote" ? "remote" : "local") } : {}),
  };
}

/**
 * Every deck a scenario shows, SELECTED DECK FIRST — the fixture half of
 * `DeckBridge.connect()`'s contract (PRD #742 M4).
 *
 * Every scenario but `fleet` is one deck, byte for byte what
 * {@link createFixtureSnapshot} always returned, so nothing that existed before
 * this milestone changes. `fleet` is the one that needs the array to exist.
 */
export function createFixtureFleet(state: FixtureState = "connected"): DeckSnapshot[] {
  if (state === "docs-fleet") return docsFleet();
  if (state === "docs-added") return docsAddedFleet();
  if (state === "voice-pages") return voicePagesFleet(createFixtureSnapshot("crowded"));
  if (state === "upgrade") return upgradeFleet();
  if (state === "upgrade-error") return [upgradeIncompatibleDeck()];
  if (state === "hook-notice") return hookNoticeFleet();
  if (state !== "fleet") return [createFixtureSnapshot(state)];
  return [
    fleetDeck(
      FIXTURE_DAEMON_ID,
      { status: "connected", deckId: FIXTURE_DAEMON_ID, socketPath: FIXTURE_DAEMON_ID, message: "Daemon responding", deckKind: "local" },
      agents,
      "/home/dev/code/dot-agent-deck-gui",
    ),
    fleetDeck(
      FIXTURE_REMOTE_DAEMON_ID,
      { status: "connected", deckId: FIXTURE_REMOTE_DAEMON_ID, socketPath: FIXTURE_REMOTE_DAEMON_ID, message: "Daemon responding", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine." },
      remoteAgents,
      "/home/dev/code/dot-agent-deck",
    ),
    /*
      The unreachable deck, and it deliberately carries the agents it was LAST
      SEEN running rather than none.

      That is what live mode does — a reconnect failure replaces the connection
      and keeps the previous snapshot's fleet — and it is the only version of
      this scenario that can tell a correct header from a wrong one: with an
      empty deck, summing over every deck and summing over the answering ones
      give the same number, so the test that is supposed to catch the
      under-count would pass against the bug. The screen still lists none of
      them, because a deck that stopped answering cannot vouch for what it was
      running; the stale list exists so the COUNT has something to be wrong
      about.
    */
    fleetDeck(
      FIXTURE_UNREACHABLE_DAEMON_ID,
      { status: "disconnected", deckId: FIXTURE_UNREACHABLE_DAEMON_ID, socketPath: FIXTURE_UNREACHABLE_DAEMON_ID, message: "No daemon is listening on the configured socket.", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine." },
      staleAgents,
      "/home/dev/code/dot-agent-deck",
    ),
    /*
      PRD #742 M14: the deck that has not reported YET, and it carries no
      agents at all — which is the difference from the one above it.

      A deck that stopped answering was once seen running something, so the
      fixture gives it a stale list for the header to be wrong about. Nothing
      has ever been heard from this one, so an agent list would be a fiction
      with no live counterpart: `pendingDeckSnapshot` builds its group from a
      name and nothing else. The message is `PENDING_DECK_MESSAGE`'s wording,
      spelled out here rather than imported — `bridge.ts` imports this module,
      so importing it back would close a cycle for one string; the vitest suite
      asserts the two agree instead.

      What it IS for is the denominator: with it the scenario reads `2/4` rather
      than `2/3`, and a header that quietly dropped an unreported deck would
      read `2/3` here and look exactly as correct.
    */
    fleetDeck(
      FIXTURE_PENDING_DAEMON_ID,
      { status: "loading", deckId: FIXTURE_PENDING_DAEMON_ID, socketPath: FIXTURE_PENDING_DAEMON_ID, message: "In the fleet, waiting for it to report.", deckKind: "remote", pending: true },
      [],
      "/home/dev/code/dot-agent-deck",
    ),
  ];
}

/**
 * PRD #1487 M5 — a remote deck whose daemon is older than this app AND across
 * a compatibility break, so it is refused: the version-mismatch banner, with
 * Upgrade beside Connect anyway. Nothing runs on it, so its upgrade restarts
 * without asking.
 */
function upgradeIncompatibleDeck(): DeckSnapshot {
  return fleetDeck(
    FIXTURE_UNREACHABLE_DAEMON_ID,
    {
      status: "error",
      deckId: FIXTURE_UNREACHABLE_DAEMON_ID,
      socketPath: FIXTURE_UNREACHABLE_DAEMON_ID,
      daemonDetected: true,
      buildStampMismatchOnly: true,
      runningAgentCount: 0,
      message: "This daemon is older than this app, and a change between the two versions means it may be read wrongly.",
      deckKind: "remote",
      localOnlyReason: "Replace daemon acts on a process on this machine.",
      upgradeOffer: FIXTURE_OLDER,
    },
    [],
    "/home/ci/code/dot-agent-deck",
  );
}

/**
 * PRD #1487 M5 — the Upgrade scenario: this machine's deck at the app's own
 * version (nothing to offer), a connected remote deck on an older version with
 * agents running (Upgrade asks before stopping them), and the refused remote
 * deck above.
 */
/**
 * PRD #1790 — the remote deck's agents in the forecast scene (`forecast=1`):
 * a Claude Code, which comes back with its conversation, and a Devin, which
 * the deck can only start over.
 */
function forecastRemoteAgents(): AgentSession[] {
  const standalone = { tab: { kind: "dashboard" as const }, inOrchestration: false, isStartRole: false };
  // PRD #1790 PR C (`launcher=bypassed`): the second agent a Claude Code
  // started by its full path, which its tile warns will not come back.
  if (sceneParam("launcher", "bypassed")) {
    return [
      { ...remoteAgents[0], ...standalone, displayName: "Plan / architecture", role: "Claude code", cli: "claude", ...fixtureAgentIdentity("claude", remoteAgents[0].status) },
      { ...remoteAgents[2], ...standalone, displayName: "Contract review", role: "Claude code", cli: "claude", status: "idle", ...fixtureAgentIdentity("claude", "idle"), restoreWarning: "it was started outside the deck's launcher." },
    ];
  }
  return [
    { ...remoteAgents[0], ...standalone, role: "Claude code", cli: "claude", ...fixtureAgentIdentity("claude", remoteAgents[0].status) },
    { ...remoteAgents[2], ...standalone, displayName: "Flaky test hunt", role: "Devin", cli: "devin", status: "idle", ...fixtureAgentIdentity("devin", "idle") },
  ];
}

function upgradeFleet(): DeckSnapshot[] {
  return [
    fleetDeck(
      FIXTURE_DAEMON_ID,
      { status: "connected", deckId: FIXTURE_DAEMON_ID, socketPath: FIXTURE_DAEMON_ID, message: "Daemon responding", deckKind: "local", upgradeOffer: { kind: "current" } },
      // The docs agents, not the shared `connected` ones: the `daemon-upgrade`
      // docs screenshot shows this deck behind its dialog, and the shared
      // agents carry demo-run paths.
      docsAgents,
      DOCS_CWD,
    ),
    fleetDeck(
      FIXTURE_REMOTE_DAEMON_ID,
      { status: "connected", deckId: FIXTURE_REMOTE_DAEMON_ID, socketPath: FIXTURE_REMOTE_DAEMON_ID, message: "Daemon responding", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine.", upgradeOffer: FIXTURE_OLDER },
      sceneParam("forecast", "1") ? forecastRemoteAgents() : remoteAgents,
      "/home/dev/code/dot-agent-deck",
    ),
    upgradeIncompatibleDeck(),
  ];
}

/**
 * Issue #1637 — `?fixture=1&state=hook-notice`: this machine's deck, whose
 * Claude Code and Codex hooks still run an older Homebrew copy, beside a remote
 * deck with nothing to report. The notice belongs to the first deck only.
 */
function hookNoticeFleet(): DeckSnapshot[] {
  return [
    fleetDeck(
      FIXTURE_DAEMON_ID,
      {
        status: "connected",
        deckId: FIXTURE_DAEMON_ID,
        socketPath: FIXTURE_DAEMON_ID,
        message: "Daemon responding",
        deckKind: "local",
        hookBinaryNotices: [
          {
            binary: "/opt/homebrew/bin/dot-agent-deck",
            agents: ["Claude Code", "Codex"],
            version: "0.45.1",
            daemonVersion: "0.46.0",
            reason: "older",
            remedy: "Run:",
            command: "brew upgrade dot-agent-deck",
          },
        ],
      },
      docsAgents,
      DOCS_CWD,
    ),
    fleetDeck(
      FIXTURE_REMOTE_DAEMON_ID,
      { status: "connected", deckId: FIXTURE_REMOTE_DAEMON_ID, socketPath: FIXTURE_REMOTE_DAEMON_ID, message: "Daemon responding", deckKind: "remote", localOnlyReason: "Replace daemon acts on a process on this machine." },
      remoteAgents,
      "/home/dev/code/dot-agent-deck",
    ),
  ];
}

export function createFixtureSnapshot(state: FixtureState = "connected"): DeckSnapshot {
  if (state === "docs-antigravity") {
    const snapshot = createFixtureSnapshot("docs");
    return {
      ...snapshot,
      repo: "demo-project",
      worktree: "/workspace/demo-project",
      agents: [{
        ...crowdedAgent({ id: "1", displayName: "probe", role: "Antigravity", cli: "agy", status: "needs_input", cwd: "/workspace/demo-project", toolCount: 0, upForMinutes: 0, quietForMinutes: 0, tab: { kind: "dashboard" } }),
        model: "",
        statusReason: "Approve Bash: rm -f probe.txt",
        pendingQuestion: {
          id: "q-antigravity-permission",
          kind: "permission",
          channel: "keys",
          questions: [{
            prompt: "Approve Bash: rm -f probe.txt",
            multiSelect: false,
            options: [
              { index: 1, label: "Yes, run command", role: "allow_once", answerable: true },
              { index: 2, label: "Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'", role: "allow_always", answerable: true, scope: "this conversation" },
              { index: 3, label: "Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)", role: "allow_always", answerable: true, scope: "settings.json" },
              { index: 4, label: "No, cancel", role: "deny", answerable: true },
            ],
          }],
          tool: { name: "Bash", detail: "rm -f probe.txt" },
          answerable: true,
          raisedAtMs: Date.now(),
        },
        // The same permission menu replayed by tests/fixtures/antigravity/agy.
        transcript: [
          "\u001b[2J\u001b[HApprove Bash: rm -f probe.txt",
          "  1. Yes, run command",
          "  2. Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'",
          "  3. Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)",
          "  4. No, cancel",
          "Esc to cancel",
          "",
        ].join("\r\n"),
      }],
    };
  }
  if (state === "docs-pr") {
    const snapshot = createFixtureSnapshot("docs");
    return {
      ...snapshot,
      agents: [{
        ...snapshot.agents[1],
        pullRequest: {
          number: 1234,
          url: "https://github.com/test-org/test-repo/pull/1234",
          state: "open",
          review: "review_required",
          checks: { state: "passing", passing: 24, failing: 0, pending: 0, skipped: 0 },
        },
      }],
    };
  }
  // PRD #2119 — the `generate-config` docs scene: the docs deck narrowed to
  // its Plan / architecture agent, the one the TUI `generate-config` image
  // shows, given a pane so the row offers Generate config. A state of its own
  // so the `docs` agents, and every image drawn from them, stay paneless. Its
  // project has no config, as the TUI image's sandbox project has none: left
  // unset, the dialog would ask the unknown-state question instead.
  if (state === "docs-generate") {
    const snapshot = createFixtureSnapshot("docs");
    return { ...snapshot, agents: [{ ...snapshot.agents[0], paneId: "docs-plan", projectConfigExists: false }] };
  }
  // `fleet` is a THREE-deck scenario and has no single snapshot, so a caller
  // asking for one gets the deck the single-deck screens are on — never the
  // disconnected fall-through an unlisted state would otherwise land in.
  if (state === "fleet" || state === "docs-fleet" || state === "docs-added" || state === "voice-pages" || state === "upgrade" || state === "upgrade-error" || state === "hook-notice") return createFixtureFleet(state)[0];
  const connected = state === "connected" || state === "crowded" || state === "empty" || state === "docs" || state === "docs-question" || state === "docs-restart";
  const connection = connected
    ? { status: "connected" as const, deckId: FIXTURE_DAEMON_ID, socketPath: FIXTURE_DAEMON_ID, message: state === "empty" ? "Daemon responding · no agents running" : "Daemon responding", ...(fixtureClusterDeck() ? { clusterDeck: true } : {}), ...(state === "docs-restart" ? { incarnation: "docs-before" } : {}), ...(sceneParam("stop-question", "ask") ? { agentPermissions: docsStopQuestion } : sceneParam("stop-question", "long") ? { agentPermissions: longStopQuestion } : {}) }
    : state === "error"
      ? { status: "error" as const, deckId: FIXTURE_DAEMON_ID, socketPath: FIXTURE_DAEMON_ID, daemonDetected: true, message: "This daemon is older than this app, and the two cannot work together. Update the daemon to this app's version.", detail: "The app speaks protocol 6; the daemon reports protocol 5." }
      : { status: "disconnected" as const, message: "No daemon is listening on the configured socket." };

  const messagingParam = state === "docs" && typeof window !== "undefined" ? new URLSearchParams(window.location.search).get("messaging") : null;
  const messaging = messagingParam === "1" || messagingParam === "attention";
  /* PR #2491 decision 2026-11-25 — a card opens its agent's pane, so the tree
     scenes list an agent for each of their cards, under the card's id. */
  const treeScene = state === "docs" && typeof window !== "undefined" ? new URLSearchParams(window.location.search).get("cards") : null;
  const treeAgents = treeScene === "tree" || treeScene === "tree-nested"
    ? treeAgentCards(treeScene).entries.map((entry) => crowdedAgent({ id: entry.agent_id, displayName: entry.name, role: "Claude code", cli: "claude", status: "idle", cwd: DOCS_CWD, toolCount: 0, upForMinutes: DOCS_UP_MINUTES.plan, quietForMinutes: DOCS_QUIET_MINUTES, lastUserPrompt: `Work as ${entry.name}.`, tab: { kind: "dashboard" } }))
    : [];
  const onDemand = onDemandScene();
  /* PR #2491 review J7: in the card scenes, whose Card tab screenshots show
     an agent's pane, the agents carry the project as their worktree, and
     Contract review its terminal, so the pane is not read as a failed one. */
  const docsInScene = treeScene !== null
    ? [...docsAgents, ...treeAgents].map((agent) => ({ ...agent, worktree: "storefront", ...(agent.displayName === "Contract review" ? { transcript: DOCS_REVIEW_TRANSCRIPT } : {}) }))
    : state === "docs" && fleetViewScene()
      ? fleetViewAgents()
      : state === "docs" && sceneParam("launcher", "bypassed")
        ? launcherBypassedDocsAgents()
      : state === "docs" && onDemand
        ? onDemandAgents(onDemand)
      : state === "docs" && sceneParam("interrupted", "auto-docs")
        ? autoRestoredDocsAgents()
      : state === "docs" && sceneParam("interrupted", "auto-team")
        ? autoRestoredTeamAgents()
      : state === "docs" && substrateTeamScene() !== undefined
        ? substrateTeamAgents(substrateTeamScene()!)
        /* Held: the deck brought none of them back. */
        : state === "docs" && sceneParam("interrupted", "auto-held")
          ? []
          : docsAgents;
  const fleet = messagingParam === "attention" ? docsAttentionAgents : messaging ? docsMessagingAgents : state === "empty" ? [] : state === "crowded" ? crowdedAgents : state === "docs" ? docsInScene : state === "docs-question" ? docsQuestionAgents : state === "docs-restart" ? docsRestartAgents : agents;
  // The docs scenario carries only what its screenshots show, so nothing from
  // the demo run (its worktree, stages, handoffs, evidence) leaks into one.
  const docs = state === "docs" || state === "docs-question" || state === "docs-restart";

  return {
    runId: "run_7f24a",
    repo: "dot-agent-deck",
    branch: "codex/visual-control-deck",
    worktree: messaging ? "/home/dev/demo-project" : docs ? DOCS_CWD : "/dev/active/dot-agent-deck-gui",
    connection,
    health: state === "connected" || state === "crowded" || docs ? "healthy" : state === "error" ? "failed" : "idle",
    elapsed: "16:42",
    spend: 2.57,
    currentNode: 4,
    totalNodes: 6,
    paused: false,
    stages: state === "empty" || docs ? [] : stages.map((stage) => ({ ...stage })),
    // Issue #2001: the docs scenarios picture a LIVE deck, whose tile prints no
    // model, while the tile prints one in fixture mode. Emptied here rather
    // than in `crowdedAgent`, whose placeholder the crowded scenario keeps.
    agents: fleet.map((agent) => (docs ? { ...agent, model: "" } : { ...agent })),
    handoffs: docs ? [] : [
      { id: "dlg-demo-3", toRole: "Reviewer", orchestration: "dot-agent-deck", taskPreview: "Review the terminal lifecycle change; report findings only.", status: "delegated", respawned: true, at: "14:41:22" },
      { id: "dlg-demo-2", toRole: "Builder", orchestration: "dot-agent-deck", taskPreview: "Implement the Tauri client as a second daemon surface.", status: "done", respawned: true, at: "14:40:58" },
      { id: "dlg-demo-1", toRole: "Tester", orchestration: "dot-agent-deck", taskPreview: "Write the failing bridge test for listener disposal.", status: "failed", respawned: false, reason: "worker respawn failed: command not found", at: "14:33:07" },
    ],
    evidence: state === "empty" || docs ? [] : evidence.map((item) => ({ ...item })),
    // The docs scenarios show the host panel the dashboard now carries; the
    // other single-deck states stay as the unit tests were written against.
    ...(docs ? { hostMetrics: fixtureHostMetrics("local") } : {}),
    // PRD #2662 M3: the team's roles that ended when the deck lost their links.
    ...(state === "docs" && substrateTeamScene() === "link-lost" ? { endedRoles: substrateTeamEndedRoles() } : {}),
    ...(state === "docs" && onDemand === "crashed" ? { endedRoles: onDemandEndedRoles() } : {}),
  };
}

/**
 * PRD #802 M6 — the deterministic stand-in for the whole voice backend.
 *
 * # Why the vocabulary lives HERE and not in the panel
 *
 * The browser tier has no Tauri runtime at all — `vite preview` serving static
 * files — so `FixtureDeckBridge` stands in for every Rust-side stage of the
 * pipeline: transcribe, resolve, validate, report. That makes this the fixture's
 * *model plus its command table*, which is fixture data, exactly like the
 * snapshots above. A panel that carried its own vocabulary would be a second
 * resolver, and the one property PRD #802 is built on — the app renders every
 * sentence the user reads, and renders it once — would be gone: the panel would
 * phrase in fixture mode what Rust phrases in live mode.
 *
 * # Exact matching, not substring or fuzzy
 *
 * A fixture is one instant held still, and a deterministic preview is worth
 * having precisely because it cannot surprise anybody. Matching is trim plus
 * lowercase and then equality, which is also what keeps the no-match path
 * reachable: `Go, BACK to "Deck"?!` has to resolve to nothing, and any
 * substring rule would have it matching the deck phrases below.
 *
 * # Every param-free row, and no other
 *
 * Every param-free row is here, so the fixture can answer it honestly with no
 * resolver of its own. `open_agent` is the one left out: it would need a second
 * `agent_ref` resolver here to reach at all — the real one, and every refusal
 * it produces, is covered in `voice/outcome.rs` — and inventing a stand-in for
 * it in a browser is the drift this module's placement is about.
 *
 * (This heading counted *three*, then four. It names the rule now rather than a
 * number, so the next row does not have to remember to edit a heading.)
 *
 * **`dictate_to_agent` used to be left out for `open_agent`'s reason and is
 * here now, because the param it declares changed shape.** It took an
 * `agent_ref`; it takes a `spoken_prefix`, which resolves against the
 * TRANSCRIPT rather than against live state. That is a rule a preview can
 * reproduce exactly — strip the opener, type the rest — where a resolver over
 * a live fleet is not. The row below says which half is reproduced and which
 * half (the model fallback) still is not.
 *
 * **`close` was left out until the voice surface could be reached on the
 * `agent` screen at all.** That screen's whole background — the voice trigger
 * included — was marked `inert` by the pane's modal fence, so a fixture row for
 * it answered a question nothing could ask. `useInertBackground` now exempts
 * the voice surface as a peer dialog, so the question is askable and the row is
 * here to answer it.
 */
const FIXTURE_VOICE_COMMANDS: ReadonlyArray<{
  readonly phrases: readonly string[];
  readonly action: string;
  readonly invoke: string;
  readonly screens: readonly VoiceScreen[];
  readonly unavailableHint: string;
  readonly report: string;
  /**
   * What a dispatch of this row carries, already resolved.
   *
   * **This is fixture DATA, not the `agent_ref` resolver the note above refuses
   * to invent**, and the line between them is worth stating because it is the
   * whole reason `open_agent` still has none. A resolver takes words nobody
   * anticipated and finds an agent; this is one canned answer for one canned
   * phrase, exactly like every sentence in this module. `open_agent`'s entire
   * interest IS the resolution — the ambiguity, the no-match, the reference by
   * state — which a canned answer cannot exercise and `voice/outcome.rs`
   * already covers properly. `dictate_to_agent`'s interest is what happens
   * AFTER a param resolves, which is precisely what a canned one lets the
   * browser tier drive.
   */
  readonly params?: readonly VoiceResolvedParamDto[];
  /**
   * PRD #1541 — a typing-mode prompt command: dispatched only while typing
   * mode is on, and never by the generic phrase match below. Outside the mode
   * on the agent screen its phrases (less {@link FIXTURE_TYPING_STOP_PHRASES})
   * are answered with {@link FIXTURE_TYPING_MODE_FIRST}, as `local_intercept`
   * answers them.
   */
  readonly typingOnly?: true;
  /**
   * Words this row is matched by as a PREFIX rather than by equality, with
   * everything after them becoming the row's `spoken_prefix` param.
   *
   * The one departure from equality matching in this module, and it reproduces
   * the real fast path's rule rather than inventing one — see the dictation row
   * below for why that is a different thing from inventing an `agent_ref`
   * resolver.
   */
  readonly openers?: readonly string[];
  /**
   * `commands.toml`'s `requires = ["directory_listing"]` or `["new_agent_form"]`:
   * callable only while the webview has declared a directory listing, or the
   * New agent dialog's live form, and otherwise refused with the row's own
   * hint — the same `Not here — <hint>.` Rust renders.
   */
  readonly requires?: "directory_listing" | "new_agent_form" | "new_agent_dialog_closed";
}> = [
  {
    phrases: ["show me every agent", "show me all the agents", "show me everything"],
    action: "open_overview",
    invoke: "openOverview",
    screens: ["overview"],
    unavailableHint: "the agent dashboard opens from the rail once the agent's pane is closed",
    report: "Opening the agent dashboard.",
  },
  {
    phrases: ["open settings", "settings", "open the settings"],
    action: "open_settings",
    invoke: "openSettings",
    screens: ["overview"],
    unavailableHint: "settings open from the rail once the agent's pane is closed",
    report: "Opening settings.",
  },
  {
    // PR #1672 — a daemon's Host figures, on the dashboard with the New agent
    // dialog closed, as `commands.toml` says.
    phrases: ["show host", "host", "open host info", "show resource usage", "how is the machine doing"],
    action: "show_host_metrics",
    invoke: "showHostMetrics",
    screens: ["overview"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "the Host figures open from the agent dashboard, once the agent's pane and the New agent dialog are closed",
    report: "Showing the Host figures.",
  },
  {
    // Issue #2312 follow-up — the dashboard's counters, on the dashboard with
    // the New agent dialog closed, as `commands.toml` says.
    phrases: ["show the counters", "counters", "show the stats", "how many agents are running"],
    action: "show_dashboard_counters",
    invoke: "showDashboardCounters",
    screens: ["overview"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "the counters open from the agent dashboard, once the agent's pane and the New agent dialog are closed",
    report: "Showing the counters.",
  },
  {
    // The VIEW, never the terminal pane — the same line `commands.toml` draws at
    // this row, because the two are one word apart in speech. Callable on every
    // screen (the pull request browser's too, PRD #1401) for `voice_off`'s reason: the real row has no `screens`
    // column, because the overlay it dismisses can be up over any of them.
    phrases: ["close this", "close", "close the agent view", "stop looking at this one"],
    action: "close",
    invoke: "closeTopmost",
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "closing what is on top works anywhere",
    report: "Closed.",
  },
  {
    // One of the entries listing every screen — the three views and the pull
    // request browser (PRD #1401) — because the real row lists NONE: an absent
    // `screens` column means "everywhere". The fixture's own
    // matcher is `screens.includes(screen)`, so an empty array here would mean
    // the opposite of what an empty column means in `commands.toml`; spelling
    // the three out is what keeps the preview and the table agreeing.
    //
    // The phrases are `voice::dictation::VOICE_OFF_PHRASES`, all of them —
    // `fixture.test.ts` compares this row with the Rust list.
    phrases: ["voice off", "turn off the voice", "turn voice off", "stop listening", "stop voice control", "stop voice", "mute", "mic off"],
    action: "voice_off",
    invoke: "stopVoice",
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "turning voice off works anywhere",
    report: "Voice control off.",
  },
  {
    // Callable everywhere for the same reason, and listing ITSELF in the
    // overlay it opens — which is correct rather than cute: a user who has
    // forgotten the phrase is exactly who reads that list.
    /* Lower case, because the matcher lowercases the utterance before
       comparing: a phrase with a capital in it here can never be matched. */
    phrases: ["what can i say?", "what can i say", "what can you do?", "help"],
    action: "list_commands",
    invoke: "showVoiceCommands",
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "the list of commands opens anywhere",
    report: "Here is what you can say.",
  },
  {
    // **Matched by OPENER rather than by phrase**, which is the one place this
    // module reproduces a rule instead of canning an answer — and it is
    // allowed to for the reason `agent_ref` is not: the fast path's rule is
    // local, deterministic and complete (`voice::dictation::strip_opening`
    // strips the opener and types the rest), so reproducing it invents
    // nothing. What a fixture could not stand in for is the MODEL fallback,
    // which is why the openers here are exactly the four the real fast path
    // knows and no more.
    //
    // `screens: ["agent"]` matches the real row: the target is the pane on
    // screen, so the preview's dictation tests open one first. The crowded
    // fleet's `coder` is the pane they open, and that choice is the feature's
    // own requirement rather than an arbitrary pick — dictation types into a
    // pane, so the target has to be an agent whose pane accepts typing. Every
    // agent in the `connected` deck fails that (`planner` and `reviewer` hold a
    // read lease, `tester` has no live target, `builder` has finished) while
    // the crowded fleet's `coder` is running and holds a write lease.
    phrases: [],
    openers: ["type", "write", "say", "dictate"],
    action: "dictate_to_agent",
    invoke: "dictateToAgent",
    screens: ["agent"],
    unavailableHint: "typing to an agent needs that agent's pane open — open one first",
    report: "Typed.",
  },
  {
    // PRD #1260 — the dictation mode's switches, the real fast path's lists
    // (`voice::dictation::DICTATION_ON_PHRASES` and `DICTATION_OFF_PHRASES`)
    // matched by its whole-utterance rule ({@link fixtureSaidWhole}) ahead of
    // the opener row, as `local_intercept` checks them.
    phrases: [
      "type on", "typing on", "start typing", "dictation on", "start dictation", "keep typing",
      "talking on", "start talking", "speaking on", "start speaking", "dictate on", "writing on",
      "start writing",
    ],
    action: "dictation_on",
    invoke: "startDictation",
    screens: ["agent"],
    unavailableHint: "typing mode needs an agent's pane open — open one first",
    report: "Typing to the agent.",
  },
  {
    phrases: [
      "type off", "typing off", "stop typing", "dictation off", "stop dictation", "done typing",
      "talking off", "stop talking", "speaking off", "stop speaking", "dictate off", "writing off",
      "stop writing",
    ],
    action: "dictation_off",
    invoke: "stopDictation",
    screens: ["agent"],
    unavailableHint: "typing mode is only on in an agent's pane",
    report: "Stopped typing.",
  },
  {
    // Whole-utterance equality ({@link fixtureSaidWhole}) — the real fast path
    // draws the same line, and for the reason its own constant documents at
    // length: a trailing rule would submit "the meeting is at the" when
    // somebody said "type the meeting is at the end".
    //
    // `voice::dictation::SUBMIT_PHRASES` together with
    // `SUBMIT_WHERE_CALLABLE_PHRASES`, which is the set the mode answers ("go
    // ahead" is one); `fixture.test.ts` compares this row with both.
    phrases: [
      "end", "send", "send it", "submit", "enter", "press enter",
      "submit it", "go ahead", "that is the end", "finished", "the prompt is finished",
    ],
    action: "submit_prompt",
    invoke: "submitAgentPrompt",
    screens: ["agent"],
    unavailableHint: "sending a prompt needs an agent's pane open — open one first",
    report: "Sent.",
  },
  {
    // PRD #1541 — the typing-mode prompt commands. The phrases are
    // `voice::dictation::INTERRUPT_PHRASES` followed by `TYPING_STOP_PHRASES`
    // (interrupt's bare "stop" forms, live only in typing mode),
    // `CLEAR_PROMPT_PHRASES` and `SCRATCH_PHRASES`; `fixture.test.ts` compares
    // each row with Rust's lists.
    phrases: ["interrupt", "interrupt it", "interrupt that", "stop", "stop it", "stop that"],
    action: "interrupt_agent",
    invoke: "interruptAgent",
    screens: ["agent"],
    unavailableHint: "interrupting an agent works in its pane, in typing mode",
    report: "Interrupted the agent.",
    typingOnly: true,
  },
  {
    phrases: ["clear the prompt", "clear prompt", "clear it", "clear all", "clear everything", "delete everything"],
    action: "clear_prompt",
    invoke: "clearAgentPrompt",
    screens: ["agent"],
    unavailableHint: "clearing a prompt works in an agent's pane, in typing mode",
    report: "Cleared the prompt.",
    typingOnly: true,
  },
  {
    phrases: ["scratch that", "scratch it", "scratch the last part", "scratch the last sentence", "scratch the last prompt", "delete that", "undo that"],
    action: "scratch_that",
    invoke: "scratchLastDictation",
    screens: ["agent"],
    unavailableHint: "scratching dictated words works in an agent's pane, in typing mode",
    report: "Scratched the last dictation.",
    typingOnly: true,
  },
  {
    // PRD #1497 — reading's switches and the way of silencing the app,
    // `voice::dictation::READING_ON_PHRASES`, `READING_OFF_PHRASES` and
    // `QUIET_PHRASES`, answered ahead of everything by
    // {@link fixtureReadingIntercept} as `outcome::reading_intercept` answers
    // them.
    phrases: ["reading on", "start reading", "reading mode on", "read to me"],
    action: "reading_on",
    invoke: "startReading",
    // Every screen (decision 2 of 2026-10-09): the switch is not tied to a pane.
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "turning reading on works anywhere",
    report: "Reading on.",
  },
  {
    phrases: ["reading off", "stop reading", "reading mode off", "done reading"],
    action: "reading_off",
    invoke: "stopReading",
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "turning reading off works anywhere",
    report: "Reading off.",
  },
  {
    phrases: ["quiet", "be quiet", "silence", "hush", "shush"],
    action: "hush_reading",
    invoke: "quietSpeech",
    screens: ["overview", "agent", "pull_request"],
    unavailableHint: "silencing the app's speech works anywhere",
    report: "Quiet.",
  },
  {
    // PR #1451 round 3, change 5 — the New agent browser's Filter box.
    // Matched by OPENER — the words `commands.toml` listed as the row's
    // `heard_as` until PRD #1733 replaced that column with a meaning check
    // this preview has no model for; the text
    // is then picked out of the utterance by {@link fixtureFilterText} and
    // kept only if `voice::filter::grounded_filter_text` would keep it. The
    // picking is the one part a model does in a live build, so the preview's
    // version is deliberately small: a named letter, or what follows the
    // opener.
    phrases: [],
    openers: ["filter", "show only", "only show", "narrow"],
    action: "filter_directories",
    invoke: "filterDirectories",
    screens: ["overview"],
    requires: "directory_listing",
    unavailableHint: "filtering needs the New agent dialog's directory listing; say “new agent” and choose a daemon first",
    report: "Filtering by “{text}”.",
  },
  {
    phrases: ["clear filter", "clear the filter", "remove the filter", "reset the filter", "no filter", "show all directories"],
    action: "clear_directory_filter",
    invoke: "clearDirectoryFilter",
    screens: ["overview"],
    requires: "directory_listing",
    unavailableHint: "clearing the filter needs the New agent dialog's directory listing; say “new agent” and choose a daemon first",
    report: "Filter cleared.",
  },
  {
    // PR #1451 round 4, decision D8 — the New agent form's Command field.
    // Matched by OPENER; the command is then the rest of the utterance, kept
    // as said by {@link fixtureGroundedCommandText}, which is
    // `voice::command_text::grounded_command_text`'s presentation rule. A live
    // build has the model locate the command inside a longer sentence; the
    // preview's stand-in for that is "everything after the opener".
    phrases: [],
    openers: ["set the command to", "change the command to", "make the command", "the command is"],
    action: "set_new_agent_command",
    invoke: "setNewAgentCommand",
    screens: ["overview"],
    requires: "new_agent_form",
    unavailableHint: "setting the command needs a daemon and a directory chosen in the New agent dialog; choose those first",
    report: "Command: “{command}”.",
  },
  {
    // PR #1451 round 3, change 4 — turning the page of a list voice shows a
    // page at a time. The app refuses a turn with nothing to turn to itself.
    phrases: ["next page", "go to the next page", "the next page", "page forward", "forward a page", "show more", "page down"],
    action: "next_page",
    invoke: "nextPage",
    screens: ["overview"],
    unavailableHint: "turning a page works on the agent dashboard and the New agent dialog, once the agent's pane is closed",
    report: "Next page.",
  },
  {
    phrases: ["previous page", "go to the previous page", "go back a page", "back a page", "the page before", "page back", "page up"],
    action: "previous_page",
    invoke: "previousPage",
    screens: ["overview"],
    unavailableHint: "turning a page works on the agent dashboard and the New agent dialog, once the agent's pane is closed",
    report: "Previous page.",
  },
  {
    // Issue #1492 — scrolling the agent dashboard, which no longer pages. Like
    // the live rows, only while the New agent dialog is closed. Issue #1673:
    // and over an open agent's pane.
    phrases: ["scroll down", "scroll down a bit", "go down", "move down"],
    action: "scroll_down",
    invoke: "scrollDown",
    screens: ["overview", "agent", "pull_request"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "scrolling works on the agent dashboard, in an agent's pane and on a pull request open in the app, once the New agent dialog is closed",
    report: "Scrolling down.",
  },
  {
    phrases: ["scroll up", "scroll up a bit", "go up", "move up"],
    action: "scroll_up",
    invoke: "scrollUp",
    screens: ["overview", "agent", "pull_request"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "scrolling works on the agent dashboard, in an agent's pane and on a pull request open in the app, once the New agent dialog is closed",
    report: "Scrolling up.",
  },
  {
    phrases: ["scroll to the top", "go to the top", "back to the top"],
    action: "scroll_to_top",
    invoke: "scrollToTop",
    screens: ["overview", "agent", "pull_request"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "scrolling works on the agent dashboard, in an agent's pane and on a pull request open in the app, once the New agent dialog is closed",
    report: "Scrolled to the top.",
  },
  {
    phrases: ["scroll to the bottom", "go to the bottom", "scroll to the end"],
    action: "scroll_to_bottom",
    invoke: "scrollToBottom",
    screens: ["overview", "agent", "pull_request"],
    requires: "new_agent_dialog_closed",
    unavailableHint: "scrolling works on the agent dashboard, in an agent's pane and on a pull request open in the app, once the New agent dialog is closed",
    report: "Scrolled to the bottom.",
  },
  {
    // PRD #1401 — an agent's pull request, in the app's own browser.
    phrases: ["open the pr", "show the pull request", "open the pull request"],
    action: "open_pr",
    invoke: "openPullRequest",
    screens: ["overview", "agent"],
    unavailableHint: "a pull request opens from the agent dashboard or from its agent's own screen",
    report: "Opening the pull request.",
  },
  {
    // Issue #1402 — the open agent's close, without inventing an agent-ref resolver.
    phrases: ["stop", "stop it", "stop that", "stop this agent", "stop the agent", "close agent", "close this agent", "close the agent"],
    action: "stop_agent",
    invoke: "confirmStopAgent",
    screens: ["agent"],
    unavailableHint: "open the agent's pane to close it by voice in the preview",
    report: "Confirm closing the open agent — nothing has been stopped yet.",
  },
  {
    phrases: ["open it in the browser", "open in browser"],
    action: "open_pr_in_browser",
    invoke: "openPullRequestInBrowser",
    screens: ["pull_request"],
    unavailableHint: "this works while a pull request is open in the app",
    report: "Opened it in your browser.",
  },
];

/**
 * The preview's vocabulary, annotated for one screen (PRD #802 D7).
 *
 * Derived from {@link FIXTURE_VOICE_COMMANDS} rather than written out, exactly
 * as the live one is derived from `commands.toml`: the overlay lists what this
 * bridge can actually resolve, so a row added above appears in it with no edit
 * here.
 *
 * `description` is the one field the preview has to invent, because the fixture
 * rows carry phrases rather than a prompt. It names the phrases, which is
 * honest about what this stand-in is — a matcher over a fixed list — and is
 * what a preview reader most needs to know.
 */
export function fixtureVoiceCommands(screen: VoiceScreen, directoryListing = false, newAgentForm = false, newAgentDialog = false): VoiceCommandDto[] {
  return FIXTURE_VOICE_COMMANDS.map((command) => ({
    id: command.action,
    description: `Say ${command.phrases.map((phrase) => `“${phrase}”`).join(", ")}.`,
    callable: fixtureCallable(command, screen, directoryListing, newAgentForm, newAgentDialog),
    unavailable_hint: command.unavailableHint,
    params: [],
  }));
}

/**
 * `Heard: “<transcript>” — <situation>.`
 *
 * The transcript goes in verbatim, exactly as `voice::outcome`'s `heard` does:
 * seeing what was heard is what turns a mis-transcription into a correction the
 * user can make, so this is not the seam that bounds or scrubs it. The webview
 * scrubs its own display copy at the render seam.
 */
function fixtureHeard(transcript: string, situation: string): string {
  return `Heard: “${transcript}” — ${situation}.`;
}

/**
 * PRD #1261 — one canned TIE, so the browser tier can drive the numbered
 * chooser: "open the agent" on the dashboard, answered as
 * `open_agent` with the two agents of the `connected` deck it names in turn.
 *
 * **Fixture data, not the `agent_ref` resolver {@link FIXTURE_VOICE_COMMANDS}
 * refuses to invent**, for the same line that note draws: this is one canned
 * answer for one canned phrase, whose interest is what happens AFTER the tie —
 * the list, its answers, its expiry — which the real resolver's own tests in
 * `voice/outcome.rs` cannot reach. The sentence and the two reports are the
 * ones Rust renders for this tie. The agents are the `connected` state's own
 * `planner` and `builder`, so a chosen entry opens a pane that exists, and
 * each carries the `names` Rust's `spoken_names` gives that agent — its display
 * name and its role — so the fallback answers "planner" as Rust would.
 */
const FIXTURE_VOICE_TIE = {
  phrases: ["open the agent"] as readonly string[],
  screens: ["overview"] as readonly VoiceScreen[],
  candidates: [
    { name: "agent", kind: "agent_ref", spoken: "agent", value: "planner", label: "Plan / architecture", names: ["Plan / architecture", "planner"] },
    { name: "agent", kind: "agent_ref", spoken: "agent", value: "builder", label: "Desktop implementation", names: ["Desktop implementation", "builder"] },
  ] as readonly VoiceResolvedParamDto[],
} as const;

/**
 * Resolve one utterance the way the Rust pipeline would, against the screen the
 * webview has stated.
 *
 * `resolveMs` is `null` and the backend is `stub` because **no backend was
 * called** — there is none in a browser. Reporting a plausible number here
 * would be the preview inventing a measurement, which is the same fabrication
 * `resolve_ms: None` exists to refuse on the Rust side.
 */
export function resolveFixtureVoice(utterance: string, screen: VoiceScreen, dictating = false, directoryListing = false, newAgentForm = false, newAgentDialog = false, reading: VoiceReadingStateDto = { reading: false, speaking: false }): VoiceResultDto {
  const spoken = utterance.trim().toLowerCase();
  const stub = { resolveMs: null, backend: "stub" } as const;
  /* PRD #1497 — reading's switches, silencing the app, and D8's filter while
     it speaks, ahead of the dictation mode as `reading_intercept` is. */
  const readingAnswer = fixtureReadingIntercept(utterance, screen, dictating, reading);
  if (readingAnswer) return { ...stub, outcome: readingAnswer };
  /* PRD #1260 — while the dictation mode is on the real pipeline asks no model
     and matches only the reserved whole utterances, typing everything else
     whole. The same rule here, over this module's own rows, in
     `dictation_intercept`'s order: the biggest stop first. */
  if (dictating) {
    const reserved = fixtureReserved(utterance, ["voice_off", "dictation_off", "submit_prompt", "interrupt_agent", "clear_prompt", "scratch_that"]);
    /* PR #1451 round 3 — `trailing_send`: a separate final send sentence types
       what precedes it and asks the panel to send after it. */
    const prompt = reserved ? undefined : fixtureTrailingSend(utterance);
    const text = prompt ?? utterance.trim();
    return {
      ...stub,
      outcome: reserved
        ? { kind: "dispatch", transcript: utterance, action: reserved.action, invoke: reserved.invoke, params: [], sentence: reserved.report }
        : {
          kind: "dispatch",
          transcript: utterance,
          action: "dictate_to_agent",
          invoke: "dictateToAgent",
          params: [{ name: "prefix", kind: "spoken_prefix", spoken: "", value: text, label: text }],
          sentence: prompt === undefined ? `Typed: “${text}”.` : `Typed: “${text}”. Sent.`,
          ...(prompt === undefined ? {} : { thenSubmit: true }),
        },
    };
  }
  /* Outside the mode `local_intercept` answers the switches and a submit by
     the same whole-utterance rule, ahead of the `type` opener — "type on"
     opens with `type` and would otherwise type the word "on". */
  const reserved = fixtureReserved(utterance, ["dictation_on", "dictation_off", "submit_prompt"]);
  /* PRD #1541 — a typing-mode prompt command said with the mode OFF: on the
     agent screen it runs nothing and says to say "typing on" first. On the
     other screens Rust's model answers it, which the preview stands in for
      with the row's own hint. A bare "stop" asks to close the agent below. */
  const typingOnly = reserved || fixtureSaidWhole(utterance, FIXTURE_TYPING_STOP_PHRASES)
    ? undefined
    : FIXTURE_VOICE_COMMANDS.find((candidate) => candidate.typingOnly && fixtureSaidWhole(utterance, candidate.phrases));
  if (typingOnly) {
    const hint = screen === "agent" ? FIXTURE_TYPING_MODE_FIRST : typingOnly.unavailableHint;
    const sentence = screen === "agent" ? `${hint[0].toUpperCase()}${hint.slice(1)}.` : `Not here — ${hint}.`;
    return { ...stub, outcome: { kind: "unavailable", transcript: utterance, action: typingOnly.action, hint, sentence } };
  }
  const agentClose = screen === "agent" ? fixtureReserved(utterance, ["stop_agent"]) : undefined;
  if (agentClose) return { ...stub, outcome: { kind: "dispatch", transcript: utterance, action: agentClose.action, invoke: agentClose.invoke, params: [], sentence: agentClose.report } };
  if (!reserved && FIXTURE_VOICE_TIE.phrases.includes(spoken)) {
    const hint = "opening an agent works from the agent dashboard";
    if (!FIXTURE_VOICE_TIE.screens.includes(screen)) {
      return { ...stub, outcome: { kind: "unavailable", transcript: utterance, action: "open_agent", hint, sentence: `Not here — ${hint}.` } };
    }
    const candidates = [...FIXTURE_VOICE_TIE.candidates];
    const matches = candidates.map((candidate) => candidate.label);
    return {
      ...stub,
      outcome: {
        kind: "param_ambiguous",
        transcript: utterance,
        action: "open_agent",
        invoke: "openAgent",
        param: "agent",
        spoken: "agent",
        matches,
        candidates,
        params: [],
        reports: matches.map((label) => `Opening ${label}.`),
        sentence: fixtureHeard(utterance, `“agent” matches more than one agent: ${matches.join(", ")}`),
      },
    };
  }
  const command = reserved
    ?? FIXTURE_VOICE_COMMANDS.find((candidate) => !candidate.typingOnly && candidate.phrases.includes(spoken))
    ?? FIXTURE_VOICE_COMMANDS.find((candidate) => (candidate.openers ?? []).some((opener) => fixtureOpening(utterance, opener) !== undefined));
  if (!command) {
    return { ...stub, outcome: { kind: "no_match", transcript: utterance, sentence: fixtureHeard(utterance, "no matching action") } };
  }
  if (!fixtureCallable(command, screen, directoryListing, newAgentForm, newAgentDialog)) {
    return {
      ...stub,
      outcome: { kind: "unavailable", transcript: utterance, action: command.action, hint: command.unavailableHint, sentence: `Not here — ${command.unavailableHint}.` },
    };
  }
  /* PRD #1401 — the dashboard has no pane whose pull request a bare "open the
     PR" means, and the preview resolves no agent names, so it asks, as Rust
     does when several agents are on the dashboard. */
  if (command.action === "open_pr" && screen === "overview") {
    return { ...stub, outcome: { kind: "param_missing", transcript: utterance, action: command.action, param: "agent", sentence: fixtureHeard(utterance, "say which agent's pull request to open") } };
  }
  if (command.action === "filter_directories") {
    const opener = command.openers!.find((candidate) => fixtureOpening(utterance, candidate) !== undefined);
    // Not `fixtureOpening`'s text: that drops a leading `-`, and "filter -tmp"
    // means `-tmp`. Only separators that cannot open a name are dropped here.
    const rest = opener === undefined ? undefined : utterance.trim().slice(opener.length).replace(/^[\s:,]+/u, "");
    const text = rest === undefined ? undefined : fixtureFilterText(utterance, rest);
    if (text === undefined) {
      return { ...stub, outcome: { kind: "no_match", transcript: utterance, sentence: fixtureHeard(utterance, "no matching action") } };
    }
    return {
      ...stub,
      outcome: {
        kind: "dispatch",
        transcript: utterance,
        action: command.action,
        invoke: command.invoke,
        params: [{ name: "text", kind: "filter_text", spoken: text, value: text, label: text }],
        sentence: command.report.replace("{text}", text),
      },
    };
  }
  if (command.action === "set_new_agent_command") {
    const opener = command.openers!.find((candidate) => fixtureOpening(utterance, candidate) !== undefined)!;
    const said = utterance.trim().slice(opener.length).trim();
    const value = fixtureGroundedCommandText(utterance, said);
    if (value === undefined) {
      return { ...stub, outcome: { kind: "param_missing", transcript: utterance, action: command.action, param: "command", sentence: fixtureHeard(utterance, "I could not tell what command you said, so the command was not changed") } };
    }
    return {
      ...stub,
      outcome: {
        kind: "dispatch",
        transcript: utterance,
        action: command.action,
        invoke: command.invoke,
        params: [{ name: "command", kind: "command_text", spoken: said, value, label: value }],
        sentence: command.report.replace("{command}", value),
      },
    };
  }
  /* The typed text is a slice of the UTTERANCE, never of anything this module
     made up — which is the property the real pipeline holds and the preview
     would be misleading about if it canned a string here. */
  const opener = (command.openers ?? []).find((candidate) => fixtureOpening(utterance, candidate) !== undefined);
  const text = opener === undefined ? undefined : fixtureOpening(utterance, opener);
  const params: VoiceResolvedParamDto[] = text === undefined
    ? [...command.params ?? []]
    : [{ name: "prefix", kind: "spoken_prefix", spoken: opener!, value: text, label: text }];
  return {
    ...stub,
    outcome: {
      kind: "dispatch",
      transcript: utterance,
      action: command.action,
      invoke: command.invoke,
      params,
      sentence: text === undefined ? command.report : `Typed: “${text}”.`,
    },
  };
}

/** Whether `command` can run on `screen`, given whether a directory listing and a live New agent form are declared. */
function fixtureCallable(command: (typeof FIXTURE_VOICE_COMMANDS)[number], screen: VoiceScreen, directoryListing: boolean, newAgentForm: boolean, newAgentDialog = false): boolean {
  if (!command.screens.includes(screen)) return false;
  if (command.requires === "new_agent_dialog_closed") return !newAgentDialog;
  if (command.requires === "directory_listing") return directoryListing;
  if (command.requires === "new_agent_form") return newAgentForm;
  return true;
}

/** The quote pairs `voice::command_text` drops from around a command. */
const FIXTURE_COMMAND_QUOTES: ReadonlyArray<readonly [string, string]> = [["\"", "\""], ["'", "'"], ["`", "`"], ["“", "”"], ["‘", "’"]];

/**
 * `voice::command_text::grounded_command_text`'s presentation rule: the
 * command `value` without surrounding whitespace, a sentence's trailing full
 * stop (a single `.` after a letter, digit or closing quote — `cd ..` keeps
 * its dots) or one pair of surrounding quotes, and otherwise exactly as said.
 * It must occur in `transcript` as whole spoken tokens, and hold no control,
 * format character or line separator.
 */
export function fixtureGroundedCommandText(transcript: string, value: string): string | undefined {
  const withoutFullStop = (text: string) => (/[\p{L}\p{N}”’"'`]\.$/u.test(text) ? text.slice(0, -1).trimEnd() : text);
  let text = withoutFullStop(value.trim());
  const pair = FIXTURE_COMMAND_QUOTES.find(([open, close]) => text.length >= 2 && text.startsWith(open) && text.endsWith(close) && !text.slice(1, -1).includes(open) && !text.slice(1, -1).includes(close));
  if (pair) text = withoutFullStop(text.slice(1, -1).trim());
  if (text === "" || FIXTURE_COMMAND_INVISIBLE.test(text)) return undefined;
  const opens = (c: string | undefined) => FIXTURE_COMMAND_QUOTES.some(([open]) => open === c);
  const closes = (c: string | undefined) => FIXTURE_COMMAND_QUOTES.some(([, close]) => close === c);
  const edge = (c: string | undefined) => c === undefined || /\s/u.test(c);
  // Whole spoken tokens, as `starts_a_token` / `ends_a_token`: whitespace or an
  // end of the transcript, past one opening quote before and a full stop and
  // one closing quote after.
  const whole = (at: number) => {
    let before = at - 1;
    if (opens(transcript[before])) before -= 1;
    if (!edge(transcript[before])) return false;
    let after = at + text.length;
    let last: string | undefined = text[text.length - 1];
    let stopped = false;
    let quoted = false;
    for (;;) {
      const next = transcript[after];
      if (next === "." && !stopped && last !== undefined && (/[\p{L}\p{N}]/u.test(last) || closes(last))) stopped = true;
      else if (!quoted && closes(next)) quoted = true;
      else break;
      last = next;
      after += 1;
    }
    return edge(transcript[after]);
  };
  for (let at = transcript.indexOf(text); at >= 0; at = transcript.indexOf(text, at + 1)) {
    if (whole(at)) return text;
  }
  return undefined;
}

/** What `voice::command_text::has_invisible` refuses: controls (C0 and C1), format characters, and line or paragraph separators. */
const FIXTURE_COMMAND_INVISIBLE = /[\p{Cc}\p{Cf}\u2028\u2029]/u;

/**
 * The Filter box's text out of what followed the opener: a letter named after
 * "letter" ("show only those starting with letter D" is "d"), or else the rest
 * less a leading "by" ("filter by api" is "api"). Kept only if
 * {@link fixtureGroundedFilterText} keeps it, which is the half of the live
 * path this reproduces exactly.
 */
function fixtureFilterText(utterance: string, rest: string): string | undefined {
  const letter = /\bletter\s+(\p{L})(?![\p{L}\p{N}])/iu.exec(rest);
  const value = letter ? letter[1] : rest.replace(/^by\s+/iu, "");
  return fixtureGroundedFilterText(utterance, value);
}

/**
 * `voice::filter::grounded_filter_text`: the value, trimmed of what is not a
 * letter or digit (but keeping joiners at the front) and lowercased, made only
 * of letters, digits, spaces and the joiners `-` `_` `.`, and said — its words adjacent in the transcript, or one
 * letter named straight after "letter". Spelled letter names ("letter dee")
 * are Rust's alone; the preview has no model that would produce one.
 */
function fixtureGroundedFilterText(transcript: string, value: string): string | undefined {
  const text = value.replace(/^[^\p{L}\p{N}._-]+|[^\p{L}\p{N}]+$/gu, "").toLowerCase();
  const core = text.replace(/^[._-]+/u, "");
  const lead = text.slice(0, text.length - core.length);
  if (core === "" || !/^[\p{L}\p{N} ._-]+$/u.test(core)) return undefined;
  const wanted = fixtureSpokenWords(core);
  const said = [...transcript.matchAll(/[\p{L}\p{N}]+/gu)].map((match) => ({ at: match.index, word: match[0].toLowerCase() }));
  const windows = said.filter((_, at) => wanted.every((word, offset) => said[at + offset]?.word === word));
  if (windows.length === 0) return undefined;
  // A leading joiner stays only where the transcript opens that word's token
  // with it, as `voice::filter::lead_before` reads it.
  const leadBefore = (at: number) => {
    const run = /[._-]*$/u.exec(transcript.slice(0, at))![0];
    return /[\p{L}\p{N}]$/u.test(transcript.slice(0, at - run.length)) ? "" : run;
  };
  const kept = windows.some(({ at }) => leadBefore(at) === lead) ? lead : "";
  return kept + core.split(/\s+/u).join(" ");
}

/**
 * `voice::outcome::WHOLE_UTTERANCE_POLITENESS` — words that may open or close a
 * reserved phrase without making it a different request ("okay, send it
 * please"). Only these, and only at the edges; `fixture.test.ts` says every
 * one of them on both edges of every reserved phrase.
 */
const FIXTURE_WHOLE_UTTERANCE_POLITENESS: readonly string[] = [
  "okay", "ok", "alright", "yes", "yeah", "please", "just", "now", "thanks",
];

/** `voice::table::spoken_words`: lowercased runs of letters and digits, so a transcriber's case and punctuation decide nothing. */
function fixtureSpokenWords(text: string): string[] {
  return text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((word) => word !== "");
}

/**
 * `voice::outcome::said_whole`: the utterance's words less any edge politeness
 * word ARE one of `phrases`. Never a prefix or a suffix test, so "please send
 * it to the tester later" is not a send.
 */
function fixtureSaidWhole(utterance: string, phrases: readonly string[]): boolean {
  const words = fixtureSpokenWords(utterance);
  const polite = (word: string) => FIXTURE_WHOLE_UTTERANCE_POLITENESS.includes(word);
  const start = words.findIndex((word) => !polite(word));
  if (start < 0) return false;
  const end = words.length - [...words].reverse().findIndex((word) => !polite(word));
  const said = words.slice(start, end).join(" ");
  return phrases.some((phrase) => fixtureSpokenWords(phrase).join(" ") === said);
}

/**
 * `voice::dictation::TRAILING_SEND_PHRASES` — the send phrases that also count
 * as a separate final sentence of a longer utterance in typing mode. The wider
 * `submit_prompt` list ("end", "enter", "finished", "go ahead") sends only as
 * the whole utterance.
 */
const FIXTURE_TRAILING_SEND_PHRASES: readonly string[] = ["send", "send it", "submit", "press enter"];

/**
 * `voice::dictation::TYPING_STOP_PHRASES` — interrupt's bare "stop" forms,
 * which interrupt only in typing mode and are not answered locally outside it.
 */
const FIXTURE_TYPING_STOP_PHRASES: readonly string[] = ["stop", "stop it", "stop that"];

/** `voice::outcome::TYPING_MODE_FIRST_HINT`, which `fixture.test.ts` compares. */
const FIXTURE_TYPING_MODE_FIRST = "say “typing on” first — interrupting, clearing and scratching work in typing mode";

/**
 * `voice::outcome::trailing_send`: the words before a separate final sentence
 * that, less an edge politeness word, IS one of
 * {@link FIXTURE_TRAILING_SEND_PHRASES}. The final sentence follows the last
 * `.`, `?` or `!` that is followed by whitespace, once the utterance's own
 * closing punctuation is set aside; what precedes it must carry a word.
 */
function fixtureTrailingSend(utterance: string): string | undefined {
  const body = utterance.replace(/[\s.?!]+$/u, "");
  let cut = -1;
  for (let at = 0; at + 1 < body.length; at += 1) {
    if (".?!".includes(body[at]) && /\s/u.test(body[at + 1])) cut = at + 1;
  }
  if (cut < 0) return undefined;
  const prompt = body.slice(0, cut).trim();
  if (!fixtureSaidWhole(body.slice(cut), FIXTURE_TRAILING_SEND_PHRASES)) return undefined;
  return /[\p{L}\p{N}]/u.test(prompt) ? prompt : undefined;
}

/** The first of `actions`, in order, whose row's phrases the whole utterance is. */
/** `outcome::DROPPED_WHILE_SPEAKING`. */
const FIXTURE_DROPPED_WHILE_SPEAKING = "only “stop” or “quiet” works while the app is speaking";

/**
 * PRD #1497 — the preview's copy of `outcome::reading_intercept`: "quiet"
 * while reading is on or the app was speaking, the bare "stop" forms while the
 * app was speaking or while reading is on outside typing mode; while the app
 * was speaking, everything else is dropped (D8); then the reading switches, in
 * every mode. With reading off and nothing spoken, "quiet" is left to the
 * rest of the resolver, as in Rust.
 */
function fixtureReadingIntercept(utterance: string, screen: VoiceScreen, typing: boolean, reading: VoiceReadingStateDto): VoiceResultDto["outcome"] | undefined {
  const dispatch = (action: string): VoiceResultDto["outcome"] | undefined => {
    const row = FIXTURE_VOICE_COMMANDS.find((candidate) => candidate.action === action);
    if (!row) return undefined;
    if (!row.screens.includes(screen)) {
      return { kind: "unavailable", transcript: utterance, action, hint: row.unavailableHint, sentence: `Not here — ${row.unavailableHint}.` };
    }
    return { kind: "dispatch", transcript: utterance, action, invoke: row.invoke, params: [], sentence: row.report };
  };
  const quietLive = reading.speaking || reading.reading;
  const stopsQuiet = reading.speaking || (reading.reading && !typing);
  if ((quietLive && fixtureReserved(utterance, ["hush_reading"])) || (stopsQuiet && fixtureSaidWhole(utterance, FIXTURE_TYPING_STOP_PHRASES))) return dispatch("hush_reading");
  if (reading.speaking) {
    return { kind: "dropped", transcript: utterance, sentence: `Heard: “${utterance.trim()}” — ${FIXTURE_DROPPED_WHILE_SPEAKING}.` };
  }
  const reserved = fixtureReserved(utterance, ["reading_on", "reading_off"]);
  return reserved ? dispatch(reserved.action) : undefined;
}

function fixtureReserved(utterance: string, actions: readonly string[]): (typeof FIXTURE_VOICE_COMMANDS)[number] | undefined {
  for (const action of actions) {
    const row = FIXTURE_VOICE_COMMANDS.find((candidate) => candidate.action === action);
    if (row && fixtureSaidWhole(utterance, row.phrases)) return row;
  }
  return undefined;
}

/**
 * Everything after `opener`, or `undefined` if the utterance does not open with
 * it — the preview's copy of `voice::dictation::strip_opening`, matched on
 * whole words so *"typescript is confusing"* does not open with *"type"*.
 *
 * A remainder of nothing is `undefined` too: *"type"* alone is not a dictation,
 * exactly as it is not one in Rust, where it falls through to the model.
 */
function fixtureOpening(utterance: string, opener: string): string | undefined {
  const words = utterance.trim();
  const lowered = words.toLowerCase();
  const marked = opener.toLowerCase();
  if (!lowered.startsWith(marked)) return undefined;
  const rest = words.slice(marked.length);
  if (rest !== "" && /[\p{L}\p{N}]/u.test(rest[0])) return undefined;
  const text = rest.replace(/^[\s:,-]+/u, "");
  return text === "" ? undefined : text;
}

/**
 * The bound a live capture is held to, echoed so the preview reports the same
 * shape rather than a made-up one. Keep identical to `voice::MAX_UTTERANCE`.
 */
const FIXTURE_VOICE_MAX_MS = 30_000;

/**
 * The microphone the browser preview does not have (PRD #802 M7).
 *
 * With no overrides this reports a runtime that offers no microphone path at
 * all, which is what the browser preview genuinely is: no Rust side, no
 * container, and a CSP that leaves the webview unable to reach a network
 * origin. That lets the browser tier drive the *unavailable* path with no
 * microphone, no credential and no Tauri runtime anywhere near it — and the
 * surface says how to turn voice on rather than looking broken.
 *
 * It is no longer what a live app reports on its defaults. PRD #802's provider
 * work gave Speech a keyless container on loopback and deleted `off`, so the
 * Tauri side now always reports `available: true` and the *not set up* case is
 * reported where it bites, as a `not_configured` transcription outcome naming
 * the container to start.
 *
 * The overrides are what lets the same tier drive the OTHER path — see
 * {@link fixtureVoiceHeard}.
 */
export function fixtureVoiceStatus(overrides: Partial<VoiceStatusDto> = {}): VoiceStatusDto {
  return {
    state: "idle",
    capturedMs: 0,
    maxMs: FIXTURE_VOICE_MAX_MS,
    capped: false,
    // The preview has no microphone to hear speech with, so it reports none.
    // An override is how a test drives the other answer — which is what PRD
    // #802's dictation countdown is cancelled by.
    speech: false,
    available: false,
    // The backend that WOULD answer, which for the preview is the app's own
    // default — nothing does, and `available: false` is what says so. `off`
    // stood here until the union was corrected, naming a variant PRD #802's
    // provider work deleted and the wire has never carried.
    backend: "local",
    ...overrides,
  };
}

/**
 * What the preview says when something asks it to listen (PRD #802 M7's
 * `TranscriptionOutcome::NotConfigured`).
 *
 * `not_configured` rather than `failed`, and the distinction is the point: the
 * preview has no microphone because it is a browser, which is not a fault to
 * report. `transcribeMs` is `null` for the reason `resolveFixtureVoice`'s is.
 */
export function fixtureVoiceTranscription(): VoiceTranscriptionDto {
  return {
    outcome: {
      kind: "not_configured",
      detail: "the browser preview has no microphone",
      sentence: "Nothing to listen with — the browser preview has no microphone.",
    },
    transcribeMs: null,
    backend: "off",
    audioMs: 0,
  };
}

/**
 * The DEFAULT line the preview's simulated microphone says.
 *
 * A phrase from {@link FIXTURE_VOICE_COMMANDS} rather than a fresh literal, so
 * a row renamed there changes what the preview hears instead of leaving a
 * canned utterance that quietly stops resolving.
 *
 * It is not the only one it can say: `?voice=` on the preview URL supplies a
 * whole script of utterances instead (see {@link fixtureVoiceScript}).
 */
export const FIXTURE_VOICE_UTTERANCE = FIXTURE_VOICE_COMMANDS[0].phrases[0];

/**
 * What the preview's microphone will say, in order, read off the URL.
 *
 * Repeated `?voice=` parameters rather than one delimited value: an utterance
 * is a sentence and every delimiter worth choosing occurs inside one. The
 * browser tier drives a whole session this way — *"type run the login tests"*,
 * then *"send it"* — which is what lets a Playwright test ask about the
 * utterance AFTER the first one, and a stand-in that spoke once could not be
 * asked that at all.
 *
 * With no parameter it is the single canned utterance the preview has always
 * had, so every existing page and test sees exactly what it saw before.
 *
 * Blank phrases are dropped, and a `?voice=` that held only blank ones is an
 * EMPTY script: a microphone that hears nothing at all. It used to fall back to
 * the canned utterance instead, so the browser spec that asks for silence to
 * read the empty-state hint got a real utterance on the first status poll. The
 * hint was then replaced, and the spec passed only when it read the hint
 * before that poll landed.
 */
export function fixtureVoiceScript(search: string): string[] {
  const params = new URLSearchParams(search);
  if (!params.has("voice")) {
    /* PR #1451 round 3, change 4 — the crowded paging state is about what voice
       SHOWS (pages, numbers, markers), so its microphone says nothing unless a
       spec scripts it: the default line would navigate away from the screen
       under test the moment voice turns on. */
    return params.get("state") === "voice-pages" ? [] : [FIXTURE_VOICE_UTTERANCE];
  }
  return params.getAll("voice").filter((phrase) => phrase.trim() !== "");
}

/**
 * One simulated utterance, so the browser tier can drive the WHOLE voice loop
 * (PRD #802 M6).
 *
 * The preview still has no microphone. What it has is a deterministic stand-in
 * for one: with a transcription backend chosen in its settings, a start is
 * accepted, the next status poll reports the utterance over, and this is what a
 * stop returns. That is the segment → transcribe → resolve → execute → listen
 * again cycle end to end, driven with no credential and no device — which is
 * what the withdrawn typed path used to be the only way to reach.
 *
 * `transcribeMs` is `null` and the backend is `stub` for `resolveFixtureVoice`'s
 * reason: nothing was transcribed, so there is no measurement to report.
 */
export function fixtureVoiceHeard(transcript: string = FIXTURE_VOICE_UTTERANCE): VoiceTranscriptionDto {
  return {
    outcome: {
      kind: "heard",
      transcript,
      // Rendered as Rust's `heard_sentence` renders it: no colon, and no
      // second full stop after a transcript that already ends a sentence.
      sentence: `Heard “${transcript}”${/[.?!…]$/.test(transcript) ? "" : "."}`,
    },
    transcribeMs: null,
    backend: "stub",
    audioMs: 1_200,
  };
}

/**
 * Issue #1635 — the versions the `?selfupgrade=1` preview plays: the copies on
 * this machine, and the newer release they are behind.
 */
const FIXTURE_SELF_CURRENT_VERSION = "0.46.0";
const FIXTURE_SELF_LATEST_VERSION = "0.47.0";

const line = (text: string) => ({ text, command: null });

function fixtureSelfPlan(copy: SelfCopy, label: string, action: SelfUpgradePlan["action"], how: string[]): SelfUpgradePlan {
  const headline = `${label}: update available: v${FIXTURE_SELF_LATEST_VERSION} (current: v${FIXTURE_SELF_CURRENT_VERSION})`;
  return {
    copy,
    label,
    headline,
    current: FIXTURE_SELF_CURRENT_VERSION,
    latest: FIXTURE_SELF_LATEST_VERSION,
    action,
    actionable: true,
    confirmQuestion: `Upgrade ${label} to v${FIXTURE_SELF_LATEST_VERSION}?`,
    provenance: { checked: true, reason: null },
    lines: [headline, ...how].map(line),
  };
}

/** Issue #2465 — where the `selfupgrade=collector` preview's collector sits. */
const FIXTURE_COLLECTOR_PATH = "/home/dev/.local/bin/dot-agent-deck-collector";

/**
 * Issue #2465 — the CLI's plan when the downloaded CLI is current and the
 * release resource collector beside it is behind, in the crate's words
 * (`PlanAction::UpgradeCollector`).
 */
function fixtureCollectorPlan(): SelfUpgradePlan {
  const latest = FIXTURE_SELF_LATEST_VERSION;
  const current = FIXTURE_SELF_CURRENT_VERSION;
  const headline = `Resource collector (dot-agent-deck-collector): update available: v${latest} (current: v${current})`;
  return {
    copy: "cli",
    label: "dot-agent-deck CLI",
    headline,
    current,
    latest,
    action: "upgrade-collector",
    actionable: true,
    confirmQuestion: `Upgrade the resource collector (dot-agent-deck-collector) to v${latest}?`,
    provenance: { checked: true, reason: null },
    lines: [
      headline,
      `dot-agent-deck CLI at /home/dev/.local/bin/dot-agent-deck is up to date (v${latest}), but the resource collector beside it, ${FIXTURE_COLLECTOR_PATH}, runs v${current}. Upgrading it leaves the CLI as it is.`,
      `Upgrading downloads \`dot-agent-deck-collector-linux-amd64\` from release v${latest}, checks it, replaces ${FIXTURE_COLLECTOR_PATH}, and restarts the dot-agent-deck-collector.service user service when it runs that file.`,
      "Its checksum is checked against the release's checksum file, and that file's build provenance with `gh attestation verify`.",
    ].map(line),
  };
}

/**
 * Issue #1635 — the fixture's stand-in for `desktop_self_upgrade_check`: a Mac
 * whose app was installed from the `.dmg` into `/Applications` (the swap-app
 * plan) and whose `dot-agent-deck` CLI came from Homebrew, both one release
 * behind (`selfupgrade=1`), or, with `selfupgrade=cli`, only the CLI behind
 * an app that is current (issue #1753), or, with `selfupgrade=collector`, a
 * Linux machine whose downloaded CLI in `~/.local/bin` is current but whose
 * release resource collector beside it is one release behind (issue #2465).
 * Every sentence is the crate's `UpgradePlan` wording for that machine
 * (`src/self_upgrade/plan.rs`), so the `self-upgrade` docs screenshot reads as
 * the app does; the vitest suite does not pin them, the Rust tests do.
 *
 * Selected by `?fixture=1&…&selfupgrade=1`, and only in fixture mode: `App`
 * asks for it behind `import.meta.env.TAURI_ENV_PLATFORM`, which the Tauri CLI
 * sets for every build it runs, so the Tauri build folds the call away and
 * keeps the real bridge. Nothing is installed: Upgrade resolves with the
 * outcome the crate reports, and Relaunch does nothing.
 */
export function fixtureSelfUpgradeApi(search: string = window.location.search): SelfUpgradeApi | undefined {
  const mode = new URLSearchParams(search).get("selfupgrade");
  if (mode !== "1" && mode !== "cli" && mode !== "collector") return undefined;
  const latest = FIXTURE_SELF_LATEST_VERSION;
  const appHeadline = `DOT Deck (desktop app) is up to date (v${latest}).`;
  const app: SelfUpgradePlan = mode === "cli" || mode === "collector"
    ? { copy: "app", label: "DOT Deck (desktop app)", headline: appHeadline, current: latest, latest, action: "up-to-date", actionable: false, confirmQuestion: null, provenance: { checked: true, reason: null }, lines: [line(appHeadline)] }
    : fixtureSelfPlan("app", "DOT Deck (desktop app)", "swap-app", [
      `DOT Deck at /Applications/Agent Deck.app. Upgrading downloads \`dot-agent-deck-desktop-macos-arm64.dmg\` from release v${latest}, checks its checksum, signature and notarization, and replaces the app. DOT Deck then restarts to run v${latest}.`,
      "Its checksum is checked against the release's checksum file, and that file's build provenance with `gh attestation verify`.",
    ]);
  const cli = mode === "collector" ? fixtureCollectorPlan() : fixtureSelfPlan("cli", "dot-agent-deck CLI", "brew-upgrade", [
    "Installed with Homebrew (/opt/homebrew/Cellar/dot-agent-deck/0.46.0/bin/dot-agent-deck). Upgrading runs `brew update`, which refreshes Homebrew's copy of the tap, then `brew upgrade dot-agent-deck`, which installs the formula's latest release.",
  ]);
  /* The app-wide notice is about the app alone (issue #1753). */
  const appBehind = mode === "1";
  const check: SelfUpgradeCheck = { checkId: 1, latest, updateAvailable: appBehind, notice: appBehind ? app.headline : null, installed: null, app, cli, recheckAfterSecs: 6 * 60 * 60 };
  const results: Record<SelfCopy, SelfUpgradeResult> = {
    app: {
      copy: "app",
      ok: true,
      installed: true,
      relaunch: true,
      lines: [`Replaced /Applications/Agent Deck.app with v${latest}. Quit and reopen DOT Deck to run it.`, "Build provenance verified with `gh attestation verify`."].map(line),
    },
    cli: mode === "collector"
      ? { copy: "cli", ok: true, installed: false, relaunch: false, lines: [`Upgraded the resource collector at ${FIXTURE_COLLECTOR_PATH} from v${FIXTURE_SELF_CURRENT_VERSION} to v${latest}.`, "Build provenance verified with `gh attestation verify`.", "Restarted the dot-agent-deck-collector.service user service, so it now runs v0.47.0."].map(line) }
      : { copy: "cli", ok: true, installed: true, relaunch: false, lines: [line(`\`brew upgrade dot-agent-deck\` finished; it now reports v${latest}.`)] },
  };
  /* Once the CLI is upgraded, the next check finds it current, as the bridge's would. */
  const cliHeadline = `dot-agent-deck CLI is up to date (v${latest}).`;
  let cliUpgraded = false;
  return {
    check: async () => (cliUpgraded
      ? { ...check, checkId: check.checkId + 1, cli: { ...cli, headline: cliHeadline, current: latest, action: "up-to-date", actionable: false, confirmQuestion: null, lines: [line(cliHeadline)] } }
      : check),
    run: (copy) => new Promise((resolve) => window.setTimeout(() => {
      if (copy === "cli") cliUpgraded = true;
      resolve(results[copy]);
    }, FIXTURE_UPGRADE_STEP_MS)),
    relaunch: async () => undefined,
  };
}

/**
 * PRD #2374 decision 2026-11-24 — the preview's card actions editor for the
 * `cards=tree` scene: a catalog holding the deck's two defaults (Go ahead and
 * Merge it, as the deck ships them) that applies each edit as a daemon would —
 * an add, an update (an override for a default), a removal of the user's own,
 * hiding and restoring a default — refusing what the daemon refuses with its
 * words. It lives for the page's session; nothing is written anywhere.
 */
export function createFixtureCardCatalog(userConfig = "~/.config/dot-agent-deck/config.toml") {
  type Action = EditableCardAction;
  const deck = (name: string, label: string, prompt: string, icon: string, description: string): Action => ({
    name, label, description, prompt, icon, placement: "card", confirm: false, always: false, source: "default", default: true, overridden: false, hidden: false,
  });
  const defaults: Action[] = [
    deck("go-ahead", "Go ahead", "Go ahead.", "play", "Offer when you are waiting for the user's approval to continue."),
    deck("merge", "Merge it", "Merge it, following this project's own merge procedure, then update your card.", "git-merge", "Offer when your work is ready to merge."),
  ];
  const overrides = new Map<string, Action>();
  const hidden = new Set<string>();
  const own: Action[] = [];
  const isDefault = (name: string) => defaults.some((action) => action.name === name);
  const read = (): EditableCardCatalog => ({
    actions: [
      ...defaults.map((action) => {
        if (hidden.has(action.name)) return { ...action, hidden: true };
        const override = overrides.get(action.name);
        return override ? { ...override, default: true, overridden: true, hidden: false } : { ...action };
      }),
      ...own.map((action) => ({ ...action })),
    ],
    errors: [],
    user_config: userConfig,
  });
  const entry = (input: CardActionInput): Action => {
    const where = `catalog.actions ${JSON.stringify(input.name)}`;
    if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(input.name)) throw new Error(`${where}: bad name; use 1 to 40 lowercase letters, digits and '-', starting with a letter or digit`);
    if (["open", "reply", "close", "close-keep-worktree"].includes(input.name) || input.name.startsWith("question")) throw new Error(`${where}: ${JSON.stringify(input.name)} is a reserved name`);
    if (!input.description.trim()) throw new Error(`${where}: "description" is empty`);
    if (!input.prompt.trim()) throw new Error(`${where}: "prompt" is empty`);
    if (input.icon !== undefined && !/^[a-z0-9-]{1,32}$/.test(input.icon)) throw new Error(`${where}: bad icon ${JSON.stringify(input.icon)}; use 1 to 32 lowercase letters, digits and '-'`);
    return {
      name: input.name, label: input.label?.trim() ? input.label : input.name.replace(/-/g, " ").replace(/^./, (first) => first.toUpperCase()),
      description: input.description, prompt: input.prompt, icon: input.icon ?? null, placement: input.placement ?? "card",
      confirm: input.confirm, always: input.always, source: "user", default: false, overridden: false, hidden: false,
    };
  };
  const edit = (change: CardCatalogEdit): EditableCardCatalog => {
    const at = (name: string) => own.findIndex((action) => action.name === name);
    switch (change.kind) {
      case "add": {
        const added = entry(change.action);
        if (isDefault(added.name)) throw new Error(`${JSON.stringify(added.name)} is a deck default; edit it instead of adding it`);
        if (at(added.name) >= 0) throw new Error(`an action named ${JSON.stringify(added.name)} already exists; edit it instead`);
        own.push(added);
        break;
      }
      case "update": {
        const updated = entry(change.action);
        if (isDefault(updated.name)) { hidden.delete(updated.name); overrides.set(updated.name, updated); break; }
        const index = at(updated.name);
        if (index < 0) throw new Error(`no action named ${JSON.stringify(updated.name)} in your catalog to edit`);
        own[index] = updated;
        break;
      }
      case "remove": {
        if (isDefault(change.name)) throw new Error(`${JSON.stringify(change.name)} is a deck default; hide it instead of removing it`);
        const index = at(change.name);
        if (index < 0) throw new Error(`no action named ${JSON.stringify(change.name)} in your catalog to remove`);
        own.splice(index, 1);
        break;
      }
      case "hide":
      case "restore": {
        if (!isDefault(change.name)) throw new Error(`${JSON.stringify(change.name)} is not a deck default; only a deck default can be ${change.kind === "hide" ? "hidden" : "restored"}`);
        overrides.delete(change.name);
        if (change.kind === "hide") hidden.add(change.name); else hidden.delete(change.name);
        break;
      }
    }
    return read();
  };
  return { read, edit };
}
