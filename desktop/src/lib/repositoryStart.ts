import type { Invoke } from "./substrate";
import type { AgentRepository, DeckFleet, TrustRequest } from "../types";
import { DISPLAY_LIMITS, deckName, displayText } from "./displayText";

/**
 * PRD #2662 M9f — starting from a git repository on a deck in a cluster: the
 * deck reads it, a person reviews what would run, and **Start** approves that.
 *
 * The words are the TUI's (`src/substrate/repository_review.rs`, CLAUDE.md
 * rule 22), and a Rust test in `desktop/src-tauri/src/repository_start.rs`
 * reads this file to keep them so. Every text of the repository's arrives
 * escaped, and the review renders it as plain text.
 */

/** While the deck reads the repository. */
export const READING_NOTE = "The deck reads it in a sandbox of its own, which can take a few minutes the first time.";
/** While a start that waits is opened. */
export const OPENING = "Asking the deck what would start…";
/** Why a review is shown again when it was answered. */
export const LOOK_AGAIN = "It is not what was approved any more: look at it again. Nothing was started.";
/** What pressing Start approves. */
export const APPROVES = "Start approves this on this deck, for later starts too. The deck asks again when something that decides what its agents may do changes.";
export const APPROVED = "Already approved on this deck: Start starts it.";
/** What Approve does for a start an agent asked for. */
export const APPROVE_ONLY = "An agent asked to start this. Approve approves it on this deck, for later starts too, and tells the agent, which starts it when it tries again.";
/** What Start also does when it starts again a team that did not start. */
export const REPLACES_TEAM = "The team that did not start is closed, with its sandboxes.";
/** The same for one agent. */
export const REPLACES_AGENT = "The agent that did not start is closed.";
/** The same for one that was stopped at its memory limit. */
export const REPLACES_STOPPED = "The agent that was stopped is closed. Its sandbox holds nothing you can still get at.";
/** Above the form that starts it again: the memory it had, and what the form is filled in with. */
export const STOPPED_NOTE = "It was stopped at {had}. Suggested: {memory}.";
export const REVOKE = "Revoke trust: agents that run now carry on, and nothing new starts from this repository until a person starts it again.";
/** The state of a start with no approval. */
export const NEW_STATE = "New: no person has approved it on this deck.";
/** Why nothing in the review is approved yet. */
export const READ_ON = "Read it to the end first.";
export const REVIEW_TITLE = "Review what starts";
export const WAITING_TITLE = "Approval waiting";

/** What opens the names of the team's branches, for this start alone. */
export const ADVANCED = "Advanced";
export const BASE_BRANCH = "Base branch";
export const WORKER_BRANCHES = "Worker branches";
export const BRANCHES_NOTE = "How this start names the team's branches in the repository. {run} is new for every start and must be in both; {role} is the worker's name and must be in the second; {orchestration} is the team's name. The project file sets them for every start, under [orchestrations.branches].";

export const revoked = (url: string) => `Trust in ${url} was revoked. Agents that run now carry on. Nothing new starts from it until a person starts it again.`;
export const denied = (name: string) => `Denied ${name}. The agent that asked was told, and the deck will not ask about it again until the repository changes or the deck restarts.`;
export const settled = (name: string) => `${name} no longer waits: it was answered in another client, or another request took its place.`;

/** Said when the review closes because its deck is not one the app shows any more. */
export const deckChanged = (name: string) => `The review of ${name} was closed because the selected daemon changed. It keeps waiting.`;

export interface ReviewFact { label: string; value: string }

/** One start as a person is shown it. */
export interface RepositoryReview {
  /** Absent for a single agent. */
  team?: string;
  facts: ReviewFact[];
  mark: "new" | "trusted" | "changed";
  state: string;
  changes: string[];
  roles: { title: string; facts: ReviewFact[] }[];
  can_revoke: boolean;
}

/** The deck's own description of a start, handed back to it unread, but for what the dialog asks of it. */
export interface DeckRepositoryStart {
  /** Which state of the deck's approvals the review is of: an approval counts only against that one. */
  revision: number;
  digest: string;
  orchestration?: string;
  default?: boolean;
  /** How the team's branches are named; absent for a single agent. */
  branches?: { base: string; role: string };
  [key: string]: unknown;
}

