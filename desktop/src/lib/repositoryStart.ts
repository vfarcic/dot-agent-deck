import type { Invoke } from "./substrate";
import type { AgentRepository, DeckFleet, TrustRequest } from "../types";
import { deckName } from "./displayText";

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
/** What pressing Start approves. */
export const APPROVES = "Start approves this on this deck, for later starts too. The deck asks again when something that decides what its agents may do changes.";
export const APPROVED = "Already approved on this deck: Start starts it.";
/** What Approve does for a start an agent asked for. */
export const APPROVE_ONLY = "An agent asked to start this. Approve approves it on this deck, for later starts too, and tells the agent, which starts it when it tries again.";
export const REVOKE = "Revoke trust: agents that run now carry on, and nothing new starts from this repository until a person starts it again.";
/** The state of a start with no approval. */
export const NEW_STATE = "New: no person has approved it on this deck.";
/** Why nothing in the review is approved yet. */
export const READ_ON = "Read it to the end first.";
export const REVIEW_TITLE = "Review what starts";
export const WAITING_TITLE = "Approval waiting";

export const revoked = (url: string) => `Trust in ${url} was revoked. Agents that run now carry on. Nothing new starts from it until a person starts it again.`;
export const approved = (name: string) => `Approved ${name}. The agent that asked was told, and starts it when it tries again.`;
export const denied = (name: string) => `Denied ${name}. The agent that asked was told, and the deck will not ask about it again until the repository changes or the deck restarts.`;
export const settled = (name: string) => `${name} no longer waits: it was answered in another client, or the repository changed.`;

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

/** The deck's own description of a start, handed back to it unread, but for the two things the dialog asks of it. */
export interface DeckRepositoryStart {
  orchestration?: string;
  default?: boolean;
  [key: string]: unknown;
}

export interface ReviewedRepository {
  url: string;
  commit: string;
  starts: { review: RepositoryReview; start: DeckRepositoryStart }[];
}

/** What is started: one agent, with its command, or a team. */
export interface AskedRepositoryStart {
  repository: AgentRepository;
  command?: string;
  agentType?: string;
  /** Only the team of this name. */
  team?: string;
  /** The orchestrator's task. */
  task?: string;
}

/** What the deck prepared, for the start that names it. */
export interface PreparedRepositoryStart {
  prepared: string;
  project_dir: string;
}

export interface RepositoryStartApi {
  resolve(deckId: string, asked: AskedRepositoryStart): Promise<ReviewedRepository>;
  approve(deckId: string, asked: AskedRepositoryStart, commit: string, start: DeckRepositoryStart): Promise<PreparedRepositoryStart>;
  revoke(deckId: string, url: string): Promise<void>;
}

/** The live API, over the Tauri commands. */
export function tauriRepositoryStartApi(invoke: () => Promise<Invoke>): RepositoryStartApi {
  return {
    async resolve(deckId, { repository, command, agentType, team }) {
      return (await invoke())<ReviewedRepository>("desktop_resolve_repository", { deckId, repository, command: command ?? null, agentType: agentType ?? null, team: team ?? null });
    },
    async approve(deckId, { repository, command, agentType, task }, commit, start) {
      return (await invoke())<PreparedRepositoryStart>("desktop_approve_repository_start", { deckId, repository, commit, start, command: command ?? null, agentType: agentType ?? null, task: task ?? null });
    },
    async revoke(deckId, url) {
      await (await invoke())<boolean>("desktop_revoke_repository_trust", { deckId, url });
    },
  };
}

/** A start from a repository that waits for a person, on the deck it was asked of. */
export interface WaitingRepositoryStart {
  key: string;
  deckId: string;
  deckName: string;
  request: TrustRequest;
  asked: AskedRepositoryStart;
}

/** Every start from a repository that the connected decks list, each deck's oldest first. */
export function waitingRepositoryStarts(fleet: DeckFleet): WaitingRepositoryStart[] {
  return fleet.flatMap(({ connection }) => {
    const { deckId } = connection;
    if (deckId === undefined || connection.status !== "connected") return [];
    return (connection.trustRequests ?? []).flatMap((request) => {
      const waiting = request.repository;
      if (!waiting) return [];
      const asked: AskedRepositoryStart = {
        repository: waiting.repository,
        ...(waiting.command === undefined ? {} : { command: waiting.command }),
        ...(waiting.agent_type === undefined ? {} : { agentType: waiting.agent_type }),
        ...(waiting.orchestration === undefined ? {} : { team: waiting.orchestration }),
      };
      return [{ key: `${deckId}\u0000${request.id}\u0000${request.digest}`, deckId, deckName: deckName(connection), request, asked }];
    });
  });
}

/** What the preview's repository holds, by the `repository=` scene of its URL. */
export type FixtureRepositoryScene = "new" | "news" | "trusted" | "changed" | "reading" | "refused" | "waiting";

const FIXTURE_REPOSITORY = "https://github.com/acme/widgets";

/** The start from the preview's repository that waits for a person in its `waiting` scene. */
export const FIXTURE_WAITING_START: TrustRequest = {
  id: 1,
  project: FIXTURE_REPOSITORY,
  configDir: "",
  orchestration: "build",
  digest: "3f1c0e8a",
  askedBy: "Plan / architecture",
  repository: { repository: { url: FIXTURE_REPOSITORY }, orchestration: "build" },
};

const FIXTURE_COMMIT = "3f1c0e8a5b7d2946c1e0f3a8b6d4297510acbe88";

/** The preview's repository: one team, `build`, whose trust is the scene's, or the one agent that was asked about. */
export function fixtureRepositoryStartApi(scene: FixtureRepositoryScene = "new", onApproved?: () => void): RepositoryStartApi {
  let trusted = scene === "news" || scene === "trusted";
  let changed = scene === "changed";
  const credential = "Claude subscription for api.anthropic.com from Secret agent-logins, sent as \"Authorization: Bearer …\"";
  const role = (title: string, command: string, description?: string) => ({
    title,
    facts: [
      { label: "Agent", value: "Claude Code" },
      { label: "Command", value: command },
      ...(description === undefined ? [] : [{ label: "Description", value: description }]),
      { label: "Credential", value: credential },
      { label: "Permissions from", value: ".claude/settings.json" },
    ],
  });
  return {
    async resolve(_deckId, asked) {
      if (scene === "reading") return new Promise(() => undefined);
      if (scene === "refused") throw new Error("the repository could not be read: git fetch: fatal: couldn't find remote ref refs/heads/next");
      const team = asked.command === undefined;
      const news = trusted && scene === "news" ? ["role lead's prompt changed"] : [];
      const review: RepositoryReview = {
        ...(team ? { team: "build" } : {}),
        facts: [{ label: "Repository", value: asked.repository.url }, { label: "Branch", value: asked.repository.branch ?? "main" }, { label: "Commit", value: FIXTURE_COMMIT }],
        ...(trusted
          ? { mark: "trusted" as const, state: news.length > 0 ? "Changed since the last start, without asking:" : "Trusted: a person approved it, and nothing it was approved for changed.", changes: news }
          : changed
            ? { mark: "changed" as const, state: "Changed since a person approved it:", changes: ["role coder's command changed", "role coder's .claude/settings.json changed"] }
            : { mark: "new" as const, state: NEW_STATE, changes: [] }),
        roles: team
          ? [role("Role lead, the orchestrator", "claude", "Plans the work and hands it out."), role("Role coder", "claude --model sonnet", "Writes the code.")]
          : [role("The agent", asked.command ?? "")],
        can_revoke: trusted || changed,
      };
      return { url: asked.repository.url, commit: FIXTURE_COMMIT, starts: [{ review, start: team ? { orchestration: "build", roles: [{ name: "lead", start: true }, { name: "coder", start: false }] } : {} }] };
    },
    async approve() {
      trusted = true;
      changed = false;
      onApproved?.();
      return { prepared: "0123456789abcdef0123456789abcdef", project_dir: "/state/repository-runs/0123456789abcdef0123456789abcdef/widgets" };
    },
    async revoke() {
      trusted = false;
      changed = false;
    },
  };
}