export interface ReviewedStart { review: RepositoryReview; start: DeckRepositoryStart }

export interface ReviewedRepository {
  url: string;
  branch?: string | null;
  commit: string;
  starts: ReviewedStart[];
}

/** What is started: one agent, with its command, or a team. */
export interface AskedRepositoryStart {
  repository: AgentRepository;
  command?: string;
  /** The orchestrator's task. */
  task?: string;
  /** The size of each agent's sandbox, where it is not the project file's or the deck's. */
  size?: { cpu?: string; memory?: string; image?: string };
  /** What it is to be called, which the deck checks before it prepares anything. */
  name?: string;
  /** The agent whose failed start this one is made in place of: it is closed once this one is prepared. */
  replaces?: string;
}

/** What a start that failed was given, as the deck kept it (`StartAgain` in `src/substrate/repository.rs`). */
export interface FailedStart {
  repository: AgentRepository;
  /** The team; absent for one agent. */
  orchestration?: string;
  command?: string;
  dispatcher?: boolean;
  name?: string;
  task?: string;
  /** How the team's branches were named, when a person named them for that start. */
  branches?: { base: string; role: string };
  size?: { cpu?: string; memory?: string; image?: string };
  /** PRD #2662 M9i: the memory of an agent that used more than it; `size.memory` is then what is suggested. */
  stopped_at?: string;
}

/** What Start also does when it starts `was` again. */
export function replacesWords(was: FailedStart): string {
  if (was.orchestration !== undefined) return REPLACES_TEAM;
  return was.stopped_at !== undefined ? REPLACES_STOPPED : REPLACES_AGENT;
}

/** [`STOPPED_NOTE`] for `was`; absent for a start that failed. */
export function stoppedNote(was: FailedStart): string | undefined {
  if (was.stopped_at === undefined || was.size?.memory === undefined) return undefined;
  return STOPPED_NOTE.replace("{had}", displayText(was.stopped_at, DISPLAY_LIMITS.name)).replace("{memory}", displayText(was.size.memory, DISPLAY_LIMITS.name));
}

/** What the deck prepared, for the start that names it. */
export interface PreparedRepositoryStart {
  prepared: string;
  project_dir: string;
}

/** What became of a start: prepared, or to be reviewed again because the deck does not trust it as it was shown. */
export type RepositoryStartAnswer = { prepared: PreparedRepositoryStart } | { review: ReviewedRepository };

export interface RepositoryStartApi {
  resolve(deckId: string, asked: AskedRepositoryStart): Promise<ReviewedRepository>;
  /** `start` with its team's branches named this way; rejects with why they cannot be. */
  nameBranches(of: ReviewedRepository, start: DeckRepositoryStart, base: string, role: string): Promise<ReviewedStart>;
  /** `approves` when the review said that it asks: starting what is trusted approves nothing. */
  start(deckId: string, asked: AskedRepositoryStart, commit: string, start: DeckRepositoryStart, approves: boolean): Promise<RepositoryStartAnswer>;
  /** What waits as `request`; with `revision`, approved as it was shown at that one. */
  waiting(deckId: string, request: TrustRequest, revision?: number): Promise<ReviewedRepository>;
  revoke(deckId: string, url: string): Promise<void>;
  /** What the failed start of `agentId` was given. */
  failedStart(deckId: string, agentId: string): Promise<FailedStart>;
}

/** The live API, over the Tauri commands. */
export function tauriRepositoryStartApi(invoke: () => Promise<Invoke>): RepositoryStartApi {
  return {
    async resolve(deckId, { repository, command, size }) {
      return (await invoke())<ReviewedRepository>("desktop_resolve_repository", { deckId, repository, command: command ?? null, size: size ?? null });
    },
    async nameBranches({ url, branch, commit }, start, base, role) {
      return (await invoke())<ReviewedStart>("desktop_name_repository_branches", { url, branch: branch ?? null, commit, start, base, role });
    },
    async start(deckId, { repository, command, task, name, replaces }, commit, start, approves) {
      return (await invoke())<RepositoryStartAnswer>("desktop_start_from_repository", { deckId, repository, commit, start, approves, command: command ?? null, task: task ?? null, name: name ?? null, replaces: replaces ?? null });
    },
    async waiting(deckId, { id, digest }, revision) {
      return (await invoke())<ReviewedRepository>("desktop_review_waiting_start", { deckId, id, digest, approve: revision ?? null });
    },
    async revoke(deckId, url) {
      await (await invoke())<boolean>("desktop_revoke_repository_trust", { deckId, url });
    },
    async failedStart(deckId, agentId) {
      return (await invoke())<FailedStart>("desktop_read_failed_start", { deckId, agentId });
    },
  };
}

/** A start from a repository that waits for a person, on the deck it was asked of. */
export interface WaitingRepositoryStart {
  key: string;
  deckId: string;
  deckName: string;
  request: TrustRequest;
}

/** Every start from a repository that the connected decks list, each deck's oldest first. */
export function waitingRepositoryStarts(fleet: DeckFleet): WaitingRepositoryStart[] {
  return fleet.flatMap(({ connection }) => {
    const { deckId } = connection;
    if (deckId === undefined || connection.status !== "connected") return [];
    return (connection.trustRequests ?? []).filter((request) => request.fromRepository).map((request) => (
      { key: `${deckId}\u0000${request.id}\u0000${request.digest}`, deckId, deckName: deckName(connection), request }
    ));
  });
}

/** What the preview's repository holds, by the `repository=` scene of its URL. */
export type FixtureRepositoryScene = "new" | "news" | "trusted" | "changed" | "reading" | "refused" | "waiting" | "dispatched";

const FIXTURE_REPOSITORY = "https://github.com/acme/widgets";

/** The start from the preview's repository that waits for a person in its `waiting` scene. */
export const FIXTURE_WAITING_START: TrustRequest = {
  id: 1,
  project: FIXTURE_REPOSITORY,
  configDir: "",
  orchestration: "team build",
  digest: "3f1c0e8a",
  askedBy: "Plan / architecture",
  fromRepository: true,
};

/** What the preview's coder runs in: its role names an image. */
export const FIXTURE_ROLE_IMAGE = "registry.example.com/acme/tools@sha256:1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b";

/** An image as it fits a line, `tools@sha256:1a2b3c4d5e6f…`: `short_image` in the deck's crate. */
export function shortImage(image: string): string {
  const [name = "", digest] = image.split("@sha256:");
  const last = name.slice(name.lastIndexOf("/") + 1);
  return digest === undefined ? last : `${last}@sha256:${digest.slice(0, 12)}…`;
}

const FIXTURE_COMMIT = "3f1c0e8a5b7d2946c1e0f3a8b6d4297510acbe88";

/** The preview's repository: one team, `build`, whose trust is the scene's, or the one agent that was asked about. */
export function fixtureRepositoryStartApi(scene: FixtureRepositoryScene = "new", onApproved?: () => void): RepositoryStartApi {
  let trusted = scene === "news" || scene === "trusted";
  let changed = scene === "changed";
  let revision = 0;
  const credential = "Claude subscription for api.anthropic.com from Secret agent-logins, sent as \"Authorization: Bearer …\"";
  const size = ({ cpu, memory }: NonNullable<AskedRepositoryStart["size"]> = {}) => (cpu && memory
    ? `${cpu} CPU, ${memory} memory (given for this start)`
    : cpu || memory
      ? `${cpu ?? "2"} CPU (${cpu ? "given for this start" : "the deck's default"}), ${memory ?? "8Gi"} memory (${memory ? "given for this start" : "the deck's default"})`
      : "2 CPU, 8Gi memory (the deck's default)");
  const image = (named?: string, own?: string) => (named === undefined && own !== undefined ? `${own} (from the project file)` : named === undefined
    ? "ghcr.io/vfarcic/dot-agent-deck/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455 (the deck's default)"
    : `${named} (given for this start)`);
  let asks: AskedRepositoryStart["size"];
  const role = (title: string, command: string, description?: string, own?: string) => ({
    title,
    facts: [
      { label: "Agent", value: "Claude Code" },
      { label: "Command", value: command },
      { label: "Size", value: size(asks) },
      { label: "Image", value: image(asks?.image, own) },
      ...(own === undefined || asks?.image === undefined || asks.image === own
        ? []
        : [{ label: "Image in the project file", value: `${own} (not run by this start, but approved with it: agents may use it)` }]),
      ...(description === undefined ? [] : [{ label: "Description", value: description }]),
      { label: "Credential", value: credential },
      { label: "Permissions from", value: ".claude/settings.json" },
    ],
  });
  const approved = () => {
    trusted = true;
    changed = false;
    onApproved?.();
  };
  let branches = { base: "deck/{orchestration}/{run}/base", role: "deck/{orchestration}/{run}/{role}" };
  const named = (pattern: string) => pattern.replace("{orchestration}", "build").replace("{role}", "coder");
  const resolve = async (_deckId: string, asked: AskedRepositoryStart): Promise<ReviewedRepository> => {
    if (scene === "reading") return new Promise(() => undefined);
    if (scene === "refused") throw new Error("the repository could not be read: git fetch: fatal: couldn't find remote ref refs/heads/next");
    const team = asked.command === undefined;
    asks = asked.size ?? asks;
    const news = trusted && scene === "news" ? ["role lead's prompt changed"] : [];
    const review: RepositoryReview = {
      ...(team ? { team: "build" } : {}),
      facts: [{ label: "Repository", value: asked.repository.url }, { label: "Branch", value: asked.repository.branch ?? "main" }, { label: "Commit", value: FIXTURE_COMMIT }, { label: "Folder", value: asked.repository.subdirectory ?? "the repository's top" }, ...(team ? [{ label: BASE_BRANCH, value: `${named(branches.base)}, where {run} is new for every start` }] : [])],
      ...(trusted
        ? { mark: "trusted" as const, state: news.length > 0 ? "Changed since the last start, without asking:" : "Trusted: a person approved it, and nothing it was approved for changed.", changes: news }
        : changed
          ? { mark: "changed" as const, state: "Changed since a person approved it:", changes: ["role coder's command changed", "role coder's .claude/settings.json changed"] }
          : { mark: "new" as const, state: NEW_STATE, changes: [] }),
      roles: team
        ? [role("Role lead, the orchestrator", "claude", "Plans the work and hands it out."), role("Role coder", "claude --model sonnet", "Writes the code.", FIXTURE_ROLE_IMAGE)]
        : [role("The agent", asked.command ?? "")],
      can_revoke: trusted || changed,
    };
    if (team) review.roles[1]?.facts.push({ label: "Branch", value: named(branches.role) });
    return { url: asked.repository.url, commit: FIXTURE_COMMIT, starts: [{ review, start: team ? { revision, digest: "3f1c0e8a", orchestration: "build", branches, roles: [{ name: "lead", start: true }, { name: "coder", start: false }] } : { revision, digest: "3f1c0e8a" } }] };
  };
  return {
    resolve,
    async nameBranches({ url }, _start, base, role) {
      if (!base.includes("{run}")) throw new Error(`the branch pattern \`base\` (${base}) needs {run}, so that no two starts share a branch`);
      branches = { base, role };
      return (await resolve("", { repository: { url } })).starts[0];
    },
    async start() {
      approved();
      return { prepared: { prepared: "0123456789abcdef0123456789abcdef", project_dir: "/state/repository-runs/0123456789abcdef0123456789abcdef/widgets" } };
    },
    async waiting(deckId, request, approve) {
      if (approve !== undefined) approved();
      return resolve(deckId, { repository: { url: request.project } });
    },
    async failedStart(_deckId, agentId) {
      /* The preview's team is led by agent 1. */
      if (agentId !== "1") {
        /* PRD #2662 M9i: the one that `?substrate=out-of-memory` stopped at its 8Gi. */
        const stopped = typeof window !== "undefined" && new URLSearchParams(window.location.search).get("substrate") === "out-of-memory";
        return { repository: { url: FIXTURE_REPOSITORY }, command: "claude", size: { memory: "16Gi" }, ...(stopped ? { stopped_at: "8Gi" } : {}) };
      }
      return { repository: { url: FIXTURE_REPOSITORY }, orchestration: "build", name: "widgets", task: "Fix the build.", size: { cpu: "4" } };
    },
    async revoke() {
      revision += 1;
      trusted = false;
      changed = false;
    },
  };
}
