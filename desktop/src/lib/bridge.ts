import { createFixtureCardCatalog, createFixtureFleet, fixtureFleetViews, fleetViewScene, docsAgentCards, docsBatchAgentCards, docsBatchExecuteFailure, fleetAgentCards, treeAgentCards, DOCS_TRUST_ORCHESTRATION, DOCS_TRUST_REMOVED_ROLES, DOCS_TRUST_ROLES, createFixtureStartedAgent, FIXTURE_RESTART_AFTER_MS, restartedFixtureSnapshot, FIXTURE_APP_VERSION, FIXTURE_DAEMON_VERSION, FIXTURE_UPGRADE_STEP_MS, FIXTURE_DEFAULT_COMMANDS, FIXTURE_HOMES, fixtureInstalledAgents, fixtureSubstrateBadge, substrateTeamCards, substrateTeamCloseAlsoFails, substrateTeamScene, fixtureAgentRegistry, fixtureDirectoryTree, fixtureProjectOrchestrations, fixtureStopQuestionAsked, FIXTURE_ROLE_AGENTS, FIXTURE_ROLE_COMMANDS, fixtureVoiceCommands, nextFixtureAgentId, fixtureVoiceHeard, fixtureVoiceScript, fixtureVoiceStatus, fixtureVoiceTranscription, resolveFixtureQuestion, resolveFixtureVoice, FIXTURE_REMOTE_DAEMON_ID, type FixtureState } from "../data/fixture";
import { FIXTURE_CHECK_REPORTS, FIXTURE_NETWORK_WORDS, fixtureSubstrateApi, tauriSubstrateApi, type FixtureCheckReport, type SubstrateApi } from "./substrate";
import { voicePagesDirectory, voicePagesOrchestrations } from "../data/fixtureCrowded";
import { actionErrorFrom, LaunchCleanupError, startDaemonErrorFrom, UnsavedWorkError } from "./actionError";
import { PartialSettingsSaveError, partialSettingsSave } from "./settingsError";
import { NO_WORKTREE_CLOSE_REPORT, worktreeKeptNotice, type WorktreeCloseReport } from "./worktreeClose";
import { agentKey, boundAgentKey } from "./agentKey";
import { discardsWorkOf, workFromDto } from "./agentWork";
import { AGENT_GONE_AFTER_RESTART, AGENT_IDENTITY_UNKNOWN } from "./agentIdentity";
import { getTerminal } from "./terminalRegistry";
import { applyHandoffEvent, mapDaemonEvent, metadataOf, MAX_LIVE_EVIDENCE, type DaemonHookEvent } from "./daemonEvents";
import { DISPLAY_LIMITS, deckName, displayText } from "./displayText";
import { agentTurn } from "./promptKeys";
import { describeEndpoint } from "./endpoints";
import { ambiguousOrchestrationReason } from "./newAgent";
import { clampZoom, DEFAULT_ZOOM } from "./zoom";
import type { DeckReport, DeckStatus, PlannedDeck, UpgradeAllEvent, UpgradeAllPlan, UpgradeAllReport } from "./upgradeAll";
import { UPGRADE_ALREADY_RUNNING, upgradeEndedDeckSessions, type UpgradeChoice, type UpgradeEvent, type UpgradeOffer, type UpgradeOutcome, type UpgradeProgressEvent, type UpgradeDecisionEvent, type UpgradeStopSet } from "./upgrade";
import { answerChoiceLocally, type VoiceChoiceAnswerDto } from "./voiceChoice";
import { answerNumberLocally, type VoiceNumberAnswerDto, type VoiceNumberedListDto } from "./voiceNumbers";
import { speechAudioError } from "./speech";
import { DEFAULT_SPEECH_LANGUAGE, SPEECH_LANGUAGE_TOKENS } from "./speechLanguages";
import type { AnswerOutcomeDto, PendingQuestionDto, QuestionResultDto, QuestionSelectionDto, QuestionTextSlotDto, VoiceQuestionTarget } from "./voiceQuestion";
import { pullRequestFromDto } from "./pullRequest";
import type { ProjectTrust, ProjectTrustTarget } from "./projectTrust";
import { STAR_THANKS, type StarChoice } from "./starPrompt";
import { fixtureInterruptedWork } from "../data/fixtureInterrupted";
import fleetViewDispatcherMessages from "../data/fleet-view.dispatcher.json";
import { isDismissOutcome, isInterruptedList, isInterruptedShow, isReclaimOutcome, isRestoreOutcome, isStartOverOutcome, normalizeInterruptedReply, type DismissOutcome, type InterruptedList, type InterruptedReply, type InterruptedShow, type InterruptedTarget, type ReclaimOutcome, type RestoreMode, type RestoreOutcome, type StartOverOutcome } from "./interruptedWork";
import { NOTICE_THANKS, noticeStartFrom, type NoticeChoice, type NoticeStart } from "./antigravityNotice";
import { FLEET_UPDATED_VIEW_LINE } from "./typedDelivery";
import { DEFAULT_DESKTOP_FEATURES, UNREPORTED } from "../types";
import type { HandoffEdge,
  AgentBackground,
  EndedRole,
  AgentBlocked,
  AgentInbox,
  HookBinaryNotice,
  TrustRequest,
  AgentPermissionAnswer,
  AgentPermissions,
  AuthoringKind,
  AgentSession,
  AgentTarget,
  AgentStatus,
  AgentTab,
  AgentTypeId,
  DaemonAgentStatus,
  DeckAction,
  DeckActionResult,
  DeckDirectoryListing,
  DeckFleet,
  DeckListingOptions,
  DeckSnapshot,
  DesktopFeatures,
  AgentCardEntry,
  AgentCardsSnapshot,
  FleetControlRequest,
  FleetDelivery,
  ClosingWork,
  FleetViewMessageRequest,
  FleetViewRequestAnswer,
  FleetViews,
  AgentCardTarget,
  CardActionOptions,
  CardActionResult,
  CardBatchOptions,
  CardBatchOutcome,
  CardBatchResult,
  CardCatalogEdit,
  EditableCardCatalog,
  DisconnectedReason,
  EvidenceItem,
  HostMetricsReport,
  GenerateConfigResult,
  InboxAttentionItem,
  NewAgentOptions,
  NewAgentOrchestrations,
  PromptKeys,
  RuntimeMode,
  AnswerSettlement,
  HoldCause,
  HoldDetail,
  InputHeldCause,
  TerminalChunk,
  TypedPressStatus,
  WakeHold,
  WorkflowStage,
  BlockedHost,
} from "../types";
import { FLEET_LIMITS } from "./fleetLimits";

/**
 * Exact DTO `desktop_start_daemon` resolves with (issue #1490). It rejects
 * instead of resolving when the deck did not end up connected: with
 * `{ message, failure, detail }` for a failed start (see `StartDaemonError`),
 * and with the sentence to show otherwise.
 */
interface StartDaemonResultDto {
  outcome: "started" | "already-running";
  /** The machine the daemon runs on: `"this machine"` or `user@host[:port]`. */
  host: string;
  snapshot: DesktopSnapshotDto;
}

/** Exact DTO returned by the Tauri `desktop_get_snapshot` command. */
export interface DesktopSnapshotDto {
  connection: {
    status: "connected" | "disconnected" | "incompatible";
    /** What the deck is CALLED — `Endpoint::describe()`. A label, never a key. */
    socketPath: string;
    /**
     * What the deck IS — `EndpointIdentity::wire_id()`, an opaque
     * `deck-<16 hex>` token (PRD #742 M5).
     *
     * `daemonId` is derived from THIS and never from `socketPath` again.
     * `socketPath` is `describe()`, which renders neither the remote socket
     * path, the identity file nor the jump host — so two `[[endpoints.remote]]`
     * rows naming two daemons on ONE host described identically, folded into one
     * group, and their agents shared a key. The composite `(daemonId, agentId)`
     * does not save that, because the key component is the collision.
     */
    deckId: string;
    /** `"local"` or `"remote"` — PRD #741 M7. Always present. */
    deckKind: string;
    /** Why Replace is unavailable; present exactly for a remote deck. */
    localOnlyReason?: string;
    /** Why Stop daemon cannot act on this deck while it answers (issue #1073). */
    stopDaemonReason?: string;
    /** Why the app is on the local deck when the stored selection named another. */
    selectionFallback?: string;
    /** Why the New agent flow cannot start anything on this deck (PRD #1223); absent when it can. */
    newAgentReason?: string;
    /** Issue #1240: the deck honours the directory browser's listing options. */
    listingOptions?: boolean;
    /** PRD #2557: the deck advertises `fleet-view`. */
    fleetView?: boolean;
    error?: string;
    /** The technical half of `error` — break names, protocol numbers, builds — for a disclosure, never the sentence. */
    errorDetail?: string;
    clientProtocolVersion: number;
    serverProtocolVersion?: number;
    clientBuildVersion: string;
    daemonBuildVersion?: string;
    daemonVersion?: string;
    runningAgentCount?: number;
    /**
     * Always emitted by the desktop crate, including as `false`. Optional here
     * only so a DTO literal in a test need not restate the common case; read it
     * as "an override exists", never as "something is wrong".
     */
    buildStampMismatchOnly?: boolean;
    /** PRD #1487 D8 — whether to offer Upgrade, decided in Rust. Always emitted by the crate. */
    upgradeOffer?: UpgradeOffer;
    /** Issue #1490 — why the deck is not connected and which control to offer; present when `status` is `"disconnected"`. */
    disconnectedReason?: DisconnectedReason;
    /** Issue #1637 — the daemon's hook-binary notices; omitted by the crate when there are none. */
    hookBinaryNotices?: HookBinaryNotice[];
    /** Issue #2330 — the deck's pending in-deck approval requests, escaped; omitted by the crate when there are none. */
    trustRequests?: TrustRequest[];
    /** PRD #1886 part B — the deck's question about agents stopping it; omitted by the crate from a deck too old to ask. */
    agentPermissions?: AgentPermissions;
    /** PRD #1666 part 2 (G-fix7c) — the daemon process whose listing a connected snapshot carries; omitted when it named none. */
    incarnation?: string;
  };
  agents: DesktopAgentDto[];
  /*
   * PRD #819 M6: no `projectCwd`. The desktop crate's `desktop_project_cwd()`
   * guessed one from its own compile-time manifest directory and then from the
   * app process's `current_dir()` — an answer about the WRONG machine whenever
   * the daemon is not this one, and silently so. The daemon-reported agent
   * `cwd` stays, and the project a launch runs in comes from the daemon.
   */
  protocolVersion: number;
  source: "daemon";
  /**
   * PRD #1790 PR C (journal/restore/213, 214): this snapshot's place among
   * every snapshot the crate builds, drawn when its agent list was read. A
   * refresh can wait on host metrics after reading its list, so snapshots can
   * arrive out of read order; {@link TauriDeckBridge.foldSnapshot} folds none
   * older than the newest it folded for the deck. Absent from a payload that
   * carries none, which is folded as it arrives.
   */
  snapshotSeq?: number;
  /**
   * Every deck the crate is observing, by `connection.deckId`, in observed
   * order with the SELECTED deck first (PRD #742 M5).
   *
   * # What it replaced, and why it had to
   *
   * M4 found there is no event for a deck LEAVING the observed set:
   * `apply_selection` ends the departed deck's watcher, and under `All` ->
   * `local` the resolved deck does not move, so nothing is emitted at all. A
   * bridge that only upserts what arrives would have kept that deck's agents on
   * screen, frozen and looking live. M4 approximated membership by resetting it
   * at `connect()`; this is the exact version, so the departed deck goes on the
   * next arrival from ANY deck rather than on the next handshake.
   *
   * It also carries "which deck is selected" as `fleet[0]` — a question nothing
   * on this stream could answer before, since under `All` every observed deck
   * emits the same shape.
   *
   * Every deck's snapshot carries the same list, so folding one may prune all.
   *
   * Optional here only so a single-deck DTO literal in a test need not restate
   * it — the crate always emits it, and never empty. Read an absent or empty
   * list as "this payload says nothing about membership", which is how
   * `pruneFleet` treats it: it prunes NOTHING rather than clearing the screen.
   */
  fleet?: string[];
  /**
   * The members of {@link fleet} the app cannot connect to (PRD #742 M12) — a
   * configured deck whose socket path is not filled in yet.
   *
   * Such a deck gets no watcher, because there is no address to watch, so it
   * never emits a snapshot of its own and {@link pruneFleet} would never have
   * anything to keep. The crate states it here instead: the row exists, it has
   * no address, and here is what to call it and what to say. That is a fact
   * from the settings document rather than a connection state nobody measured,
   * which is the distinction {@link pruneFleet} refuses to cross on its own.
   *
   * Carried on every snapshot for the same reason `fleet` is, and optional for
   * the same reason: a single-deck DTO literal in a test need not restate it.
   */
  unconfigured?: UnconfiguredDeckDto[];
  /**
   * The members of {@link fleet} the app CONNECTS to, each NAMED (PRD #742
   * M14) — whether or not it has reported yet.
   *
   * A deck joins {@link fleet} when the settings document is applied and emits
   * its own snapshot only once its watcher has established, which for a remote
   * deck is a tunnel, a handshake and a `ListAgents` away. This is what lets a
   * deck in that window be RENDERED rather than merely counted: `fleet` carries
   * `deck-<16 hex>` hashes, and a stored settings row's id is a different value
   * entirely, so there is no id-to-name join on this side to reach for.
   *
   * Every connectable deck is listed, the ones that have already reported
   * included — which of them this bridge has heard from is a question only this
   * bridge can answer, and {@link fleetView} answers it by looking in its own
   * map.
   *
   * Carried on every snapshot and optional for the same reasons {@link fleet}
   * and {@link unconfigured} are. Read an absent field as "this payload says
   * nothing about naming", exactly as {@link adoptUnconfigured} reads an absent
   * `unconfigured`.
   */
  observed?: ObservedDeckDto[];
  /**
   * The applied selection is **All Decks** (#1083). The crate still sends the
   * local deck's snapshot as "the selected deck's" in that state, so this is
   * how the single-deck screens know not to render it — and because it arrives
   * WITH that content, it holds before the settings read has settled. A
   * property of the applied document, like {@link fleet}; absent reads as
   * `false`.
   */
  allDecks?: boolean;
  /**
   * PRD #1258 M4 — this deck's host as its daemon reports it: disk per watched
   * role, load per core, memory and the sample's age. The crate asks the deck;
   * nothing here is measured on this machine. Absent when the deck is not
   * connected or the request failed, in which case the last answer for a
   * connected deck is kept.
   */
  hostMetrics?: HostMetricsReport;
  /** Issue #1965 — see `DeckSnapshot.endedRoles`. Absent when there are none. */
  endedRoles?: EndedRole[];
}

/** One configured-but-unaddressed deck (PRD #742 M12). */
export interface UnconfiguredDeckDto {
  /** The crate's `unconfigured_deck_id` — disjoint from every real `deckId`. */
  deckId: string;
  /** `user@host[:port]`. */
  label: string;
  /** Why there is nothing to show. */
  reason: string;
  /** The row's name in the shared deck list (issue #1426); absent when it has no usable one. */
  name?: string;
}

/** One deck the app connects to, named before it has reported (PRD #742 M14). */
export interface ObservedDeckDto {
  /** The crate's `deck_wire_id` — the key this deck's own snapshot arrives under. */
  deckId: string;
  /** A socket path for a local deck, `user@host[:port]` for a remote one. */
  label: string;
  /** Whether this deck runs on this machine; what decides how it is named. */
  deckKind?: "local" | "remote";
  /**
   * A remote deck's name in the shared deck list (issue #1426). Absent for the
   * local deck and for a remote one with no usable name, which is then called
   * by {@link label}.
   */
  name?: string;
}

export interface DesktopAgentDto {
  id: string;
  paneId?: string;
  displayName?: string;
  cwd?: string;
  rows: number;
  cols: number;
  agentType: AgentTypeId;
  /**
   * The binary the agent registry says this type runs — `claude`, `opencode`,
   * `pi`, `codex`, `devin` (PRD #745). `agentType` above is the wire IDENTITY
   * and is not a name anybody types: rendering it showed Claude Code as
   * `claude_code`, OpenCode as `open_code`, and `codex` correctly only by
   * coincidence.
   *
   * Absent — the key is omitted, never blank — whenever the DAEMON named no
   * binary: an agent type whose spec has no default command (`none`, which is
   * also the landing spot for a type the daemon's peer has never heard of), a
   * record reporting no type, or a daemon predating the field. Nothing invents
   * one, and since issue #856 nothing derives one either — the value is the
   * daemon's, resolved from the registry of the process that forked the agent.
   */
  cliName?: string;
  status: DaemonAgentStatus;
  activeTool?: { name: string; detail?: string };
  toolCount: number;
  /**
   * `SessionSnapshot.last_user_prompt`, surfaced by the desktop crate in M8.
   * Absent — the key is omitted, never null — when the agent has emitted no
   * prompt, when the record carries no live snapshot, or when the daemon
   * predates the field.
   */
  lastUserPrompt?: string;
  /**
   * `SessionSnapshot.live_target.writable`, projected by the desktop crate into
   * the deck's own vocabulary. Absent when the daemon declared no live target,
   * which is NOT the same as declaring a non-writable one.
   */
  writeLease?: "read" | "write" | "none";
  /**
   * `SessionSnapshot.last_activity_ms` (PRD #745 M9): when the daemon last saw
   * this agent do anything, as epoch milliseconds. Epoch milliseconds and not a
   * formatted string, so the relative wording stays a webview decision — see
   * `displayActivity` in `lib/displayText`, which also owns the clock-skew rule.
   *
   * Absent from a daemon that has no live session for the agent (a restarted
   * daemon has none at all) and from one that predates the field. A TYPE
   * ASSERTION, not a validated value: the DTO cannot stop a malformed daemon
   * sending a non-finite or out-of-range number, which is why the render seam
   * checks rather than trusts.
   */
  lastActivityMs?: number;
  /**
   * `AgentRecord.spawned_at_ms` (PRD #745 M11): when the daemon forked this
   * agent's process, as epoch milliseconds. Epoch milliseconds and not a
   * formatted string for the same reason `lastActivityMs` is — see
   * `displayUptime` in `lib/displayText`, which owns the wording and shares the
   * clock-skew rule.
   *
   * It comes off the registry RECORD rather than a live session, so unlike
   * `lastActivityMs` it is present for an agent that has never emitted a hook
   * event. Absent from a daemon that did not spawn the agent (an id-only
   * `ListAgents` reply) and from one that predates the field. A TYPE ASSERTION,
   * not a validated value, exactly like `lastActivityMs`: the render seam
   * checks rather than trusts.
   */
  spawnedAtMs?: number;
  /**
   * Issue #1496: the authoring kind the daemon recorded for this agent when it
   * accepted the start — a dispatcher or a schedule agent — whichever client
   * started it. Absent for every other agent and from a daemon predating the
   * field, whose authoring agents read as single agents.
   */
  authoringKind?: AuthoringKind;
  /**
   * Issue #714: why the agent is `blocked` — present only beside
   * `status: "blocked"`. `detail` is the agent's own error message, scrubbed by
   * the crate and still agent-controlled text; `resetsAtMs` is when the
   * provider said the limit resets, when it said.
   */
  blocked?: { kind: string; detectedAtMs: number; detail?: string; resetsAtMs?: number };
  /**
   * Issue #1678: the background work the agent left running after its turn
   * ended — commands and subagents still going, and when the oldest started
   * (epoch milliseconds, daemon clock). Absent when there is nothing to show
   * and from a daemon predating the field. A TYPE ASSERTION, not a validated
   * value: `agentFromDto` checks every number before anything renders it.
   */
  background?: { commands: number; subagents: number; sinceMs?: number };
  /**
   * PRD #1541 — the keys the daemon says interrupt this agent's turn and edit
   * its prompt (`AgentRecord.prompt_keys`), bounded by the desktop crate's
   * `map_prompt_keys`. Absent when the deck has none for the agent (Devin, an
   * unrecognised type), predates the field, or sent a set the crate refused;
   * the voice surface then refuses the command rather than guessing.
   */
  promptKeys?: PromptKeys;
  /**
   * PRD #1666 — `AgentRecord.inbox`, the daemon's summary of this agent's
   * inbox. Absent from a daemon predating the inbox.
   */
  inbox?: {
    queued: number;
    fetched: number;
    undeliverable: number;
    lastAckedAt?: string;
    wake: string;
    component?: string;
    /** PR #1735 fifth review (R5): nothing has woken the agent for its waiting messages. */
    wakeStalled?: boolean;
    /** PRD #1666 part 3, round 5-wake: why the deck holds the doorbell, the daemon's wire value. */
    wakeHold?: string;
    /** PRD #1666 part 3 (Q35): beside `wakeHold: "cannot_check"`, why; its strings are the daemon's, bounded by the crate. */
    holdDetail?: { cause: string; pathComponent?: string; filesystem?: string };
    /** PRD #1666 §6.5: deck messages waiting on the user's Retry or Cancel. */
    attention?: Array<{ messageId: string; revision: number; kind: string; fromLabel: string; subject: string; taskId?: string }>;
    integration?: string;
    integrationCommand?: string;
    receiptsDegraded?: string;
    evidencePaused?: number;
    /** PRD #1666 part 3 (R-2): a refused request of the agent's own for its messages. */
    admissionRefused?: string;
    /** PRD #2050: the daemon's sentence about a way the agent runs that the deck cannot fully support. */
    agentNotice?: string;
  };
  /**
   * PRD #1666 — the deck's notice explaining an `error` status (a message the
   * deck could not deliver), from the daemon's session record. Daemon text;
   * `agentFromDto` keeps it only beside `status: "error"` and as a display copy.
   */
  deliveryNotice?: string;
  /**
   * PRD #211 — the agent's own words for its `error` or `waiting_for_input`
   * status: the error a failed turn reported, or what it waits on. Agent text;
   * `agentFromDto` keeps it only beside one of those statuses and as a display
   * copy.
   */
  statusReason?: string;
  /**
   * PRD #1631: the question this agent is waiting on
   * (`SessionSnapshot.pending_question`), every text field scrubbed by the
   * crate and still the agent's own words. Absent when it waits on nothing,
   * and from a daemon that predates the field.
   */
  pendingQuestion?: PendingQuestionDto;
  /**
   * PRD #1666 part 3 (Q35): the deck holds what the user typed into this
   * agent's pane (`SessionSnapshot.input_held`). Absent while it holds
   * nothing, and from a daemon predating the field.
   */
  inputHeld?: { generation: number; cause: string; heldOps: number; heldBytes: number; sinceMs: number };
  /**
   * PRD #1666 part 3 (Q35-20e): typing the deck held for one of this pane's
   * earlier agent generations was discarded when it retired
   * (`AgentRecord.input_discarded`). Absent while there is none to report:
   * the person's next keystroke into the pane ends it, and a retirement that
   * held nothing leaves it (efix review U3-e).
   */
  inputDiscarded?: boolean;
  /**
   * PRD #1666 part 3 (Q35): the outcomes of this agent's recently held answers
   * that carried a client token (`SessionSnapshot.answer_settlements`).
   */
  answerSettlements?: Array<{ questionId: string; revision: number; clientToken: number; outcome: string }>;
  /**
   * PRD #1401 — the pull request this agent's work produced, copied through
   * from `SessionSnapshot.pull_request`. Absent when the daemon knows of no PR
   * or predates the field.
   */
  pullRequest?: PullRequestInfoDto;
  /**
   * PRD #2119 — whether the agent's project already holds a
   * `.dot-agent-deck.toml`, copied through from `AgentRecord`. Absent or null
   * when the daemon did not say.
   */
  projectConfigExists?: boolean | null;
  /**
   * PRD #1790 PR C — why this running agent will not come back after a
   * restart, the reason alone (`AgentRecord.restore_warning`), made safe to
   * show by the desktop crate. Absent or null when the daemon did not say.
   */
  restoreWarning?: string | null;
  /**
   * PRD #2662 M2 — where the agent runs when it is not on its deck's machine,
   * as the badge both clients show: `Substrate`, `Substrate · starting`,
   * `Substrate · reconnecting` or `Substrate · link lost`
   * (`PlacementView::badge`, worded by the deck's crate). Absent for a local
   * agent and from a deck predating it.
   */
  placement?: string | null;
  /** PRD #2662 M5a — the hosts the agent's network refused (`DesktopBlockedHost`). */
  blockedHosts?: unknown;
  /** PRD #2662 M5a — the card's line for them, in the crate's words. */
  blockedLine?: string | null;
  /** PRD #2662 M5a (audit A12-1, A12-2) — what the deck could not put in force for the agent's network. */
  networkNote?: string | null;
  /** PRD #2662 M5b — when the agent's work was last saved (Unix seconds), and why its latest is not. */
  workSavedAt?: number | null;
  onProject?: boolean | null;
  workError?: string | null;
  /**
   * The desktop crate's `DesktopTab` is structurally identical to the app
   * model's `AgentTab`, so the DTO reuses it and `agentFromDto` copies the
   * value through rather than flattening it to a role string. If the IPC shape
   * ever diverges from the model, this is where the mapping function goes.
   */
  tab: AgentTab;
  /**
   * PRD #1666 part 2: the daemon process that listed this agent. Agent ids
   * restart at 1 when a deck restarts, so every action on the agent sends this
   * back, and the desktop sends the action only to that process. Absent from a
   * deck that names no process.
   */
  incarnation?: string;
}

/**
 * PRD #1401 — the daemon's `pull_request_info::PullRequestInfo`. `"unknown"` is what
 * a value from a newer daemon that this build does not know arrives as.
 */
export interface PullRequestInfoDto {
  number: number;
  url: string;
  state: PullRequestState;
  review?: PullRequestReview;
  /** Issue #1781 — absent when the PR has no checks, and from an older daemon. */
  checks?: PullRequestChecksDto;
}

export type PullRequestState = "open" | "draft" | "merged" | "closed" | "unknown";

export type PullRequestReview = "approved" | "changes_requested" | "review_required" | "unknown";

/** Issue #1781 — the daemon's `pull_request_info::PullRequestChecks`: GitHub's rollup of the PR's CI. */
export interface PullRequestChecksDto {
  state: PullRequestChecksState;
  passing?: number;
  failing?: number;
  pending?: number;
  skipped?: number;
}

export type PullRequestChecksState = "passing" | "failing" | "pending" | "unknown";

/** Result returned after the ordered Tauri output channel is registered. */
export interface TerminalAttachResult {
  sessionId: string;
  agentId: string;
  generation: number;
  reused: boolean;
  /**
   * PRD #882 — the geometry the daemon has APPLIED for this agent: the smallest
   * viewport among every client attached to it, which is not necessarily the
   * size this tile asked for.
   *
   * The tile sizes its xterm grid from this rather than from `FitAddon.fit()`.
   * Absent against a daemon predating the policy, and on a reused session (whose
   * grid is already sized) — in both cases the tile's own fit stands.
   */
  appliedRows?: number;
  appliedCols?: number;
}

/**
 * PRD #882 — payload of `desktop://terminal-geometry`: the daemon changed this
 * agent's applied geometry, because another client attached, detached or
 * resized it.
 *
 * A tile cannot learn this by asking — it only ever hears about its own
 * requests — so without the push it would keep parsing the agent's bytes at its
 * own geometry while the PTY sits at somebody else's, which is the mis-parse
 * PRD #104 exists to prevent.
 */
interface DesktopTerminalGeometryDto {
  sessionId: string;
  agentId: string;
  generation: number;
  rows: number;
  cols: number;
}

/**
 * The subset of the Tauri `desktop_run_action` reply the frontend reads. The
 * command also returns the refreshed snapshot, which arrives separately on
 * `desktop://snapshot`.
 */
interface DesktopActionResultDto {
  ok: boolean;
  message?: string;
  /** The agent the action acted on; for `start_agent`, the id the target deck minted. */
  agentId?: string;
  /**
   * PRD #1666 part 2 (G-fix7): for a start, the daemon process that answered
   * it — `null` for one that named none; absent for every other action.
   */
  agentIncarnation?: string | null;
}

/**
 * The desktop app's own settings document, exactly as `desktop_get_settings`
 * returns it and `desktop_set_settings` accepts it (PRD #803).
 *
 * The Rust struct in `src-tauri/src/settings.rs` is the source of truth and its
 * serialised shape is pinned by `default_document_shape_is_pinned`. Every key
 * is a single word, so the TOML on disk and the JSON on this wire agree byte
 * for byte.
 */
export interface DesktopSettingsDto {
  version: number;
  appearance: { mode: AppearanceMode };
  /**
   * The configured decks and which one the app is talking to (PRD #741 M6/M7).
   *
   * **Optional, and `undefined` means *unspecified* rather than *empty*.** The
   * Rust field is an `Option<EndpointSettings>` and its `None` is what stops a
   * build whose UI cannot render endpoints from deleting them: the save merges
   * the decoded struct over the document on disk, so a section this side
   * fabricated as `{ remote: [], selection: "local" }` would write that empty
   * table over every remote deck the user had. Never default it — round-trip it
   * or omit it.
   */
  endpoints?: EndpointSettingsDto;
  /**
   * Which backends voice uses, where they are, and how it is activated
   * (PRD #802).
   *
   * **Optional for `endpoints`' reason rather than a weaker version of it.**
   * The Rust field is an `Option<VoiceSettings>` and its `None` is what stops a
   * build whose UI cannot render voice from resetting it: the save merges the
   * decoded struct over the document on disk, so a section this side fabricated
   * from the defaults would write them over the user's choices — on a save
   * triggered by changing the theme. Never default it; round-trip it or omit it.
   *
   * No credential here, in any form. PRD #803's rule is that a secret goes in
   * neither `desktop.toml` nor `localStorage`, and this DTO is written to
   * `localStorage` verbatim by the fixture bridge. A key lives in the OS
   * keychain and is reached through `secretStatus` / `storeSecret` /
   * `forgetSecret` below, none of which can read one back.
   */
  voice?: VoiceSettingsDto;
  /**
   * The window's zoom level as a scale factor, always one of `ZOOM_LEVELS`
   * (PRD #744). A scale factor rather than a percentage because that is the
   * unit `webview.set_zoom` takes, so storage, this wire, the frontend ladder
   * and the platform call are all in one unit.
   */
  zoom: { level: number };
  /**
   * Issue #2075: the `[questions]` section — `notify` is how many minutes a
   * question may wait unanswered before the app posts one notification for it,
   * `0` for none. **Optional for `voice`'s reason**: `undefined` is
   * "unspecified", and `normalizeQuestionSettings` keeps it so, so a save from
   * this webview never writes a fabricated default over the user's file.
   * Readers take `questionNotifyAfterMinutes(settings)`.
   */
  questions?: QuestionSettingsDto;
  /**
   * Issue #2663: where this document stands in the backend's order of
   * settings snapshots — a number the app's core assigns, rising, each time it
   * reads the document for the window or puts one into force (a load, a save,
   * a rename, a deck list changed outside the app). Not a setting, and never
   * written to `desktop.toml`: the core ignores it on the way in.
   *
   * It is what lets a window tell an OLDER snapshot that arrives late — a
   * deck-list event read before a save, a first load answered after a newer
   * event — from a newer one, whatever order their deliveries took
   * (`useDesktopSettings`). Absent from a document no core stamped (the
   * browser preview, a hand-built one in a test), which is then unordered.
   */
  revision?: number;
}

/**
 * Whether `next` is a snapshot no newer than revision `seen` (issue #2663).
 * A document without a revision, or with nothing seen yet, is never older.
 */
export function isOlderSettings(next: Pick<DesktopSettingsDto, "revision">, seen: number | undefined): boolean {
  return next.revision !== undefined && seen !== undefined && next.revision <= seen;
}

/** The higher of `seen` and `next`'s revision (issue #2663). */
export function newestSettingsRevision(seen: number | undefined, next: Pick<DesktopSettingsDto, "revision">): number | undefined {
  if (next.revision === undefined) return seen;
  return seen === undefined ? next.revision : Math.max(seen, next.revision);
}

/**
 * Issue #2075: the `[questions]` section (`QuestionSettings` in `src-tauri/src/settings.rs`).
 *
 * Exported although no module imports it: linkage-check's
 * `the_typescript_settings_dtos_carry_exactly_the_pinned_fields` finds it by
 * the text `export interface QuestionSettingsDto `. `@public` keeps knip from
 * reporting the export as unused.
 * @public
 */
export interface QuestionSettingsDto {
  notify: number;
}

/** What an absent `[questions]` section means: `DEFAULT_QUESTION_NOTIFY_AFTER_MINUTES` on the Rust side. */
const DEFAULT_QUESTION_NOTIFY_AFTER_MINUTES = 10;

/** The minutes a question waits before its one notification, `0` for never. */
export function questionNotifyAfterMinutes(settings: DesktopSettingsDto): number {
  return settings.questions?.notify ?? DEFAULT_QUESTION_NOTIFY_AFTER_MINUTES;
}

/**
 * The `[voice]` section: one mode plus the two stages (PRD #802).
 *
 * `activation` is one of the token arrays below, which mirror the Rust enums in
 * `src-tauri/src/settings.rs` — pinned on that side by
 * `the_voice_tokens_match_the_frontends_copy`, because a token offered here
 * that Rust does not recognise folds to the default and the user's choice
 * silently does not stick.
 *
 * The two stages are nested rather than flattened for the reason Rust's
 * `VoiceSettings` gives: one struct serialises to TOML and to this JSON, so a
 * flattened `speechEndpoint`/`commandsEndpoint` would be two spellings of the
 * same value waiting to drift. Same shape for both, so the panel renders them
 * from one component.
 */
export interface VoiceSettingsDto {
  activation: string;
  intent: VoiceIntentStageDto;
  transcription: VoiceTranscriptionStageDto;
  /**
   * Whether each command request carries the names the app observed — agents,
   * decks, directories on screen, the New agent form's chips and picker,
   * orchestrations — or only the words heard and the command table (PRD
   * #1223, audit finding A1). One of `VOICE_LABEL_SHARING`.
   */
  labels: string;
  /**
   * Where reading mode's voice comes from (PRD #1497 D9): `auto` (the
   * connection's text-to-speech when it has one, else the system voice),
   * `provider` or `system`. One of `VOICE_SPEECH_SOURCES`.
   */
  speech: string;
  /**
   * Which model reads aloud, in which voice, on which route (issue #2538).
   * See `VoiceReadAloudDto`.
   */
  read_aloud: VoiceReadAloudDto;
  /**
   * Whether reading is on (PRD #1497 D4; decision 1 of 2026-10-09: Settings →
   * Voice → Reading, the only reading state, which "reading on" / "reading
   * off" also flip): `off` (the default) or `on`. One of `VOICE_READING_CONSENT`.
   */
  reading: string;
  /**
   * Whether the one-time notice of where reading sends replies has been shown
   * (decision 5 of 2026-10-09): `pending` (the default) or `shown`. One of
   * `VOICE_READING_NOTICE`.
   */
  reading_notice: string;
}

/**
 * Reading's provider voice (issue #2538): the route beside the Commands
 * endpoint, and the model and voice asked for there. The server and the key
 * are the Commands connection's, so there is no endpoint here.
 *
 * `null` model or voice means this build's default for the route
 * (`READ_ALOUD_DEFAULTS`), which is why they are not presets written into the
 * document: the default moves with the Commands address. References only,
 * never a credential: the Rust counterpart of each is a closed token
 * (`ReadAloudRoute`) or an `Option<ModelId>`.
 */
export interface VoiceReadAloudDto {
  route: string;
  model: string | null;
  voice: string | null;
}

/**
 * One voice stage: which backend, where it is, which model to ask it for
 * (PRD #802).
 *
 * References only, never a credential — `endpoint` is a URL whose Rust
 * counterpart (`ServiceUrl`) refuses a `user:password@` authority outright, and
 * `model` is an identifier whose counterpart (`ModelId`) is bounded at 128
 * bytes over a charset with no whitespace and no control bytes. The key those
 * endpoints authenticate with is in the OS keychain and has no field here.
 */
export interface VoiceStageDto {
  backend: string;
  endpoint: string;
  model: string;
}

/**
 * The command stage, which is one voice stage plus an answer ceiling.
 *
 * `max_tokens` is snake_case because every key on this side is the wire's own
 * spelling — the Rust struct serialises to both TOML and this JSON and nothing
 * renames, so a camelCase field here would be a key Rust never reads.
 *
 * **Only the command stage has one.** A transcription is as long as the audio
 * was, so a ceiling on it would bound nothing the user chose; the Rust
 * `TranscriptionSettings` has no such field, and a shared interface carrying it
 * would offer a control on the Speech stage that changes nothing. The number is
 * a ceiling and not a reservation — it costs nothing unless it is used — and
 * Rust refuses one outside 64..=32768 at the document seam, which the settings
 * footer shows.
 */
export interface VoiceIntentStageDto extends VoiceStageDto {
  max_tokens: number;
}

/**
 * The speech stage, which is one voice stage plus the language each request
 * names (issue #1458): `auto` or one of `SPEECH_LANGUAGES`' codes, `en` by
 * default. Only the speech stage has one — it is what the speaker speaks, not
 * something the Commands service is told. It is not part of a backend's
 * preset, so picking another backend keeps it.
 */
export interface VoiceTranscriptionStageDto extends VoiceStageDto {
  language: string;
}

/** The `[endpoints]` section: the remote decks, and which deck is selected. */
export interface EndpointSettingsDto {
  remote: RemoteEndpointDto[];
  /**
   * A `Selection` token: the reserved word `local`, or a row's `id`. A token
   * this build does not recognise resolves to the local deck **and is written
   * back unchanged**, so an older build degrades rather than destroying a newer
   * build's selection.
   */
  selection: string;
}

/**
 * One `[[endpoints.remote]]` row. References only — a host, an optional user, a
 * port, an optional identity-file *path*, an optional jump-host *name* — and
 * never a secret.
 *
 * `name` is the deck's name in the shared deck list — what `dot-agent-deck
 * connect <name>` takes (issue #1426) — and what the app calls the deck on
 * screen. It is a validated slug on the Rust side (`DeckName`), not free text.
 * `null` (or absent) is a row whose stored name is not a usable deck name; the
 * deck is then called by its address, as `RemoteEndpoint::describe()` derives
 * it. A save never renames a stored deck: renaming is `desktop_rename_deck`.
 */
export interface RemoteEndpointDto {
  host: string;
  id: string;
  identity?: string;
  jump?: string;
  name?: string | null;
  /**
   * When `name` is `null` because the stored name is not a usable deck name:
   * a fingerprint of that stored name (16 hex digits), never the name itself
   * (issue #1426's review). Not for display. It rides back on a rename so the
   * crate can tell the name this window showed from another unusable name
   * written since, and refuse a stale rename.
   */
  name_digest?: string;
  port: number;
  /**
   * The deck's attach socket path **on the remote host**. Optional because it
   * cannot be derived — OpenSSH expands neither `~` nor an environment variable
   * on the remote side of `-L` — so a row without one is storable and not
   * connectable, and Test connection is what discovers it.
   */
  socket?: string;
  user?: string;
}

/**
 * The {@link RemoteEndpointDto} fields that make up a row's ADDRESS — every one
 * but its `id` and its `name` — in the order {@link endpointsFingerprint} reads them. A change
 * to any of them names a different deck or a different route to it: `host`,
 * `user` and `port` pick the machine, `socket` the deck on it, and `identity`
 * and `jump` how SSH gets there. One list, so the fingerprint, a spoken
 * switch's {@link VoiceDeckIdentityDto} and the Deck selector's comparison of
 * that identity with its row (`sameDeckIdentity`) cannot disagree about what an
 * address is. Rust's `voice::VoiceDeckIdentity` carries the same set by hand:
 * `selector_voice_decks_add_the_decks_the_selector_lists` holds it to the
 * settings row's fields less `id`, and `bridge.test.ts` holds the keys a
 * switch's identity reaches the webview with to this list.
 *
 * `name` is deliberately not here (issue #1426): renaming a deck keeps it the
 * same deck, so a rename must neither re-establish the fleet nor refuse a spoken
 * switch resolved before it.
 */
export const REMOTE_ADDRESS_FIELDS = ["host", "user", "port", "socket", "identity", "jump"] as const satisfies readonly (keyof RemoteEndpointDto)[];

/** One of {@link REMOTE_ADDRESS_FIELDS}. */
type RemoteAddressField = (typeof REMOTE_ADDRESS_FIELDS)[number];

/** How the app picks its light/dark palette. What it does is PRD #743's. */
export type AppearanceMode = "system" | "light" | "dark";

/**
 * The `Selection` token that means the local deck, and therefore one of the two
 * words an endpoint id may not be (`LOCAL_SELECTION_TOKEN` in `settings.rs`).
 *
 * The local deck is deliberately **not** a stored row: `Endpoint::local()`
 * resolves it from the platform paths the way every caller did before endpoints
 * existed, so a fresh install has no `[endpoints]` section and still works, and
 * deleting the section gets the local deck back rather than nothing.
 */
export const LOCAL_ENDPOINT_SELECTION = "local";

/**
 * The `Selection` token that means every configured deck at once — PRD #742's
 * fleet — and therefore the other word an endpoint id may not be
 * (`ALL_SELECTION_TOKEN` in `settings.rs`).
 *
 * Reserved on both sides rather than merely recognised here: `all` is a legal
 * id *shape*, so `EndpointId::parse` refuses it case-insensitively and a
 * hand-written `id = "all"` row fails to load. Without that the one stored
 * string would be ambiguous between the fleet and a row somebody named after
 * it.
 */
export const ALL_ENDPOINT_SELECTION = "all";

/** `RemoteEndpoint::DEFAULT_PORT` — what a row with no `port` key means. */
export const DEFAULT_SSH_PORT = 22;

const APPEARANCE_MODES: readonly AppearanceMode[] = ["system", "light", "dark"];

/**
 * How the microphone is started and stopped (PRD #802 M7).
 *
 * One entry today, and that is the truthful shape: PRD #802 ships press-once-
 * to-start / press-once-to-stop and defers hold-to-talk and always-on-with-VAD
 * to D4. Keep identical to `ActivationMode::TOKENS` in
 * `src-tauri/src/settings.rs`.
 */
export const VOICE_ACTIVATION_MODES = ["toggle"] as const;

/**
 * Which WIRE PROTOCOL the command backend speaks (PRD #802 M5, reshaped by its
 * provider work).
 *
 * Commands is API-only, so these name a dialect rather than a transport: both
 * are one HTTPS request to whatever endpoint the user gave, and what differs is
 * the request body and where the answer is read from. Keep identical to
 * `IntentBackend::TOKENS` in `src-tauri/src/settings.rs`.
 *
 * Two agent-CLI backends were here and both were withdrawn, plus the token
 * `remote` that this pair replaced. `opencode` went first, in PRD #802's
 * landed-work security audit: the agent-CLI backend had to run its child with
 * no tools, no hooks, no MCP, no project config and no session on disk, and
 * `opencode run` offers none of those switches. `claude` — the shipped DEFAULT
 * — went with the provider work, because a stage that spends a credential has
 * to let the user choose whose, and a subprocess has no endpoint, model or key
 * to choose. The Rust enum's folding deserializer is why `claude` or `opencode`
 * left in a settings document loads as the default instead of failing;
 * `remote` is mapped explicitly to `anthropic` instead, because it named that
 * API and the key stored for it is that vendor's.
 *
 * **`openai_compatible` is the default**, so one OpenAI key runs both voice
 * stages — Speech's hosted option is OpenAI's too. The order here is the order
 * the select offers, and it is the order the tokens have always had rather
 * than a ranking.
 */
export const VOICE_INTENT_BACKENDS = ["anthropic", "openai_compatible"] as const;

/**
 * Which backend turns speech into text (PRD #802).
 *
 * `local` is the default: a speech container on loopback that takes no key at
 * all, which is what makes voice try-able on the day it ships and keeps the
 * audio on the machine. `off` was here and is gone — a setting whose whole
 * function was to make the feature do nothing, kept only because transcription
 * was believed to have no keyless route. Keep identical to
 * `TranscriptionBackend::TOKENS` in `src-tauri/src/settings.rs`.
 */
export const VOICE_TRANSCRIPTION_BACKENDS = ["local", "remote"] as const;

/**
 * Whether the command backend is shown the names on screen (PRD #1223, audit
 * finding A1). `shared` is the default. Keep identical to
 * `LabelSharing::TOKENS` in `src-tauri/src/settings.rs`.
 */
export const VOICE_LABEL_SHARING = ["shared", "withheld"] as const;

/**
 * Where reading mode's voice comes from (PRD #1497 D9). `auto` is the default.
 * Keep identical to `SpeechSource::TOKENS` in `src-tauri/src/settings.rs`.
 */
export const VOICE_SPEECH_SOURCES = ["auto", "provider", "system"] as const;

/**
 * How reading's provider voice is asked for (issue #2538). `auto` is the
 * default: chat audio at OpenAI's address, the speech endpoint elsewhere.
 * Keep identical to `ReadAloudRoute::TOKENS` in `src-tauri/src/settings.rs`.
 */
export const VOICE_READ_ALOUD_ROUTES = ["auto", "chat_audio", "audio_speech"] as const;

/**
 * What an empty read-aloud model or voice asks for, by route, and the host
 * whose **Auto** route is chat audio (issue #2538). Mirrors
 * `OPENAI_READING_MODEL`, `AUDIO_SPEECH_MODEL`, `DEFAULT_SPEECH_VOICE` and
 * `OPENAI_HOST` in `src-tauri/src/voice/speech.rs`, pinned there by
 * `the_voice_presets_match_the_frontends_copy`. The panel only shows them;
 * Rust decides what is sent.
 */
export const READ_ALOUD_DEFAULTS = {
  chatAudioModel: "gpt-audio-1.5",
  audioSpeechModel: "gpt-4o-mini-tts",
  voice: "alloy",
  openaiHost: "api.openai.com",
} as const;

/**
 * Whether the read-aloud request goes to chat audio for this Commands stage
 * and route: `voice::speech::speech_route`'s choice, for the panel to show the
 * default an empty model field asks for.
 */
export function readAloudIsChatAudio(intent: VoiceStageDto, route: string): boolean {
  if (route === "chat_audio") return true;
  if (route === "audio_speech") return false;
  try {
    return new URL(intent.endpoint).hostname.toLowerCase() === READ_ALOUD_DEFAULTS.openaiHost;
  } catch {
    return false;
  }
}

/**
 * Whether reading is on (PRD #1497 D4). `off` is the default.
 * Keep identical to `ReadingConsent::TOKENS` in `src-tauri/src/settings.rs`.
 */
export const VOICE_READING_CONSENT = ["off", "on"] as const;

/**
 * Whether reading's one-time notice has been shown (decision 5 of 2026-10-09).
 * `pending` is the default. Keep identical to `ReadingNotice::TOKENS` in
 * `src-tauri/src/settings.rs`.
 */
const VOICE_READING_NOTICE = ["pending", "shown"] as const;

/**
 * The bounds and the default for the command stage's answer ceiling.
 *
 * Mirrors `MIN_TOKEN_CEILING`, `MAX_TOKEN_CEILING` and `DEFAULT_TOKEN_CEILING`
 * in `src-tauri/src/model_service.rs`, pinned there by
 * `the_voice_presets_match_the_frontends_copy` for the reason the endpoints and
 * models are: the panel WRITES this value, so a frontend copy that drifted
 * would put a number into `desktop.toml` that this side then refuses — turning
 * a number field into a save error.
 *
 * The default was 256 and was hardwired, which is the defect the field exists
 * to fix: `max_completion_tokens` counts reasoning tokens, so any model that
 * reasons spent the whole ceiling before writing a character.
 */
export const MIN_TOKEN_CEILING = 64;
export const MAX_TOKEN_CEILING = 32768;
export const DEFAULT_TOKEN_CEILING = 4096;

/**
 * Where each backend lives and which model it is asked for, by stage.
 *
 * Mirrors the `*_ENDPOINT` / `*_MODEL` constants in
 * `src-tauri/src/settings.rs`, pinned there by
 * `the_voice_presets_match_the_frontends_copy`. The panel writes a stage's
 * whole preset when the backend changes, because an endpoint belongs to the
 * backend it names: leaving a loopback URL behind after a switch to a hosted
 * service is a setting that cannot work and does not say so.
 */
export const VOICE_STAGE_PRESETS: {
  intent: Record<string, VoiceIntentStageDto>;
  transcription: Record<string, VoiceStageDto>;
} = {
  transcription: {
    local: {
      backend: "local",
      endpoint: "http://127.0.0.1:18000/v1/audio/transcriptions",
      model: "Systran/faster-whisper-tiny.en",
    },
    remote: {
      backend: "remote",
      endpoint: "https://api.openai.com/v1/audio/transcriptions",
      model: "gpt-transcribe",
    },
  },
  intent: {
    anthropic: {
      backend: "anthropic",
      endpoint: "https://api.anthropic.com/v1/messages",
      model: "claude-haiku-4-5",
      max_tokens: DEFAULT_TOKEN_CEILING,
    },
    openai_compatible: {
      backend: "openai_compatible",
      endpoint: "https://api.openai.com/v1/chat/completions",
      model: "gpt-6-luna",
      max_tokens: DEFAULT_TOKEN_CEILING,
    },
  },
};

/**
 * The container the Voice panel tells a user to start for keyless speech.
 *
 * Mirrors `LOCAL_SPEECH_IMAGE` in `src-tauri/src/settings.rs`, pinned there by
 * `the_voice_presets_match_the_frontends_copy`. Pinned to a tag rather than
 * `latest` for the reason any instruction in a product is pinned: the words
 * have to keep working after the upstream tag moves.
 */
export const LOCAL_SPEECH_IMAGE = "ghcr.io/speaches-ai/speaches:0.9.0-rc.3-cpu";

/** Mirrors `VoiceSettings::default()`; what an absent section renders as. */
export const DEFAULT_VOICE_SETTINGS: VoiceSettingsDto = {
  activation: "toggle",
  intent: VOICE_STAGE_PRESETS.intent.openai_compatible,
  transcription: { ...VOICE_STAGE_PRESETS.transcription.local, language: DEFAULT_SPEECH_LANGUAGE },
  labels: "shared",
  speech: "auto",
  read_aloud: { route: "auto", model: null, voice: null },
  reading: "off",
  reading_notice: "pending",
};

/**
 * Which credential the app is being asked about (PRD #802 M4).
 *
 * Keep identical to `SecretId::ALL` in `src-tauri/src/secrets.rs`: these are
 * keychain account names, so a token this side invents names an entry nothing
 * over there reads.
 */
const VOICE_SECRET_IDS = ["voice-intent", "voice-transcription"] as const;

export type VoiceSecretId = (typeof VOICE_SECRET_IDS)[number];

/**
 * What the app knows about one stored credential — a boolean, and never the
 * value (PRD #802 M4).
 *
 * `problem` is `Some` when the answer is "I could not find out", which is NOT
 * the same as "nothing is stored" and must not render as it: a panel that
 * showed *No key stored* for an unreachable keychain would invite the user to
 * type their key again into a store that cannot hold it.
 */
export interface SecretStatusDto {
  stored: boolean;
  problem?: string;
}

/**
 * Which top-level surface a voice command would run against (PRD #802 M6).
 *
 * The three `DeckView` kinds, and the same closed set `commands.toml`'s
 * `screens` column draws from — pinned on the Rust side as `voice::Screen` and
 * by `xtask/linkage-check`'s rule 13, which reads the union in `types.ts` so the
 * table and the app's own type stay in step without a second list.
 */
/** PRD #1401 adds `pull_request`: the in-app pull request browser is open over the screen, which voice treats as a screen of its own (`voice::table::Screen`). */
export type VoiceScreen = "overview" | "agent" | "pull_request";

/**
 * What the New agent dialog's directory browser is showing, declared with an
 * utterance (PRD #1223) — `voice::VoiceDirectories`, and the set a spoken
 * `dir_ref` resolves against.
 *
 * Declared by the webview for the screen's reason: it is `NewAgentDialog`'s
 * component state and lives nowhere else — the deck lists one level per
 * request and keeps none of them. Absent whenever there is nothing on screen to
 * name: the dialog closed, no deck chosen, no listing landed, or a start in
 * flight. `entries` are the children ON SCREEN, after the filter. Every path is
 * one the deck returned.
 */
export interface VoiceDirectoriesDto {
  deckId: string;
  path: string;
  hasParent: boolean;
  entries: { name: string; path: string }[];
  /**
   * PR #1451 round 3, change 4 — present only while voice is on and the rows
   * are split into pages: `entries` is then the page showing, and this names
   * the page and the children on the others (`voice::VoicePaging`).
   */
  paging?: VoicePagingDto;
}

/**
 * A list split into pages while voice is on, as declared to Rust
 * (`voice::VoicePaging`): the page showing, and each item on another page by
 * the name it shows and its page — so a name said for one is refused with its
 * page, never chosen.
 */
interface VoicePagingDto {
  page: number;
  elsewhere: { name: string; page: number }[];
}

/**
 * One row of the New agent dialog's deck step, declared with every utterance
 * (PRD #1223) — `voice::VoiceDeckChoice`. `reason` is the sentence the step
 * shows beside a deck that cannot take a spawn (`deckChoices`), absent when it
 * can. Rust offers the model only the decks without one, and names a deck
 * with one by that reason instead of claiming to preselect it.
 */
export interface VoiceDeckChoiceDto {
  deckId: string;
  reason?: string;
}

/**
 * PRD #1260 — the agent the voice panel is in the dictation mode for, declared
 * with each utterance while the mode is on and absent otherwise —
 * `voice::VoiceDictationTarget`. Its presence is the whole signal: Rust then
 * answers the utterance locally (the reserved phrases, or the words typed
 * whole) and calls no Commands backend.
 */
export interface VoiceDictationTargetDto {
  deckId: string;
  agentId: string;
}

/**
 * PRD #1497 — reading mode and the app's own speech, declared with each
 * utterance — `voice::VoiceReadingState`. `speaking` is whether the app's
 * speech overlapped the recording the utterance came from: while it did, Rust
 * answers only "stop" and "quiet" and drops everything else (D8).
 */
export interface VoiceReadingStateDto {
  reading: boolean;
  speaking: boolean;
}

/**
 * PR #2491 (2026-11-25) — the agent dashboard as it stands, declared with
 * each utterance on it — `voice::VoiceDashboard`: which view shows and whether
 * Needs you only is on. The command model reads it, so "show all cards" turns
 * the filter off while it is on and switches to the Cards view while it is off.
 */
export interface VoiceDashboardDto {
  view: "table" | "cards" | "fleet";
  needsYouOnly: boolean;
}

/**
 * What the New agent dialog shows BESIDES its browser, declared with an
 * utterance while the dialog is open (PRD #1223) — `voice::VoiceNewAgent`.
 *
 * `form` is present only while the form's fields are live — a deck and a
 * directory chosen, no start in flight, and no start confirmation open — and
 * carries the Mode chips and agent entries AS OFFERED: they vary by the
 * deck's capabilities and whether the directory is a project, and a spoken `mode_ref` or `agent_type_ref` resolves against these
 * and nothing else.
 */
export interface VoiceNewAgentDto {
  form?: {
    deckId: string;
    path: string;
    modes: { id: string; label: string }[];
    agentTypes: { id: string; label: string }[];
    /**
     * The chips the dialog knows and withholds on this form — never
     * resolvable, declared so naming one is refused as not offered rather
     * than answered with the nearest chip that is.
     */
    withheldModes?: { id: string; label: string }[];
    /** PR #1451 round 3, change 4 — the Mode row's pages while it pages; `modes` is then the page showing. */
    modePaging?: VoicePagingDto;
  };
}

/**
 * One param of a resolved command, as the Rust side resolved it
 * (`voice::ResolvedParam`).
 *
 * `spoken` is what the MODEL supplied and `value` is what the action is
 * dispatched with. The `kind`s resolve against different things, and the
 * difference is worth knowing before reading either field:
 *
 * * `agent_ref` resolves against **live state** — `spoken` is what the user
 *   called an agent, `value` is that agent's id, and `label` is the name the
 *   deck shows for it.
 * * `deck_ref` resolves against **the observed fleet plus every deck the Deck
 *   selector lists** (PRD #1223, #1195) — `spoken` is what the user called a
 *   deck, `value` is that deck's `deckId`, and `label` is what the overview
 *   calls it ("Local deck", or `user@host`). On `switch_deck` alone `value` is
 *   the selector's stored token instead (`VoiceDispatchTarget.deckSelection`).
 * * `dir_ref` resolves against **the directory browser's children on screen**
 *   ({@link VoiceDirectoriesDto}, PRD #1223) — `spoken` is what the user called
 *   one, `value` is the deck's own path for it, and `label` its `displayName`.
 * * `mode_ref` and `agent_type_ref` resolve against **the New agent form's
 *   Mode chips and agents as offered** ({@link VoiceNewAgentDto}, PRD
 *   #1223) — `value` is the chip's or entry's id, `label` what it shows.
 * * `orchestration_ref` resolves against **the orchestrations among the live
 *   agents**, grouped as the overview's cards are (PRD #1223) — `value` is one
 *   member's agent id, which finds the card even when the daemon reported no
 *   orchestration id, and `label` is the card's title.
 * * `spoken_prefix` resolves against **the transcript** — `spoken` is the
 *   boundary the model marked, the words that introduced a dictation, and
 *   `value` is what the app resolved that boundary to: the rest of the
 *   transcript, verbatim. A boundary that is not genuinely the front of the
 *   transcript never becomes a dispatch at all (`param_unresolved` instead), so
 *   a `value` of this kind is the user's own words or nothing. The model never
 *   supplies text that reaches an agent's prompt.
 *
 * The surface renders neither `spoken` nor `value` as prose: the sentence it
 * shows already names what it needs to, which is what `label` was derived for.
 */
export interface VoiceResolvedParamDto {
  name: string;
  kind: string;
  spoken: string;
  value: string;
  label: string;
  /**
   * On `switch_deck` alone, and only for a remote deck: the address the Deck
   * selector's row had when Rust resolved the switch (PRD #1195,
   * `voice::VoiceDeckIdentity`), which `chooseDeckSelection` compares with the
   * row before writing. Absent for the local deck, which has no remote address.
   */
  deckIdentity?: VoiceDeckIdentityDto;
  /**
   * PRD #1261 — on an offered candidate of a `param_ambiguous` outcome alone,
   * every name the entry answers to, from the same per-kind list Rust's
   * `voice::choice::answer` matches a spoken answer against
   * (`ResolvedParam::names`). `answerChoiceLocally` reads these beside the
   * label, never `value`. Rust omits it when empty.
   */
  names?: string[];
  /**
   * On an `agent_ref`: the deck that agent is on. Set for one chosen by its
   * number on the dashboard (PR #1451 round 3, change 3), whose rows span every
   * deck, and by Rust for one resolved while other daemons' agents were in
   * reach under All daemons (PRD #2374, `ResolvedParam::deck_id`). Absent: the
   * selected deck's agent.
   */
  deckId?: string;
  /**
   * PRD #1666 part 2 (G-fix7) — on an `agent_ref` or `orchestration_ref`: the
   * daemon process that listed the agent `value` names when the utterance was
   * declared, `undefined` for a deck that named none. Never sent by Rust: the
   * voice panel binds it before dispatching (`bindAgentParams`), so the action
   * reaches that process's agent or refuses, never a restarted deck's agent
   * with the same id. The key is absent where the declaration did not list
   * the agent.
   */
  incarnation?: string;
}

/**
 * A `[[endpoints.remote]]` row's address — its {@link REMOTE_ADDRESS_FIELDS} —
 * as Rust read it when resolving a spoken deck switch (PRD #1195). Rust omits
 * an optional field the row does not set, and {@link withDeckIdentityKeys}
 * gives every key back, as `undefined`, on the way in.
 *
 * `identity` and `jump` stay optional, as the row declares them, although that
 * function always sets them: they joined the address after a test typed its
 * identity against the other four, and optional keeps it compiling. The
 * guard it is carried to, `sameDeckIdentity`, compares an absent key and an
 * `undefined` one alike.
 */
export interface VoiceDeckIdentityDto extends Pick<RemoteEndpointDto, RemoteAddressField> {
  user: string | undefined;
  socket: string | undefined;
}

/**
 * {@link VoiceResultDto} with every `deckIdentity` given every
 * {@link VoiceDeckIdentityDto} key, an absent or `null` one as `undefined`.
 * Everything else passes through untouched.
 *
 * The guard that reads it (`sameDeckIdentity`) compares with `===`, so the one
 * spelling of "unset" matters: a `null` would never equal the row's absent
 * field and would refuse every switch to that row.
 */
function withDeckIdentityKeys(result: VoiceResultDto): VoiceResultDto {
  const keyed = (param: VoiceResolvedParamDto): VoiceResolvedParamDto => {
    const identity = param.deckIdentity;
    if (!identity) return param;
    const sent = identity as Partial<Record<RemoteAddressField, unknown>>;
    const deckIdentity = Object.fromEntries(REMOTE_ADDRESS_FIELDS.map((field) => [field, sent[field] ?? undefined])) as unknown as VoiceDeckIdentityDto;
    return { ...param, deckIdentity };
  };
  /* PRD #1261 — a switch offered as a choice carries each candidate's
     identity too, and the chosen one reaches the same guard. */
  if (result.outcome.kind === "param_ambiguous" && result.outcome.candidates) {
    return { ...result, outcome: { ...result.outcome, candidates: result.outcome.candidates.map(keyed) } };
  }
  /* PRD #1184 — and so does a chain's switch step. */
  if (result.outcome.kind === "chain") {
    return { ...result, outcome: { ...result.outcome, steps: result.outcome.steps.map((step) => ({
      ...step,
      params: step.params.map(keyed),
      ...(step.choice ? { choice: { ...step.choice, candidates: step.choice.candidates?.map(keyed) } } : {}),
    })) } };
  }
  if (result.outcome.kind !== "dispatch") return result;
  return { ...result, outcome: { ...result.outcome, params: result.outcome.params.map(keyed) } };
}

/**
 * The closed set of situations one utterance can end in (`voice::VoiceOutcome`).
 *
 * **Every variant carries its own `sentence`, and that sentence is the only
 * thing the surface prints.** The panel never composes wording from `kind`,
 * `action`, `param` or `matches`: Rust renders each situation once, from the
 * table, so two surfaces cannot phrase the same situation differently. The
 * other fields are here because the shape is the wire's, not because the panel
 * reads them — `dispatch` is the one variant it does read, for `invoke` and
 * `params`.
 */
export type VoiceOutcomeDto =
  /*
    PR #1451 round 3 — `thenSubmit` is set on a dictation dispatch made in
    typing mode whose utterance ended with a separate send sentence ("… Send
    it."): the panel types `params`' text and then presses Enter, once that
    write has landed. Absent everywhere else.
  */
  | { kind: "dispatch"; transcript: string; action: string; invoke: string; params: VoiceResolvedParamDto[]; sentence: string; thenSubmit?: boolean }
  | { kind: "unavailable"; transcript: string; action: string; hint: string; sentence: string }
  | { kind: "no_match"; transcript: string; sentence: string }
  | { kind: "unknown_action"; transcript: string; action: string; sentence: string }
  | { kind: "action_ungrounded"; transcript: string; action: string; sentence: string }
  | { kind: "param_missing"; transcript: string; action: string; param: string; sentence: string }
  | { kind: "param_unresolved"; transcript: string; action: string; param: string; spoken: string; sentence: string }
  /*
    PRD #1261 — `candidates` is the tie as something to choose from, in the
    order offered, and `params`, `invoke` and `reports` are what a chosen one is
    dispatched with and reported as. Empty `candidates` means no choice is
    offered (a tie beyond `VOICE_CHOICE_MAX`), and the four are optional
    because a fixture written before them carries none.
  */
  | { kind: "param_ambiguous"; transcript: string; action: string; invoke?: string; param: string; spoken: string; matches: string[]; candidates?: VoiceResolvedParamDto[]; params?: VoiceResolvedParamDto[]; reports?: string[]; sentence: string }
  | { kind: "resolution_failed"; transcript: string; detail: string; sentence: string }
  | { kind: "transcription_failed"; detail: string; sentence: string }
  /** PRD #1497 D8 — heard while the app was speaking and not a way of
      silencing it: nothing ran and nothing was sent anywhere. */
  | { kind: "dropped"; transcript: string; sentence: string }
  /** PRD #1184 — an utterance answered as two or three steps that the app
      would not run: a chain rule refused it, or one of its steps could not
      run on the screen the earlier steps would leave. Nothing ran. */
  | { kind: "chain_refused"; transcript: string; sentence: string }
  /** PRD #1184 — two or three steps that passed every check, run in order by
      the panel (`runChain`). `sentence` reports them all; a step that cannot
      run when its turn comes stops the chain, and the panel says which. */
  | { kind: "chain"; transcript: string; steps: VoiceChainStepDto[]; sentence: string };

/**
 * PRD #1184 — one step of a `chain` outcome: a dispatch, the user's words for
 * it (`said`, quoted when it stops the chain) and the screen it was judged on,
 * which the panel holds the screen to before running any step after the first.
 */
interface VoiceChainStepDto {
  said: string;
  action: string;
  invoke: string;
  params: VoiceResolvedParamDto[];
  sentence: string;
  screen: VoiceScreen;
  /** A step that matched several things: the numbered choice the chain
      pauses on when this step's turn comes. At most one step carries one. */
  choice?: Extract<VoiceOutcomeDto, { kind: "param_ambiguous" }>;
}

/**
 * One utterance's outcome, plus what it cost (`voice::VoiceResult`).
 *
 * `resolveMs` is `null` when no backend was called — silence short-circuits
 * before the call — and the surface renders **no** timing for it rather than
 * `0 ms`, which would claim a measurement nobody took. `backend` is present
 * either way, because it names what *would* have answered.
 */
export interface VoiceResultDto {
  outcome: VoiceOutcomeDto;
  resolveMs: number | null;
  backend: string;
}

/** What the microphone is doing (`voice::CaptureState`). */
type VoiceCaptureState = "idle" | "recording" | "transcribing" | "done" | "failed";

/**
 * What the webview is told about the microphone (`lib.rs`'s `VoiceStatus`).
 *
 * `available` is **always true from the Tauri app** since `Speech = off` went:
 * every speech backend it ships can run, so no settings document can turn the
 * stage off, and *nothing is set up* is reported where it bites instead — as a
 * `not_configured` transcription outcome naming the container to start or the
 * key to paste. Two other runtimes still answer `false`: one with no microphone
 * verbs at all, and the browser fixture, which has no Rust side to transcribe
 * with. The panel renders the Voice button either way — neither hidden nor
 * disabled, because a control that is not there says nothing and a greyed-out
 * one reads as a fault. What `false` changes is what the press does: it reports
 * `VOICE_UNAVAILABLE`, naming Settings → Voice, rather than turning voice on.
 *
 * `capped` is why the panel polls this between a start and a stop. From the
 * user's side the microphone simply stopped, and a surface that did not know
 * why would go on rendering *listening…* over a closed device.
 */
/**
 * One command as the discovery overlay lists it (PRD #802 D7).
 *
 * The **same** shape `desktop_voice_commands` hands the intent backend —
 * `voice::AnnotatedCommand`, field for field — because the overlay's
 * requirement is that it be generated from the table rather than maintained
 * beside it. A prettier projection for the webview would be that maintained
 * list under a better name, and the wordings would part company the first time
 * a row changed.
 *
 * `unavailable_hint` keeps its Rust spelling for the same reason: this struct
 * carries no `rename_all`, so what arrives is what Rust sends. Renaming it here
 * would be a translation layer with one member and one job, which is a place
 * for a mistake to live.
 *
 * So `description` is a PROMPT. It is written for a model, and it reads as one;
 * the trade is stated at `desktop_voice_commands` and at `commands.toml`'s own
 * column.
 */
export interface VoiceCommandDto {
  id: string;
  description: string;
  /** Whether the screen this was asked for can run it. */
  callable: boolean;
  unavailable_hint: string;
  params: { name: string; kind: string }[];
}

/**
 * How reading mode's next sentence is to be spoken (PRD #1497 D9), as
 * `desktop_voice_speech_plan` answers: `voice::speech::SpeechPlan`, field for
 * field.
 */
export type SpeechPlanDto =
  | { kind: "provider"; fallbackToSystem: boolean }
  | { kind: "system" }
  | { kind: "unavailable"; reason: string };

export interface VoiceStatusDto {
  state: VoiceCaptureState;
  capturedMs: number;
  maxMs: number;
  capped: boolean;
  /**
   * Whether anybody has SPOKEN since this recording opened — PRD #802's
   * dictation countdown, and the only field on this status that can answer it.
   *
   * `capturedMs` counts audio rather than speech, so it grows in a silent room;
   * `state: "done"` arrives only after the silence hold past the end of a
   * sentence, which for a long one is well after a five-second countdown would
   * have fired. So a surface waiting to send what it has typed reads THIS to
   * know the user is still talking.
   *
   * **Optional because a producer may not report it, and absence means exactly
   * that** — not "nobody is speaking". Both shipped bridges send it: the Tauri
   * one flattens `voice::CaptureStatus`, which carries it, and the browser
   * fixture sets it. A runtime that omits it is one that does no speech
   * detection, and dictation against such a runtime falls back to the timer
   * alone.
   */
  speech?: boolean;
  available: boolean;
  /**
   * Which transcriber would answer — `TranscriptionBackend::as_token`, which
   * is the same vocabulary the document and the Voice panel use.
   *
   * **It was typed `"off" | "remote"`, and `off` has not been on this wire
   * since PRD #802's provider work deleted the variant** — `voice_status` in
   * `lib.rs` reads the settings token, and the settings token is `local` or
   * `remote`. The union therefore named a value nothing could send and omitted
   * the one that is sent by default, which is worse than a plain `string`:
   * `backend === "off"` type-checked and could never be true.
   */
  backend: "local" | "remote";
}

/**
 * The closed set of situations transcribing one utterance can end in
 * (`voice::TranscriptionOutcome`).
 *
 * Four rather than two, and the two additions are the point: `not_configured`
 * is neither a transcript nor a failure, and neither is `silent`. Rendering
 * either as an error is the mistake calling `off` a product statement exists to
 * avoid. A noise ends a segment far more often than a sentence does, and a
 * whisper-family model handed the quiet room that follows answers with its own
 * training artefacts; refusing to call one is what stops the report claiming
 * the user said something they did not.
 *
 * **`silent` carries a `detail` and this comment used to say it carried none,
 * "because there is nothing to diagnose".** PRD #802's product owner met that
 * outcome with a real microphone, about words he had said, and its sentence
 * named no threshold and no measurement — so a quiet input, a short utterance
 * and a bug were indistinguishable from outside the app. The `detail` is the
 * measurement behind the sentence (`voice::transcribe::not_enough_speech`) and
 * is about the AUDIO, never about the device.
 *
 * Only `heard` continues the pipeline. `VoiceControlPanel` branches on that one
 * kind and prints `sentence` for every other, so a fifth situation would render
 * correctly here and cost no resolver call.
 */
export type VoiceTranscriptionOutcomeDto =
  | { kind: "heard"; transcript: string; sentence: string }
  | { kind: "not_configured"; detail: string; sentence: string }
  | { kind: "silent"; detail: string; sentence: string }
  | { kind: "failed"; detail: string; sentence: string };

/**
 * One recording's transcription, plus what it cost
 * (`voice::VoiceTranscription`).
 *
 * The mirror of {@link VoiceResultDto} for the stage in front of it: a user who
 * waited six seconds is owed the split between transcribing and resolving, so
 * each stage reports its own number.
 */
export interface VoiceTranscriptionDto {
  outcome: VoiceTranscriptionOutcomeDto;
  transcribeMs: number | null;
  backend: string;
  audioMs: number;
}

/**
 * Mirrors `DesktopSettings::default()`; used when nothing is stored yet.
 *
 * No `endpoints` key, deliberately: the Rust default is `None`, TOML omits it,
 * and a default `{ remote: [], selection: "local" }` here would be the exact
 * fabrication that deletes a user's decks.
 */
export const DEFAULT_DESKTOP_SETTINGS: DesktopSettingsDto = {
  version: 1,
  appearance: { mode: "system" },
  zoom: { level: DEFAULT_ZOOM },
};

/**
 * The fixture bridge's settings key.
 *
 * Deliberately NOT run through `modeScopedKey`: a theme choice is global, and
 * PRD #803 says so. There is no live-mode counterpart to collide with — the
 * live bridge keeps settings in `desktop.toml` and never reads localStorage —
 * so the key exists only so a `pnpm dev` + `?fixture=1` preview survives a
 * reload.
 */
export const FIXTURE_SETTINGS_KEY = "dot-agent-deck.desktop-settings";

/** The fingerprint of a document that declares no `[endpoints]` section. */
const UNSPECIFIED_ENDPOINTS = "unspecified";

/**
 * The `[endpoints]` section as one comparable string (PRD #742 M4).
 *
 * What it answers is "could this document have changed which decks the app
 * observes", and the whole section is the honest answer to that: the selection
 * decides whether the fleet is one deck or all of them, and each row's address
 * fields decide which deck a row IS — a changed `socket`, `identity` or `jump`
 * names a different daemon or a different route to it, which is exactly the
 * distinction `EndpointIdentity` was introduced for on the Rust side.
 *
 * It is deliberately coarse in one direction: a row edited from one unreachable
 * address to another re-establishes the fleet for nothing. That costs one
 * handshake against a deck the user is actively editing, which is the cheapest
 * possible moment to spend one.
 *
 * `JSON.stringify` over fields this module names in this order, so the answer
 * does not depend on the key order the crate happened to serialise.
 */
function endpointsFingerprint(settings: DesktopSettingsDto): string {
  const endpoints = settings.endpoints;
  // `undefined` is UNSPECIFIED and never empty — see `DesktopSettingsDto`. A
  // document that says nothing about the section left whatever is on disk
  // exactly where it was, so it cannot have changed which decks are observed.
  if (!endpoints) return UNSPECIFIED_ENDPOINTS;
  return JSON.stringify([
    endpoints.selection,
    endpoints.remote.map((row) => [row.id, ...REMOTE_ADDRESS_FIELDS.map((field) => row[field])]),
  ]);
}

/**
 * Coerce anything read back from storage into a valid document. An unknown
 * appearance value falls back to the default rather than propagating, matching
 * `AppearanceMode::from_str_lossy` on the Rust side.
 */
export function normalizeDesktopSettings(value: unknown): DesktopSettingsDto {
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const appearance = typeof record.appearance === "object" && record.appearance !== null
    ? record.appearance as Record<string, unknown>
    : {};
  const mode = APPEARANCE_MODES.find((candidate) => candidate === appearance.mode) ?? DEFAULT_DESKTOP_SETTINGS.appearance.mode;
  // The zoom section is absent from every document written before PRD #744,
  // which is every document on disk today. `clampZoom` answers the default for
  // an absent, corrupt or off-ladder value alike, so there is no separate
  // missing-section branch — and it is the same snapping `ZoomLevel::snap`
  // performs Rust-side, so the two ends cannot disagree about what is stored.
  const zoom = typeof record.zoom === "object" && record.zoom !== null
    ? record.zoom as Record<string, unknown>
    : {};
  return {
    version: typeof record.version === "number" && Number.isFinite(record.version) ? record.version : DEFAULT_DESKTOP_SETTINGS.version,
    appearance: { mode },
    endpoints: normalizeEndpointSettings(record.endpoints),
    voice: normalizeVoiceSettings(record.voice),
    zoom: { level: clampZoom(zoom.level) },
    questions: normalizeQuestionSettings(record.questions),
    revision: settingsRevision(record.revision),
  };
}

/** A revision the core stamped, kept only when it is one (issue #2663). */
function settingsRevision(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

/**
 * Coerce the `[questions]` section (issue #2075), **preserving absence** for
 * `normalizeVoiceSettings`' reason. A present section is rebuilt field by
 * field; a `notify` that is not a whole number of minutes from 0 to the `u32`
 * ceiling reads as the default, as Rust's deserializer would refuse it.
 */
function normalizeQuestionSettings(value: unknown): QuestionSettingsDto | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const notify = (value as Record<string, unknown>).notify;
  const valid = typeof notify === "number" && Number.isInteger(notify) && notify >= 0 && notify <= 0xffff_ffff;
  return { notify: valid ? notify : DEFAULT_QUESTION_NOTIFY_AFTER_MINUTES };
}

/**
 * Coerce the `[voice]` section, **preserving absence** (PRD #802 M4).
 *
 * The same shape as `normalizeEndpointSettings` and for the same reason:
 * `undefined` in, `undefined` out, because `normalizeDesktopSettings` builds a
 * fresh object with a fixed key set and a section this function fabricated
 * would be merged over the user's file by `desktop_set_settings`. A section
 * that IS present is rebuilt field by field — no spread, which
 * `xtask/linkage-check` refuses here for the credential reason the parent has
 * one.
 *
 * An unrecognised token falls back to this build's default rather than
 * propagating, matching the folding deserializers on the Rust side. The cost is
 * the same one those carry and is worth knowing: a token a NEWER build wrote is
 * replaced rather than preserved.
 */
function normalizeVoiceSettings(value: unknown): VoiceSettingsDto | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const activation = VOICE_ACTIVATION_MODES.find((candidate) => candidate === record.activation)
    ?? DEFAULT_VOICE_SETTINGS.activation;
  const labels = VOICE_LABEL_SHARING.find((candidate) => candidate === record.labels)
    ?? DEFAULT_VOICE_SETTINGS.labels;
  const speech = VOICE_SPEECH_SOURCES.find((candidate) => candidate === record.speech)
    ?? DEFAULT_VOICE_SETTINGS.speech;
  const readAloud = normalizeVoiceReadAloud(record.read_aloud);
  const reading = VOICE_READING_CONSENT.find((candidate) => candidate === record.reading)
    ?? DEFAULT_VOICE_SETTINGS.reading;
  const readingNotice = VOICE_READING_NOTICE.find((candidate) => candidate === record.reading_notice)
    ?? DEFAULT_VOICE_SETTINGS.reading_notice;
  return {
    activation,
    intent: normalizeVoiceIntentStage(record.intent),
    transcription: normalizeVoiceTranscriptionStage(record.transcription),
    labels,
    speech,
    read_aloud: readAloud,
    reading,
    reading_notice: readingNotice,
  };
}

/**
 * The read-aloud section (issue #2538), rebuilt key by key for the parent's
 * reason. An unknown route folds to `auto`, as Rust's `ReadAloudRoute` folds
 * it; the model and the voice are carried through as written, or `null` for
 * the route's default, since Rust is the boundary that refuses a bad one.
 */
function normalizeVoiceReadAloud(value: unknown): VoiceReadAloudDto {
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const route = VOICE_READ_ALOUD_ROUTES.find((candidate) => candidate === record.route)
    ?? DEFAULT_VOICE_SETTINGS.read_aloud.route;
  return {
    route,
    model: typeof record.model === "string" && record.model ? record.model : null,
    voice: typeof record.voice === "string" && record.voice ? record.voice : null,
  };
}

/**
 * One stage, rebuilt key by key — never spread, for the parent's reason.
 *
 * An unrecognised backend token falls back to this build's default, matching
 * the folding deserializer Rust-side. The endpoint and the model do **not**
 * fold: they are free-form on this side and are carried through as written,
 * because coercing an endpoint is how a user's own URL silently becomes
 * somebody else's service. Rust refuses an invalid one at the document seam
 * with a diagnostic the settings footer shows, which is the version of that
 * outcome a person can act on.
 *
 * A stage that is absent or not an object — which is what a document written
 * before the stages were nested looks like — becomes the preset for whichever
 * backend ends up chosen, so an older document upgrades rather than failing.
 */
function normalizeVoiceStage(
  value: unknown,
  backends: readonly string[],
  fallback: VoiceStageDto,
  presets: Record<string, VoiceStageDto>,
): VoiceStageDto {
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const backend = backends.find((candidate) => candidate === record.backend) ?? fallback.backend;
  const preset = presets[backend] ?? fallback;
  return {
    backend,
    endpoint: typeof record.endpoint === "string" && record.endpoint ? record.endpoint : preset.endpoint,
    model: typeof record.model === "string" && record.model ? record.model : preset.model,
  };
}

/**
 * The speech stage, which is `normalizeVoiceStage` plus the language (issue
 * #1458). Rebuilt key by key for the parent's reason. A language this build
 * does not offer folds to English, as Rust's `SpeechLanguage` folds it — so a
 * document that names none, which is every one written before the setting,
 * reads as the English pin it always had.
 */
function normalizeVoiceTranscriptionStage(value: unknown): VoiceTranscriptionStageDto {
  const stage = normalizeVoiceStage(
    value,
    VOICE_TRANSCRIPTION_BACKENDS,
    DEFAULT_VOICE_SETTINGS.transcription,
    VOICE_STAGE_PRESETS.transcription,
  );
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const language = SPEECH_LANGUAGE_TOKENS.find((candidate) => candidate === record.language)
    ?? DEFAULT_SPEECH_LANGUAGE;
  return {
    backend: stage.backend,
    endpoint: stage.endpoint,
    model: stage.model,
    language,
  };
}

/**
 * The command stage, which is `normalizeVoiceStage` plus the answer ceiling.
 *
 * Rebuilt key by key rather than spread over the base, for the parent's
 * credential reason: a spread here would carry an undeclared field into the
 * document exactly as one in the parent would.
 *
 * The ceiling is coerced to an integer inside the bounds and otherwise falls
 * back to the chosen backend's preset. That is the opposite of what the
 * endpoint and the model do — they are carried through as written, because
 * coercing an endpoint is how a user's own URL silently becomes somebody
 * else's service. A number has no such hazard: there is no third party for a
 * ceiling to point at, and a value Rust would refuse costs the whole `[voice]`
 * section rather than the one field. Rust is still the boundary; this is the
 * webview declining to send a number it already knows is out of range.
 */
function normalizeVoiceIntentStage(value: unknown): VoiceIntentStageDto {
  const stage = normalizeVoiceStage(
    value,
    VOICE_INTENT_BACKENDS,
    DEFAULT_VOICE_SETTINGS.intent,
    VOICE_STAGE_PRESETS.intent,
  );
  const preset = VOICE_STAGE_PRESETS.intent[stage.backend] ?? DEFAULT_VOICE_SETTINGS.intent;
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const raw = record.max_tokens;
  const inRange = typeof raw === "number" && Number.isInteger(raw)
    && raw >= MIN_TOKEN_CEILING && raw <= MAX_TOKEN_CEILING;
  return {
    backend: stage.backend,
    endpoint: stage.endpoint,
    model: stage.model,
    max_tokens: inRange ? raw as number : preset.max_tokens,
  };
}

/**
 * Coerce the `[endpoints]` section, **preserving absence** (PRD #741 M7).
 *
 * This is the frontend half of the pin `a_client_that_cannot_render_endpoints_cannot_delete_them`
 * makes Rust-side, and getting it wrong is silent data loss rather than a
 * visible bug. `normalizeDesktopSettings` builds a fresh object with a fixed key
 * set — that fixed set is itself a credential guard, so it is not going away —
 * which means a section this function does not read is gone before any panel
 * spreads the document, and `desktop_set_settings` then merges the decoded
 * struct over the file. Returning `{ remote: [], selection: "local" }` for an
 * absent section would therefore delete every remote deck the user had, on a
 * save triggered by changing the theme.
 *
 * So: `undefined` in, `undefined` out. A section that IS present is rebuilt
 * field by field — no spread, for the same credential-guard reason the parent
 * has none — and a row missing a `host` or an `id` is dropped rather than
 * repaired, because those two are what make a row a row and Rust would refuse
 * the whole document over one of them.
 */
function normalizeEndpointSettings(value: unknown): EndpointSettingsDto | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const rows = Array.isArray(record.remote) ? record.remote : [];
  const remote: RemoteEndpointDto[] = [];
  for (const entry of rows) {
    const row = normalizeRemoteEndpoint(entry);
    if (row) remote.push(row);
  }
  return {
    remote,
    selection: typeof record.selection === "string" && record.selection ? record.selection : LOCAL_ENDPOINT_SELECTION,
  };
}

/** One row, rebuilt key by key. `undefined` for anything that is not a row. */
function normalizeRemoteEndpoint(value: unknown): RemoteEndpointDto | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const host = typeof record.host === "string" ? record.host : "";
  const id = typeof record.id === "string" ? record.id : "";
  if (!host || !id) return undefined;
  const optional = (key: string): string | undefined => {
    const raw = record[key];
    return typeof raw === "string" && raw ? raw : undefined;
  };
  // Issue #1426: `null` is carried as `null` rather than dropped, because it is
  // what the crate sends for a row with no usable name and a round trip should
  // hand it back the way it came. Assigned rather than spread in: a spread here
  // is what the settings-secret guard refuses.
  const name = typeof record.name === "string" && record.name ? record.name : record.name === null ? null : undefined;
  return {
    host,
    id,
    identity: optional("identity"),
    jump: optional("jump"),
    name,
    name_digest: optional("name_digest"),
    port: typeof record.port === "number" && Number.isInteger(record.port) && record.port > 0 && record.port <= 65535 ? record.port : DEFAULT_SSH_PORT,
    socket: optional("socket"),
    user: optional("user"),
  };
}

/**
 * The settings document plus where it lives, as `desktop_get_settings` returns
 * it (PRD #803).
 *
 * `path` is absent in the browser preview, which has no filesystem at all —
 * `FixtureDeckBridge` keeps settings in `localStorage`. The settings surface
 * says so in as many words rather than printing a plausible-looking path for a
 * file that does not exist.
 */
export interface DesktopSettingsSnapshotDto {
  settings: DesktopSettingsDto;
  path?: string;
  /**
   * Why `settings` is this build's defaults rather than the user's document
   * (issue #1072), when it is.
   *
   * A whole sentence, ready to render: what is wrong, where in the file, and
   * that nothing will be written over it meanwhile. Absent means the document
   * loaded — the Rust side omits the key entirely rather than sending an empty
   * string, so there is nothing to compare against.
   *
   * It is a **locator** (`line 3, column 9`) plus fixed prose and never a byte
   * of the document or a filesystem path, which is the same rule the parse
   * diagnostic follows and for the same reason (issue #827): `toml`'s own error
   * echoes the offending value. The path is carried beside it, in `path`.
   *
   * Present also means **saving is refused**: the app will not publish its
   * defaults over a document it could not read.
   */
  problem?: string;
}

/**
 * The twelve states a `Test connection` can end in (PRD #741 M10).
 *
 * Mirrors `EndpointTestState` in `desktop/src-tauri/src/endpoint_test.rs`, which
 * is the authority. Not one of them is "failed": "your ssh config has never seen
 * this host's key" and "the deck over there is not running" and "this build and
 * that daemon disagree about the wire" are three different things for a user to
 * do next.
 */
type EndpointTestState =
  | "unknown_deck"
  | "ssh_unavailable"
  | "no_remote_socket"
  | "host_unreachable"
  | "host_key_unverified"
  | "auth_failed"
  | "transport_failed"
  | "deck_not_answering"
  | "handshake_refused"
  | "protocol_refused"
  | "contract_differs"
  | "reachable";

/** What `desktop_test_endpoint` reports. Every text field is already scrubbed. */
export interface EndpointTestReportDto {
  endpointId: string;
  deck: string;
  state: EndpointTestState;
  /**
   * Whether `state` means the deck is usable right now. Carried rather than
   * derived here, so the twelve-way classification stays in one place.
   */
  ok: boolean;
  message: string;
  /** A command to run, when there is one — today only the host-key state. */
  remedy?: string;
  /** ssh's own words, when there were any. */
  detail?: string;
  /**
   * A socket path the probe learned, present only when a daemon then answered
   * the handshake there, whatever the verdict (issue #2663). The panel writes
   * it into a row that has none.
   */
  discoveredSocket?: string;
  /**
   * Whether `forwards` and `knownHosts` are answers or absences. `false` means
   * the one `ssh -G` resolution behind both did not run or could not be read,
   * which is **not** the same claim as "there are none" — so the panel must not
   * render it as one, and must not render it as nothing either.
   */
  disclosureKnown: boolean;
  /**
   * What this deck's tunnel inherits from the user's own ssh config.
   *
   * Complete as of PRD #741 final audit F1: a forward line whose value `ssh -G`
   * printed unquoted — a path with a space is enough — is reported as
   * unreadable rather than dropped, so this is never quietly shorter than the
   * user's config.
   */
  forwards: string[];
  /**
   * Where ssh resolved the host keys it checks this deck against (PRD #741
   * final audit F2). The tunnel forces the host-key *check* and inherits the
   * *trust anchor*, so this is the only place a user can see which one their
   * config chose.
   *
   * Additive context, never a claim: empty means ssh named no source, and the
   * panel renders nothing rather than asserting there is none.
   */
  knownHosts: string[];
  clientProtocolVersion: number;
  serverProtocolVersion?: number;
  clientBuildVersion: string;
  daemonBuildVersion?: string;
  runningAgentCount?: number;
}

/** Coerce a `desktop_get_settings` reply into a valid snapshot. */
function normalizeDesktopSettingsSnapshot(value: unknown): DesktopSettingsSnapshotDto {
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const settings = normalizeDesktopSettings(record.settings);
  return {
    // Issue #2663: the core stamps a load's revision on the snapshot; the
    // window reads it off the document, as every other reply carries it.
    settings: settings.revision === undefined ? { ...settings, revision: settingsRevision(record.revision) } : settings,
    path: typeof record.path === "string" && record.path ? record.path : undefined,
    problem: typeof record.problem === "string" && record.problem ? record.problem : undefined,
  };
}

/** Low-volume lifecycle payload emitted as `desktop://terminal-state`. */
export interface DesktopTerminalStateDto {
  sessionId: string;
  agentId: string;
  generation: number;
  state: "attached" | "end" | "error";
  message?: string;
}

/** Exact tagged payload accepted by the Tauri `desktop_run_action` command. */
type DesktopRunActionDto =
  | { type: "refresh" }
  | { type: "bootstrap"; startIfMissing?: boolean }
  | { type: "start_agent"; deckId: string; command?: string; cwd?: string; displayName?: string; rows?: number; cols?: number; authoringKind?: "schedule" | "dispatcher" | "add-deck"; runsIn?: "local" | "substrate" }
  | { type: "start_orchestration"; deckId: string; path: string; orchestration: string; displayTitle?: string; configRevision?: string; rows?: number; cols?: number }
  /* PRD #2662 M5b: with `work: "discard"`, `discard` names the agents whose loss the person was shown; the stop of any other agent in Substrate on a project still saves its work first. */
  | { type: "stop_agent"; deckId: string; agentId: string; incarnation?: string; keepWorktree?: boolean; work?: ClosingWork; discard?: string[] }
  | { type: "stop_orchestration"; deckId: string; roles: { agentId: string; name: string; incarnation?: string }[]; keepWorktree?: boolean; work?: ClosingWork; discard?: string[] }
  | { type: "attach_terminal"; agentId: string; onOutput: import("@tauri-apps/api/core").Channel<ArrayBuffer>; incarnation?: string }
  | { type: "detach_terminal"; sessionId: string }
  | { type: "stop_daemon"; deckId: string; force?: boolean }
  | { type: "allow_build_mismatch"; deckId?: string };

/**
 * PRD #742 M4: the listener takes the WHOLE fleet, never one deck's snapshot.
 *
 * It used to take one, and that was the shape the last-wins flicker came out
 * of: with `Selection::All` the desktop crate runs one watcher per observed
 * deck, each coalescing on its own 150 ms window, so N snapshots arrive per
 * window and a single-snapshot listener renders whichever landed last. The
 * bridge folds them into a fleet keyed by deck instead, and hands the listener
 * the fold — so an arriving snapshot updates ITS deck and leaves the others
 * exactly where they were.
 */
type FleetListener = (fleet: DeckFleet) => void;
type WorktreeKeptListener = (notice: import("./worktreeClose").WorktreeKeptNotice) => void;
type TerminalListener = (event: TerminalChunk) => void;

/**
 * PRD #882 — one applied-geometry push: the agent, its grid, the deck its
 * session was created against, and (PRD #1666 part 2, G-fix7) the daemon
 * process that session was attached to. The runtime caches the grid under the
 * bound pair, so a restarted deck's agent with the same id never inherits the
 * previous process's grid.
 */
export type TerminalGeometryListener = (agentId: string, rows: number, cols: number, deckId?: string, incarnation?: string) => void;
type Unsubscribe = () => void;

interface PendingTerminalAttachment {
  lifecycle: number;
  /** The deck the attach is for, so a teardown of that deck alone can cancel it (issue #1073). */
  deckId: string;
  /** Set when that teardown cancelled this attempt: its late failure is not the pane's error to show. */
  cancelled?: boolean;
  channel: import("@tauri-apps/api/core").Channel<ArrayBuffer>;
  output: Uint8Array[];
  stateEvents: DesktopTerminalStateDto[];
  session?: TerminalAttachResult;
  activated: boolean;
}

/**
 * PRD #1541 — a terminal write whose precondition answered false when its
 * turn came, so nothing was written (see {@link DeckBridge.sendTerminalInput}).
 */
export class TerminalInputCancelled extends Error {
  constructor() {
    super("Nothing was sent — the write was called off before it went out.");
    this.name = "TerminalInputCancelled";
  }
}

export interface DeckBridge {
  readonly mode: RuntimeMode;
  /**
   * Establish the fleet and answer every deck the app is observing, SELECTED
   * DECK FIRST (PRD #742 M4).
   *
   * It answered one `DeckSnapshot` until M4, which is where "one deck" was
   * baked into the CONTRACT rather than merely into the data — a bridge whose
   * only snapshot verb returns one deck cannot express a fleet however
   * multi-deck the wire underneath it becomes.
   *
   * **It also RESETS fleet membership**, and that is the half worth knowing
   * before calling it. The desktop crate pushes a per-deck snapshot but no
   * "this deck left the fleet" event, so the set of decks the bridge knows
   * about is the set seen since the last connect. Everything that can change
   * which decks are observed therefore goes through here: app start, the
   * dashboard's Refresh, and a settings save that touched `[endpoints]` (see
   * `saveSettings`). One deck's own Reconnect does NOT: that is
   * {@link reconnectDeck}.
   */
  connect(): Promise<DeckFleet>;
  /**
   * Reconnect ONE deck, named by its id, and answer the fleet with that deck's
   * fresh snapshot folded in (issue #1994).
   *
   * What a deck's own Reconnect button calls — its banner's, its empty
   * screen's, its dashboard section's. It used to call {@link connect}, so one
   * deck's button reset the whole fleet around the SELECTED deck: every other
   * deck dropped off the screen until its watcher reported again, and the deck
   * whose button it was was never reconnected at all unless it was the
   * selected one. This touches the named deck alone and leaves every other
   * deck as it is, as the TUI's reconnect leaves every daemon but its own.
   */
  reconnectDeck(deckId: string): Promise<DeckFleet>;
  subscribe(onFleet: FleetListener, onTerminal: TerminalListener, onWorktreeKept?: WorktreeKeptListener): Promise<Unsubscribe>;
  previewWorktreeClose: import("./worktreeClose").WorktreeClosePreview;
  runAction(action: DeckAction): Promise<DeckActionResult>;
  /**
   * Type into one agent's terminal, named by the composite `(deckId, agentId)`.
   *
   * PRD #1105's cross-deck pane. It took a bare `agentId` and resolved the
   * frontend session keyed by it, which under two attached same-id agents
   * routed the keystrokes to whichever deck's session happened to be in the
   * map — the write half of issue
   * [#1116](https://github.com/vfarcic/dot-agent-deck/issues/1116)'s open item
   * 2. The target is matched BY VALUE (see {@link AgentTarget}); an
   * unattached target rejects rather than writing anywhere.
   *
   * PRD #1541 — `precondition`, when given, is asked once, immediately before
   * the write is handed to the daemon (after every earlier write to the same
   * terminal has settled). Answering false writes nothing and rejects with
   * {@link TerminalInputCancelled}; later input to that terminal is not held
   * up by it. Voice's prompt commands use it so a key accepted for a turn,
   * a typing mode or a prompt that has since changed is never sent late.
   */
  sendTerminalInput(target: AgentTarget, data: string, precondition?: () => boolean): Promise<void>;
  /** This pane's measured grid, for the agent named by the composite identity. */
  resizeTerminal(target: AgentTarget, cols: number, rows: number): Promise<void>;
  /**
   * PRD #882 — subscribe to the geometry the daemon has APPLIED for an agent,
   * replaying anything already known, and return an unsubscribe function.
   *
   * The replay matters: an agent can be constrained by another client long
   * before a tile here mounts, and the push that said so is not repeated.
   *
   * `deckId` is the deck the SESSION THIS GEOMETRY BELONGS TO was created
   * against — never whichever deck is selected when the event lands (PRD
   * #1105's security audit, and issue #1116's open item 4). Agent ids collide
   * across decks, so a listener that caches by bare id applies one machine's
   * grid to another's namesake, and a stamp read from mutable current selection
   * defeats a composite cache with a confidently wrong producer.
   */
  onTerminalGeometry(listener: TerminalGeometryListener): () => void;
  /**
   * Scale the whole window, terminals included (PRD #744).
   *
   * Applying only, never persisting — the level is written through
   * `saveSettings` behind a coalescer, because a held key would otherwise
   * rewrite `desktop.toml` once per key repeat. Resolves to the level actually
   * applied, i.e. the caller's level snapped to the ladder.
   *
   * The seam is on `DeckBridge` rather than on `TauriDeckBridge` alone so that
   * fixture mode's no-op is structural: `FixtureDeckBridge` never imports
   * `@tauri-apps/api/core`, so a browser preview cannot reach a webview even by
   * mistake.
   */
  setZoom(level: number): Promise<number>;
  /** The desktop app's own settings document, and where it lives (PRD #803). Never rejects. */
  getSettings(): Promise<DesktopSettingsSnapshotDto>;
  /**
   * Persist the whole document and resolve with what was written.
   *
   * `base` is the document the edit was made against — what the window showed
   * when the user changed something. With it, only what differs between `base`
   * and `settings` is written, and every other field keeps what the file holds
   * now, so another app window's save or a hand edit since this window loaded is
   * not overwritten by this window's stale copy (issue #828). The resolved
   * document is the file as written, so it carries such an edit back.
   *
   * PRD #742 M4: a write that changed the `[endpoints]` section also
   * **re-establishes the fleet**, because that section is the only thing that
   * decides which decks are observed and the crate emits no membership event a
   * listener could prune from. A theme save changes no deck and takes no such
   * path.
   */
  saveSettings(settings: DesktopSettingsDto, base?: DesktopSettingsDto): Promise<DesktopSettingsDto>;
  /**
   * Issue #2663 — the settings document each time the deck list changes
   * outside this app (`desktop://deck-list-changed`): a deck registered or
   * removed from a terminal, or a socket `remote test` recorded. The backend
   * has already put that deck list into force when it fires. Optional: a
   * bridge without it never changes the deck list behind the window's back.
   */
  subscribeDeckList?(listener: (settings: DesktopSettingsDto) => void): Promise<Unsubscribe>;
  /**
   * Test one deck end to end and resolve with a **named state** (PRD #741 M10).
   *
   * `selection` is a `Selection` token: `local`, or a row's `id`. The whole
   * document goes with it because the row a user is testing is usually one they
   * have just typed — reading the file instead would test the previous value.
   *
   * Never rejects for a deck that failed: every outcome is a report. It rejects
   * only when the call itself could not be made.
   */
  testEndpoint(settings: DesktopSettingsDto, selection: string): Promise<EndpointTestReportDto>;
  /**
   * PRD #2662 — one deck's Substrate settings, a change to one of them and the
   * connection check, each asked of that deck's own daemon (`lib/substrate.ts`).
   * Optional: a bridge without it offers no Substrate section controls.
   */
  readonly substrate?: SubstrateApi;
  /**
   * Rename the stored deck `deck` — the row as the window shows it — to `name`
   * in the shared deck list (issue #1426), resolving with the settings as they
   * now are on disk.
   *
   * Not a settings save: a save never renames a deck. The deck keeps its id, so
   * the selection and everything keyed on the deck still name it. **Rejects
   * with the sentence to show** when the name is refused — invalid, or another
   * deck's — or the deck list could not be written. When the deck on disk is no
   * longer `deck` (its address or name changed elsewhere, or its id now names
   * another deck), nothing is renamed and it rejects with a
   * {@link PartialSettingsSaveError} carrying the settings as they are on disk.
   */
  renameDeck(deck: RemoteEndpointDto, name: string): Promise<DesktopSettingsDto>;
  /**
   * The name a deck at `host` (and `user`) would get if added without one —
   * what the add form pre-fills (issue #1426). The shared library derives it,
   * so the webview holds no copy of the rule.
   */
  defaultDeckName(host: string, user?: string): Promise<string>;
  /**
   * `null` when `name` can be a deck's name, otherwise the sentence a save or
   * rename would refuse it with (issue #1426). `id` is the deck being renamed —
   * its own current name is no clash; omit it for a deck being added.
   */
  checkDeckName(name: string, id?: string): Promise<string | null>;
  /**
   * Whether a credential is stored under `id`, without reading it (PRD #802 M4).
   *
   * Never rejects for "I could not find out": that comes back as
   * `problem`, because it is a different answer from "nothing is stored" and a
   * panel has to be able to tell them apart.
   */
  secretStatus(id: VoiceSecretId): Promise<SecretStatusDto>;
  /**
   * Replace the credential stored under `id`, resolving with the new status.
   *
   * **Rejects when the store failed.** The outcome PRD #802 designs against is a
   * user who thinks their key is stored and finds voice broken tomorrow, so a
   * failure is never a resolved promise carrying `stored: false` — the caller's
   * `catch` is what shows the sentence.
   */
  storeSecret(id: VoiceSecretId, secret: string): Promise<SecretStatusDto>;
  /** Forget the credential stored under `id`. Rejects when the store failed. */
  forgetSecret(id: VoiceSecretId): Promise<SecretStatusDto>;
  /**
   * State which screen is mounted, so the next {@link resolveVoice} is
   * validated against it (PRD #802 M6).
   *
   * **It is a declaration rather than an argument of `resolveVoice`, and that is
   * the whole shape of the resolve seam.** An utterance is resolved against the
   * live state the app already holds, and every piece of that state is read
   * where it already lives: the agent list Rust-side from the deck's own
   * snapshot, the command table from the binary it was embedded in. The mounted
   * screen is the one piece that lives ONLY in the webview — it is React state,
   * a `useState<DeckView>` in `DeckShell` — so it is the one piece the webview
   * has to state. `resolveVoice` then takes the utterance and nothing else.
   *
   * Synchronous, and called immediately before each resolve rather than from an
   * effect: a declaration that lagged a navigation would validate the next
   * utterance against the screen the user just left, which is exactly the
   * `unavailable` outcome misfiring.
   *
   * `directories` is the second piece that lives only in the webview (PRD
   * #1223): what the New agent dialog's directory browser is showing, or
   * `undefined` when it is showing nothing. It rides the same declaration for
   * the same reason, and is what makes the directory rows callable at all.
   * `newAgent` is the third: the New agent dialog's form, present while the
   * dialog is open ({@link VoiceNewAgentDto}). `deckStep` is the fourth: the
   * dialog's deck step for the fleet as it stands ({@link VoiceDeckChoiceDto}),
   * which the runtime adds to every declaration because the row it matters to
   * opens the dialog. `endpoints` is the fifth (PRD #1195): the `[endpoints]`
   * section the Deck selector is rendering. `useDesktopSettings.save` applies
   * an edit at once and writes it behind, so this — not `desktop.toml` — is
   * the list "switch deck to …" has to resolve against, or a deck the selector
   * already shows is refused until the write lands. `dictation` is the sixth
   * (PRD #1260): the agent the panel is typing to while the dictation mode is
   * on ({@link VoiceDictationTargetDto}), which keeps that utterance off the
   * Commands backend entirely. `reading` is the seventh (PRD #1497): whether
   * reading mode is on and whether the app was speaking while the utterance
   * was recorded ({@link VoiceReadingStateDto}). `dashboard` is the eighth
   * (PR #2491, 2026-11-25): the agent dashboard's view and whether Needs you
   * only is on, while the dashboard is the screen ({@link VoiceDashboardDto}).
   */
  declareVoiceScreen(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto, deckStep?: VoiceDeckChoiceDto[], endpoints?: EndpointSettingsDto, dictation?: VoiceDictationTargetDto, reading?: VoiceReadingStateDto, dashboard?: VoiceDashboardDto): void;
  /**
   * Take one utterance — transcribed from the microphone — to an outcome
   * carrying the sentence to show (PRD #802 M6).
   *
   * **Plain text in, outcome out, and nothing about a microphone in the
   * signature.** A transcript from {@link voiceStop} goes in here as a string
   * like any other, which is what lets the fixture bridge and the vitest suites
   * drive the whole resolve path with no device anywhere near them. Since the
   * M6 rewrite {@link voiceStop} is the only producer of one — the panel has no
   * typed box — but this call does not know that and does not need to.
   *
   * Never rejects for a refusal: an action outside the table, an action this
   * screen cannot run, a param that resolves to nothing — each is a classified
   * outcome with its own rendered sentence, because each is something the user
   * has to be told rather than a fault of the call. It rejects only when the
   * call itself could not be made.
   */
  resolveVoice(utterance: string): Promise<VoiceResultDto>;
  /**
   * PRD #1261 — answer a pending numbered choice (`desktop_voice_choice`):
   * `offered` is the list on screen, `action` the row it completes. Judged
   * against the declaration {@link declareVoiceScreen} last stated, so the
   * panel declares immediately before, exactly as it does for a resolve.
   *
   * **No Commands backend call**: the answer is a cancel phrase, an ordinal or
   * a name among the offered entries, decided by `voice::choice::answer`, and
   * a selected entry is re-checked against what the app observes now. What
   * runs is the panel's to dispatch, through the same checks a resolved
   * dispatch meets.
   */
  answerVoiceChoice(utterance: string, action: string, offered: VoiceResolvedParamDto[]): Promise<VoiceChoiceAnswerDto>;
  /**
   * PR #1451 round 3, change 3 — answer a bare number said against the
   * numbered list on screen (`desktop_voice_number`): `heard` is the list as
   * it stood when the user began to speak, `generation` the list's generation
   * on screen now. **No Commands backend call**: `voice::numbers::answer`
   * decides it, and what runs is the panel's to dispatch.
   */
  answerVoiceNumber(utterance: string, heard: VoiceNumberedListDto, generation: number): Promise<VoiceNumberAnswerDto>;
  /**
   * PRD #1631 — one utterance said on an agent's own screen while it waits on
   * a question (`desktop_voice_question`): which options it picks, merged
   * into `form`, or `not_answer`, which the panel then resolves as a command.
   * The question is read Rust-side from the deck's snapshot; `target` names
   * the one the panel saw.
   */
  resolveVoiceQuestion(target: VoiceQuestionTarget, utterance: string, form: QuestionSelectionDto[], awaitingText?: QuestionTextSlotDto, localOnly?: boolean): Promise<QuestionResultDto>;
  /**
   * PRD #1631 — send a whole answered form once the countdown ran out
   * (`desktop_voice_answer_question`), under `lease`, which
   * {@link cancelVoiceAnswer} cancels. Every outcome, a refusal included, is
   * a sentence for the panel's row.
   */
  sendVoiceAnswer(target: VoiceQuestionTarget, form: QuestionSelectionDto[], confirmedAlways: boolean, lease: string): Promise<AnswerOutcomeDto>;
  /**
   * PRD #1631 (audit A8) — the panel no longer wants the answer sent under
   * `lease` (`desktop_voice_answer_cancel`). Rust holds the request back if it
   * has not been written yet, and reports "too late" if it has. Never refused.
   */
  cancelVoiceAnswer(lease: string): Promise<void>;
  /**
   * Every row of the command table, annotated for `screen`
   * (`desktop_voice_commands`).
   *
   * The screen is an ARGUMENT here where {@link resolveVoice} takes it as a
   * separate declaration, and the difference is deliberate: the declaration
   * exists so one utterance is judged against exactly the screen it was
   * declared with, which is a property of a pipeline. This is a query with no
   * pipeline behind it and no round trip to order against, so the parameter is
   * simply the honest shape.
   *
   * Reaches no daemon, no model and no device: the table is compiled into the
   * binary. Safe to ask every time the overlay opens, which is what keeps it
   * from being cached into something that can go stale.
   *
   * `directories` is what the directory browser shows, when it shows anything
   * (PRD #1223), so the overlay flags the directory rows exactly as a resolve
   * right now would — and `newAgent` likewise for the form rows.
   */
  voiceCommands(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto): Promise<VoiceCommandDto[]>;
  /**
   * Open the microphone (PRD #802 M7's `desktop_voice_start`).
   *
   * **Rejects with the not-configured sentence when transcription is `off`**,
   * even though {@link voiceStatus} already said so: a user can change the
   * setting between the two calls, so the refusal is where the guarantee is and
   * the status is only what decides whether to offer the control.
   */
  voiceStart(): Promise<VoiceStatusDto>;
  /**
   * Close the microphone and transcribe what it heard
   * (`desktop_voice_stop`).
   *
   * Stop transcribes rather than handing back a buffer, so no audio crosses the
   * IPC boundary — see the Rust command's own note. What arrives here is a
   * transcript and nothing else.
   *
   * `onSplit` is called once the backend has split the recording — the audio
   * this stop transcribes ends there, and anything heard afterwards is the next
   * utterance's — before transcription starts (PRD #1631). A runtime that
   * cannot say when it split need not call it; the caller then treats the
   * split as happening when this resolves.
   */
  voiceStop(onSplit?: () => void): Promise<VoiceTranscriptionDto>;
  /**
   * What the microphone is doing, and whether one is offered at all
   * (`desktop_voice_status`).
   *
   * Polled between a start and a stop, because it is the only way the surface
   * learns the length cap ended the recording on its own.
   */
  voiceStatus(): Promise<VoiceStatusDto>;
  /**
   * Abandon a recording without transcribing it (`desktop_voice_cancel`).
   *
   * Idempotent and never refused, because a closed panel, an escape key and a
   * failed start can each arrive in any state and a caller that had to know
   * which one it was in would get it wrong.
   */
  voiceCancel(): Promise<VoiceStatusDto>;
  /**
   * Issue #2740 — a fresh capture boundary (`desktop_voice_boundary`): start
   * the next utterance on the open microphone, dropping what it holds so far,
   * only when not one frame of it has risen out of the room. Answers whether
   * it did; `false` with no microphone open. Never refused.
   */
  voiceBoundary(): Promise<boolean>;
  /**
   * How reading mode's next sentence is to be spoken
   * (`desktop_voice_speech_plan`, PRD #1497 D9). Read per sentence, so a
   * changed Speech source applies to the next one.
   */
  voiceSpeechPlan(): Promise<SpeechPlanDto>;
  /**
   * The Commands connection's text-to-speech audio for `text`, as MP3 bytes
   * (`desktop_voice_speech_audio`). Rejects with a sentence when the
   * connection has no speech, no key, or the request fails.
   */
  voiceSpeechAudio(text: string): Promise<ArrayBuffer>;
  /**
   * PRD #1497 M5 — start reading one agent, `target`
   * (`desktop_voice_reading_start`): each finished turn's summary, and each
   * permission prompt or error, arrives on `onSentence` until
   * {@link voiceReadingStop}. The agent's reply stays Rust-side; only the
   * sentence crosses. Answers a refusal sentence when the Settings switch is
   * off on disk or reading is not available for the agent or its deck. Many
   * run at once: one per agent on the deck being read.
   */
  voiceReadingStart(target: import("./reading").ReadingTarget, onSentence: (sentence: import("./reading").ReadingSentenceDto) => void): Promise<import("./reading").ReadingStartDto>;
  /** End the reading session `voiceReadingStart` answered (`desktop_voice_reading_stop`). Idempotent. */
  voiceReadingStop(session: number): Promise<void>;
  /**
   * PRD #1497 — be told when a settings save, from any window of this app,
   * turned reading's Settings switch off (`desktop://reading-consent-off`),
   * so a start in progress here is ended too. Answers the unsubscribe.
   */
  onVoiceReadingConsentOff(listener: () => void): Promise<() => void>;
  /**
   * PRD #1497 — be told when a settings save left the switch on and in force
   * (`desktop://reading-consent-on`), so a start refused because it read the
   * settings before that save reached the disk is tried again.
   */
  onVoiceReadingConsentOn(listener: () => void): Promise<() => void>;
  /**
   * States the WHOLE set of agents whose terminal is on screen right now
   * (PRD #745 M7). Attach follows this and nothing else — not `connect()`, not
   * a snapshot event — because an attach costs one daemon socket and one full
   * scrollback replay per agent, and "renders no output" and "opens no PTYs"
   * are different claims. Declarative, not imperative: the two facts the UI has
   * to state are "these nine tiles are showing a terminal" and "now none is",
   * and neither can be expressed by a per-agent show. Call it once per render
   * commit with every shown target.
   *
   * A target rather than a bare id since PRD #1105's cross-deck pane: the set
   * can name agents on more than one deck at once — a deck screen's tiles on
   * the selected deck, or an overview pane holding a terminal on another — and
   * each attach resolves its own deck's link.
   */
  setShownTerminals(targets: AgentTarget[]): Promise<void>;
  /**
   * PRD #1223 M4 — one directory on the deck `deckId` names, for the New agent
   * dialog: a path that deck listed, or its home directory when `path` is
   * absent. The deck is NAMED rather than read
   * from the selection, for `start_agent`'s reason: under All Decks the
   * selection is the local deck (#1083).
   *
   * Resolves `unsupported` for a deck without the verb. Rejects with the
   * crate's shape refusal for a path that is not absolute, with the
   * deck's refusal for a path it cannot list, with the crate's
   * `DeckScope::resolve` wording for a deck the app no longer observes, or
   * with a connection error for one that stopped answering.
   *
   * `options` (issue #1240) widen or narrow the listing; pass them only to a
   * deck whose connection has `listingOptions` — any other deck refuses them.
   */
  listDirectories(deckId: string, path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing>;
  /**
   * PRD #1223 M4 — what the New agent form needs to know about the deck
   * `deckId` names. Resolves `unsupported` for a deck without the query, and
   * rejects exactly as {@link listDirectories} does.
   */
  newAgentOptions(deckId: string): Promise<NewAgentOptions>;
  /**
   * PRD #1223 M6 — the orchestrations the New agent form can offer for `path`
   * on the deck `deckId` names: the project's, `not_project` for an ordinary
   * directory, or `unsupported` with the reason for a deck that cannot launch
   * one from this flow. Rejects exactly as {@link listDirectories} does.
   */
  newAgentOrchestrations(deckId: string, path: string): Promise<NewAgentOrchestrations>;
  /**
   * PRD #1885 — whether `target`'s orchestration is approved on the deck its
   * launch goes to (`target.deckId`, or the selected deck when absent), and
   * the escaped text the review dialog shows when it is not; `unsupported`
   * with the refusal to show for a deck older than the review.
   */
  projectTrustState(target: ProjectTrustTarget): Promise<ProjectTrust>;
  /**
   * PRD #1885 — approve `target`'s orchestration, carrying the `digest` of the
   * text the dialog showed. Rejects with the deck's `trust-text-changed`
   * refusal when the config changed since, and approves nothing then.
   */
  approveProjectTrust(target: ProjectTrustTarget, digest: string): Promise<ProjectTrust>;
  /**
   * Issue #2330 — decline the in-deck approval request `id` of the deck
   * `deckId` names, about the text `digest` names. The deck closes it in every client and does not ask about
   * that exact text again until it restarts. A request another client already
   * answered is no error. Optional so a test double need not serve it.
   */
  denyTrustRequest?(deckId: string, id: number, digest: string): Promise<void>;
  /**
   * PRD #1886 part B — answer the deck `deckId`'s question `requestId`;
   * `allow` lets agents stop it from now on. The deck stores the answer for
   * good. Optional so a test double need not serve it.
   */
  answerAgentPermission?(deckId: string, requestId: string, allow: boolean): Promise<AgentPermissionAnswer>;
  /** PRD #1886 part B — tell voice whether the question's dialog is open. Optional for the reason the one above is. */
  declareAgentPermissionDialog?(open: boolean): Promise<void>;
  /**
   * PRD #2174 — whether this launch of the app shows the star reminder. The
   * crate counts one launch per app process however often it is asked, in the
   * reminder state the TUI shares. Optional so a test double need not serve
   * it; a runtime without it never shows the reminder.
   */
  starPromptLaunch?(): Promise<boolean>;
  /**
   * PRD #2174 — the user's choice in the star reminder. Resolves Star's
   * sentence (thanks, or where to go when the browser did not open), and
   * nothing for Later and Don't ask again.
   */
  starPromptChoose?(choice: StarChoice): Promise<string | undefined>;
  /**
   * PRD #211 — a New agent start of `command` succeeded: whether it shows the
   * Antigravity notice, and the first problem with its state file to say. The
   * crate counts it only when the command starts Antigravity, in the notice
   * state the TUI shares. Optional so a test double need not serve it; a
   * runtime without it never shows the notice.
   */
  antigravityNoticeStart?(command: string | undefined): Promise<NoticeStart>;
  /**
   * PRD #211 — the user's choice in the Antigravity notice. Resolves Open
   * issues' sentence (thanks, or where to go when the browser did not open),
   * why a Don't show again could not be saved the first time there is a
   * problem to say, and nothing otherwise.
   */
  antigravityNoticeChoose?(choice: NoticeChoice): Promise<string | undefined>;
  /**
   * Issue #2663 — open the installation docs in the user's browser. Resolves
   * the sentence to show when the browser did not open.
   */
  openInstallDocs?(): Promise<string | undefined>;
  /**
   * PRD #2737 — open an `http` or `https` address in the user's browser, for
   * a button of a dispatcher's Fleet page. Resolves the sentence to show when
   * the browser did not open.
   */
  openWebPage?(url: string): Promise<string | undefined>;
  /**
   * Issue #1198 — which of the app's experimental surfaces to show: the
   * desktop process's own flag, read through its `features::show_desktop_*`
   * wrappers. The runtime asks ONCE at startup (`useDeckRuntime`), and the
   * crate resolves the flag once too, so restarting the app is how it changes.
   * Fixture mode answers all OFF unless `?experimental=1`.
   */
  desktopFeatures(): Promise<DesktopFeatures>;
  /**
   * PRD #1487 M5 — upgrade the daemon of the deck `deckId` names (Upgrade on a
   * remote deck, Replace daemon on the local one) through
   * `desktop_upgrade_daemon`. `onEvent` hears this run's stages and its
   * live-agent question; the promise resolves with the outcome.
   */
  upgradeDaemon(deckId: string, onEvent: (event: UpgradeEvent) => void): Promise<UpgradeOutcome>;
  /**
   * Answer question `questionId` of the upgrade `upgradeId`
   * (`desktop_upgrade_decide`). An answer to a question that has since been
   * asked again is refused.
   */
  decideUpgrade(upgradeId: string, questionId: number, choice: UpgradeChoice): Promise<void>;
  /**
   * Issue #1600 — Upgrade all's check (`desktop_upgrade_all_check`): every
   * remote deck on the deck list, checked by the root crate's batch. Nothing
   * is installed or restarted. Optional: a bridge without it offers no
   * Upgrade all.
   */
  checkUpgradeAll?(): Promise<UpgradeAllPlan>;
  /**
   * Issue #1600 — run the batch `batchId` checked (`desktop_upgrade_all_run`).
   * `onEvent` hears each deck's start, stages and result, and each daemon's
   * restart question, answered with {@link decideUpgrade}.
   */
  runUpgradeAll?(batchId: string, onEvent: (event: UpgradeAllEvent) => void): Promise<UpgradeAllReport>;
  /** Issue #1600 — Stop after this daemon (`desktop_upgrade_all_stop`). */
  stopUpgradeAll?(batchId: string): Promise<void>;
  /**
   * PRD #2119 — Generate config (`desktop_generate_config`): the daemon that
   * owns the agent posts the configuration request to its inbox, bound to the
   * daemon process that listed it. Optional: a bridge without it offers no
   * control.
   */
  generateConfig?(deckId: string, agentId: string, paneId: string, incarnation?: string): Promise<GenerateConfigResult>;
  /**
   * Issue #2454 — tell the daemon that owns the agent that the user opened it
   * (`desktop_agent_opened`), which clears the "Needs you" its card report
   * raised (waiting, done or failed). Best effort, bound to the daemon process
   * that listed the agent. Optional: a bridge without it (the browser preview)
   * sends nothing.
   */
  agentOpened?(deckId: string, agentId: string, paneId: string, incarnation?: string): Promise<void>;
  /**
   * PRD #2374 — tell the app's backend that this webview consumes agent cards
   * (`agent_cards_consume`), called once, by the surface that renders them.
   * Until it is called the backend subscribes to no card doorbell,
   * pushes no cards and `agentCards` answers `null`. Optional: a bridge
   * without it (the browser preview) needs no request.
   */
  consumeAgentCards?(): Promise<void>;
  /**
   * PRD #2374 — one deck's agent cards (`agent_cards_list`), or `null` when
   * its daemon does not support cards (show that deck's table only) or the
   * webview has not called `consumeAgentCards`.
   * Optional: a bridge without it shows no cards.
   */
  agentCards?(deckId: string): Promise<AgentCardsSnapshot | null>;
  /**
   * PRD #2374 — every deck's cards as each changes (`desktop://agent-cards`),
   * pushed on connect, on a card's doorbell and every few seconds.
   */
  subscribeAgentCards?(listener: (snapshot: AgentCardsSnapshot) => void): Promise<Unsubscribe>;
  /**
   * PRD #2557 — one deck's fleet views (`fleet_views_list`): its dispatchers,
   * each one's latest view, and the agents that belong to none. Rejects when
   * its daemon has no fleet views. Read-only: no agent is sent anything. With
   * no `deckId`, the deck the app has selected.
   */
  listFleetViews?(deckId?: string): Promise<FleetViews>;
  /** PRD #2557 — every deck's fleet views as each changes (`desktop://fleet-views`), pushed on a fleet-view doorbell. */
  subscribeFleetViews?(listener: (views: FleetViews) => void): Promise<Unsubscribe>;
  /**
   * PRD #2557 — tell the app's backend whether the dashboard shows Fleet
   * (`fleet_view_open`). While it does not, the backend re-reads a deck's
   * fleet views only on a fleet-view doorbell, never when an agent starts or
   * ends or on its reconciliation tick. Asks no daemon anything. Optional: a
   * bridge without it (the browser preview) has no such reads.
   */
  fleetViewOpen?(open: boolean): Promise<void>;
  /**
   * PRD #2557 — ask the dispatcher in `dispatcherPaneId` for a fresh view
   * (`fleet_view_request`); `force` is the user's Refresh. The daemon asks it
   * only when forced, when there is no view or the view is old, and never
   * while a request is unanswered. With no `deckId`, the selected deck.
   */
  requestFleetView?(dispatcherPaneId: string, force: boolean, deckId?: string): Promise<FleetViewRequestAnswer>;
  /**
   * PRD #2557 — send a pressed control's exact text to its dispatcher
   * (`fleet_view_control`); a repeated `requestId` sends nothing again.
   * Rejects with the daemon's reason when it refuses.
   */
  sendFleetControl?(request: FleetControlRequest, deckId?: string): Promise<{ messageId: string }>;
  /**
   * Issue #2616 — send what the user typed in a dispatcher's "Message the
   * dispatcher" field to that dispatcher (`send_fleet_view_message`); a
   * repeated `requestId` sends nothing again. Rejects with the daemon's
   * reason when it refuses, and with {@link FleetControlUnanswered} when its
   * answer was not read.
   */
  sendFleetViewMessage?(request: FleetViewMessageRequest, deckId?: string): Promise<{ messageId: string }>;
  /**
   * Issue #2620 — cancel a press the deck has not typed yet
   * (`cancel_typed_press`): a Fleet press or message, or a card action, by
   * the delivery id its listing shows. Rejects with the deck's reason when it
   * was already typed or ended. With no `deckId`, the selected deck.
   */
  cancelTypedPress?(deliveryId: string, deckId?: string): Promise<void>;
  /**
   * Issue #2620 (review D1) — Check again's lookup (`typed_press_status`):
   * what the deck answered press `requestId`, bound to the daemon process
   * `incarnation` when given. Sends nothing. Rejects when the deck could not
   * be asked.
   */
  typedPressStatus?(requestId: string, deckId?: string, incarnation?: string): Promise<TypedPressStatus>;
  /**
   * PRD #2374 — invoke one action of one card (`agent_card_invoke`). The
   * daemon resolves, refuses and performs it; `actionToken` is the version of
   * the action the user was shown, and the daemon refuses a changed one
   * (`stale_action`); `confirm` only after the user confirmed an action whose
   * `confirm` is set, `text` only for `reply`. `requestId` names the press
   * (one is minted when absent), so repeating it sends nothing again. The
   * call is bound to the daemon process that listed the card
   * (`target.instanceId`): a successor is sent nothing (`daemon_replaced`).
   */
  invokeCardAction?(target: AgentCardTarget, actionId: string, options: CardActionOptions): Promise<CardActionResult>;
  /**
   * Issue #2399 — preview or execute one action on many cards of deck
   * `deckId` in one request (`agent_card_invoke_batch`). A preview sends
   * nothing and answers, per card, the exact text it would get or why it is
   * skipped; an execution sends to the confirmed entries, each carrying the
   * token and instance its preview answered, and the daemon checks each as a
   * single press. Bound to `options.instanceId`, like {@link invokeCardAction}.
   */
  invokeCardActionBatch?(deckId: string, actionId: string, options: CardBatchOptions): Promise<CardBatchResult>;
  /**
   * PRD #2374 decision 2026-11-24 — the card actions editor: read deck
   * `deckId`'s card actions with where each came from
   * (`agent_card_catalog_edit` with no edit). The daemon reads its own user
   * config; a daemon without the editor is sent nothing and the call rejects.
   * Only daemon process `instanceId` is read (PR #2491 review, Qodo 4): a
   * daemon that replaced it is sent nothing and the call rejects, and so does
   * a call naming no process (PR #2491 audit, A1).
   */
  readCardCatalog?(deckId: string, instanceId: string | undefined): Promise<EditableCardCatalog>;
  /**
   * PRD #2374 decision 2026-11-24 — ask deck `deckId`'s daemon to apply one
   * edit to its own user config's card actions; answers them after the edit.
   * A refusal rejects with the daemon's reason, and nothing was written.
   * `instanceId` is the daemon process whose card actions the user was shown:
   * a daemon that replaced it is sent nothing and the call rejects (PR #2491
   * review, Qodo 4), and so does a call naming no process (PR #2491 audit, A1).
   */
  editCardCatalog?(deckId: string, edit: CardCatalogEdit, instanceId: string | undefined): Promise<EditableCardCatalog>;
  /**
   * PRD #1790 stage 2 — one deck's interrupted work (`interrupted_work_list`):
   * what a restart of its daemon left behind, from daemon process
   * `target.instance`, with each item's Git and pull request facts when `git`
   * is set. `unsupported` from a daemon that does not advertise it, or is
   * another process; the app shows nothing then. Optional: a bridge without it
   * shows no interrupted work.
   */
  interruptedWorkList?(target: InterruptedTarget, git: boolean): Promise<InterruptedReply<InterruptedList>>;
  /** PRD #1790 stage 2 — one item and a page of its kept reports' text (`interrupted_work_show`), from its `reportsFrom`-th on. */
  interruptedWorkShow?(target: InterruptedTarget, id: string, reportsFrom: number): Promise<InterruptedReply<InterruptedShow>>;
  /** PRD #1790 stage 2 — reclaim one item, or with `dryRun` ask what that would do (`interrupted_work_reclaim`). The person's client: no pane claim. */
  interruptedWorkReclaim?(target: InterruptedTarget, id: string, dryRun: boolean): Promise<InterruptedReply<ReclaimOutcome>>;
  /** PRD #1790 stage 2 — dismiss exactly the items `ids` name (`interrupted_work_dismiss`); Dismiss all passes the ids it listed. */
  interruptedWorkDismiss?(target: InterruptedTarget, ids: string[]): Promise<InterruptedReply<DismissOutcome>>;
  /**
   * PRD #1790 stage 3 — restore the attempts `agents` of item `id` with their
   * conversations (`interrupted_work_restore`), or with `dryRun` ask what that
   * would do. The daemon starts the agent, so both clients restore the same
   * way; `unsupported` when that daemon does not advertise `restore-agents`.
   * The person's client: no pane claim.
   */
  interruptedWorkRestore?(target: InterruptedTarget, id: string, agents: string[], mode: RestoreMode, dryRun: boolean): Promise<InterruptedReply<RestoreOutcome>>;
  /** PRD #1790 stage 3 — start attempt `agent` of item `id` over in its folder, without its conversation (`interrupted_work_start_over`). */
  interruptedWorkStartOver?(target: InterruptedTarget, id: string, agent: string, dryRun: boolean): Promise<InterruptedReply<StartOverOutcome>>;
  /** PRD #1790 decision D4 — send agent `agentId` on deck `deckId` its held saved task (`send_saved_task`), bound to daemon process `instanceId`, the one whose row offered it (review R6): `undefined` once sent, else the sentence saying why not. */
  sendSavedTask?(deckId: string, instanceId: string, agentId: string): Promise<string | undefined>;
  /**
   * PRD #2662 M5a — allow `host` through the network of agent `agent` (bound
   * to the daemon process that listed it), or of every agent on deck
   * `deckId` when `agent` is absent (`substrate_allow`): `undefined` once
   * allowed, else the sentence saying why not.
   */
  allowSubstrateHost?(deckId: string, host: string, agent?: { agentId: string; incarnation?: string }): Promise<string | undefined>;
  /** PRD #2662 M5b — bring agent `agentId`'s work into deck `deckId`'s repository now (`substrate_fetch_work`): `undefined` once it is there, else why not. */
  fetchAgentWork?(deckId: string, agentId: string, incarnation?: string): Promise<string | undefined>;
  /** PRD #2662 M5b — what an agent in Substrate does not get of directory `path` (`substrate_project_note`). */
  projectNote?(deckId: string, path: string): Promise<string | undefined>;
  dispose(): Promise<void>;
}

/** PRD #2662 M5a — the blocked hosts a DTO carries, each checked: a host name and two numbers. */
export function blockedHostsFromDto(hosts: unknown, line: unknown): { blockedHosts?: BlockedHost[]; blockedLine?: string } {
  if (!Array.isArray(hosts)) return {};
  const blockedHosts = hosts.flatMap((value): BlockedHost[] => {
    if (typeof value !== "object" || value === null) return [];
    const { host, count, last } = value as Record<string, unknown>;
    if (typeof host !== "string" || !/^[A-Za-z0-9._-]{1,253}$/.test(host)) return [];
    if (typeof count !== "number" || typeof last !== "number") return [];
    return [{ host, count, last }];
  });
  if (blockedHosts.length === 0) return {};
  const blockedLine = typeof line === "string" && line.trim() !== "" ? displayText(line, DISPLAY_LIMITS.prompt) : undefined;
  return { blockedHosts, ...(blockedLine ? { blockedLine } : {}) };
}

/**
 * PRD #2662 M5a (audit A12-1, A12-2) — what the deck could not put in force
 * for the agent's network, for the Blocked hosts list, with the card's line,
 * which says `Network not updated` even when no host is blocked. Both are
 * bounded like any other daemon text; a blank or non-string note is none.
 * The note is a failure's full sentence, its recovery last, so it takes the
 * `detail` bound rather than a row's (review R14-2).
 */
export function networkNoteFromDto(note: unknown, line: unknown): { networkNote?: string; blockedLine?: string } {
  if (typeof note !== "string" || note.trim() === "") return {};
  const networkNote = displayText(note, DISPLAY_LIMITS.detail);
  const blockedLine = typeof line === "string" && line.trim() !== "" ? displayText(line, DISPLAY_LIMITS.prompt) : undefined;
  return { networkNote, ...(blockedLine ? { blockedLine } : {}) };
}

/** PRD #2662 M5a — the card's line for `hosts`, as the crate words it (`PlacementView::blocked_line`). */
export function blockedLineOf(hosts: readonly BlockedHost[]): string | undefined {
  if (hosts.length === 0) return undefined;
  return hosts.length === 1 ? `Blocked: ${hosts[0].host}` : `Blocked: ${hosts[0].host} (+${hosts.length - 1} more)`;
}

/** PRD #2557 — why a deck's fleet views cannot be listed: its daemon predates them. */
export const FLEET_VIEWS_UNSUPPORTED = "this deck's daemon does not support fleet views; upgrade it to use Fleet";

/**
 * PRD #2557 — what a control press's error starts with when its answer was
 * not read: none came in time, or the connection broke or the reply was cut
 * off after the press was sent (`FLEET_CONTROL_UNANSWERED` in
 * `desktop/src-tauri/src/lib.rs`). Such a press is not refused: the deck may
 * have sent it, so it is shown as uncertain and its button waits for a
 * listing that shows it sent, or for an explicit Send again, which is a new
 * press with a new request id (rounds 11, 13 and 14 of the 2026-11-28 review).
 */
export const FLEET_CONTROL_UNANSWERED = "fleet_control_unanswered";

/**
 * Issue #2620 — what an unanswered press's detail starts with when it went
 * the typed way (`FLEET_TYPED_UNANSWERED` in `desktop/src-tauri/src/lib.rs`):
 * asking the deck again with the same request id answers the first press and
 * never types it twice, so the press offers Check again and no "I checked,
 * clear this".
 */
export const FLEET_TYPED_UNANSWERED = "(typed)";

/** A control press whose answer was not read: it may still be sent. `typed` when it went the typed way (issue #2620). */
export class FleetControlUnanswered extends Error {
  readonly typed: boolean;
  constructor(message: string, typed = false) {
    super(message);
    this.name = "FleetControlUnanswered";
    this.typed = typed;
  }
}

/** Issue #2620 — the {@link FleetControlUnanswered} a backend error after {@link FLEET_CONTROL_UNANSWERED} stands for. */
function fleetUnanswered(error: unknown): FleetControlUnanswered {
  const rest = String(error instanceof Error ? error.message : error).slice(FLEET_CONTROL_UNANSWERED.length + 1).trim();
  return rest.startsWith(FLEET_TYPED_UNANSWERED)
    ? new FleetControlUnanswered(rest.slice(FLEET_TYPED_UNANSWERED.length).trim(), true)
    : new FleetControlUnanswered(rest);
}

/**
 * Issue #2620 — a press as the fixture's deck takes it: typed into the
 * dispatcher's input box, waiting while it is busy and delivered at once
 * while it is idle.
 */
function fixtureTyped(status: string, text: string): Pick<FleetDelivery, "state" | "route" | "typedState" | "waitReason" | "typedText"> {
  const busy = status === "working" || status === "thinking" || status === "compacting";
  return busy
    ? { state: "queued", route: "typed", typedState: "waiting", waitReason: "agent_busy", typedText: `${text}\n${FLEET_UPDATED_VIEW_LINE}` }
    : { state: "delivered", route: "typed", typedState: "delivered", typedText: `${text}\n${FLEET_UPDATED_VIEW_LINE}` };
}

/** Issue #2620 (review D1) — the backend's `TypedPressStatusDto`, checked: an outcome this build does not know reads `unknown`. */
export function typedPressStatusOf(answer: unknown): TypedPressStatus {
  const record = typeof answer === "object" && answer !== null ? answer as Record<string, unknown> : {};
  const outcome = record.outcome === "accepted" || record.outcome === "refused" || record.outcome === "restarted" || record.outcome === "unsupported" ? record.outcome : "unknown";
  return {
    outcome,
    ...(typeof record.message === "string" ? { message: record.message } : {}),
    ...(typeof record.typedState === "string" ? { typedState: record.typedState } : {}),
  };
}

/** Issue #2620 — whether an unanswered press went the typed way. */
export function isTypedUnanswered(error: unknown): boolean {
  return error instanceof FleetControlUnanswered && error.typed;
}

/** Whether a control press's error says the deck did not answer it, rather than refused it. */
export function isFleetControlUnanswered(error: unknown): boolean {
  if (error instanceof FleetControlUnanswered) return true;
  const text = typeof error === "string" ? error : error instanceof Error ? error.message : "";
  return text.startsWith(`${FLEET_CONTROL_UNANSWERED}:`);
}

/** PRD #2557 — a fresh id for one press of a fleet view's control. */
export function newFleetRequestId(): string {
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  return `fleet-${Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")}`;
}

/**
 * PRD #2557 — read a `fleet_views_list` / `desktop://fleet-views` payload, or
 * `null` when it is not one. The envelope is checked and bounded (review of
 * 2026-11-28, finding 8: at most `FLEET_LIMITS.dispatchers` dispatchers, the
 * latest `FLEET_LIMITS.deliveries` deliveries of each, a view's first
 * `FLEET_LIMITS.messages` messages, `FLEET_LIMITS.unownedAgents` unowned
 * agents); each dispatcher's view is the dispatcher's, drawn by the
 * renderer, which bounds its own walk and draws nothing it does not know.
 */
export function normalizeFleetViews(value: unknown): FleetViews | null {
  if (typeof value !== "object" || value === null) return null;
  const record = value as Record<string, unknown>;
  if (!Array.isArray(record.dispatchers) || !Array.isArray(record.unownedAgents)) return null;
  /* Issue #2616 (audit round 2, N1) — the daemon process that answered this listing, stamped on every row it lists: a row's message field is keyed and sent by it. */
  const incarnation = typeof record.incarnation === "string" && record.incarnation !== "" ? record.incarnation : undefined;
  /* Issue #2620 (PR #2639 review) — the daemon types its presses: stamped on every row, whose buttons then refuse a leading `/`, `!` or `#`. */
  const typedPresses = record.typedPresses === true;
  const dispatchers = record.dispatchers.slice(0, FLEET_LIMITS.dispatchers).filter((row): row is FleetViews["dispatchers"][number] => {
    if (typeof row !== "object" || row === null) return false;
    const entry = row as Record<string, unknown>;
    return typeof entry.dispatcherPaneId === "string" && typeof entry.agentId === "string" && Array.isArray(entry.deliveries);
  }).map(({ incarnation: _listed, typedPresses: _typed, ...row }) => ({
    ...row,
    ...(incarnation !== undefined ? { incarnation } : {}),
    ...(typedPresses ? { typedPresses } : {}),
    view: row.view && Array.isArray(row.view.messages) ? { ...row.view, messages: row.view.messages.slice(0, FLEET_LIMITS.messages) } : null,
    refused: typeof row.refused === "string" ? row.refused : null,
    checkedRefs: typeof row.checkedRefs === "object" && row.checkedRefs !== null ? row.checkedRefs : {},
    askedAt: typeof row.askedAt === "string" ? row.askedAt : null,
    notAnswering: row.notAnswering === true,
    deliveries: row.deliveries.slice(-FLEET_LIMITS.deliveries),
  }));
  return {
    ...(typeof record.deckId === "string" ? { deckId: record.deckId } : {}),
    ...(incarnation !== undefined ? { incarnation } : {}),
    ...(typedPresses ? { typedPresses } : {}),
    dispatchers,
    unownedAgents: record.unownedAgents.slice(0, FLEET_LIMITS.unownedAgents).filter((pane): pane is string => typeof pane === "string"),
  };
}

/** PRD #2374 — a fresh id for one card-action press. */
export function newCardRequestId(): string {
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  return `card-${Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")}`;
}

/**
 * PRD #2374 — read a `desktop://agent-cards` / `agent_cards_list` payload,
 * or `null` when it is not one. Only the envelope is checked: the entries are
 * the daemon's, rendered as received.
 */
export function normalizeAgentCards(value: unknown): AgentCardsSnapshot | null {
  if (typeof value !== "object" || value === null) return null;
  const record = value as Record<string, unknown>;
  if (typeof record.deckId !== "string" || !Array.isArray(record.entries)) return null;
  return {
    deckId: record.deckId,
    instanceId: typeof record.instanceId === "string" ? record.instanceId : "",
    revision: typeof record.revision === "number" ? record.revision : 0,
    entries: record.entries as AgentCardEntry[],
    catalogErrors: Array.isArray(record.catalogErrors) ? record.catalogErrors.filter((e): e is string => typeof e === "string") : [],
    tree: record.tree === true,
    batch: record.batch === true,
    catalogEdit: record.catalogEdit === true,
  };
}

/**
 * Read a `desktop_features` reply field by field, so a field this build does
 * not name, or one an older crate does not send, reads as hidden rather than
 * as `undefined` — the flag's default is OFF and an unreadable answer must not
 * show a surface.
 */
function normalizeDesktopFeatures(value: unknown): DesktopFeatures {
  const record = typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  const features = { ...DEFAULT_DESKTOP_FEATURES };
  for (const key of Object.keys(features) as (keyof DesktopFeatures)[]) features[key] = record[key] === true;
  return features;
}

/**
 * Fixture mode's answer to {@link DeckBridge.desktopFeatures}: all OFF, the
 * shipped default, unless the preview URL carries `?experimental=1` (or
 * `true`) — the seam the vitest and Playwright suites use to see the gated
 * surfaces, following `?state=`, `?older=` and `?nonunix=`. Read per call, so a
 * test that rewrites the URL sees the new answer without a new bridge.
 */
export function fixtureDesktopFeatures(search = window.location.search): DesktopFeatures {
  const requested = new URLSearchParams(search).get("experimental")?.trim().toLowerCase();
  if (requested !== "1" && requested !== "true") return { ...DEFAULT_DESKTOP_FEATURES };
  return { showFleetView: true };
}


/**
 * The crate's `validate_pasted_project_path` refusal (PRD #1223 audit D2),
 * repeated by the fixture wherever the live crate applies it: to a start's
 * `cwd` and to a listing's `path`. The dialog sends only paths a deck returned,
 * so neither is reachable from it; the fixture keeps the refusal so it answers
 * a malformed request the way the crate does.
 */
const FIXTURE_PASTED_PATH_REFUSAL = "enter an absolute directory path, without control characters, that the daemon can see";

/** Whether the crate's `validate_pasted_project_path` would accept `path` on a Unix deck — absolute, and free of ASCII controls. */
/**
 * PRD #1790 — `forecast=1` on the `upgrade` preview: the restart question
 * says what becomes of each agent, as a daemon with automatic restore does.
 * An agent the deck can resume comes back with its conversation, one it
 * cannot starts over, and a pane with no agent does not come back. A team
 * member is forecast like any other agent.
 */
const fixtureForecast = typeof window !== "undefined" && new URLSearchParams(window.location.search).get("forecast") === "1";

function fixtureComesBack(agent: Pick<AgentSession, "agentType" | "restoreWarning">): { kind: "conversation" | "start_over" | "none"; reason?: string } {
  /* PRD #1790 Stage 4: an orchestration's roles come back in their team like any other agent. */
  /* PRD #1790 PR C: an agent its tile warns about, for the same reason. */
  if (agent.restoreWarning) return { kind: "none", reason: "outside-launcher" };
  const agentType = agent.agentType;
  if (agentType === "claude_code" || agentType === "codex" || agentType === "open_code" || agentType === "pi") return { kind: "conversation" };
  if (agentType === undefined || agentType === "none") return { kind: "none", reason: "default-shell" };
  return { kind: "start_over", reason: "agent-cannot-resume" };
}

function fixtureAcceptsPath(path: string): boolean {
  return path.startsWith("/") && !/[\u0000-\u001f\u007f]/.test(path);
}

/** The sentence the live crate's `newAgentReason` carries for a deck without `list-directories` (PRD #1223 U1), repeated by the fixture's older decks. */
export const FIXTURE_NO_LISTING_REASON = "This daemon is too old to let this app browse its folders, so new agents cannot be started on it from here. Start them from a terminal on its machine, or update the daemon.";

/** What a fixture deck says about a path that names no directory it has, in the daemon's own `unresolved` wording. */
/** The live crate's `CONFIGURED_ROLE_COMMAND_UNSUPPORTED`, repeated by the fixture's older and non-Unix decks (PRD #1223 M6). */
const FIXTURE_CONFIGURED_ROLES_UNSUPPORTED = "This daemon cannot start orchestration roles with their configured commands, so its orchestrations are not offered here. Nothing was started. Activate them from the TUI on that daemon's host, or upgrade the daemon.";

const FIXTURE_UNRESOLVED_REFUSAL = "daemon returned error: unresolved: that path did not resolve to a readable directory on this daemon";

/**
 * The daemon's closed status vocabulary (src-tauri `session_status_name`),
 * mapped exhaustively — PR #416 review B1/M3. The record makes a NEW daemon
 * status a visible fallthrough here instead of a silent one, and the
 * fallthrough itself is "idle", never a terminal state: the daemon's own
 * `SessionStatus::Unknown` doc says it must be "rendered neutrally (like
 * Idle) so it never masquerades as an active state" — and a status this
 * build has never heard of gets the same treatment, because per PRD #162 a
 * newer daemon can add one without a protocol bump. The old substring
 * matcher sent "unknown" to "stopped", which locked a LIVE agent's terminal
 * read-only.
 *
 * Issue #1676: `waiting_for_input` and `idle` are two columns, the TUI's Needs
 * Input and Idle. They used to share one, `waiting`, so an agent that had
 * simply finished its turn read as one waiting on the user. `unknown` goes
 * with `idle`, as it does in the TUI: nothing asked the user anything.
 */
const DAEMON_STATUS: Record<string, AgentStatus> = {
  // `running` is what the Rust side emits for an agent with no hook state yet
  // — `map_agent` falls back to it when `AgentRecord.live` is absent
  // (`desktop/src-tauri/src/dto.rs`, pinned by
  // `record_without_hook_state_is_still_running`). It is a documented member of
  // `DesktopAgentDto["status"]`, and its absence here sent a live, hookless
  // agent down the unknown-status fallthrough and labelled it "waiting".
  running: "running",
  thinking: "running",
  working: "running",
  compacting: "running",
  waiting_for_input: "needs_input",
  // Issue #1757: its own column, never Needs input's — the daemon's `waiting`
  // is an agent whose turn ended while a command it started still runs.
  waiting: "waiting",
  idle: "idle",
  error: "failed",
  // Issue #714: a distinct state, not `failed` — the agent is alive and its
  // terminal stays writable (only `stopped` locks it), but its provider refuses
  // it, so the tile has to say something different from a crashed agent.
  blocked: "blocked",
  unknown: "idle",
};

/** The status column a daemon status word is shown in. */
export function statusFromDaemon(status: string): AgentStatus {
  return DAEMON_STATUS[status.toLowerCase()] ?? "idle";
}

function roleFromAgent(agent: DesktopAgentDto, index: number): string {
  const value = agent.tab.kind === "orchestration"
    ? agent.tab.roleName
    : agent.agentType.replaceAll("_", " ").trim();
  return value ? value.charAt(0).toUpperCase() + value.slice(1) : `Agent ${index + 1}`;
}

/**
 * The deck's assignment line, as a DISPLAY COPY — sanitised and clamped here
 * rather than at the tile that prints it.
 *
 * PRD #745 M8 made this line carry `lastUserPrompt`, which is free-form,
 * agent-influenceable text bounded only by the daemon's 64 KiB per-prompt
 * ceiling; before that it carried a hardcoded placeholder or a restatement of
 * the active tool. `AgentTile` renders `agent.task` straight into a DOM text
 * node on the deck, one of the app's two screens, so a `U+202E` in a prompt
 * reversed the assignment line — the daemon-side scrub removes category `Cc`
 * and bidi formatting characters are `Cf` — and fifteen agents put about a
 * megabyte of prompt text in the deck's DOM on every refreshed snapshot.
 *
 * Bounding it at the projection rather than at the tile is what makes the
 * property structural: `task` is display-only — nothing sorts, groups or keys
 * on it — so every consumer of it, present and future, gets the bounded copy
 * and no raw daemon text reaches a deck DOM node through this field at all.
 * The raw prompt stays on `lastUserPrompt` for the surfaces that need more of
 * it, each of which passes it through this same seam with its own budget.
 *
 * The active-tool restatement goes through it too, which closes the same hole
 * one field over: a tool detail is the agent's own command line and was never
 * sanitised on this path either.
 */
function taskLine(agent: DesktopAgentDto): string {
  // The daemon's own last user prompt is the honest answer to "what is this
  // agent doing", so it leads. The active-tool restatement is the fallback it
  // always was, and the placeholder is reached only when the daemon reported
  // neither (PRD #745 M8).
  const reported = agent.lastUserPrompt
    ?? (agent.activeTool ? `Active tool: ${agent.activeTool.name}${agent.activeTool.detail ? ` · ${agent.activeTool.detail}` : ""}` : undefined);
  return reported === undefined ? "Task metadata unavailable from the daemon" : displayText(reported, DISPLAY_LIMITS.prompt);
}

/** Issue #714: the tile's view of `DesktopAgentDto.blocked`. */
function blockedFromDto(blocked: NonNullable<DesktopAgentDto["blocked"]>): AgentBlocked {
  const kind: AgentBlocked["kind"] = blocked.kind === "usage_limit" || blocked.kind === "credits_depleted"
    ? blocked.kind
    : "unknown";
  return {
    kind,
    detectedAtMs: blocked.detectedAtMs,
    ...(blocked.detail ? { detail: blocked.detail } : {}),
    ...(typeof blocked.resetsAtMs === "number" && Number.isFinite(blocked.resetsAtMs)
      ? { resetsAtMs: blocked.resetsAtMs }
      : {}),
  };
}

/** PRD #1666: the card's view of `DesktopAgentDto.inbox`; counts the crate did not send read as zero. */
function inboxFromDto(inbox: NonNullable<DesktopAgentDto["inbox"]>): AgentInbox {
  const count = (value: unknown) => (typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.floor(value) : 0);
  const attention = attentionFromDto(inbox.attention ?? []);
  const integration = inbox.integration && INTEGRATION_NOTICES.has(inbox.integration)
    ? inbox.integration as NonNullable<AgentInbox["integration"]>
    : undefined;
  return {
    queued: count(inbox.queued),
    fetched: count(inbox.fetched),
    undeliverable: count(inbox.undeliverable),
    ...(inbox.lastAckedAt ? { lastAckedAt: inbox.lastAckedAt } : {}),
    wake: inbox.wake,
    ...(inbox.component ? { component: inbox.component } : {}),
    ...(inbox.wakeStalled === true ? { wakeStalled: true } : {}),
    ...(typeof inbox.wakeHold === "string"
      ? { wakeHold: WAKE_HOLDS.has(inbox.wakeHold) ? inbox.wakeHold as WakeHold : "unknown" as const }
      : {}),
    ...withHoldDetail(holdDetailOf(inbox.holdDetail, "pathComponent")),
    ...(attention.length > 0 ? { attention } : {}),
    ...(integration ? { integration } : {}),
    ...(integration && typeof inbox.integrationCommand === "string" ? { integrationCommand: displayText(inbox.integrationCommand, DISPLAY_LIMITS.prompt) } : {}),
    ...(typeof inbox.receiptsDegraded === "string" ? { receiptsDegraded: displayText(inbox.receiptsDegraded, DISPLAY_LIMITS.prompt) } : {}),
    ...(typeof inbox.evidencePaused === "number" && Number.isFinite(inbox.evidencePaused) ? { evidencePaused: count(inbox.evidencePaused) } : {}),
    ...(typeof inbox.admissionRefused === "string" ? { admissionRefused: displayText(inbox.admissionRefused, DISPLAY_LIMITS.prompt) } : {}),
    ...(typeof inbox.agentNotice === "string" && inbox.agentNotice.trim() !== "" ? { agentNotice: displayText(inbox.agentNotice, DISPLAY_LIMITS.title) } : {}),
  };
}

const ATTENTION_KINDS = new Set(["uncertain", "out_of_attempts", "held_long", "not_started"]);
const INTEGRATION_NOTICES = new Set(["cli_too_old", "adapter_too_old", "not_armed", "refresh_failed", "refresh_failed_pi", "hooks_too_old"]);
/** PRD #1666 part 3, round 5-wake: the holds this build names; any other reads as `unknown`. */
const WAKE_HOLDS = new Set([
  "possible_draft",
  "awaiting_prompt",
  "paste_open",
  "cannot_type",
  "not_taken",
  "uncertain_input",
  "dialog_during_ring",
  "needs_fetch",
  "cannot_check",
  "no_activity",
]);
/** PRD #1666 part 3 (Q35): the hold causes this build names; any other reads as `unknown`. */
const HOLD_CAUSES = new Set(["filesystem", "writable_directory", "foreign_owner", "acl", "export_file", "io"]);
/** PRD #1666 part 3 (Q35): the held-input causes this build names; any other reads as `unknown`. */
const INPUT_HELD_CAUSES = new Set(["checking", "check_not_opened", "check_not_returned", "after_your_ctrl_g", "queue_full", "check_blocked"]);
/** PRD #1666 part 3 (Q35): the settlement outcomes this build names; any other reads as `unknown`. */
const SETTLEMENT_OUTCOMES = new Set(["written", "partial", "superseded", "retired", "write_failed"]);

/**
 * PRD #1666 part 3 (Q35): a hold detail as the snapshot (`pathComponent`) or a
 * streamed wake update (`path_component`) carries it, or `undefined` for
 * anything that is not one. Its strings are kept as the daemon sent them —
 * escaped and bounded where they are shown (`holdDetailText`), so a control
 * character shows rather than disappears.
 */
function holdDetailOf(value: unknown, pathKey: "pathComponent" | "path_component"): HoldDetail | undefined {
  if (!value || typeof value !== "object") return undefined;
  const detail = value as Record<string, unknown>;
  if (typeof detail.cause !== "string") return undefined;
  const path = detail[pathKey];
  return {
    cause: HOLD_CAUSES.has(detail.cause) ? detail.cause as HoldCause : "unknown",
    ...(typeof path === "string" ? { pathComponent: path } : {}),
    ...(typeof detail.filesystem === "string" ? { filesystem: detail.filesystem } : {}),
  };
}

function withHoldDetail(detail: HoldDetail | undefined): { holdDetail?: HoldDetail } {
  return detail ? { holdDetail: detail } : {};
}

/** PRD #1666 part 3 (Q35): the held-input cause a snapshot names, or `undefined` for none. */
function inputHeldFromDto(held: DesktopAgentDto["inputHeld"]): InputHeldCause | undefined {
  if (!held || typeof held !== "object" || typeof held.cause !== "string") return undefined;
  return INPUT_HELD_CAUSES.has(held.cause) ? held.cause as InputHeldCause : "unknown";
}

/** PRD #1666 part 3 (Q35): the settlements a snapshot carries, each checked; an unknown outcome reads as `unknown`. */
function answerSettlementsFromDto(settlements: DesktopAgentDto["answerSettlements"]): AnswerSettlement[] {
  if (!Array.isArray(settlements)) return [];
  return settlements.flatMap((settlement) => {
    if (!settlement || typeof settlement !== "object") return [];
    const { questionId, revision, clientToken, outcome } = settlement;
    if (typeof questionId !== "string" || !Number.isSafeInteger(revision) || !Number.isSafeInteger(clientToken) || typeof outcome !== "string") return [];
    return [{
      questionId,
      revision,
      clientToken,
      outcome: SETTLEMENT_OUTCOMES.has(outcome) ? outcome as AnswerSettlement["outcome"] : "unknown",
    }];
  });
}

/** PRD #1666 §6.5: the listed items the crate sent, an unknown kind dropped. */
function attentionFromDto(items: NonNullable<NonNullable<DesktopAgentDto["inbox"]>["attention"]>): InboxAttentionItem[] {
  return items.flatMap((item) => {
    if (!ATTENTION_KINDS.has(item.kind) || typeof item.messageId !== "string") return [];
    const revision = typeof item.revision === "number" && Number.isFinite(item.revision) ? item.revision : 0;
    return [{
      messageId: item.messageId,
      revision,
      kind: item.kind as InboxAttentionItem["kind"],
      fromLabel: displayText(item.fromLabel ?? "", DISPLAY_LIMITS.prompt),
      subject: displayText(item.subject ?? "", DISPLAY_LIMITS.prompt),
      ...(item.taskId ? { taskId: item.taskId } : {}),
    }];
  });
}

/**
 * PRD #1666: the notice a `delivery_notice` error event carries for an agent
 * card, or `undefined` for any other payload. The daemon applies the same event
 * to its own record, so the next snapshot carries the notice too
 * (`DesktopAgentDto.deliveryNotice`); this is what shows it before that.
 */
function deliveryNoticeOf(payload: unknown): { agentId?: string; paneId?: string; notice: string } | undefined {
  if (!payload || typeof payload !== "object") return undefined;
  const event = payload as DaemonHookEvent;
  if (event.kind !== undefined && event.kind !== "event") return undefined;
  if (event.event_type !== "error") return undefined;
  const notice = metadataOf(event).delivery_notice;
  if (!notice?.trim()) return undefined;
  const agentId = typeof event.agent_id === "string" ? event.agent_id : undefined;
  const paneId = typeof event.pane_id === "string" ? event.pane_id : undefined;
  if (!agentId && !paneId) return undefined;
  return { agentId, paneId, notice: displayText(notice, DISPLAY_LIMITS.prompt) };
}

/**
 * PRD #1666: `agents` with a `delivery_notice` error event applied to the card
 * it names — Error, and the notice — or the same array for any other payload.
 */
function withDeliveryNotice(agents: AgentSession[], payload: unknown): AgentSession[] {
  const found = deliveryNoticeOf(payload);
  if (!found) return agents;
  const index = agents.findIndex((agent) => (found.agentId ? agent.id === found.agentId : agent.paneId === found.paneId));
  if (index === -1) return agents;
  const next = agents.slice();
  next[index] = { ...next[index], status: "failed", daemonStatus: "error", deliveryNotice: found.notice };
  return next;
}

/**
 * PRD #1666 part 3, round 5-wake: a wake update from the daemon's inbox
 * stream — the agent's stall and hold as they stand now, both carried whole —
 * or `undefined` for any other payload. Flattened and snake_case, as the
 * daemon's `BroadcastMsg` is: `wake_update: true` marks it, and `state` stays
 * the message's own.
 */
function wakeUpdateOf(payload: unknown): { agentId: string; paneId?: string; wakeStalled: boolean; wakeHold?: WakeHold; holdDetail?: HoldDetail } | undefined {
  if (!payload || typeof payload !== "object") return undefined;
  const notice = payload as Record<string, unknown>;
  if (notice.kind !== "inbox" || notice.wake_update !== true) return undefined;
  // Bound to the generation it names: a notice naming none could be a
  // predecessor's, so it changes nothing.
  if (typeof notice.agent_id !== "string" || !notice.agent_id) return undefined;
  const hold = typeof notice.wake_hold === "string"
    ? (WAKE_HOLDS.has(notice.wake_hold) ? notice.wake_hold as WakeHold : "unknown" as const)
    : undefined;
  return {
    agentId: notice.agent_id,
    ...(typeof notice.pane_id === "string" ? { paneId: notice.pane_id } : {}),
    wakeStalled: notice.wake_stalled === true,
    ...(hold ? { wakeHold: hold } : {}),
    ...withHoldDetail(holdDetailOf(notice.hold_detail, "path_component")),
  };
}

/**
 * PRD #1666 part 3, round 5-wake: `agents` with a wake update applied to the
 * card of the generation it names — same agent id, same pane — replacing its
 * stall and hold; the same array for any other payload, and for an update
 * naming a generation the snapshot no longer lists, so a replaced agent's late
 * update never marks its successor. The next snapshot is authoritative again.
 */
function withWakeUpdate(agents: AgentSession[], payload: unknown): AgentSession[] {
  const found = wakeUpdateOf(payload);
  if (!found) return agents;
  const index = agents.findIndex((agent) => agent.id === found.agentId && (found.paneId === undefined || agent.paneId === found.paneId));
  const inbox = index === -1 ? undefined : agents[index].inbox;
  if (!inbox) return agents;
  // PRD #1666 part 3 (Q35): the detail is replaced with the hold, so a later
  // hold never keeps an earlier one's path.
  const { wakeStalled: _stalled, wakeHold: _hold, holdDetail: _detail, ...rest } = inbox;
  const next = agents.slice();
  next[index] = {
    ...next[index],
    inbox: {
      ...rest,
      ...(found.wakeStalled ? { wakeStalled: true } : {}),
      ...(found.wakeHold ? { wakeHold: found.wakeHold } : {}),
      ...withHoldDetail(found.holdDetail),
    },
  };
  return next;
}

/** The largest value the daemon's `u32` counts can take. */
const U32_MAX = 0xffff_ffff;

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= U32_MAX;
}

/**
 * Issue #1678: the tile's view of `DesktopAgentDto.background`, or `undefined`
 * when there is nothing honest to show. The DTO is an assertion about a shape,
 * so both counts must be integers in the daemon's `u32` range — anything else
 * drops the whole reading rather than rendering a count the daemon did not send
 * — and at least one must be above zero. A `sinceMs` that is not a finite
 * number is dropped on its own: the counts stay true without a duration.
 */
function backgroundFromDto(background: unknown): AgentBackground | undefined {
  if (typeof background !== "object" || background === null) return undefined;
  const { commands, subagents, sinceMs } = background as Record<string, unknown>;
  if (!isCount(commands) || !isCount(subagents) || commands + subagents === 0) return undefined;
  return {
    commands,
    subagents,
    ...(typeof sinceMs === "number" && Number.isFinite(sinceMs) ? { sinceMs } : {}),
  };
}

function agentFromDto(agent: DesktopAgentDto, index: number, daemonId: string): AgentSession {
  const background = backgroundFromDto(agent.background);
  const status = statusFromDaemon(agent.status);
  const role = roleFromAgent(agent, index);
  const orchestration = agent.tab.kind === "orchestration" ? agent.tab : undefined;
  const pullRequest = pullRequestFromDto(agent.pullRequest);
  const inputHeld = inputHeldFromDto(agent.inputHeld);
  const answerSettlements = answerSettlementsFromDto(agent.answerSettlements);
  return {
    id: agent.id,
    daemonId,
    paneId: agent.paneId,
    role,
    displayName: agent.displayName || role,
    // The BINARY, not the enum (PRD #745). `agentType` is the wire identity —
    // `claude_code`, `open_code` — and nobody types either of those.
    //
    // Issue #856: this is the DAEMON's answer now, resolved from the registry
    // of the process that forked the agent and copied through untouched. It
    // used to be looked up here, in this app's own compiled-in copy of that
    // table — a value the client had no authority over.
    //
    // Absent stays absent, and the `"agent"` word that used to stand in for it
    // is gone with the lookup. A generic word reads as a fact about the agent;
    // an empty cell reads as "the deck did not say", which is what is true. It
    // is also the disposition the uptime and activity columns already take, and
    // — the load-bearing part — it means there is no local table left to fall
    // back to, which is the whole point of the issue.
    cli: agent.cliName,
    // PRD #1541 — what the voice surface needs to press keys at this agent:
    // its type (for naming it in a refusal), whether it is mid-turn (the
    // interrupt guard), and the deck's own keys for it. Copied through; no
    // local table fills an absent `promptKeys` (the #856 principle).
    agentType: agent.agentType,
    turn: agentTurn(agent.status),
    promptKeys: agent.promptKeys,
    model: UNREPORTED,
    status,
    // Issue #1496 — the word `status` merged, kept for the dashboard filter.
    daemonStatus: agent.status,
    task: taskLine(agent),
    // Absent, not sentinel-encoded. The deck's own stand-in word is a legal
    // working directory (`src/agent_pty.rs` accepts any non-empty, bounded,
    // control-free `cwd`), so writing it here let an agent launched in a
    // directory called "Unavailable" have its real, reported directory erased
    // by `toOverviewAgent`'s reversal. Absence that cannot be spelled by the
    // daemon cannot collide with it; the one surface that still wants a word
    // for it supplies its own at its own render seam (`AgentTile`).
    cwd: agent.cwd,
    // No `attempt`: the daemon has no retry counter, and live mode used to
    // hardcode `1` here, which every tile then printed as `ATT 01` (PRD #745 M8).
    duration: "—",
    tokens: 0,
    cost: 0,
    contextPercent: 0,
    worktree: UNREPORTED,
    // `"unknown"` is this field's absence sentinel, not a third lease state:
    // the daemon declared no live target. `toOverviewAgent` reverses it.
    writeLease: agent.writeLease ?? "unknown",
    lastUserPrompt: agent.lastUserPrompt,
    lastActivityMs: agent.lastActivityMs,
    spawnedAtMs: agent.spawnedAtMs,
    authoringKind: agent.authoringKind,
    ...(agent.incarnation ? { incarnation: agent.incarnation } : {}),
    ...(status === "blocked" && agent.blocked ? { blocked: blockedFromDto(agent.blocked) } : {}),
    ...(agent.inbox ? { inbox: inboxFromDto(agent.inbox) } : {}),
    ...(agent.status === "error" && agent.deliveryNotice
      ? { deliveryNotice: displayText(agent.deliveryNotice, DISPLAY_LIMITS.prompt) }
      : {}),
    ...((agent.status === "error" || agent.status === "waiting_for_input") && agent.statusReason
      ? { statusReason: displayText(agent.statusReason, DISPLAY_LIMITS.prompt) }
      : {}),
    ...(agent.pendingQuestion ? { pendingQuestion: agent.pendingQuestion } : {}),
    ...(inputHeld ? { inputHeld } : {}),
    ...(agent.inputDiscarded === true ? { inputDiscarded: true } : {}),
    ...(answerSettlements.length > 0 ? { answerSettlements } : {}),
    // PRD #1401 — the badge. Checked, not copied: see `pullRequestFromDto`.
    ...(pullRequest ? { pullRequest } : {}),
    // PRD #2119 — only a boolean the daemon sent; anything else is unknown.
    ...(typeof agent.projectConfigExists === "boolean" ? { projectConfigExists: agent.projectConfigExists } : {}),
    // PRD #1790 PR C — the daemon's reason, bounded like the other daemon text
    // a tile shows; a blank or non-string value is no warning.
    ...(typeof agent.restoreWarning === "string" && agent.restoreWarning.trim() !== ""
      ? { restoreWarning: displayText(agent.restoreWarning, DISPLAY_LIMITS.prompt) }
      : {}),
    // PRD #2662 M2 — the placement badge, in the crate's words.
    ...(typeof agent.placement === "string" && agent.placement.trim() !== ""
      ? { placement: displayText(agent.placement, DISPLAY_LIMITS.prompt) }
      : {}),
    // PRD #2662 M5a — the blocked hosts and the card's line for them.
    ...blockedHostsFromDto(agent.blockedHosts, agent.blockedLine),
    ...networkNoteFromDto(agent.networkNote, agent.blockedLine),
    // PRD #2662 M5b — the agent's saved work.
    ...workFromDto(agent.workSavedAt, agent.workError),
    ...(agent.onProject === true ? { onProject: true } : {}),
    ...(background ? { background } : {}),
    rows: agent.rows,
    cols: agent.cols,
    activeTool: agent.activeTool?.name,
    activeToolDetail: agent.activeTool?.detail,
    toolCount: agent.toolCount,
    transcript: "",
    tab: agent.tab,
    inOrchestration: Boolean(orchestration),
    isStartRole: orchestration?.isStartRole ?? false,
  };
}

/**
 * PR #416 review M1: every persisted-preferences key is scoped by runtime
 * mode. Fixture sessions used to write projects/profiles/prompts under the
 * SAME keys live mode read back — so one fixture visit could hand a real
 * orchestration activation a working directory that never existed.
 */
export function modeScopedKey(base: string): string {
  return `${base}.${selectRuntimeMode()}`;
}

/**
 * The message shown when the desktop crate sent none. It always does today, so
 * this is a belt-and-braces path — but it used to hardcode `Protocol mismatch`
 * for EVERY incompatible status, which is wrong for the far more common
 * build-stamp case and would have told a user to look at a protocol version
 * that matched (issue #801). It now says which of the two checks failed, using
 * the same flag the Connect anyway affordance is gated on — in the user's terms
 * (CLAUDE.md rule 21), with the numbers left to {@link fallbackConnectionDetail}.
 */
function fallbackConnectionMessage(connection: DesktopSnapshotDto["connection"]): string {
  if (connection.status === "connected") return "Daemon responding";
  if (connection.status !== "incompatible") return "Daemon unavailable";
  if (connection.buildStampMismatchOnly) {
    return "This daemon and this app are different versions. The app has not connected, because it could misread some of what this daemon reports. Run the same version of both.";
  }
  return "This daemon and this app are different versions and cannot work together. Run the same version of both.";
}

/** The technical half of {@link fallbackConnectionMessage}, for the Technical details disclosure. */
function fallbackConnectionDetail(connection: DesktopSnapshotDto["connection"]): string | undefined {
  if (connection.status !== "incompatible") return undefined;
  return `Protocol: app ${connection.clientProtocolVersion}, daemon ${connection.serverProtocolVersion ?? "not reported"}. Builds: app ${connection.clientBuildVersion}, daemon ${connection.daemonBuildVersion ?? "not reported"}.`;
}

/**
 * The snapshot a configured deck with no address renders as (PRD #742 M12).
 *
 * Built as a `DesktopSnapshotDto` and mapped through {@link mapDesktopSnapshot}
 * rather than hand-assembled, so this group has exactly the shape every other
 * deck's does and cannot drift from it — the overview's `DeckGroup` then needs
 * no knowledge of this state at all, because "a deck that is not answering" is
 * already what it renders as a degraded group.
 *
 * `disconnected` is the honest status: nothing answered, and nothing was asked.
 * It keeps the deck out of `decksUp` — an unconfigured deck must never count as
 * one that answered — while leaving it in `decks.length`, which is the
 * denominator the header states.
 *
 * Every field here comes from the crate. The rest of the DTO is the minimum
 * `mapDesktopSnapshot` requires, and each value is a statement about a deck
 * that was never contacted: no protocol version was exchanged, no build stamp
 * was reported, and no agent count is known.
 */
export function unconfiguredDeckSnapshot(deck: UnconfiguredDeckDto, clientProtocolVersion: number, clientBuildVersion: string): DeckSnapshot {
  const snapshot = mapDesktopSnapshot({
    connection: {
      status: "disconnected",
      socketPath: deck.label,
      deckId: deck.deckId,
      deckKind: "remote",
      error: deck.reason,
      clientProtocolVersion,
      clientBuildVersion,
    },
    agents: [],
    protocolVersion: clientProtocolVersion,
    source: "daemon",
  });
  // Set after the map rather than carried through the DTO: this is what the
  // BRIDGE knows about an entry it built, not something a deck reported, and
  // `mapDesktopSnapshot` describes decks that answered.
  snapshot.connection.unconfigured = true;
  if (deck.name) snapshot.connection.name = deck.name;
  return snapshot;
}

/**
 * What a deck that has not reported yet says instead of a state (PRD #742 M14).
 *
 * Written on THIS side rather than carried from the crate, unlike
 * `UnconfiguredDeckDto.reason`: the crate does not know which decks the webview
 * has heard from, so "has not reported yet" is a statement only this bridge is
 * in a position to make. It is deliberately calm — there is nothing for the
 * reader to do and nothing has gone wrong — and it names the fleet rather than
 * the connection, because what the reader is being told is why a group is on
 * screen with nothing in it.
 */
export const PENDING_DECK_MESSAGE = "In the fleet, waiting for it to report.";

/**
 * What a fleet member that has NOT REPORTED YET renders as (PRD #742 M14).
 *
 * # The defect it closes is the moving denominator, not the delay
 *
 * `desktop_bootstrap` answers the RESOLVED deck alone. Every other observed
 * deck appears when its own watcher emits, which for a remote deck means
 * acquiring an ssh tunnel, handshaking and running `ListAgents` — bounded by
 * the crate's reconcile interval for a quiet deck and by `FORWARD_READY_TIMEOUT`
 * (30s) for a tunnel that never comes up. So with two decks configured the
 * header read `DECKS 1/1` and then, seconds later, `2/2`: two statements that
 * both read as "everything is fine", with a TOTAL that changed under the
 * reader. A total that moves is worse than one that is merely incomplete, and
 * this makes it `1/2` then `2/2` — the denominator right from the first frame,
 * with only the numerator climbing.
 *
 * # Why it is a state of its own and not `disconnected`
 *
 * `disconnected` asserts a measurement: something was asked and nothing
 * answered. Nothing has been asked of this deck yet. `loading` is the honest
 * status and {@link ConnectionView.pending} is what tells it from the runtime's
 * own pre-connect seed, which is the app having no deck rather than a deck
 * having no snapshot.
 *
 * # Built through the mapper, like its M12 sibling
 *
 * Same reason {@link unconfiguredDeckSnapshot} is: the group then has exactly
 * the shape every other deck's does and cannot drift from it. The two fields
 * the mapper cannot express are set after it — `loading` is not a status the
 * crate can send, and `pending` is something this bridge knows about an entry
 * it built rather than something a deck reported.
 *
 * It keeps the deck out of `decksUp`, which counts decks that ANSWERED, while
 * leaving it in `decks.length`, which is the denominator the header states —
 * and out of every agent count beside it, for the same reason a disconnected
 * deck is out of them: what it is running is unknown, and adding zero for it
 * would be a wrong number that looks exactly like a right one.
 */
export function pendingDeckSnapshot(deck: ObservedDeckDto, clientProtocolVersion: number, clientBuildVersion: string): DeckSnapshot {
  const snapshot = mapDesktopSnapshot({
    connection: {
      /*
        The nearest thing the wire can say — `loading` is this side's and is set
        below. The mapper does read it on the way through, and what it derives
        is right anyway: `health: "idle"` for a deck with nothing to report, and
        `daemonDetected: false`, since no daemon has answered. The one thing it
        would get wrong is the message, and `error` below supplies that.
      */
      status: "disconnected",
      socketPath: deck.label,
      deckId: deck.deckId,
      deckKind: deck.deckKind === "remote" ? "remote" : "local",
      error: PENDING_DECK_MESSAGE,
      clientProtocolVersion,
      clientBuildVersion,
    },
    agents: [],
    protocolVersion: clientProtocolVersion,
    source: "daemon",
  });
  snapshot.connection.status = "loading";
  snapshot.connection.pending = true;
  if (deck.name) snapshot.connection.name = deck.name;
  return snapshot;
}

/**
 * Issue #1757: whether an agent's work is under way. A Waiting agent is waiting
 * on a command it started this turn and will resume when it finishes, so to the
 * user it is busy, exactly as a Running one is. The workflow node's `active`
 * stage, the snapshot's `currentNode` and the toolbar's "active" count all read
 * this one predicate, so they cannot disagree about which agent is current.
 */
export function isWorkUnderWay(status: AgentStatus): boolean {
  return status === "running" || status === "waiting";
}

export function mapDesktopSnapshot(dto: DesktopSnapshotDto, previous?: DeckSnapshot, evidence?: EvidenceItem[], handoffs?: HandoffEdge[]): DeckSnapshot {
  /*
    PRD #742 M5. This was `dto.connection.socketPath` — `Endpoint::describe()`,
    a sentence for a human — and that string is not an identity: it renders
    neither the remote socket path, the identity file nor the jump host, so two
    stored rows naming two daemons on ONE host produced one `daemonId` and one
    group. The crate now carries `EndpointIdentity` itself, and this reads it.

    `socketPath` is still what the UI renders; it just no longer keys anything.
  */
  const daemonId = dto.connection.deckId;
  const agents = dto.agents.map((agent, index) => agentFromDto(agent, index, daemonId));
  const hostMetrics = dto.connection.status === "connected" ? dto.hostMetrics ?? previous?.hostMetrics : undefined;
  // Three tiers since PRD #819 M6, not four. The daemon-reported agent cwd
  // leads, as it always did; the removed tier was the desktop's own guess at a
  // project directory, which is the read this PRD moved daemon-side.
  const cwd = agents.find((agent) => agent.cwd)?.cwd
    ?? (previous?.worktree?.startsWith("/") ? previous.worktree : undefined)
    ?? "No active project";
  const repo = cwd.split("/").filter(Boolean).at(-1) ?? cwd;
  const stages: WorkflowStage[] = agents.map((agent, index) => ({
    id: `agent-${agent.id}`,
    label: agent.role,
    agentId: agent.id,
    // Issue #714: a quota-blocked agent keeps its own node state, as it does on
    // its tile, rather than falling through to `queued` — it is alive, it is
    // not waiting its turn, and a person has to act on it.
    // Issue #1757: a Waiting agent's work is still under way, so its node is active.
    status: isWorkUnderWay(agent.status) ? "active" : agent.status === "passed" ? "passed" : agent.status === "failed" ? "failed" : agent.status === "blocked" ? "blocked" : "queued",
    // No attempt: no daemon tracks a retry count, and a hardcoded one made
    // every live node claim one (PRD #745 M8).
    enabled: true,
  }));

  return {
    runId: previous?.runId ?? "live-daemon",
    repo,
    // No branch: nothing daemon-side tracks one, and the literal "Unavailable"
    // this used to carry was a placeholder the topbar printed as if it were the
    // checked-out branch (PRD #745 M8).
    worktree: cwd,
    // Issue #887: copied through so `projectsRevision` can key on it. Nothing
    // renders it.
    // #1083: see `DesktopSnapshotDto.allDecks`.
    allDecks: dto.allDecks === true,
    // PRD #1258 M4: a connected deck keeps its last host answer through a
    // snapshot that carries none; a deck that is not connected shows none.
    ...(hostMetrics === undefined ? {} : { hostMetrics }),
    // Issue #1965: only a connected deck's reply says which roles exited.
    ...(dto.connection.status === "connected" && dto.endedRoles?.length ? { endedRoles: dto.endedRoles } : {}),
    connection: {
      status: dto.connection.status === "incompatible" ? "error" : dto.connection.status,
      deckId: dto.connection.deckId,
      socketPath: dto.connection.socketPath,
      message: dto.connection.error ?? fallbackConnectionMessage(dto.connection),
      // Paired with the message it explains: the crate's own detail with the
      // crate's sentence, the synthesised one only with the synthesised sentence.
      detail: dto.connection.error === undefined ? fallbackConnectionDetail(dto.connection) : dto.connection.errorDetail,
      daemonDetected: dto.connection.status === "connected" || dto.connection.status === "incompatible",
      runningAgentCount: dto.connection.runningAgentCount,
      buildStampMismatchOnly: dto.connection.buildStampMismatchOnly,
      clientBuildVersion: dto.connection.clientBuildVersion,
      daemonBuildVersion: dto.connection.daemonBuildVersion,
      deckKind: dto.connection.deckKind === "remote" ? "remote" : "local",
      localOnlyReason: dto.connection.localOnlyReason,
      ...(dto.connection.stopDaemonReason === undefined ? {} : { stopDaemonReason: dto.connection.stopDaemonReason }),
      selectionFallback: dto.connection.selectionFallback,
      newAgentReason: dto.connection.newAgentReason,
      listingOptions: dto.connection.listingOptions === true,
      /* PRD #2557: only when the deck advertises it, so a connection from an
         older daemon reads exactly as before. */
      ...(dto.connection.fleetView === true ? { fleetView: true } : {}),
      ...(dto.connection.upgradeOffer === undefined ? {} : { upgradeOffer: dto.connection.upgradeOffer }),
      ...(dto.connection.disconnectedReason === undefined ? {} : { disconnectedReason: dto.connection.disconnectedReason }),
      // Issue #1637: without this the live app never shows a notice, whatever
      // the daemon reported — only the fixture, which skips this mapping, did.
      ...(dto.connection.hookBinaryNotices?.length ? { hookBinaryNotices: dto.connection.hookBinaryNotices } : {}),
      // Issue #2330: the requests that open the review on their own, only
      // from a connected deck (a deck that is not connected cannot be answered).
      ...(dto.connection.status === "connected" && dto.connection.trustRequests?.length ? { trustRequests: dto.connection.trustRequests } : {}),
      // PRD #1886 part B: the question about agents stopping the deck, only
      // from a connected deck (one that is not connected cannot be answered).
      ...(dto.connection.status === "connected" && dto.connection.agentPermissions ? { agentPermissions: dto.connection.agentPermissions } : {}),
      // PRD #1666 part 2 (G-fix7c): which process this listing is, so a
      // restart that leaves no agent behind is still seen as one.
      ...(dto.connection.status === "connected" && dto.connection.incarnation ? { incarnation: dto.connection.incarnation } : {}),
    },
    // Issue #714: a blocked agent needs a person, so it is `attention` — below
    // `failed`, since nothing has crashed.
    health: dto.connection.status === "incompatible" ? "failed" : dto.connection.status === "disconnected" ? "idle" : agents.some((agent) => agent.status === "failed") ? "failed" : agents.some((agent) => agent.status === "blocked") ? "attention" : "healthy",
    elapsed: previous?.elapsed ?? "—",
    spend: previous?.spend ?? 0,
    currentNode: Math.max(1, agents.findIndex((agent) => isWorkUnderWay(agent.status)) + 1),
    totalNodes: agents.length,
    paused: false,
    stages,
    agents: agents.map((agent) => {
      const old = previous?.agents.find((candidate) => candidate.id === agent.id);
      return old ? { ...agent, transcript: old.transcript } : agent;
    }),
    evidence: evidence ?? previous?.evidence ?? [],
    handoffs: handoffs ?? previous?.handoffs ?? [],
  };
}

/**
 * Every scenario `?state=` accepts. Keeping the accepted values in one list
 * next to `FixtureState` means adding a scenario cannot silently fail to be
 * reachable from the URL — the previous inline `||` chain had to be edited in
 * lockstep with the fixture and was not.
 */
const FIXTURE_STATES: readonly FixtureState[] = ["connected", "crowded", "disconnected", "error", "empty", "fleet", "docs", "docs-pr", "docs-generate", "docs-fleet", "docs-added", "voice-pages", "upgrade", "upgrade-error", "hook-notice", "docs-question", "docs-restart", "docs-antigravity"];

/** The Substrate fixture's options from the preview's URL. */
function substrateFixtureOptions(search: string): Parameters<typeof fixtureSubstrateApi>[0] {
  const params = new URLSearchParams(search);
  const check = params.get("substrate-check");
  const hold = params.get("substrate-hold");
  const unanswered = params.get("substrate-unanswered");
  const unsent = params.get("substrate-unsent");
  return {
    older: params.get("substrate") === "older",
    checkReport: check !== null && Object.hasOwn(FIXTURE_CHECK_REPORTS, check) ? check as FixtureCheckReport : undefined,
    heldSaves: hold ? new Set([hold]) : undefined,
    unansweredSaves: unanswered ? new Set([unanswered]) : undefined,
    unsentSaves: unsent ? new Set([unsent]) : undefined,
    unreadableAfterUnconfirmed: params.get("substrate-unreadable") === "1",
  };
}

class FixtureDeckBridge implements DeckBridge {
  readonly mode = "fixture" as const;
  /**
   * PRD #2662: an in-memory Substrate settings file per deck. `substrate=older`
   * answers every deck as a daemon that predates the settings;
   * `substrate-check=router-pass`, `router-fail` or `disk-not-applied` makes
   * the check answer that report (`FIXTURE_CHECK_REPORTS`); `substrate-hold=<key>` leaves a save of
   * that key unanswered; `substrate-unanswered=<key>` stores a save of that
   * key and answers it as unconfirmed, as a lost reply leaves it;
   * `substrate-unsent=<key>` refuses a save of that key as never sent; and
   * `substrate-unreadable=1` fails every reading after an unconfirmed save.
   */
  readonly substrate = fixtureSubstrateApi(substrateFixtureOptions(typeof window === "undefined" ? "" : window.location.search));
  /**
   * PRD #2119: the preview answers Generate config as a daemon that posted the
   * request would, with the sentence the app shows for it. Nothing is sent.
   */
  async generateConfig(): Promise<GenerateConfigResult> {
    return { outcome: "sent", messageId: "m-fixture-config", message: "Config request sent to the agent's inbox." };
  }
  /**
   * PRD #2374 — the `agent-cards` docs scene's card list: served only for
   * `/?fixture=1&state=docs&cards=1`, so no other fixture scene shows cards,
   * needs-you bells or row menus; issue #2418's tree scene, with eight roots
   * and their trees, for `cards=tree`; issue #2399's batch scene, the same
   * cards from a daemon that does batches, for `cards=batch`. Every other deck
   * and scene answers as a daemon without cards does.
   */
  async agentCards(deckId: string): Promise<AgentCardsSnapshot | null> {
    const cards = this.sceneCardsFor(deckId);
    return cards && cards.deckId === deckId ? cards : null;
  }
  /** The scene's cards for one deck: PR #2491's `cards=fleet` scene has two daemons showing cards; every other scene one at most. */
  private sceneCardsFor(deckId: string): AgentCardsSnapshot | null {
    if (this.fleetCardsScene()) return fleetAgentCards(deckId) ?? null;
    const cards = this.sceneCards();
    return cards && cards.deckId === deckId ? cards : null;
  }
  private fleetCardsScene(): boolean {
    return this.fixtureState === "docs-fleet" && new URLSearchParams(window.location.search).get("cards") === "fleet";
  }
  /**
   * The docs and tree scenes' cards, as last pushed. Issue #2418 review: the
   * tree scenes (`cards=tree`, `cards=tree-nested`) let a browser test push a
   * changed list through `window.__dadFixtureCards`, so it can watch the view
   * follow a live update; the preview itself never changes them.
   */
  private treeCards?: AgentCardsSnapshot;
  /** The tree scene's deck as it was before a browser test took it offline, kept to bring back. */
  private offlineDeck?: DeckSnapshot;
  private cardListeners = new Set<(snapshot: AgentCardsSnapshot) => void>();
  private sceneCards(): AgentCardsSnapshot | null {
    const scene = new URLSearchParams(window.location.search).get("cards");
    if (this.fixtureState !== "docs") return null;
    /* PRD #2662 M3: the mixed team's scenes carry their own cards. */
    const substrateTeam = substrateTeamScene();
    if (substrateTeam) return substrateTeamCards(substrateTeam);
    if (scene === "1") return docsAgentCards();
    if (scene === "batch") return docsBatchAgentCards();
    if (scene !== "tree" && scene !== "tree-nested") return null;
    if (!this.treeCards) {
      this.treeCards = treeAgentCards(scene);
      const push = (next: AgentCardsSnapshot) => {
        this.treeCards = next;
        for (const listener of this.cardListeners) listener(next);
      };
      /* PR #2491 review J2: `connected(false)` makes the scene's deck stop
         answering, as a daemon that went away does (no agents, and the
         runtime drops its cards); `connected(true)` brings it back, and the
         runtime reads its cards again. */
      const connected = (online: boolean) => {
        if (online && this.offlineDeck) {
          this.snapshot = this.offlineDeck;
          this.offlineDeck = undefined;
        } else if (!online && !this.offlineDeck) {
          this.offlineDeck = this.snapshot;
          this.snapshot = { ...structuredClone(this.snapshot), connection: { ...this.snapshot.connection, status: "disconnected", message: "The fixture daemon stopped answering." }, agents: [] };
        }
        this.emitSnapshot();
      };
      (window as Window & { __dadFixtureCards?: unknown }).__dadFixtureCards = { snapshot: () => structuredClone(this.treeCards), push, connected };
    }
    return this.treeCards;
  }
  /**
   * PRD #2557 — the Fleet scene (`/?fixture=1&state=docs&fleet-view=1`): one
   * dispatcher holding the round-three view a real dispatcher composed, and
   * an agent that belongs to no dispatcher. A request and a pressed control
   * are recorded, as a daemon would act on them, and a pressed control's
   * delivery starts queued. `window.__dadFixtureFleetView` lets a browser
   * test read the listing, push a changed one and read what was asked; it is
   * there from the start, whether or not Fleet is shown, so a test can prove
   * that Table and Cards ask nothing. Every other scene has no fleet views.
   */
  private fleetViewsState?: FleetViews;
  private fleetCalls: { requests: { dispatcherPaneId: string; force: boolean }[]; controls: FleetControlRequest[] } = { requests: [], controls: [] };
  /** Issue #2616 — the messages sent from the scene's "Message the dispatcher" fields. */
  private fleetMessages: FleetViewMessageRequest[] = [];
  private fleetViewListeners = new Set<(views: FleetViews) => void>();
  private fleetViews(): FleetViews | null {
    if (this.fixtureState !== "docs" || !fleetViewScene()) return null;
    if (!this.fleetViewsState) {
      const first = fixtureFleetViews(structuredClone(fleetViewDispatcherMessages) as unknown[]);
      this.fleetViewsState = first;
      const push = (next: FleetViews) => this.pushFleetViews(next);
      (window as Window & { __dadFixtureFleetView?: unknown }).__dadFixtureFleetView = {
        snapshot: (): FleetViews => structuredClone(this.fleetViewsState ?? first),
        push,
        calls: () => structuredClone(this.fleetCalls),
      };
    }
    return this.fleetViewsState;
  }
  private pushFleetViews(next: FleetViews): void {
    this.fleetViewsState = structuredClone(next);
    for (const listener of this.fleetViewListeners) listener(structuredClone(next));
  }
  async listFleetViews(deckId?: string): Promise<FleetViews> {
    const views = this.fleetViews();
    if (!views || (deckId !== undefined && deckId !== views.deckId)) throw new Error(FLEET_VIEWS_UNSUPPORTED);
    return structuredClone(views);
  }
  async subscribeFleetViews(listener: (views: FleetViews) => void): Promise<Unsubscribe> {
    this.fleetViews();
    this.fleetViewListeners.add(listener);
    return () => { this.fleetViewListeners.delete(listener); };
  }
  async requestFleetView(dispatcherPaneId: string, force: boolean): Promise<FleetViewRequestAnswer> {
    const views = this.fleetViews();
    if (!views?.dispatchers.some((row) => row.dispatcherPaneId === dispatcherPaneId)) throw new Error(`no dispatcher is listed in pane ${dispatcherPaneId}`);
    this.fleetCalls.requests.push({ dispatcherPaneId, force });
    return { asked: true, askedAt: new Date().toISOString() };
  }
  async sendFleetControl(request: FleetControlRequest): Promise<{ messageId: string }> {
    const views = this.fleetViews();
    const row = views?.dispatchers.find((candidate) => candidate.dispatcherPaneId === request.dispatcherPaneId);
    if (!views || !row) throw new Error(`no dispatcher is listed in pane ${request.dispatcherPaneId}`);
    /* As the deck does: a press names the view it was made in. */
    if (row.view?.viewId !== request.viewId) throw new Error("the view this control was pressed in is no longer shown; nothing was sent");
    const repeat = row.deliveries.find((delivery) => delivery.requestId === request.requestId);
    if (repeat) return { messageId: repeat.messageId ?? "m-fixture-fleet" };
    this.fleetCalls.controls.push({ ...request });
    const messageId = `t-fixture-fleet-${this.fleetCalls.controls.length}`;
    const next = structuredClone(views);
    const target = next.dispatchers.find((candidate) => candidate.dispatcherPaneId === request.dispatcherPaneId)!;
    target.deliveries = [...target.deliveries, { requestId: request.requestId, sourceComponentId: request.sourceComponentId, text: request.text, sentAt: new Date().toISOString(), messageId, revision: request.revision, ...fixtureTyped(target.status, request.text) }];
    this.pushFleetViews(next);
    return { messageId };
  }
  /* Issue #2620 (review D1) — as the deck does: a lookup by request id that sends nothing; a press the scene's ledger does not list is unknown. */
  async typedPressStatus(requestId: string): Promise<TypedPressStatus> {
    const delivery = this.fleetViews()?.dispatchers.flatMap((row) => row.deliveries).find((candidate) => candidate.requestId === requestId);
    return delivery === undefined ? { outcome: "unknown" } : { outcome: "accepted", ...(delivery.typedState !== undefined ? { typedState: delivery.typedState } : {}) };
  }
  /* Issue #2620 — as the deck does: only a press that still waits is cancelled, and nothing of it is sent. */
  async cancelTypedPress(deliveryId: string): Promise<void> {
    const views = this.fleetViews();
    const row = views?.dispatchers.find((candidate) => candidate.deliveries.some((delivery) => delivery.messageId === deliveryId));
    const delivery = row?.deliveries.find((candidate) => candidate.messageId === deliveryId);
    if (!views || !row || !delivery) throw new Error("the deck holds no typed press with this id (the daemon may have restarted)");
    if (delivery.typedState !== "waiting") throw new Error("the deck has already typed this press, or it ended; it can no longer be cancelled");
    const next = structuredClone(views);
    const target = next.dispatchers.find((candidate) => candidate.dispatcherPaneId === row.dispatcherPaneId)!;
    target.deliveries = target.deliveries.map((candidate) => {
      if (candidate.messageId !== deliveryId) return candidate;
      const { waitReason: _reason, ...rest } = candidate;
      return { ...rest, typedState: "cancelled", state: "not_delivered" as const };
    });
    this.pushFleetViews(next);
  }
  /* Issue #2616 — as the deck does: blank text is refused, and the message's delivery is listed under the deck's own source id. */
  async sendFleetViewMessage(request: FleetViewMessageRequest): Promise<{ messageId: string }> {
    const views = this.fleetViews();
    const row = views?.dispatchers.find((candidate) => candidate.dispatcherPaneId === request.dispatcherPaneId);
    if (!views || !row) throw new Error(`no dispatcher is listed in pane ${request.dispatcherPaneId}`);
    /* As the deck does: a message names the dispatcher its field was drawn for. */
    if (row.agentId !== request.expectedAgentId) throw new Error(`the dispatcher in pane ${request.dispatcherPaneId} has changed since this message was written: another agent runs there now; nothing was sent`);
    if (request.text.trim() === "") throw new Error("the message is empty; nothing was sent");
    const repeat = row.deliveries.find((delivery) => delivery.requestId === request.requestId);
    if (repeat) return { messageId: repeat.messageId ?? "m-fixture-fleet-message" };
    this.fleetMessages.push({ ...request });
    const messageId = `t-fixture-fleet-message-${this.fleetMessages.length}`;
    const next = structuredClone(views);
    const target = next.dispatchers.find((candidate) => candidate.dispatcherPaneId === request.dispatcherPaneId)!;
    target.deliveries = [...target.deliveries, { requestId: request.requestId, sourceComponentId: "fleet-view-message", text: request.text, sentAt: new Date().toISOString(), messageId, revision: target.view?.revision ?? 0, ...fixtureTyped(target.status, request.text) }];
    this.pushFleetViews(next);
    return { messageId };
  }
  async subscribeAgentCards(listener: (snapshot: AgentCardsSnapshot) => void): Promise<Unsubscribe> {
    this.sceneCards();
    this.cardListeners.add(listener);
    return () => { this.cardListeners.delete(listener); };
  }
  /**
   * PRD #1790 stage 2 — the preview's interrupted work, served only with
   * `interrupted=1` in the URL, `interrupted=many` for 27 more units than
   * the three (a list longer than the dialog), or `interrupted=unread` for an
   * empty list that says the journal could not be read whole (verification
   * finding N4), or `interrupted=restore` (PRD #1790 stage 3) for a unit
   * that can be restored and a Pi that can only start over, or
   * `interrupted=restore-long` for the same with an agent name far longer
   * than the dialog is tall: a daemon that does not support it otherwise.
   * Dismiss, a real reclaim, restore and start-over remove the item for the
   * rest of the session.
   */
  private readonly interrupted = (() => {
    const asked = new URLSearchParams(typeof window === "undefined" ? "" : window.location.search).get("interrupted");
    const restorable = asked === "restore" || asked === "restore-long";
    /* PRD #1790 — `interrupted=auto-held` (the deck held its automatic restore after a crash loop) and `interrupted=auto-started-over` (it started a unit over and holds its saved task). */
    /* `interrupted=auto-docs` is the same over the `docs` state's agents, and `interrupted=auto-team` over a team brought back in its seats, for the docs screenshots. */
    const automatic = asked === "auto-held" ? "held" : asked === "auto-started-over" ? "started-over" : asked === "auto-docs" ? "docs" : asked === "auto-team" ? "team" : undefined;
    return fixtureInterruptedWork(asked === "1" || asked === "many" || asked === "unread" || restorable || automatic !== undefined, asked === "many" ? 27 : 0, asked === "unread", restorable, asked === "restore-long", automatic);
  })();
  async interruptedWorkList(target: InterruptedTarget): Promise<InterruptedReply<InterruptedList>> {
    return this.interrupted.list(target);
  }
  async interruptedWorkShow(target: InterruptedTarget, id: string, reportsFrom: number): Promise<InterruptedReply<InterruptedShow>> {
    return this.interrupted.show(target, id, reportsFrom);
  }
  async interruptedWorkReclaim(target: InterruptedTarget, id: string, dryRun: boolean): Promise<InterruptedReply<ReclaimOutcome>> {
    return this.interrupted.reclaim(target, id, dryRun);
  }
  async interruptedWorkDismiss(target: InterruptedTarget, ids: string[]): Promise<InterruptedReply<DismissOutcome>> {
    return this.interrupted.dismiss(target, ids);
  }
  async interruptedWorkRestore(target: InterruptedTarget, id: string, agents: string[], mode: RestoreMode, dryRun: boolean): Promise<InterruptedReply<RestoreOutcome>> {
    return this.interrupted.restore(target, id, agents, mode, dryRun);
  }
  async interruptedWorkStartOver(target: InterruptedTarget, id: string, agent: string, dryRun: boolean): Promise<InterruptedReply<StartOverOutcome>> {
    return this.interrupted.startOver(target, id, agent, dryRun);
  }
  /** PRD #2662 M5b — the preview's save: the agent's work is in the repository, unless the scene says its sandbox cannot hand it over. */
  async fetchAgentWork(deckId: string, agentId: string): Promise<string | undefined> {
    const deck = this.fleet.find((candidate) => candidate.connection.deckId === deckId);
    const agent = deck?.agents.find((one) => one.id === agentId);
    if (!deck || !agent?.placement) return `agent ${agentId} does not run in Substrate`;
    if (agent.workError) return `the work was not saved: ${agent.workError}`;
    deck.agents = deck.agents.map((one) => one.id === agentId ? { ...one, workSavedAt: Math.floor(Date.now() / 1000) } : one);
    this.emitSnapshot();
    return undefined;
  }
  /** PRD #2662 M5b — `project-note=<text>` in the preview's URL is what the deck says of every directory. */
  async projectNote(): Promise<string | undefined> {
    return (typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("project-note")) ?? undefined;
  }
  /**
   * PRD #2662 M5a — the preview's allow: the host leaves the agent's blocked
   * list, or every agent's on the deck, as the daemon clears it.
   * `substrate-allow=hold` leaves it unanswered, `full` and `still` answer as
   * a daemon whose agent has no room for the host or whose cluster has not
   * written it yet, and `missed` saves a deck-wide allow the cluster refuses
   * to give the coder (`FIXTURE_NETWORK_WORDS`).
   */
  async allowSubstrateHost(deckId: string, host: string, agent?: { agentId: string; incarnation?: string }): Promise<string | undefined> {
    const deck = this.fleet.find((candidate) => candidate.connection.deckId === deckId);
    if (!deck) return "This deck is not shown here.";
    const outcome = typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("substrate-allow");
    if (outcome === "hold") return new Promise<never>(() => {});
    if (outcome === "full") return FIXTURE_NETWORK_WORDS.full;
    if (outcome === "still") return FIXTURE_NETWORK_WORDS.stillAllowing;
    const missed = outcome === "missed" && agent === undefined;
    if (missed) deck.agents = deck.agents.map((one) => one.displayName === "coder" ? { ...one, networkNote: FIXTURE_NETWORK_WORDS.note, blockedLine: "Network not updated" } : one);
    const covers = (name: string) => name === host || (host.startsWith("*.") && name.endsWith(host.slice(1)) && !name.slice(0, -(host.length - 1)).includes("."));
    deck.agents = deck.agents.map((one) => {
      if (agent !== undefined && one.id !== agent.agentId) return one;
      if (!one.blockedHosts) return one;
      const blockedHosts = one.blockedHosts.filter((blocked) => !covers(blocked.host));
      const placement = blockedHosts.length === 0 && one.placement === "Substrate · blocked" ? "Substrate" : one.placement;
      const { blockedHosts: _hosts, blockedLine: _line, ...rest } = one;
      /* A network note keeps its line with no host left, as the crate's does. */
      const blockedLine = blockedHosts.length > 0
        ? `${blockedLineOf(blockedHosts)}${one.networkNote ? " · network not updated" : ""}`
        : one.networkNote ? "Network not updated" : undefined;
      return { ...rest, ...(placement ? { placement } : {}), ...(blockedHosts.length > 0 ? { blockedHosts } : {}), ...(blockedLine ? { blockedLine } : {}) };
    });
    this.emitSnapshot();
    if (missed) return FIXTURE_NETWORK_WORDS.deckMissed;
    return undefined;
  }
  /** PRD #1790 decision D4 — the preview's Send saved task: once per agent the `interrupted=auto-started-over` scene holds a task for. */
  async sendSavedTask(deckId: string, instanceId: string, agentId: string): Promise<string | undefined> {
    return this.interrupted.sendSavedTask(deckId, instanceId, agentId);
  }
  /**
   * PRD #2374 decision 2026-11-24 — the preview's card actions editor, for
   * the `cards=tree` scene's daemon (it advertises the editor): a catalog of
   * the deck's defaults that applies each edit for the rest of the session
   * ({@link createFixtureCardCatalog}). Any other deck or scene is refused, as
   * a daemon without the editor is.
   */
  private readonly cardCatalog = createFixtureCardCatalog();
  /** PR #2491 — the `cards=fleet` scene's second daemon keeps a catalog of its own. */
  private readonly remoteCardCatalog = createFixtureCardCatalog();
  /*
   * PR #2491 re-audit (F2): bound to a daemon process as the production
   * bridge and backend bind it — a read or an edit naming none is refused in
   * their words, and one naming a process other than the one whose cards the
   * deck shows is refused as a replaced daemon is; an edit adds that nothing
   * was saved.
   */
  private cardCatalogFor(deckId: string, instanceId: string | undefined, edits: boolean) {
    const unsent = edits ? "; nothing was saved" : "";
    if (!instanceId) throw new Error(`${CARD_CATALOG_DAEMON_UNNAMED}${unsent}`);
    const cards = this.sceneCardsFor(deckId);
    if (!cards || cards.deckId !== deckId || cards.catalogEdit !== true) throw new Error("this deck's daemon is from a release whose card actions cannot be edited from the app");
    if (cards.instanceId !== instanceId) throw new Error(`${CARD_CATALOG_DAEMON_REPLACED}${unsent}`);
    return deckId === FIXTURE_REMOTE_DAEMON_ID ? this.remoteCardCatalog : this.cardCatalog;
  }
  async readCardCatalog(deckId: string, instanceId: string | undefined): Promise<EditableCardCatalog> {
    return this.cardCatalogFor(deckId, instanceId, false).read();
  }
  async editCardCatalog(deckId: string, edit: CardCatalogEdit, instanceId: string | undefined): Promise<EditableCardCatalog> {
    return this.cardCatalogFor(deckId, instanceId, true).edit(edit);
  }
  /**
   * Issue #2399 — the preview answers a batch as a daemon would, from the
   * cards it shows: a preview includes each card offering the action enabled,
   * with that card's own exact text, and skips the rest with a reason; an
   * execution queues the text for every confirmed entry, as a daemon answers
   * it (`state: "queued"`), except the one agent the `cards=batch` scene's
   * daemon refuses, so its results show a partial failure. Nothing changes in
   * the fixture's state.
   */
  async invokeCardActionBatch(deckId: string, actionId: string, options: CardBatchOptions): Promise<CardBatchResult> {
    const shown = this.fleetCardsScene() ? this.sceneCardsFor(deckId) : this.treeCards ?? this.sceneCards();
    const cards = shown && shown.deckId === deckId ? shown.entries : [];
    const entries = options.entries.map((target): CardBatchOutcome => {
      const card = cards.find((candidate) => candidate.pane_id === target.pane_id && candidate.agent_id === target.agent_id);
      const base = { pane_id: target.pane_id, agent_id: target.agent_id, ...(card ? { name: card.name } : {}) };
      if (options.mode === "execute") {
        const refused = card && new URLSearchParams(window.location.search).get("cards") === "batch" ? docsBatchExecuteFailure(card.agent_id) : undefined;
        if (refused) return { ...base, outcome: "failed", ...refused };
        if (card && actionId.startsWith("close")) {
          const unsaved = this.closeLosesWork(deckId, card.agent_id);
          return unsaved ? { ...base, outcome: "failed", ...unsaved } : { ...base, outcome: "closed" };
        }
        return card ? { ...base, outcome: "delivered", message_id: `m-fixture-batch-${target.agent_id}`, state: "queued" } : { ...base, outcome: "failed", code: "unknown_entry", message: "there is no such card" };
      }
      const action = card?.actions.find((candidate) => candidate.id === actionId);
      if (!card) return { ...base, outcome: "skipped", code: "unknown_entry", message: "there is no such card" };
      if (!action) return { ...base, outcome: "skipped", code: "unknown_action", message: `${card.name}'s card does not offer this action` };
      if (!action.enabled) return { ...base, outcome: "skipped", code: action.disabled_reason ?? "action_disabled", message: "the agent is not running" };
      return { ...base, outcome: "included", label: action.label, kind: action.kind, ...(action.prompt ? { prompt: action.prompt, prompt_source: action.prompt_source ?? "catalog" } : {}), action_token: action.token, instance_id: shown?.instanceId ?? card.instance_id };
    });
    return { request_id: options.requestId, entries };
  }
  /** PRD #2662 M5b — why the deck would refuse to close an agent from its card: its work did not come back. */
  private closeLosesWork(deckId: string, agentId: string): { code: string; message: string } | undefined {
    const why = this.fleet.flatMap((deck) => deck.agents).find((agent) => agent.daemonId === deckId && agent.id === agentId)?.workError;
    return why ? { code: "unsaved_work", message: `none of the agent's work is saved (${why}), and stopping it now loses all of it` } : undefined;
  }
  /**
   * The preview answers a card action as a daemon that queued it would;
   * nothing changes in the fixture's state. With `?press=no-answer` (issue
   * #2490) it answers as the desktop does for a deck that never answered.
   * A close of an agent whose work did not come back is refused as the deck
   * refuses it (PRD #2662 M5b).
   */
  async invokeCardAction(target: AgentCardTarget, actionId: string, options: CardActionOptions): Promise<CardActionResult> {
    if (new URLSearchParams(window.location.search).get("press") === "no-answer") {
      return { request_id: options.requestId ?? newCardRequestId(), outcome: "unknown", code: "no_answer", message: "the deck did not answer within 25s, so it is not known whether this agent got it; the deck may still deliver it. Check the agent before sending again" };
    }
    const unsaved = actionId.startsWith("close") ? this.closeLosesWork(target.deckId, target.agentId) : undefined;
    if (unsaved) return { request_id: options.requestId ?? newCardRequestId(), outcome: "refused", ...unsaved };
    if (actionId === "close" || actionId === "close-keep-worktree") return { request_id: options.requestId ?? newCardRequestId(), outcome: "refused", code: "client_side_action", message: "the preview closes no agent" };
    return { request_id: options.requestId ?? newCardRequestId(), outcome: "sent", message_id: "m-fixture-card" };
  }
  /**
   * The whole fixture fleet, selected deck first (PRD #742 M4). One entry for
   * every scenario but `fleet`, which is the three-deck one.
   */
  private fleet: DeckFleet;
  private readonly fixtureState: FixtureState;
  private fleetListeners = new Set<FleetListener>();
  private terminalListeners = new Set<TerminalListener>();
  private settings?: DesktopSettingsDto;
  /**
   * PRD #1223 M4 — the decks this preview plays as OLDER than the PRD: no
   * listing verb and no options query. Since U1 removed the typed path such a
   * deck has no directory step, so its connection carries the crate's
   * `newAgentReason` and the New agent dialog shows it disabled at the deck
   * step. Chosen by `?older=`: `1` or `all` for every deck, otherwise a
   * comma-separated list of fixture deck ids. Empty by default.
   */
  private olderDecks: "all" | ReadonlySet<string> = new Set();
  /**
   * PRD #1223 M6 — the decks this preview plays as built for a non-Unix
   * platform: they list directories and answer the options query, but do not
   * advertise `prepared-role-command`, so they cannot launch an orchestration
   * from this flow. Chosen by `?nonunix=`, a comma-separated list of fixture
   * deck ids. Empty by default.
   */
  private nonUnixDecks: ReadonlySet<string> = new Set();
  /**
   * PRD #1885 — `?trust=changed` plays the `project-trust` docs scene: the
   * fixture project defines `team` ({@link DOCS_TRUST_ORCHESTRATION}), and its
   * review answers `changed` instead of approved, so starting it opens the
   * Review project commands dialog. Off by default.
   */
  private docsTrustReview = false;
  /** PRD #2174 — whether the star reminder was answered in this preview. */
  private starAnswered = false;
  /** PRD #1223 M4 — the command each fixture deck last started a plain agent with, as the live crate keeps it: per deck, in memory. */
  private lastCommands = new Map<string, string>();
  /** PRD #1487 M5 — decks with a fixture upgrade running, and the restart questions waiting on an answer. */
  private upgradesInFlight = new Set<string>();
  private upgradeQuestions = new Map<string, { questionId: number; answer: (choice: UpgradeChoice) => void }>();
  private upgradeCount = 0;
  private upgradeQuestionCount = 0;
  private restartScheduled = false;

  /**
   * The selected deck, which is the only one every mutating fixture action
   * touches (PRD #742 DECISION 1). An accessor rather than a second field
   * so the two can never disagree.
   */
  private get snapshot(): DeckSnapshot {
    return this.fleet[0];
  }

  private set snapshot(value: DeckSnapshot) {
    this.fleet[0] = value;
  }

  constructor() {
    const requestedState = new URLSearchParams(window.location.search).get("state");
    const state = FIXTURE_STATES.find((candidate) => candidate === requestedState) ?? "connected";
    this.fixtureState = state;
    this.fleet = createFixtureFleet(state);
    const older = new URLSearchParams(window.location.search).get("older");
    if (older === "1" || older === "all") this.olderDecks = "all";
    else if (older) this.olderDecks = new Set(older.split(",").map((deckId) => deckId.trim()).filter(Boolean));
    const nonUnix = new URLSearchParams(window.location.search).get("nonunix");
    if (nonUnix) this.nonUnixDecks = new Set(nonUnix.split(",").map((deckId) => deckId.trim()).filter(Boolean));
    this.docsTrustReview = new URLSearchParams(window.location.search).get("trust") === "changed";
    this.fleet.forEach((deck) => this.markOlderDeck(deck));
    /* PRD #2557 — the Fleet scene's deck advertises fleet views, and its
       browser hook is there before anything lists them. */
    if (this.fleetViews()) this.fleet[0].connection.fleetView = true;
  }

  private isOlderDeck(deckId: string): boolean {
    return this.olderDecks === "all" || this.olderDecks.has(deckId);
  }

  /** Whether `deckId` cannot launch an orchestration from the New agent flow: an older deck, or a non-Unix one. */
  private withholdsConfiguredRoles(deckId: string): boolean {
    return this.isOlderDeck(deckId) || this.nonUnixDecks.has(deckId);
  }

  /**
   * Give a deck this preview plays as older the connection's `newAgentReason`,
   * as the live crate does for a deck without `list-directories` — and every
   * other connected deck `listingOptions` (issue #1240), as the crate does for
   * a deck at this build.
   */
  private markOlderDeck(deck: DeckSnapshot): void {
    const deckId = deck.connection.deckId;
    if (deckId === undefined || deck.connection.status !== "connected") return;
    if (this.isOlderDeck(deckId)) deck.connection.newAgentReason = FIXTURE_NO_LISTING_REASON;
    else deck.connection.listingOptions = true;
  }

  /**
   * The fixture half of `DeckScope::resolve` plus a live handshake: a deck the
   * preview does not show is refused in the crate's own wording, and one it
   * shows as unreachable is refused as not connected. Every deck-targeted
   * fixture verb goes through here, so none of them can fall back to the
   * selected deck.
   */
  private connectedDeck(deckId: string): DeckSnapshot {
    const deck = this.fleet.find((candidate) => candidate.connection.deckId === deckId);
    if (!deck) {
      throw new Error(`that daemon is not one this app is observing: ${deckId}`);
    }
    if (deck.connection.status !== "connected") {
      throw new Error(`that daemon is not connected: ${deckId}`);
    }
    return deck;
  }

  async connect(): Promise<DeckFleet> {
    await Promise.resolve();
    return structuredClone(this.fleet);
  }

  async reconnectDeck(_deckId: string): Promise<DeckFleet> {
    // The fixture fleet has no links to drop; its decks are as they were.
    await Promise.resolve();
    return structuredClone(this.fleet);
  }

  async subscribe(onFleet: FleetListener, onTerminal: TerminalListener): Promise<Unsubscribe> {
    this.fleetListeners.add(onFleet);
    this.terminalListeners.add(onTerminal);
    // PRD #1666 part 2: the `docs-restart` deck's daemon restarts once,
    // `FIXTURE_RESTART_AFTER_MS` after this subscription (a delay, not a wait
    // for a painted listing), so the restart notice has agents to name.
    if (this.fixtureState === "docs-restart" && !this.restartScheduled) {
      this.restartScheduled = true;
      setTimeout(() => {
        this.snapshot = restartedFixtureSnapshot();
        this.markOlderDeck(this.snapshot);
        this.emitSnapshot();
      }, FIXTURE_RESTART_AFTER_MS);
    }
    return () => {
      this.fleetListeners.delete(onFleet);
      this.terminalListeners.delete(onTerminal);
    };
  }

  private emitSnapshot(): void {
    const value = structuredClone(this.fleet);
    this.fleetListeners.forEach((listener) => listener(value));
  }

  async runAction(action: DeckAction): Promise<DeckActionResult> {
    if (action.type === "start_agent") {
      // PRD #1223 M3 — the one fixture action that is NOT the selected deck's:
      // it names its deck, like the live one, so a start from the overview
      // lands on the deck the user picked whichever deck is selected.
      return this.startAgent(action);
    }
    if (action.type === "start_orchestration") return this.startOrchestration(action);
    if ((action.type === "stop_agent" || action.type === "stop_orchestration") && (action.work === "save" || action.work === "discard")) {
      /* PRD #2662 M5b: the crate's refusal, in the crate's words, for an agent whose work did not come back and whose loss the person has not accepted. */
      const ids = action.type === "stop_agent" ? [action.agentId] : action.roles.map((role) => role.agentId);
      const losing = this.connectedDeck(action.deckId).agents.filter((agent) => ids.includes(agent.id) && agent.workError && !discardsWorkOf(action, agent.id));
      const lost = losing.map((agent) => `None of the agent's work is saved (${agent.workError}), and stopping it now loses all of it.`);
      if (lost.length > 0) throw new UnsavedWorkError(lost, losing.map((agent) => agent.id), action.type === "stop_orchestration" ? substrateTeamCloseAlsoFails(action.roles) : undefined);
    }
    if (action.type === "stop_agent") return this.stopAgents(action.deckId, [{ agentId: action.agentId, name: action.agentId }]);
    if (action.type === "stop_orchestration") return this.stopAgents(action.deckId, action.roles);
    this.emitSnapshot();
    return { ok: true };
  }

  /**
   * The fixture half of the deck-targeted start: refuse a deck this preview
   * does not show with the crate's own wording (`DeckScope::resolve`), refuse
   * one that is not connected, and otherwise add the agent to THAT deck's
   * fleet entry and hand back the id it minted — so a spec can wait for
   * `(deckId, agentId)` to appear exactly as the live flow will.
   */
  private startAgent(action: Extract<DeckAction, { type: "start_agent" }>): DeckActionResult {
    // PRD #1223 audit D2: the live crate refuses a relative directory before
    // resolving the deck, in `validate_pasted_project_path`'s sentence; so does the preview.
    if (action.cwd !== undefined && !fixtureAcceptsPath(action.cwd)) throw new Error(FIXTURE_PASTED_PATH_REFUSAL);
    const deck = this.connectedDeck(action.deckId);
    // PRD #1223 M7: a deck this preview plays as older cannot compose a seed,
    // and refuses an authoring start the way the live crate does — before
    // anything is started, in the crate's own sentence.
    if (action.authoringKind && this.isOlderDeck(action.deckId)) {
      throw new Error(`This daemon cannot start a \`${action.authoringKind}\` agent: it predates daemon-composed authoring seeds, and would start a plain agent with no seed. Nothing was started. Create it from the TUI on that daemon's host, or upgrade the daemon.`);
    }
    const agentId = nextFixtureAgentId(deck.agents);
    deck.agents = [
      ...deck.agents,
      createFixtureStartedAgent({
        id: agentId,
        daemonId: action.deckId,
        displayName: action.displayName,
        command: action.command,
        cwd: action.cwd,
        rows: action.rows,
        cols: action.cols,
        authoringKind: action.authoringKind,
      }),
    ];
    // PRD #2662 M2: an agent started in Substrate wears the crate's badge.
    const badge = action.runsIn === "substrate" ? fixtureSubstrateBadge() : undefined;
    if (action.runsIn === "substrate" && badge === undefined) throw new Error("This deck's daemon cannot run agents in Substrate: restart it on this version (dot-agent-deck daemon restart), then start the agent again. Nothing was started.");
    if (badge !== undefined) deck.agents = deck.agents.map((agent) => (agent.id === agentId ? { ...agent, placement: badge } : agent));
    // PRD #1223 M4: the live crate's rule — recorded once the deck accepted the
    // start, and a blank command (the default shell) never overwrites one. An
    // authoring start records its (resolved) command too.
    if (action.command?.trim()) this.lastCommands.set(action.deckId, action.command);
    this.emitSnapshot();
    return { ok: true, agentId, agentIncarnation: deck.agents.find((agent) => agent.id === agentId)?.incarnation };
  }

  /**
   * PRD #1223 M6 — the fixture half of the deck-targeted orchestration launch.
   * The named deck is resolved as for {@link startAgent}; a deck this preview
   * plays as older refuses in the crate's own sentence, as does a path that is
   * not one of its projects. Otherwise every role of the orchestration joins
   * THAT deck's fleet entry under one orchestration id and the run's title —
   * the orchestration's name when none was given, as the TUI's tab does — and
   * the START role's id comes back, so a spec can wait for it and open its
   * pane exactly as the live flow will.
   */
  /**
   * PRD #1223 U4 — the fixture half of the deck-targeted stop and of the
   * orchestration close. The named deck is resolved as for {@link startAgent};
   * each listed agent leaves THAT deck's fleet entry, as a stopped agent leaves
   * a live deck's agent list. An id the deck does not list is refused, and a
   * close with any refusal rejects as a {@link LaunchCleanupError} naming those
   * roles — the crate's shape — after the rest have stopped.
   */
  private stopAgents(deckId: string, roles: readonly { agentId: string; name: string }[]): DeckActionResult {
    const deck = this.connectedDeck(deckId);
    const listed = new Set(deck.agents.map((agent) => agent.id));
    const refused = roles.filter((role) => !listed.has(role.agentId));
    const stopping = new Set(roles.map((role) => role.agentId));
    deck.agents = deck.agents.filter((agent) => !stopping.has(agent.id));
    this.emitSnapshot();
    if (refused.length > 0) {
      const reasons = refused.map((role) => `${role.name} (${role.agentId}: no such agent)`).join(", ");
      if (roles.length === 1) throw new Error(`daemon returned error: no such agent: ${refused[0].agentId}`);
      throw new LaunchCleanupError(`could not confirm stop for ${refused.length} of ${roles.length} role(s): ${reasons}`, refused.map((role) => role.name));
    }
    return { ok: true, agentId: roles.length === 1 ? roles[0].agentId : undefined };
  }

  private startOrchestration(action: Extract<DeckAction, { type: "start_orchestration" }>): DeckActionResult {
    const deck = this.connectedDeck(action.deckId);
    if (this.withholdsConfiguredRoles(action.deckId)) throw new Error(FIXTURE_CONFIGURED_ROLES_UNSUPPORTED);
    const home = FIXTURE_HOMES[action.deckId] ?? "/home/dev";
    // PRD #1223 audit V4: the live action's cardinality check, mirrored — a
    // name the project defines twice is refused here rather than launching the
    // first definition, exactly as `ensure_one_orchestration_of_that_name`
    // refuses it in the crate. The dialog's disabled chips stay presentation.
    const defined = fixtureProjectOrchestrations(home, action.path)?.filter((candidate) => candidate.name === action.orchestration) ?? [];
    if (defined.length > 1) throw new Error(`${ambiguousOrchestrationReason(action.orchestration)} Nothing was started.`);
    const orchestration = defined[0];
    if (!orchestration) throw new Error(FIXTURE_UNRESOLVED_REFUSAL);
    const orchestrationId = `fixture-orchestration-${nextFixtureAgentId(deck.agents)}`;
    let startAgentId: string | undefined;
    orchestration.roles.forEach((role, roleIndex) => {
      const agentId = nextFixtureAgentId(deck.agents);
      if (role.start) startAgentId = agentId;
      deck.agents = [
        ...deck.agents,
        {
          ...createFixtureStartedAgent({ id: agentId, daemonId: action.deckId, displayName: role.name, command: FIXTURE_ROLE_COMMANDS[role.name], cwd: action.path, rows: action.rows, cols: action.cols }),
          tab: { kind: "orchestration", orchestrationId, name: orchestration.name, displayTitle: action.displayTitle, roleName: role.name, roleIndex, isStartRole: role.start, cwd: action.path },
          inOrchestration: true,
          isStartRole: role.start,
        },
      ];
    });
    this.emitSnapshot();
    return { ok: true, agentId: startAgentId, agentIncarnation: deck.agents.find((agent) => agent.id === startAgentId)?.incarnation };
  }

  /**
   * The deck stamp is the TARGET's, for the same reason the live bridge's is
   * (PRD #1105's security audit): the runtime keys its buffers by
   * `(deckId, agentId)` and the fixture's own decks run colliding agent ids.
   *
   * It read `this.snapshot.connection.deckId` — the selected deck — until the
   * cross-deck pane made that wrong rather than merely redundant: the preview
   * can type into a non-selected deck's agent, and echoing those bytes under
   * the selected deck's key is the same wrong-producer stamp issue #1116's open
   * item 1 describes, reproduced in the fixture.
   */
  async sendTerminalInput(target: AgentTarget, data: string, precondition?: () => boolean): Promise<void> {
    if (precondition && !precondition()) throw new TerminalInputCancelled();
    this.terminalListeners.forEach((listener) => listener({ agentId: target.agentId, deckId: target.deckId, ...(target.incarnation === undefined ? {} : { incarnation: target.incarnation }), data: new TextEncoder().encode(data), stream: "output", operation: "append" }));
    await Promise.resolve();
  }

  async resizeTerminal(): Promise<void> {
    await Promise.resolve();
  }

  /**
   * PRD #882 — the browser preview has no daemon, so nothing ever applies a
   * geometry and the tile keeps whatever its own fit produced. Returning a
   * no-op unsubscribe keeps the tile's cleanup path identical in both modes.
   */
  onTerminalGeometry(): () => void {
    return () => {};
  }

  /**
   * Fixture mode owns no webview, so there is nothing to scale — and the
   * browser it runs in has its own zoom, which is why `useZoom` does not bind
   * the keys here at all. Echoing the snapped level keeps the signature honest
   * for a caller that logs what was applied.
   */
  async setZoom(level: number): Promise<number> {
    await Promise.resolve();
    return clampZoom(level);
  }

  /**
   * Settings for the browser preview. This class never imports
   * `@tauri-apps/api/core`, so it structurally cannot reach `desktop.toml` — a
   * fixture visit can only ever write the localStorage key above.
   */
  async getSettings(): Promise<DesktopSettingsSnapshotDto> {
    await Promise.resolve();
    // No `path`: there is no file. The surface renders the browser-preview
    // wording instead of naming one that does not exist.
    if (this.settings) return { settings: structuredClone(this.settings) };
    let stored: unknown;
    try {
      const raw = window.localStorage.getItem(FIXTURE_SETTINGS_KEY);
      stored = raw ? JSON.parse(raw) : undefined;
    } catch {
      stored = undefined;
    }
    this.settings = normalizeDesktopSettings(stored);
    return { settings: structuredClone(this.settings) };
  }

  async saveSettings(settings: DesktopSettingsDto): Promise<DesktopSettingsDto> {
    await Promise.resolve();
    this.settings = normalizeDesktopSettings(settings);
    try {
      window.localStorage.setItem(FIXTURE_SETTINGS_KEY, JSON.stringify(this.settings));
    } catch {
      // A preview whose storage is unavailable still behaves for this session.
    }
    return structuredClone(this.settings);
  }

  /**
   * The browser preview has no socket, no `IpcStream` and no ssh, so it cannot
   * test anything — and says so rather than inventing a verdict.
   *
   * A synthesised `reachable` would be worse than useless here: the preview is
   * where the panel's layout is driven in Playwright, and a fixture that
   * pretended a deck answered would make a screen that can never be wrong. The
   * honest answer is a real state with a real sentence, which is also what the
   * browser tier needs in order to assert the panel renders one.
   */
  async testEndpoint(settings: DesktopSettingsDto, selection: string): Promise<EndpointTestReportDto> {
    await Promise.resolve();
    const row = settings.endpoints?.remote.find((candidate) => candidate.id === selection);
    const deck = selection === LOCAL_ENDPOINT_SELECTION
      ? "this machine"
      : row
        ? describeEndpoint(row)
        : selection;
    return {
      endpointId: selection,
      deck,
      state: row || selection === LOCAL_ENDPOINT_SELECTION ? "ssh_unavailable" : "unknown_deck",
      ok: false,
      message: row || selection === LOCAL_ENDPOINT_SELECTION
        ? "Browser preview — it has no way to reach a daemon, so nothing was tested."
        : "That daemon is no longer in this settings document.",
      disclosureKnown: false,
      forwards: [],
      knownHosts: [],
      clientProtocolVersion: 0,
      clientBuildVersion: "browser-preview",
    };
  }

  /**
   * The browser preview has no shared deck list, so a rename is refused in as
   * many words rather than faked in `localStorage` — a name stored there would
   * be one `dot-agent-deck connect` could never find.
   */
  async renameDeck(): Promise<DesktopSettingsDto> {
    await Promise.resolve();
    throw new Error("Browser preview — it has no list of daemons, so a daemon cannot be renamed here.");
  }

  /** The preview has no deck list to derive against, so it suggests nothing. */
  async defaultDeckName(): Promise<string> {
    await Promise.resolve();
    return "";
  }

  /** The preview holds no copy of the naming rule, so it refuses nothing. */
  async checkDeckName(): Promise<string | null> {
    await Promise.resolve();
    return null;
  }

  /**
   * The browser preview has no OS keychain, and it deliberately does not
   * pretend otherwise (PRD #802 M4).
   *
   * There is no in-memory stand-in here, which is the whole point: a preview
   * that "stored" a key would put a real credential somewhere — this class's
   * only persistence is `localStorage`, which is the exact half of PRD #803's
   * rule the settings-secret guard pins. So the preview reports the same
   * situation a headless Linux box does, the panel renders the same sentence,
   * and the browser tier gets to drive that state without a keychain anywhere
   * near it.
   */
  async secretStatus(): Promise<SecretStatusDto> {
    await Promise.resolve();
    return {
      stored: false,
      problem: "Browser preview — it has no OS credential store, so no key can be saved here.",
    };
  }

  async storeSecret(): Promise<SecretStatusDto> {
    await Promise.resolve();
    throw new Error("Browser preview — it has no OS credential store, so no key can be saved here.");
  }

  async forgetSecret(): Promise<SecretStatusDto> {
    await Promise.resolve();
    throw new Error("Browser preview — it has no OS credential store, so there is nothing to forget.");
  }

  /**
   * PRD #802 M6 — the screen the next resolve is validated against.
   *
   * Held rather than acted on, exactly as the live bridge holds it: a
   * declaration is not a request, and the only thing that reads it is the next
   * `resolveVoice`.
   */
  private voiceScreen: VoiceScreen = "overview";

  /** PRD #1260 — the dictation mode declared with that screen, if it is on. */
  private voiceDictation: VoiceDictationTargetDto | undefined;

  /** Whether a directory listing was declared with that screen (PR #1451 round 3, change 5). */
  private voiceDirectoryListing = false;

  /** Whether the New agent dialog's live form was declared with it (PR #1451 round 4, D8). */
  private voiceNewAgentForm = false;

  /** Whether the New agent dialog was declared open at all, which the scroll rows need closed (issue #1492). */
  private voiceNewAgentDialog = false;

  /* The preview's directory rows (the Filter box's two) and its Command row
     need only to know a listing or a live form is showing; the rows
     themselves feed nothing here. */
  declareVoiceScreen(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto, _deckStep?: VoiceDeckChoiceDto[], _endpoints?: EndpointSettingsDto, dictation?: VoiceDictationTargetDto, reading?: VoiceReadingStateDto, _dashboard?: VoiceDashboardDto): void {
    this.voiceScreen = screen;
    this.voiceDirectoryListing = directories !== undefined;
    this.voiceNewAgentForm = newAgent?.form !== undefined;
    this.voiceNewAgentDialog = newAgent !== undefined;
    this.voiceDictation = dictation;
    this.voiceReading = reading;
  }

  /** PRD #1497 — reading mode and the app's speech, as last declared. */
  private voiceReading: VoiceReadingStateDto | undefined;

  /** The preview's reading sessions, so a stop is answered like the real one. */
  private readingSession = 0;

  /**
   * The preview has no daemon turn events, so reading starts — the indicator
   * and the switch can be exercised — and never speaks a turn.
   */
  async voiceReadingStart(): Promise<import("./reading").ReadingStartDto> {
    await Promise.resolve();
    this.readingSession += 1;
    return { kind: "started", session: this.readingSession };
  }

  async voiceReadingStop(): Promise<void> {
    await Promise.resolve();
  }

  /** The preview has one window and saves nothing elsewhere, so this is never told. */
  async onVoiceReadingConsentOff(): Promise<() => void> {
    await Promise.resolve();
    return () => undefined;
  }

  /** The preview's starts never read a stale document, so this is never told. */
  async onVoiceReadingConsentOn(): Promise<() => void> {
    await Promise.resolve();
    return () => undefined;
  }

  /**
   * The whole voice backend, deterministically (PRD #802 M6).
   *
   * The vocabulary and every sentence it renders live in `data/fixture.ts` with
   * the snapshots, because in this mode they ARE fixture data — see the note
   * there for why a panel carrying its own would undo the property the pipeline
   * is built on.
   */
  async resolveVoice(utterance: string): Promise<VoiceResultDto> {
    await Promise.resolve();
    return resolveFixtureVoice(utterance, this.voiceScreen, this.voiceDictation !== undefined, this.voiceDirectoryListing, this.voiceNewAgentForm, this.voiceNewAgentDialog, this.voiceReading);
  }

  /** PRD #1261 — the preview has no Rust side, so the webview's own port answers. */
  async answerVoiceChoice(utterance: string, _action: string, offered: VoiceResolvedParamDto[]): Promise<VoiceChoiceAnswerDto> {
    await Promise.resolve();
    return answerChoiceLocally(utterance, offered);
  }

  /** PR #1451 round 3 — likewise for a spoken number, against the numbered list on screen. */
  async answerVoiceNumber(utterance: string, heard: VoiceNumberedListDto, generation: number): Promise<VoiceNumberAnswerDto> {
    await Promise.resolve();
    return answerNumberLocally(utterance, heard, generation);
  }

  /**
   * PRD #1631 — the question the agent waits on, answered by the preview's
   * canned replies (`resolveFixtureQuestion`). Only the `docs-question` state
   * has an agent waiting on one; everywhere else nothing said is an answer.
   */
  async resolveVoiceQuestion(target: VoiceQuestionTarget, utterance: string): Promise<QuestionResultDto> {
    await Promise.resolve();
    return resolveFixtureQuestion(this.pendingQuestionOf(target), utterance);
  }

  /** PRD #1631 — the preview answers no agent, so it says so rather than pretending it did. */
  async sendVoiceAnswer(target: VoiceQuestionTarget): Promise<AnswerOutcomeDto> {
    await Promise.resolve();
    if (this.pendingQuestionOf(target)?.id !== target.questionId) {
      return { kind: "refused", code: "no_pending_question", sentence: "No question is waiting in this agent." };
    }
    return { kind: "refused", code: "unsupported", sentence: "The preview cannot answer an agent — nothing was sent." };
  }

  /** PRD #1631 — the preview sends no answer, so there is nothing to cancel. */
  async cancelVoiceAnswer(): Promise<void> {
    await Promise.resolve();
  }

  private pendingQuestionOf(target: VoiceQuestionTarget): PendingQuestionDto | undefined {
    const deck = this.fleet.find((candidate) => candidate.connection.deckId === target.deckId);
    return deck?.agents.find((agent) => agent.id === target.agentId)?.pendingQuestion;
  }

  /**
   * The preview's vocabulary, annotated the way Rust annotates the real one.
   *
   * Built from the same `FIXTURE_VOICE_COMMANDS` the preview resolves against,
   * so the overlay in the browser lists exactly what the browser can actually
   * run — which is fewer rows than a live build has, and saying so is the point
   * of a preview rather than a shortcoming of one.
   */
  async voiceCommands(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto): Promise<VoiceCommandDto[]> {
    await Promise.resolve();
    return fixtureVoiceCommands(screen, directories !== undefined, newAgent?.form !== undefined, newAgent !== undefined);
  }

  /**
   * The preview's simulated microphone (PRD #802 M6).
   *
   * `recording` is whether a start has been accepted and not yet released;
   * `delivered` latches once this activation's utterance has been handed over,
   * so the preview says **one thing per activation** and is then quiet. A
   * stand-in that spoke every quarter second would be a loop that overwrote its
   * own report before anyone could read it.
   *
   * `spoken` counts how far through {@link fixtureVoiceScript} the session has
   * got, and — unlike `delivered` — it is NOT reset by `voiceCancel`. The
   * script is the whole session's lines rather than one activation's, so a
   * preview that rewound on every stop could never be driven past its first
   * utterance: *"voice off"* would turn voice off, and the next press would say
   * it again. With no `?voice=` parameter the script is one line, which is the
   * behaviour this had before the parameter existed.
   */
  private microphone = { recording: false, delivered: false, spoken: 0 };

  /** What this preview's microphone will say, in order. */
  private readonly voiceScript = fixtureVoiceScript(window.location.search);

  /**
   * Whether the preview offers a microphone path.
   *
   * **The preview transcribes nothing, ever** — it has no Rust side, no
   * container, and `tauri.conf.json`'s CSP leaves the webview unable to reach a
   * network origin anyway. So this is a preview switch rather than a reading of
   * the settings, and it says so: a document that names no `[voice]` section is
   * a fresh install, and drives the unavailable path; one that names a section
   * drives the other. It used to read `transcription !== "off"`, which was the
   * same kind of switch over a token that no longer exists.
   *
   * Read through `getSettings` rather than from a field, because the browser
   * tier sets the document in `localStorage` before the page loads and the
   * bridge may not have been asked for it yet.
   */
  private async voiceAvailable(): Promise<boolean> {
    const { settings } = await this.getSettings();
    return settings.voice !== undefined;
  }

  /**
   * What the preview's microphone is doing.
   *
   * With no `[voice]` section it reports what a runtime with no microphone
   * reports, so this tier drives the *unavailable* path with no device anywhere
   * near it. With one it drives the other path: the first poll after a start
   * reports the utterance over, which is the boundary `voice::Vad` produces
   * live.
   */
  async voiceStatus(): Promise<VoiceStatusDto> {
    if (!(await this.voiceAvailable())) return fixtureVoiceStatus();
    const speaking = { available: true, backend: "remote" as const };
    const more = this.microphone.spoken < this.voiceScript.length;
    if (this.microphone.recording && more && !this.microphone.delivered) {
      this.microphone.delivered = true;
      return fixtureVoiceStatus({ ...speaking, state: "done", capturedMs: 1_200 });
    }
    return fixtureVoiceStatus({ ...speaking, state: this.microphone.recording ? "recording" : "idle" });
  }

  /**
   * Refused, with the sentence rather than a silence — the live command refuses
   * the same way when transcription is `off`.
   */
  async voiceStart(): Promise<VoiceStatusDto> {
    if (!(await this.voiceAvailable())) {
      throw new Error("Nothing to listen with — the browser preview has no microphone.");
    }
    this.microphone.recording = true;
    return fixtureVoiceStatus({ state: "recording", available: true, backend: "remote" });
  }

  async voiceStop(onSplit?: () => void): Promise<VoiceTranscriptionDto> {
    const available = await this.voiceAvailable();
    this.microphone.recording = false;
    onSplit?.();
    // Re-armed for the NEXT activation, which the pipeline opens by itself: the
    // cycle ends by listening again, so this is what lets the script's second
    // line be heard without a second press.
    this.microphone.delivered = false;
    if (!available) return fixtureVoiceTranscription();
    const line = this.voiceScript[this.microphone.spoken];
    // A stop with the script exhausted is not reachable through the surface —
    // `voiceStatus` reports `done` only while a line is left — so this is the
    // defensive arm rather than a path. An empty transcript resolves to
    // no-match, which is the honest answer to a microphone that heard nothing.
    this.microphone.spoken = Math.min(this.microphone.spoken + 1, this.voiceScript.length);
    return fixtureVoiceHeard(line ?? "");
  }

  /** The preview records no audio, so there is never anything heard to keep: each boundary starts afresh. */
  async voiceBoundary(): Promise<boolean> {
    await Promise.resolve();
    return true;
  }

  /** Idempotent and never refused, for the reason the live one is not. */
  async voiceCancel(): Promise<VoiceStatusDto> {
    await Promise.resolve();
    // `spoken` survives: see the field's own note. A cancel releases the
    // device; it does not rewind the session's script.
    this.microphone = { ...this.microphone, recording: false, delivered: false };
    return fixtureVoiceStatus();
  }

  /** The preview has no Commands connection, so it speaks with the system voice. */
  async voiceSpeechPlan(): Promise<SpeechPlanDto> {
    await Promise.resolve();
    return { kind: "system" };
  }

  async voiceSpeechAudio(): Promise<ArrayBuffer> {
    await Promise.resolve();
    throw new Error("the preview has no speech service");
  }

  /**
   * Fixture mode owns no PTYs, so there is nothing to attach or evict — but the
   * seam lives on `DeckBridge` rather than on `TauriDeckBridge` alone, so no
   * screen ever has to know which bridge it is holding.
   */
  async setShownTerminals(): Promise<void> {
    await Promise.resolve();
  }

  /**
   * PRD #1223 M4 — the named fixture deck's tree ({@link fixtureDirectoryTree}),
   * answered the way a deck answers: its home for no path, and any other path
   * in the deck's own spelling. The one normalisation here — trailing and
   * doubled slashes dropped — is the fixture playing the DECK's canonicaliser.
   */
  async listDirectories(deckId: string, path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> {
    await Promise.resolve();
    this.connectedDeck(deckId);
    if (this.isOlderDeck(deckId)) return { kind: "unsupported" };
    const needle = options?.filter?.toLowerCase();
    if (path !== undefined && !fixtureAcceptsPath(path)) throw new Error(FIXTURE_PASTED_PATH_REFUSAL);
    const home = FIXTURE_HOMES[deckId] ?? "/home/dev";
    const wanted = path === undefined ? home : path.replace(/\/+/g, "/").replace(/(.)\/$/, "$1");
    const directory = (this.fixtureState === "voice-pages" ? voicePagesDirectory(wanted) : undefined) ?? fixtureDirectoryTree(home).get(wanted);
    if (!directory) throw new Error(FIXTURE_UNRESOLVED_REFUSAL);
    return {
      kind: "listing",
      path: directory.path,
      displayPath: directory.path,
      ...(directory.parent === undefined ? {} : { parent: directory.parent }),
      // Issue #1240: the options, as a deck applies them — hidden and
      // symlinked entries only when asked for, and the filter on the name.
      entries: directory.entries
        .filter((entry) => options?.includeHidden || !entry.displayName.startsWith("."))
        .filter((entry) => options?.includeSymlinks || !entry.isSymlink)
        .filter((entry) => !needle || entry.displayName.toLowerCase().includes(needle))
        .map((entry) => ({ ...entry })),
      truncated: false,
    };
  }

  /** Issue #1198 — see {@link fixtureDesktopFeatures}. */
  /**
   * PRD #1487 M5 — the fixture's Upgrade and Replace daemon. A deck the preview
   * plays as older (`upgradeOffer.kind === "offered"`) walks the same stages
   * the live crate reports; one with agents on it asks the restart question
   * and waits for {@link decideUpgrade}, the way the daemon's policy does. Keep
   * leaves everything as it was; Restart now stops the agents and brings the
   * deck up on this app's version.
   */
  async upgradeDaemon(deckId: string, onEvent: (event: UpgradeEvent) => void): Promise<UpgradeOutcome> {
    const deck = this.fleet.find((candidate) => candidate.connection.deckId === deckId);
    if (!deck) throw new Error(`that daemon is not one this app is observing: ${deckId}`);
    if (this.upgradesInFlight.has(deckId)) throw new Error(UPGRADE_ALREADY_RUNNING);
    this.upgradesInFlight.add(deckId);
    const upgradeId = `fixture-upgrade-${++this.upgradeCount}`;
    const offer = deck.connection.upgradeOffer;
    const fromVersion = offer?.kind === "offered" ? offer.from : FIXTURE_DAEMON_VERSION;
    const toVersion = offer?.kind === "offered" ? offer.to : FIXTURE_APP_VERSION;
    const progress = (stage: UpgradeProgressEvent["progress"]["stage"]) => onEvent({ type: "progress", deckId, attemptId: upgradeId, upgradeId, progress: { stage } });
    const pause = () => new Promise<void>((resolve) => window.setTimeout(resolve, FIXTURE_UPGRADE_STEP_MS));
    try {
      progress("installing");
      await pause();
      progress("restarting");
      await pause();
      const atStake: UpgradeStopSet = {
        agents: deck.agents.map((agent) => ({ id: agent.id, label: agent.displayName || agent.role, ...(agent.paneId ? { paneId: agent.paneId } : {}), ...(agent.cwd ? { cwd: agent.cwd } : {}), ...(fixtureForecast ? { comesBack: fixtureComesBack(agent) } : {}) })),
        roles: [],
      };
      if (atStake.agents.length) {
        const choice = await new Promise<UpgradeChoice>((resolve) => {
          const questionId = ++this.upgradeQuestionCount;
          this.upgradeQuestions.set(upgradeId, { questionId, answer: resolve });
          onEvent({ type: "decision", deckId, attemptId: upgradeId, upgradeId, questionId, atStake, stale: false });
        });
        if (choice === "keep-current") {
          return { outcome: "installed-not-restarted", fromVersion, installedVersion: toVersion, reason: { kind: "kept-by-user", atStake } };
        }
      }
      progress("verifying");
      await pause();
      deck.agents = [];
      deck.stages = [];
      deck.connection = {
        ...deck.connection,
        status: "connected",
        daemonDetected: true,
        message: "Daemon responding",
        detail: undefined,
        buildStampMismatchOnly: false,
        runningAgentCount: 0,
        upgradeOffer: { kind: "current" },
      };
      deck.health = "healthy";
      this.emitSnapshot();
      return { outcome: "restarted", fromVersion, toVersion, stopped: atStake };
    } finally {
      this.upgradeQuestions.delete(upgradeId);
      this.upgradesInFlight.delete(deckId);
    }
  }

  async decideUpgrade(upgradeId: string, questionId: number, choice: UpgradeChoice): Promise<void> {
    const waiting = this.upgradeQuestions.get(upgradeId);
    if (!waiting) throw new Error("That upgrade is no longer waiting for an answer; it may have finished already.");
    if (waiting.questionId !== questionId) throw new Error("That question was replaced by a newer one, because what a restart would stop changed. Answer the question shown now.");
    this.upgradeQuestions.delete(upgradeId);
    waiting.answer(choice);
  }

  /** Issue #1600 — the fixture's batches: the last check, and the runs that can be stopped. */
  private upgradeAllChecked?: { batchId: string; deckIds: (string | undefined)[]; plan: UpgradeAllPlan };
  private upgradeAllStops = new Set<string>();
  private upgradeAllCount = 0;

  /**
   * Issue #1600 — the fixture's Upgrade all check: every remote deck the
   * preview shows, in the crate's words. A deck the preview plays as older is
   * upgraded; the others are skipped with their reason.
   */
  async checkUpgradeAll(): Promise<UpgradeAllPlan> {
    await Promise.resolve();
    const remotes = this.fleet.filter((deck) => deck.connection.deckKind === "remote");
    const decks: PlannedDeck[] = remotes.map((deck) => {
      const offer = deck.connection.upgradeOffer;
      const name = deckName(deck.connection);
      const base = { deck: name, ...(deck.connection.deckId === undefined ? {} : { deckId: deck.connection.deckId }) };
      switch (offer?.kind) {
        case "offered":
          return { ...base, kind: "upgrade", line: `Will be upgraded from ${offer.from} to ${offer.to}.` };
        case "current":
          return { ...base, kind: "skip", line: `Skipped: already runs ${FIXTURE_APP_VERSION}.` };
        case "daemon-newer":
          return { ...base, kind: "skip", line: `Skipped: runs ${offer.daemon}, which is newer than this version.` };
        default:
          return { ...base, kind: "skip", line: "Skipped: the version its daemon runs could not be read." };
      }
    });
    const toUpgrade = decks.filter((deck) => deck.kind === "upgrade").length;
    const batchId = `fixture-batch-${++this.upgradeAllCount}`;
    const plan: UpgradeAllPlan = {
      batchId,
      headline: `Checked ${decks.length} ${decks.length === 1 ? "remote deck" : "remote decks"}: ${toUpgrade} to upgrade.`,
      toUpgrade,
      decks,
    };
    this.upgradeAllChecked = { batchId, deckIds: decks.map((deck) => deck.deckId), plan };
    return plan;
  }

  /** Issue #1600 — the fixture's run: each older deck through the fixture's own Upgrade, one after another. */
  async runUpgradeAll(batchId: string, onEvent: (event: UpgradeAllEvent) => void): Promise<UpgradeAllReport> {
    const checked = this.upgradeAllChecked;
    if (checked?.batchId !== batchId) throw new Error("That check is no longer current. Open Upgrade all again to check every daemon afresh.");
    this.upgradeAllChecked = undefined;
    this.upgradeAllStops.delete(batchId);
    const reports: DeckReport[] = [];
    let stopped = false;
    for (const [index, planned] of checked.plan.decks.entries()) {
      let report: DeckReport;
      if (planned.kind !== "upgrade" || planned.deckId === undefined) {
        report = { deck: planned.deck, ...(planned.deckId === undefined ? {} : { deckId: planned.deckId }), status: planned.kind === "unreachable" ? "failed" : "skipped", line: planned.line, endsSessions: false };
      } else if (stopped || (stopped = this.upgradeAllStops.has(batchId))) {
        report = { deck: planned.deck, deckId: planned.deckId, status: "skipped", line: "Not started: you stopped the upgrade before it reached this deck.", endsSessions: false };
      } else {
        onEvent({ type: "started", index });
        const outcome = await this.upgradeDaemon(planned.deckId, (event) => {
          if (event.type === "progress") onEvent({ type: "progress", index, stage: event.progress.stage });
          else onEvent(event);
        });
        report = outcome.outcome === "restarted"
          ? { deck: planned.deck, deckId: planned.deckId, status: "upgraded", line: `Upgraded: now runs ${outcome.toVersion} (was ${outcome.fromVersion}).${outcome.stopped.agents.length ? ` Stopped ${outcome.stopped.agents.length} ${outcome.stopped.agents.length === 1 ? "agent" : "agents"}.` : ""}`, endsSessions: true }
          : outcome.outcome === "installed-not-restarted"
            ? { deck: planned.deck, deckId: planned.deckId, status: "kept", line: `Kept running: installed ${outcome.installedVersion}; the daemon keeps running${outcome.fromVersion ? ` ${outcome.fromVersion}` : ""}, as you chose.`, endsSessions: false }
            : { deck: planned.deck, deckId: planned.deckId, status: "failed", line: "Failed while installing the new version: the fixture could not upgrade it.", endsSessions: false };
      }
      onEvent({ type: "finished", index, report });
      reports.push(report);
    }
    this.upgradeAllStops.delete(batchId);
    const count = (status: DeckStatus) => reports.filter((report) => report.status === status).length;
    const parts = ([["upgraded", "upgraded"], ["kept", "kept running"], ["skipped", "skipped"], ["failed", "failed"]] as const)
      .filter(([status]) => count(status) > 0)
      .map(([status, word]) => `${count(status)} ${word}`);
    return {
      headline: reports.length ? `Upgrade all: ${parts.join(", ")} of ${reports.length} ${reports.length === 1 ? "remote deck" : "remote decks"}.` : "No remote decks are on the deck list, so there is nothing to upgrade.",
      failed: count("failed") > 0,
      decks: reports,
    };
  }

  async stopUpgradeAll(batchId: string): Promise<void> {
    await Promise.resolve();
    this.upgradeAllStops.add(batchId);
  }

  async desktopFeatures(): Promise<DesktopFeatures> {
    await Promise.resolve();
    return fixtureDesktopFeatures();
  }

  async previewWorktreeClose(): Promise<WorktreeCloseReport> {
    return NO_WORKTREE_CLOSE_REPORT;
  }

  /** PRD #1223 M4 — the named fixture deck's options, or `unsupported` for one this preview plays as older. */
  async newAgentOptions(deckId: string): Promise<NewAgentOptions> {
    await Promise.resolve();
    this.connectedDeck(deckId);
    const lastCommand = this.lastCommands.get(deckId);
    const remembered = lastCommand === undefined ? {} : { lastCommand };
    if (this.isOlderDeck(deckId)) return { kind: "unsupported", desktopAgents: fixtureAgentRegistry(), ...remembered };
    const defaultCommand = FIXTURE_DEFAULT_COMMANDS[deckId];
    return {
      kind: "deck",
      ...(defaultCommand === undefined ? {} : { defaultCommand }),
      agents: fixtureAgentRegistry(),
      authoringKinds: ["schedule", "dispatcher", "add-deck"],
      installedAgents: fixtureInstalledAgents(),
      ...(fixtureSubstrateBadge() === undefined ? {} : { substrate: true }),
      ...(await this.substratePlacement(deckId)),
      ...remembered,
    };
  }

  /**
   * PRD #2662 M5c — the New agent options' Substrate fields from the
   * preview's URL. `substrate-setup=1` plays a deck that can run agents in
   * Substrate once its settings are complete: until the fixture's settings
   * hold the control API, the router and the image it answers the setup state,
   * and after that it offers Substrate with the deck's `default_runs_in`.
   * `substrate-daemon=old` plays a deck whose daemon predates Substrate, with
   * the daemon crate's two sentences.
   */
  private async substratePlacement(deckId: string): Promise<Partial<Extract<NewAgentOptions, { kind: "deck" }>>> {
    const params = new URLSearchParams(typeof window === "undefined" ? "" : window.location.search);
    if (params.get("substrate-daemon") === "old") {
      return {
        substrateNotice: "This deck's daemon is too old for Substrate. Upgrade it to run agents in Substrate.",
        substrateRolesNotice: "This deck's daemon is too old for Substrate, so roles set to run in Substrate will run on the deck's own machine. Upgrade the daemon to run them in Substrate.",
      };
    }
    if (params.get("substrate-setup") !== "1") return {};
    const shown = await this.substrate.settings(deckId);
    if (shown.state !== "answered") return {};
    const missing = ["control_api", "router", "image"].filter((key) => !shown.answer.entries.some((entry) => entry.key === key && entry.source === "set"));
    if (missing.length > 0) return { substrateSetup: missing.length === 3 ? { state: "not-set-up" } : { state: "incomplete", missing } };
    const placement = shown.answer.entries.find((entry) => entry.key === "default_runs_in")?.value;
    return { substrate: true, defaultRunsIn: placement === "substrate" ? "substrate" : "local" };
  }

  /**
   * PRD #1223 M6 — the named fixture deck's answer for `path`: `demo-project`'s
   * orchestration ({@link fixtureProjectOrchestrations}), `not_project` for any
   * other path — the live deck's generic `unresolved` refusal, read the same
   * way — and `unsupported` for a deck this preview plays as older or as
   * non-Unix.
   */
  /**
   * PRD #1885 — the browser preview has no approval store: every fixture
   * orchestration answers approved, with its roles as the review would show
   * them, so a fixture launch starts as it always did. Approving answers the
   * same.
   */
  async projectTrustState(target: ProjectTrustTarget): Promise<ProjectTrust> {
    await Promise.resolve();
    const home = FIXTURE_HOMES[target.deckId ?? ""] ?? "/home/dev";
    if (this.docsTrustReview && target.path === `${home}/demo-project` && target.orchestration === DOCS_TRUST_ORCHESTRATION.name) {
      return {
        kind: "review",
        project: target.path,
        orchestration: target.orchestration,
        state: "changed",
        roles: DOCS_TRUST_ROLES.map((role) => ({ ...role })),
        removedRoles: [...DOCS_TRUST_REMOVED_ROLES],
        digest: "fixture-digest",
      };
    }
    const roles = fixtureProjectOrchestrations(home, target.path)?.find((candidate) => candidate.name === target.orchestration)?.roles ?? [];
    return {
      kind: "review",
      project: target.path,
      orchestration: target.orchestration,
      state: "approved",
      roles: roles.map((role) => {
        const command = FIXTURE_ROLE_COMMANDS[role.name] ?? "";
        const agent = FIXTURE_ROLE_AGENTS[role.name];
        return { name: role.name, command, ...(agent === undefined ? {} : { agent }), start: role.start, clear: true };
      }),
      removedRoles: [],
      digest: "fixture-digest-0",
      configRevision: "fixture-revision-0",
    };
  }

  async approveProjectTrust(target: ProjectTrustTarget): Promise<ProjectTrust> {
    return this.projectTrustState(target);
  }

  /** Issue #2330 — the preview raises no approval requests, so declining one changes nothing. */
  async denyTrustRequest(deckId: string): Promise<void> {
    await Promise.resolve();
    this.connectedDeck(deckId);
  }

  /**
   * PRD #1886 part B — the preview answers the stop question its
   * `stop-question` scene asks as a deck that stored the answer would, so the
   * app shows the sentence the answer leaves behind. Every other preview deck
   * asks nothing, so there is nothing to answer.
   */
  async answerAgentPermission(deckId: string, requestId: string, allow: boolean): Promise<AgentPermissionAnswer> {
    await Promise.resolve();
    this.connectedDeck(deckId);
    if (!fixtureStopQuestionAsked(requestId)) throw new Error("Nothing was answered: no deck is asking whether agents may stop it.");
    return { allowed: allow, alreadyAnswered: false };
  }

  /**
   * PRD #2174 — `?star=1` plays a launch the star reminder shows at; any
   * other preview shows none. A choice is made once: the preview, like the
   * app, shows no second reminder until it is reloaded.
   */
  async starPromptLaunch(): Promise<boolean> {
    await Promise.resolve();
    return !this.starAnswered && new URLSearchParams(window.location.search).get("star") === "1";
  }

  async starPromptChoose(choice: StarChoice): Promise<string | undefined> {
    await Promise.resolve();
    this.starAnswered = true;
    return choice === "star" ? STAR_THANKS : undefined;
  }

  /**
   * PRD #211 — `?antigravity-notice=1` plays a start the Antigravity notice
   * shows at, for a command that starts `agy`; any other preview shows none.
   */
  async antigravityNoticeStart(command: string | undefined): Promise<NoticeStart> {
    await Promise.resolve();
    const startsAgy = (command ?? "").trim().split(/\s+/)[0]?.split("/").pop() === "agy";
    return { show: startsAgy && new URLSearchParams(window.location.search).get("antigravity-notice") === "1" };
  }

  async antigravityNoticeChoose(choice: NoticeChoice): Promise<string | undefined> {
    await Promise.resolve();
    return choice === "open" ? NOTICE_THANKS : undefined;
  }

  async newAgentOrchestrations(deckId: string, path: string): Promise<NewAgentOrchestrations> {
    await Promise.resolve();
    this.connectedDeck(deckId);
    if (this.withholdsConfiguredRoles(deckId)) return { kind: "unsupported", reason: FIXTURE_CONFIGURED_ROLES_UNSUPPORTED };
    const home = FIXTURE_HOMES[deckId] ?? "/home/dev";
    const docsTrust = this.docsTrustReview && path === `${home}/demo-project` ? [DOCS_TRUST_ORCHESTRATION] : undefined;
    const orchestrations = docsTrust ?? (this.fixtureState === "voice-pages" ? voicePagesOrchestrations(path) : undefined) ?? fixtureProjectOrchestrations(home, path);
    if (!orchestrations) return { kind: "not_project" };
    return { kind: "project", path, displayPath: path, displayName: path.split("/").at(-1) ?? path, orchestrations, configRevision: "fixture-revision" };
  }

  async dispose(): Promise<void> {
    this.fleetListeners.clear();
    this.terminalListeners.clear();
  }
}

/**
 * How many terminals stay attached after you have left them. The bound governs
 * the WARM set alone — terminals currently on screen are never capped, because
 * the deck mounts a terminal on every tile and a bound over everything attached
 * would kill six of nine visible panes. Three keeps bouncing between the
 * handful of agents you are actually working with free of a scrollback replay
 * while holding the idle cost of a nine-agent fleet at three sockets instead of
 * nine (PRD #745 M7).
 */
export const MAX_WARM_TERMINALS = 3;
/** PRD #1790 PR C: how many replaced daemon processes per deck the snapshot fold remembers. */
const MAX_DISPLACED_INCARNATIONS = 16;

/**
 * PRD #1487 M5 — a fresh id for one `desktop_upgrade_daemon` call, unique
 * across page reloads (a run a previous page started may still be emitting).
 * Letters, digits and `-` only, which is what the crate accepts.
 */
function newUpgradeAttemptId(): string {
  const random = globalThis.crypto?.randomUUID?.();
  return random ?? `attempt-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

/**
 * One installed terminal session, and the deck it was created against.
 *
 * The target is stored WITH the session rather than re-derived when a frame
 * arrives, which is the whole of issue #1116's fix at this layer: everything
 * the session produces — its bytes, its geometry, the authority to write to it
 * — is attributed to the deck that created it, not to whichever deck the bridge
 * has since accepted as selected.
 */
interface InstalledTerminalSession {
  target: AgentTarget;
  result: TerminalAttachResult;
}

export { AGENT_GONE_AFTER_RESTART, AGENT_IDENTITY_UNKNOWN };

/** What a tile says for an attach that failed for any other reason: it asserts nothing about the agent. */
const TERMINAL_ATTACH_FAILED = "Terminal attach failed; reconnect to retry its terminal.";

/**
 * What a terminal tile says when its attach fails. The two identity refusals
 * keep their own sentences, the words the TUI uses (CLAUDE.md rule 22); any
 * other failure says only that the attach failed, since a failed attach is no
 * evidence either way about whether the agent is running.
 */
export function terminalAttachFailure(cause: unknown): string {
  const text = cause instanceof Error ? cause.message : String(cause);
  return text === AGENT_GONE_AFTER_RESTART || text === AGENT_IDENTITY_UNKNOWN ? text : TERMINAL_ATTACH_FAILED;
}

/**
 * Issue #2399 review 8 — the words the desktop backend's
 * `agent_card_catalog_edit` puts in its reason when an edit's answer was lost
 * after the edit was sent (`CARD_CATALOG_EDIT_MAY_HAVE_SAVED` in
 * `desktop/src-tauri/src/lib.rs`; a test holds the two to one text).
 */
export const CARD_CATALOG_EDIT_MAY_HAVE_SAVED = "it may have been saved";

/**
 * PR #2491 audit (A1) — why a Card actions editor read or edit naming no
 * daemon process is refused unsent: the backend's
 * `CARD_CATALOG_DAEMON_UNNAMED` (`desktop/src-tauri/src/lib.rs`), word for
 * word, so the editor says the same whichever side refused.
 */
export const CARD_CATALOG_DAEMON_UNNAMED = "the app did not say which of the deck's daemon processes its card actions were read from";

/**
 * PR #2491 re-audit (F2) — why a Card actions editor read or edit bound to a
 * daemon process that another has replaced is refused: the backend's
 * `CARD_CATALOG_DAEMON_REPLACED` (`desktop/src-tauri/src/lib.rs`), word for
 * word, so the fixture refuses a wrong process as the backend does.
 */
export const CARD_CATALOG_DAEMON_REPLACED = "the deck's daemon was restarted since its cards were read";

/** PRD #2662 M4 (Qodo finding 11): the first wait before a failed shown update is sent again. */
export const SHOWN_RETRY_FIRST_MS = 250;
/** The longest wait between retries of a failed shown update. */
export const SHOWN_RETRY_MAX_MS = 5_000;

/** One session's {@link DesktopBridge}-side visibility worker state (Qodo findings 11 and 12). */
interface ShownUpdate {
  /** The value the daemon should hold. */
  wanted: boolean;
  running: boolean;
  /** Resolved once {@link wanted}, or a newer value, has been sent once. */
  waiters: Array<() => void>;
  /**
   * Set while the worker waits out a failed send's backoff: ends the wait at
   * once (review R8-5), for a newer value or a session that is gone.
   */
  cutBackoff?: () => void;
}

export class TauriDeckBridge implements DeckBridge {
  readonly mode = "live" as const;
  /** PRD #2662: the deck's daemon verbs, over `substrate_settings`, `substrate_set` and `substrate_test`. */
  readonly substrate = tauriSubstrateApi(() => this.getInvoke());
  /*
   * # Every per-agent map below is keyed by `boundAgentKey(target)`
   *
   * PRD #1666 part 2 (G-fix6): that is `agentKey(deckId, agentId)` plus the
   * incarnation the target was listed with, because a restarted deck reuses
   * the ids too. A session is found only for the incarnation it was attached
   * for, so a stale card's input, resize or shown declaration never selects a
   * successor's session, and a successor's never selects the stale one's.
   *
   * PRD #1105's cross-deck pane, and issue
   * [#1116](https://github.com/vfarcic/dot-agent-deck/issues/1116). Agent ids
   * are per-daemon monotonic integers, so `"planner"` names an agent on every
   * deck — and since the agent pane can hold a terminal on a deck that is not
   * the selected one, two of them can be attached at once. Under bare-id keys
   * the second attach's session replaced the first's, `sendTerminalInput`
   * resolved whichever was in the map, and `evictTerminal` for one deck's agent
   * tore down the other's.
   *
   * The key is `agentKey`'s NUL-joined string and is never split back apart.
   * Where the pair itself is needed again — to attach, to stamp a chunk, to
   * notify a geometry listener — it travels as an {@link AgentTarget} value
   * beside the key rather than being reassembled from it.
   */
  private attached = new Set<string>();
  private sessions = new Map<string, InstalledTerminalSession>();
  /**
   * PRD #2662 M4 (Qodo findings 11 and 12) — per desktop terminal session,
   * the on-screen state last asked for and whether a worker is sending it.
   * One worker per session sends one update at a time, so a hide and a show
   * reach the daemon in the order they were asked, the latest last, and it
   * sends a failed update again until it lands, the session is replaced or a
   * newer one replaces it.
   */
  private readonly shownUpdates = new Map<string, ShownUpdate>();
  /** PRD #1487 M5 — decks with an upgrade this bridge started still running. */
  private upgradingDecks = new Set<string>();
  /**
   * The tail of each terminal session's input queue, by the `sessionId` of the
   * session the input was accepted for. See {@link sendTerminalInput} for why
   * input is queued, and why per session rather than per agent.
   */
  private inputTails = new Map<string, Promise<void>>();
  /**
   * `sessionId` -> the composite key its session is filed under.
   *
   * The daemon's own events (`desktop://terminal-state`,
   * `desktop://terminal-geometry`) name a session id and a bare agent id, and
   * the session id is the unambiguous half: it is minted from a process-wide
   * counter in the desktop crate, so it names one attach on one deck with no
   * further context. Resolving through this index is what lets those two
   * listeners find the right deck's session without reading the current
   * selection — issue #1116's open items 1 and 4.
   */
  private sessionKeys = new Map<string, string>();
  private terminalChannels = new Map<string, import("@tauri-apps/api/core").Channel<ArrayBuffer>>();
  private pendingAttachments = new Map<string, PendingTerminalAttachment>();
  private pendingTerminal = new Map<string, TerminalChunk[]>();
  private pendingResizes = new Map<string, { cols: number; rows: number }>();
  private resizeFrames = new Map<string, number>();
  private resizeInFlight = new Set<string>();
  /**
   * Agents whose terminal is on screen right now, as last declared by
   * `setShownTerminals`. Unbounded, and never an eviction candidate.
   *
   * A `Map` to its {@link AgentTarget} rather than a `Set` of keys, because the
   * attach that follows needs the deck back and a key may never be split.
   */
  private shown = new Map<string, AgentTarget>();
  /**
   * Agents whose terminal has been left but is still attached, insertion-ordered
   * least-recently-left first so eviction takes the head. Bounded by
   * `MAX_WARM_TERMINALS`. Membership is by composite identity and does NOT
   * require the attach to have landed — a pending attach that is never a warm
   * member is never selected for eviction, and installs itself afterwards past
   * the bound.
   */
  private warm = new Map<string, AgentTarget>();
  /**
   * Agents with a `desktop_terminal_attach` invocation still outstanding —
   * added before the invoke, removed when it settles either way. It is what
   * stops a second invocation from starting behind the first: the Rust side
   * serialises every agent through one attach gate with no timeout and no
   * cancellation, so a daemon that never answers would otherwise collect one
   * more channel, closure, promise and queued command per hide/reshow cycle.
   *
   * Deliberately NOT `pendingAttachments`, and deliberately NOT cleared by
   * `evictTerminal`: eviction cancels an attach by *marking* it (deleting
   * `pendingAttachments` is what makes the post-await guard fail), and the
   * backend command it started keeps running whatever the frontend forgets.
   * A guard that eviction clears re-arms on every cycle and guards nothing.
   * The one place it IS cleared without settling is `clearAttachSuppression`,
   * so an attach that never answers cannot suppress its agent forever.
   */
  private attachInvocations = new Set<string>();
  /**
   * Agents whose attach the guard above suppressed, coalesced to at most one
   * request each. Replayed once when the outstanding invocation settles, so a
   * hide/reshow that raced an attach still ends with a live pane — suppressing
   * without this would trade an unbounded queue for a dead terminal.
   */
  private attachRequested = new Map<string, AgentTarget>();
  /**
   * How many snapshots of each deck {@link foldSnapshot} has folded, so
   * `reconnectDeck` can tell whether its answer is still the newest word on
   * its deck (PR #2322 review). A count, never cleared: it is only ever
   * compared with itself across one call.
   */
  private foldsOf = new Map<string, number>();
  /**
   * PRD #1790 PR C (journal/restore/213, 214): per deck, what decides whether
   * an arriving snapshot is newer than what is shown — the newest
   * `snapshotSeq` folded, the daemon process the last folded snapshot came
   * from, and the processes it has since been replaced by another one.
   */
  private snapshotOrder = new Map<string, { seq?: number; incarnation?: string; displaced: string[] }>();
  private terminalListener?: TerminalListener;
  /**
   * The fold every `desktop://snapshot` lands in (PRD #742 M4): one entry per
   * deck, keyed by `connection.deckId`, in insertion order — which is observed
   * order, because `connect()` seeds the selected deck and every other deck is
   * inserted by its own watcher's first emit.
   *
   * A `Map` rather than an array because the wire is an UPSERT stream: N
   * watchers each emit their own deck on their own coalescing window, so what
   * arrives is "here is deck X as of now" and never "here is the fleet". The
   * array the listeners see is built from this on every emit.
   *
   * **PRD #742 M5 changed the key from `connection.socketPath` to
   * `connection.deckId`**, and that is the whole of this milestone at this
   * layer: `socketPath` is `Endpoint::describe()`, which two daemons on one host
   * share, so `fleet.set(socketPath, …)` folded the second deck ON TOP of the
   * first — one entry, last writer wins, and a screen that looks like one
   * healthy deck.
   */
  private fleet = new Map<string, DeckSnapshot>();
  /**
   * Which deck the single-deck surfaces are bound to.
   *
   * **Read off `DesktopSnapshotDto.fleet[0]` on every arrival since PRD #742
   * M5**, and seeded from `connect()`. Before M5 nothing on the snapshot stream
   * said "this one is selected" and it could not be inferred — under `All`
   * every observed deck emits the same shape — so it was re-learnt at
   * `connect()` and nowhere else. The crate now states it on every snapshot,
   * which is why membership no longer depends on a handshake landing.
   */
  private selectedDeckId?: string;
  /**
   * The unconfigured decks as the crate last stated them, with the two client
   * facts the payload that stated them carried (PRD #742 M12).
   *
   * Held rather than folded into {@link fleet}, because these are not upserts
   * competing with a watcher's snapshots — the whole list is restated on every
   * arrival and replaces what was here, so a row that gains a socket path (and
   * therefore a watcher) simply stops being listed and the group it had is
   * rebuilt from the snapshot that deck now emits.
   *
   * The protocol version and build stamp travel WITH the list rather than being
   * defaulted, because they are facts about this app that every snapshot
   * already carries and that a deck nobody contacted has no way to report. One
   * field rather than three so they cannot be read from different arrivals, and
   * `undefined` until the first one, so nothing is rendered before the crate
   * has said anything.
   */
  private unconfigured?: { decks: UnconfiguredDeckDto[]; clientProtocolVersion: number; clientBuildVersion: string };
  /**
   * Every connectable deck as the crate last NAMED it, with the same two client
   * facts (PRD #742 M14) — the source {@link fleetView} builds a pending group
   * from.
   *
   * Held, replaced and read exactly like {@link unconfigured} above, and for
   * the same reason: the crate restates the whole list on every arrival, so the
   * newest one is the whole truth about what the applied document observes.
   *
   * It is deliberately NOT filtered to the decks that have yet to report — that
   * is decided per view, by looking in {@link fleet}, so a deck that reports
   * between two emits stops being pending without anything having to notice.
   */
  private observed?: { decks: ObservedDeckDto[]; clientProtocolVersion: number; clientBuildVersion: string };
  private fleetListener?: FleetListener;
  /**
   * The `[endpoints]` section as this bridge last saw it, serialised. Compared
   * on every `saveSettings` so a theme save does not re-establish a fleet, and
   * an endpoint edit does. `undefined` until a read or a write has been seen.
   */
  private lastEndpoints?: string;
  /**
   * Issue #2663: the newest settings revision this bridge has seen from a
   * write — a save, a rename, or a deck-list event. A deck-list event no newer
   * than it was read before a write this bridge already handled, so it is
   * dropped before it can record its endpoints as the baseline or
   * re-establish the fleet; the hook drops it again after the async work.
   *
   * A load does not move it (review R1): the window may decline to show a
   * load (the user already edited), and an event read between that edit's
   * save and the load would then be dropped here with nothing on screen
   * holding what it carried. The hook orders a delivered event against the
   * document it actually shows.
   */
  private lastSettingsRevision?: number;
  /**
   * PRD #882 — the geometry the daemon has applied per agent, and who wants to
   * hear about it changing.
   *
   * A tile subscribes when it mounts and reads the cached value immediately,
   * because the push that carried it may well have arrived before the tile
   * existed — a second client can shrink an agent long before anyone opens a
   * terminal on it here.
   *
   * Keyed by the composite identity and carrying its {@link AgentTarget}, which
   * is what retired `adoptGeometryDeck` (issue #1116's open item 4). That method
   * emptied the whole cache when the selected deck moved, and emptying is not an
   * identity boundary: a deck-A geometry event arriving after the clear rewrote
   * the bare-id cache and notified listeners with the deck selected NOW, so
   * both caches recorded A's dimensions as B's and B's next attach submitted
   * another machine's viewport to it. An entry keyed and stamped with its own
   * session's deck cannot be read for any other deck at all, so there is
   * nothing left for a clear to protect against.
   */
  private appliedGeometry = new Map<string, { target: AgentTarget; rows: number; cols: number }>();
  private geometryListeners = new Set<TerminalGeometryListener>();
  private invoke?: typeof import("@tauri-apps/api/core")["invoke"];
  private lifecycle = 0;
  /**
   * Newest-first ring of mapped hook events for the SELECTED deck, capped at
   * MAX_LIVE_EVIDENCE. {@link handoffs} is the same thing for the handoff rail.
   *
   * **A working copy of one deck's history, not a process-global one** (PRD
   * #742 M8). It was global, `foldSnapshot` handed it to whichever deck was
   * currently selected, and `connect()` cleared `fleet` but not this — so hook
   * events recorded while the local deck was selected survived a switch and
   * `build-box`'s first snapshot arrived carrying them. One machine's hook
   * history, with its agent ids, roles and pane ids, under another machine's
   * name.
   *
   * That was **pre-existing** rather than introduced by the fleet — `4a7ae532`
   * passed the same global ring — but the fleet is what makes it easy to meet,
   * and `isSelectedDeckEvent` stops *live* events crossing while doing nothing
   * about a ring that survives the switch. A reader who sees that filter will
   * reasonably conclude the drawer is deck-clean; it was not.
   *
   * {@link adoptEvidenceDeck} is the whole of the fix. The per-deck storage
   * already existed — each `DeckSnapshot` in {@link fleet} carries its own
   * `evidence`/`handoffs` — so switching decks swaps this working copy for the
   * arriving deck's own history rather than carrying it across, and no parallel
   * per-deck map is needed.
   */
  private evidence: EvidenceItem[] = [];
  private handoffs: HandoffEdge[] = [];
  /**
   * Which deck {@link evidence} and {@link handoffs} describe, or `undefined`
   * before this bridge knows which deck it is on.
   *
   * `undefined` is load-bearing rather than an initial value: `subscribe()` runs
   * BEFORE `connect()` in `useDeckRuntime`, so hook events genuinely arrive
   * before any snapshot has said which deck is selected. Those belong to the
   * first deck that becomes selected — which is what `undefined` means here, and
   * why {@link adoptEvidenceDeck} adopts rather than clears in that one case.
   */
  private evidenceDeckId?: string;
  /**
   * Mints `hook-<n>` ids, and NEVER reset — not on a deck switch, not on
   * `connect()`.
   *
   * These ids are React keys on the evidence drawer's rows, and a deck switch
   * puts another deck's rows on screen; a counter that restarted would mint
   * `hook-0` for the second deck while the first deck's `hook-0` is still held
   * in its own snapshot, so switching back would collide two distinct items
   * under one key. Monotonic for the life of the bridge costs a larger integer
   * and nothing else.
   */
  private evidenceSequence = 0;
  private agentIndex: AgentSession[] = [];

  /**
   * Resolves a hook event's agent by registry id first, then by the pane id the
   * daemon tagged the pane with — hook payloads from external agents carry only
   * one or the other.
   */
  private resolveAgent = (agentId?: string, paneId?: string): { id: string; role: string } | undefined => {
    const match = this.agentIndex.find((agent) => (agentId && agent.id === agentId) || (paneId && agent.paneId === paneId));
    return match ? { id: match.id, role: match.role } : undefined;
  };

  /**
   * Whether a `desktop://daemon-event` payload belongs to the deck the deck
   * screen is on (PRD #742 M4).
   *
   * `deck` is the flat string PRD #742 M3 stamps beside the event, carrying
   * exactly what `connection.deckId` does — M5 moved BOTH from the label to the
   * key in one change, and they have to move together or this compares two
   * different naming schemes and silently drops every event.
   *
   * An absent or non-string `deck` reads as YES, deliberately: the field is
   * additive, and treating its absence as "some other deck" would silence every
   * event from a build that predates the stamp and every event a fixture
   * synthesises.
   */
  private isSelectedDeckEvent(payload: unknown): boolean {
    if (this.selectedDeckId === undefined) return true;
    if (typeof payload !== "object" || payload === null) return true;
    const deck = (payload as { deck?: unknown }).deck;
    return typeof deck !== "string" || deck === this.selectedDeckId;
  }

  /**
   * PRD #1666 part 3, round 5-wake: apply a wake update stamped with a
   * connected deck other than the selected one to that deck's agents
   * ({@link withWakeUpdate}), and publish the fleet when it changed one.
   */
  private foldOtherDeckWakeUpdate(payload: unknown, onFleet: (fleet: DeckFleet) => void): void {
    const deck = (payload as { deck?: unknown }).deck;
    const stamped = typeof deck === "string" ? this.fleet.get(deck) : undefined;
    if (typeof deck !== "string" || stamped === undefined) return;
    const agents = withWakeUpdate(stamped.agents, payload);
    if (agents === stamped.agents) return;
    this.fleet.set(deck, { ...stamped, agents });
    onFleet(this.fleetView());
  }

  /**
   * Point the evidence ring and the handoff rail at `deckId` (PRD #742 M8).
   *
   * Called wherever {@link selectedDeckId} is learnt or re-learnt — `connect()`
   * and `foldSnapshot` — and a no-op whenever it has not moved, so it costs
   * nothing on the ordinary snapshot and does its work on the first arrival and
   * on the ones that follow a selection change.
   *
   * Three cases, and the middle one is the finding:
   *
   * - *same deck* — nothing to do.
   * - *a different deck* — the working copy is replaced by that deck's OWN
   *   held history, taken from its snapshot in {@link fleet}, or emptied when it
   *   has none yet. This is what stops one machine's hook history being handed
   *   to another machine's snapshot, and it also means switching back restores
   *   what that deck had rather than showing an empty drawer.
   * - *no deck yet* (`evidenceDeckId === undefined`) — whatever has accumulated
   *   is ADOPTED, not cleared. `subscribe()` runs before `connect()`, so events
   *   that land in that window have no deck of their own and belong to the first
   *   one selected; clearing here would lose the drawer's earliest entries,
   *   which is the behaviour that was already deliberate before M8.
   */
  private adoptEvidenceDeck(deckId: string): void {
    if (this.evidenceDeckId === deckId) return;
    if (this.evidenceDeckId !== undefined) {
      const held = this.fleet.get(deckId);
      this.evidence = held?.evidence ?? [];
      this.handoffs = held?.handoffs ?? [];
    }
    this.evidenceDeckId = deckId;
  }

  private recordDaemonEvent(payload: unknown): boolean {
    const edges = applyHandoffEvent(this.handoffs, payload, (agentId, paneId) => this.resolveAgent(agentId, paneId)?.role);
    const edgesChanged = edges !== this.handoffs;
    this.handoffs = edges;
    const item = mapDaemonEvent(payload, this.evidenceSequence, this.resolveAgent);
    if (!item) return edgesChanged;
    this.evidenceSequence += 1;
    this.evidence = [item, ...this.evidence].slice(0, MAX_LIVE_EVIDENCE);
    return true;
  }

  private async getInvoke(): Promise<typeof import("@tauri-apps/api/core")["invoke"]> {
    if (!this.invoke) this.invoke = (await import("@tauri-apps/api/core")).invoke;
    return this.invoke;
  }

  /**
   * The single attach trigger (PRD #745 M7). Takes the whole shown set, diffs it
   * against the previous one, and does all four things in one pass: attach what
   * is newly shown, move what is newly hidden into the warm set, evict warm
   * overflow, and flush the warm set entirely when nothing is shown at all.
   *
   * It must be called ONCE per render commit with every shown id, never once
   * per tile: nine single-id calls would leave eight of the nine warm and evict
   * five of them, which is the same broken deck the bound exists to avoid.
   */
  async setShownTerminals(targets: AgentTarget[]): Promise<void> {
    const next = new Map(targets.map((target) => [boundAgentKey(target), target] as const));
    /*
      PRD #1666 part 2 (G-fix6): a declared `(deck, agent)` whose held entry
      is another incarnation's is a restarted deck reusing the id. That entry
      is the old process's terminal and nothing can reach it any more, so it
      is dropped now rather than kept warm: an attach still in flight for it is
      cancelled (its completion fails the guard and detaches), and nothing
      keyed by the bare pair can hand it to the new target.
    */
    const declared = new Set(targets.map((target) => agentKey(target.deckId, target.agentId)));
    const superseded = new Set<string>();
    for (const [key, target] of [...this.shown, ...this.warm]) {
      if (!next.has(key) && declared.has(agentKey(target.deckId, target.agentId))) superseded.add(key);
    }
    const replaced = Array.from(superseded, (key) => this.evictTerminal(key));

    // Leaving a terminal does not detach it. It moves to the warm set, delete-
    // then-add so the tail is the most recently left and the head is the LRU.
    const hidden: string[] = [];
    for (const [key, target] of this.shown) {
      if (next.has(key)) continue;
      this.warm.delete(key);
      this.warm.set(key, target);
      hidden.push(key);
    }
    // A shown terminal is never an eviction candidate, so showing a warm one
    // takes it back out of the warm set. It stays in `attached`, so coming back
    // costs no attach and produces no replay — the whole point of warm.
    const reshown: string[] = [];
    for (const key of next.keys()) {
      if (this.warm.delete(key)) reshown.push(key);
    }
    this.shown = next;


    // Bounded against `warm.size` ALONE — never against the shown or the
    // attached count, which is what would kill visible panes.
    const overflow = this.shown.size === 0
      // Flushed to ZERO rather than down to the bound, so "no terminals
      // attached" is true however you arrived at a screen that shows none.
      ? this.warm.size
      : Math.max(0, this.warm.size - MAX_WARM_TERMINALS);
    // `evictTerminal` is synchronous up to its `desktop_terminal_detach`, so
    // every evicted agent is out of `sessions` / `terminalChannels` /
    // `pendingAttachments` BEFORE the attach below writes its new entries.
    const evictions = Array.from(this.warm.keys()).slice(0, overflow).map((key) => this.evictTerminal(key));
    // PRD #2662 M4: a warm terminal is attached but not on screen, so the
    // daemon may let its agent sleep; showing it again wakes the agent. A
    // fresh attach needs no call: it counts as shown. After the evictions, so
    // a terminal being detached is not first told it is hidden.
    const shownCalls = [
      ...hidden.map((key) => this.setTerminalShown(key, false)),
      ...reshown.map((key) => this.setTerminalShown(key, true)),
    ];

    // Every shown target, not only the newly shown ones: `attachAgents` filters
    // out whatever is already attached, so re-declaring an unchanged set is a
    // no-op except where a shown terminal lost its session to a daemon
    // `end`/`error` state event and has to be brought back.
    const attaching = this.shown.size ? this.attachAgents(Array.from(this.shown.values())) : Promise.resolve();
    await Promise.all([...replaced, ...evictions, attaching, ...shownCalls]);
  }

  /**
   * PRD #2662 M4 — tell the daemon whether an attached terminal is on screen.
   * Resolves once the daemon has been sent this value, or a newer one, at
   * least once; a send that failed is sent again in the background (Qodo
   * finding 11), after {@link SHOWN_RETRY_FIRST_MS} and then less often, up to
   * {@link SHOWN_RETRY_MAX_MS} apart. An older daemon is withheld the call in
   * Rust, which answers it as done.
   */
  private setTerminalShown(key: string, shown: boolean): Promise<void> {
    const session = this.sessions.get(key);
    if (!session) return Promise.resolve();
    const sessionId = session.result.sessionId;
    let update = this.shownUpdates.get(sessionId);
    if (!update) {
      update = { wanted: shown, running: false, waiters: [] };
      this.shownUpdates.set(sessionId, update);
    }
    const changed = update.wanted !== shown;
    update.wanted = shown;
    const attempted = new Promise<void>((resolve) => update.waiters.push(resolve));
    // Review R8-5: a newer value is not held behind an older one's backoff.
    if (changed) update.cutBackoff?.();
    if (!update.running) {
      update.running = true;
      void this.sendShownUpdates(key, sessionId, update);
    }
    return attempted;
  }

  /** {@link setTerminalShown}'s worker for one session (Qodo finding 12). */
  private async sendShownUpdates(key: string, sessionId: string, update: ShownUpdate): Promise<void> {
    let wait = SHOWN_RETRY_FIRST_MS;
    try {
      // Only while the session is still this terminal's: a replaced or
      // detached one is told nothing more.
      while (this.sessions.get(key)?.result.sessionId === sessionId) {
        const shown = update.wanted;
        const waiters = update.waiters.splice(0);
        let landed = true;
        try {
          const invoke = await this.getInvoke();
          await invoke("desktop_terminal_set_shown", { sessionId, shown });
        } catch {
          landed = false;
        }
        for (const resolve of waiters) resolve();
        // Review R9-3: let go while the send was out (evicted, replaced,
        // ended or disposed), the session is told nothing more and no retry
        // wait is armed for it.
        if (this.sessions.get(key)?.result.sessionId !== sessionId) return;
        if (landed) {
          if (update.wanted === shown && update.waiters.length === 0) return;
          wait = SHOWN_RETRY_FIRST_MS;
          continue;
        }
        // Qodo finding 4883751554: a value that changed while the failed send
        // was out (one the deck never answered gives up at Rust's deadline) is
        // sent at once, not after a retry wait. Rust numbers each send, so the
        // one given up on cannot undo it by reaching the daemon late.
        if (update.wanted !== shown) {
          wait = SHOWN_RETRY_FIRST_MS;
          continue;
        }
        await new Promise<void>((resolve) => {
          const timer = setTimeout(() => {
            update.cutBackoff = undefined;
            resolve();
          }, wait);
          update.cutBackoff = () => {
            clearTimeout(timer);
            update.cutBackoff = undefined;
            resolve();
          };
        });
        // A newer value is a new send: its retries start from the first wait.
        wait = update.wanted === shown ? Math.min(wait * 2, SHOWN_RETRY_MAX_MS) : SHOWN_RETRY_FIRST_MS;
      }
    } finally {
      update.running = false;
      for (const resolve of update.waiters.splice(0)) resolve();
      if (this.shownUpdates.get(sessionId) === update) this.shownUpdates.delete(sessionId);
    }
  }

  /**
   * Review R8-5: session `sessionId` is no longer a terminal's, so its
   * visibility worker stops now rather than once a backoff ends.
   */
  private stopShownUpdates(sessionId: string): void {
    this.shownUpdates.get(sessionId)?.cutBackoff?.();
  }

  /**
   * Drops one terminal completely — client-side state first, then the daemon.
   *
   * Every map keyed by agent id has to be cleared here, not just `sessions`: a
   * surviving `terminalChannels` entry would leave the dead attach's channel
   * able to deliver output, and a surviving `pendingResizes` / `resizeFrames`
   * entry would push a size computed for the old pane at the next session
   * (`attachAgents` re-schedules a pending resize on re-attach).
   *
   * Dropping `pendingAttachments` and `terminalChannels` IS how an attach still
   * in flight gets cancelled: `attachAgents`' post-await guard then fails and
   * takes the orphan-detach branch instead of installing a session behind a
   * screen that no longer shows it. Cancellation is marking, never awaiting —
   * one slow attach must not freeze every later terminal switch. The marking is
   * also why `attachInvocations` is the ONE agent-keyed set deliberately left
   * alone here: the Tauri command an evicted attach started is still running,
   * and forgetting it is what would let a stalled daemon collect one queued
   * invocation per hide/reshow cycle.
   *
   * Per-agent, and deliberately NOT a `lifecycle` bump: `lifecycle` is a
   * whole-bridge generation, and bumping it here would also void every SHOWN
   * attach still in flight and leak `resizeInFlight` for any agent mid-resize.
   */
  private async evictTerminal(key: string): Promise<void> {
    const session = this.sessions.get(key);
    this.shown.delete(key);
    this.warm.delete(key);
    this.sessions.delete(key);
    if (session) {
      this.sessionKeys.delete(session.result.sessionId);
      this.stopShownUpdates(session.result.sessionId);
    }
    this.attached.delete(key);
    /*
      `appliedGeometry` is deliberately NOT dropped here, and the composite key
      is what makes leaving it correct rather than merely tolerated. PRD #882
      wants a re-attach to declare the grid this agent was last known to be at,
      so the entry is worth keeping; the audit's objection was that a bare-id
      entry left behind by deck A was then read as deck B's. An entry filed
      under `(A, planner)` can only ever be read back for `(A, planner)`.
    */
    this.terminalChannels.delete(key);
    this.pendingAttachments.delete(key);
    // Chunks buffered while no listener was installed belong to the session
    // being torn down here. Keeping them would replay a dead pane's scrollback
    // ahead of the live one at the next `subscribe` drain.
    this.pendingTerminal.delete(key);
    this.attachRequested.delete(key);
    this.pendingResizes.delete(key);
    const frame = this.resizeFrames.get(key);
    if (frame !== undefined) {
      window.cancelAnimationFrame(frame);
      this.resizeFrames.delete(key);
    }
    this.resizeInFlight.delete(key);
    // Nothing installed yet: the teardown above is the whole cancellation, and
    // the pending attach detaches its own late-arriving session.
    if (!session) return;
    const invoke = await this.getInvoke();
    await invoke("desktop_terminal_detach", { sessionId: session.result.sessionId }).catch(() => undefined);
  }

  /**
   * Drops the per-agent attach guard and everything queued behind it.
   *
   * The guard in `attachAgents` is cleared per invocation by its own `finally`,
   * which never runs for an attach the daemon accepts and never answers — and
   * `evictTerminal` deliberately leaves it alone, because forgetting a running
   * command is what lets a stalled daemon collect one more queued invocation
   * per hide/reshow cycle. Both are right in the steady state and together they
   * make one agent PERMANENTLY unattachable: every later declaration for it is
   * suppressed, while the replay that would undo the suppression is itself
   * waiting on the invocation that never settles.
   *
   * So it is cleared exactly where a whole-bridge restart happens — `connect()`
   * and `dispose()` — and, for one deck's agents alone, where that deck is
   * reconnected (`reconnectDeck`, issue #1994). Each means the frontend is
   * starting its relationship with a daemon over, which is the only moment at which
   * forgetting an outstanding command is a fresh start rather than an
   * unbounded queue: it costs at most one extra queued command per Reconnect,
   * bounded by a deliberate user action, against a pane that is otherwise dead
   * until the app restarts.
   */
  private clearAttachSuppression(deckId?: string): void {
    if (deckId === undefined) {
      this.attachInvocations.clear();
      this.attachRequested.clear();
      return;
    }
    // Issue #1994: one deck's Reconnect starts that deck's relationship over
    // and no other's, so it forgets that deck's outstanding attaches alone.
    // Every key here is `boundAgentKey`, which leads with the deck.
    const prefix = agentKey(deckId, "");
    for (const key of this.attachInvocations) if (key.startsWith(prefix)) this.attachInvocations.delete(key);
    for (const key of this.attachRequested.keys()) if (key.startsWith(prefix)) this.attachRequested.delete(key);
  }

  private async attachAgents(targets: AgentTarget[], expectedLifecycle = this.lifecycle): Promise<void> {
    if (expectedLifecycle !== this.lifecycle) return;
    const invoke = await this.getInvoke();
    if (expectedLifecycle !== this.lifecycle) return;
    const { Channel } = await import("@tauri-apps/api/core");
    if (expectedLifecycle !== this.lifecycle) return;
    // Re-read membership after the dynamic imports, not before them: an agent
    // shown when this call started can have been hidden and evicted while they
    // resolved, and attaching it then would leave a live PTY behind a screen
    // that shows no terminal at all.
    await Promise.allSettled(targets.filter((target) => {
      const key = boundAgentKey(target);
      if (this.attached.has(key) || !(this.shown.has(key) || this.warm.has(key))) return false;
      // One outstanding invocation per agent, whatever the frontend has since
      // forgotten about it. Queue the declaration instead of starting a second
      // command — the settling invocation replays it.
      if (this.attachInvocations.has(key)) {
        this.attachRequested.set(key, target);
        return false;
      }
      return true;
    }).map(async (target) => {
      const lifecycle = expectedLifecycle;
      /*
        The composite key AND the target are both captured here, once, before
        the first await — this is the "origin stamping at creation" issue #1116
        asks for. Everything downstream of this closure (the channel callback,
        the replay, the geometry notification, the error chunk) reads `target`
        and never `this.selectedDeckId`, so a frame that arrives after the
        selection has moved is still attributed to the deck that produced it.
      */
      const key = boundAgentKey(target);
      this.attached.add(key);
      const onOutput = new Channel<ArrayBuffer>();
      const attempt: PendingTerminalAttachment = {
        lifecycle,
        deckId: target.deckId,
        channel: onOutput,
        output: [],
        stateEvents: [],
        activated: false,
      };
      onOutput.onmessage = (chunk) => {
        if (
          lifecycle !== this.lifecycle
          || this.terminalChannels.get(key) !== onOutput
        ) return;
        const data = new Uint8Array(chunk);
        if (!attempt.activated) {
          attempt.output.push(data);
          return;
        }
        if (attempt.session) this.deliverOutput(target, data, attempt.session.generation);
      };
      this.terminalChannels.set(key, onOutput);
      this.pendingAttachments.set(key, attempt);
      this.attachInvocations.add(key);
      try {
        // PRD #882: declare this tile's measured geometry so the agent is sized
        // to the smallest pane among every client watching it — including this
        // one — rather than to whichever client resized last.
        const viewport = this.pendingResizes.get(key) ?? this.appliedGeometry.get(key);
        const session = await invoke<TerminalAttachResult>("desktop_terminal_attach", {
          /* The deck is named explicitly so the crate resolves ITS link through
             `DaemonLinks` rather than the process-global selected endpoint. */
          deckId: target.deckId,
          agentId: target.agentId,
          onOutput,
          rows: viewport?.rows,
          cols: viewport?.cols,
          /* PRD #1666 part 2 (G-fix5): the daemon process that listed the card.
             The backend binds the attach to it, so a card from before a deck
             restart opens nothing on the successor's agent with the same id. */
          incarnation: target.incarnation ?? null,
        });
        /*
          PRD #1666 part 2 (G-fix7): the stale-attempt guard runs FIRST, before
          anything below touches a terminal. It used to run after the applied
          grid had been written into the cache, onto the live xterm through
          `getTerminal` and out to every geometry listener — so a late result
          for an attempt that had been evicted (its target superseded by a
          restarted deck's agent with the same id, or the lifecycle moved on)
          reshaped whatever pane was current before being detached as stale.
        */
        if (
          lifecycle !== this.lifecycle
          || this.terminalChannels.get(key) !== onOutput
          || this.pendingAttachments.get(key) !== attempt
        ) {
          await invoke("desktop_terminal_detach", { sessionId: session.sessionId }).catch(() => undefined);
          return;
        }
        const appliedRows = session.appliedRows;
        const appliedCols = session.appliedCols;
        if (appliedRows && appliedCols) {
          this.appliedGeometry.set(key, { target, rows: appliedRows, cols: appliedCols });
          // PRD #882 (raised by Greptile on PR #895): reshape the grid
          // SYNCHRONOUSLY, before the buffered replay is delivered a few lines
          // below.
          //
          // Notifying the listeners only schedules a React state update, and
          // the tile resizes in an effect after that commits — but the replay
          // is written to xterm immediately. When the applied geometry differs
          // from what the tile fitted (which is the whole point of the policy),
          // xterm would parse the replay at the wrong grid and keep the
          // resulting wrapping and cursor damage, since the daemon's snapshot
          // is a single dimension epoch that will not be re-sent. Resizing the
          // live instance first closes that window; the listener below still
          // fires so React state and any later re-render agree with it.
          try {
            const terminal = getTerminal(target.deckId, target.agentId, target.incarnation);
            if (terminal && (terminal.cols !== appliedCols || terminal.rows !== appliedRows)) {
              terminal.resize(appliedCols, appliedRows);
            }
          } catch {
            // A tile mid-mount can reject a resize; the effect reconciles it.
          }
          this.geometryListeners.forEach((listener) => listener(target.agentId, appliedRows, appliedCols, target.deckId, target.incarnation));
        }
        attempt.session = session;
        /*
          Installed under ITS OWN deck's key, which is issue #1116's open item 3
          — "a pending attach that resolves after the selection moved must
          install against its own deck". It used to install into a bare-id map,
          so an attach started for deck A and settling after the selection moved
          to B became the session `sendTerminalInput("planner", …)` resolved
          while the user was looking at B's namesake. There is nothing to
          discard here and nothing to reattribute: the pane that asked for this
          stream is still showing it.
        */
        const replaced = this.sessions.get(key);
        this.sessions.set(key, { target, result: session });
        if (replaced && replaced.result.sessionId !== session.sessionId) this.stopShownUpdates(replaced.result.sessionId);
        this.sessionKeys.set(session.sessionId, key);
        this.pendingAttachments.delete(key);
        // PRD #2662 M4 (review R5-6): a terminal that moved to warm while its
        // attach was in flight was told nothing then (it had no session), and
        // a fresh attach counts as shown, so say now that it is hidden.
        if (!this.shown.has(key)) void this.setTerminalShown(key, false);

        const replayLength = attempt.output.reduce((total, chunk) => total + chunk.byteLength, 0);
        const replay = new Uint8Array(replayLength);
        let replayOffset = 0;
        for (const chunk of attempt.output) {
          replay.set(chunk, replayOffset);
          replayOffset += chunk.byteLength;
        }
        attempt.output = [];
        this.deliverTerminal(target, {
          agentId: target.agentId,
          data: replay,
          stream: "output",
          operation: "replace",
          generation: session.generation,
        });
        attempt.activated = true;
        attempt.stateEvents.forEach((event) => this.handleTerminalState(event));
        if (this.pendingResizes.has(key)) this.scheduleResize(key);
      } catch (cause) {
        if (lifecycle === this.lifecycle) {
          if (this.pendingAttachments.get(key) === attempt) this.pendingAttachments.delete(key);
          this.attached.delete(key);
          if (this.terminalChannels.get(key) === onOutput) this.terminalChannels.delete(key);
          // An attempt its deck's stop or replacement cancelled fails because
          // that daemon is going away; the next declaration attaches afresh, so
          // this failure is not the pane's to show (issue #1073).
          if (!attempt.cancelled) {
            this.deliverTerminal(target, {
              agentId: target.agentId,
              data: new Uint8Array(),
              stream: "error",
              operation: "append",
              message: terminalAttachFailure(cause),
            });
          }
        }
        throw cause;
      } finally {
        this.attachInvocations.delete(key);
        // A declaration suppressed while this invocation was outstanding is
        // coalesced rather than dropped: replay exactly one, and only while the
        // agent is still wanted and still unattached. A failed attach queues no
        // request of its own, so this cannot become a retry loop.
        const requested = this.attachRequested.get(key);
        if (
          requested !== undefined
          && this.attachRequested.delete(key)
          && lifecycle === this.lifecycle
          && !this.attached.has(key)
          && (this.shown.has(key) || this.warm.has(key))
        ) {
          void this.attachAgents([requested], lifecycle);
        }
      }
    }));
  }

  private deliverOutput(target: AgentTarget, data: Uint8Array, generation: number): void {
    this.deliverTerminal(target, { agentId: target.agentId, data, stream: "output", operation: "append", generation });
  }

  /**
   * Hand one chunk to the runtime, stamped with the deck that produced it.
   *
   * **The stamp is the ORIGIN deck, supplied by the caller, and never
   * `selectedDeckId`** — issue
   * [#1116](https://github.com/vfarcic/dot-agent-deck/issues/1116)'s open item
   * 1, and the finding the second audit round called central. Agent ids are
   * per-daemon monotonic, so a consumer keying buffers by bare id replays the
   * previous deck's output under the next deck's namesake — and the composite
   * key that was supposed to fix it was defeated by *this* line, which read the
   * deck selected when the chunk was DELIVERED rather than the deck that
   * created the channel. `foldSnapshot` moves `selectedDeckId` before React
   * receives the fleet, while existing channel callbacks stay valid, so a late
   * frame from deck A was filed under deck B's composite key with complete
   * confidence.
   *
   * Every producer holds its session's `target` in scope from before the attach
   * was invoked, so there is no path here that has to guess.
   *
   * A queued chunk keeps that stamp for the same reason: it is drained after
   * the listener installs, potentially long after a switch.
   */
  private deliverTerminal(target: AgentTarget, event: TerminalChunk): void {
    // PRD #1666 part 2 (G-fix7): the process as well as the deck. The runtime
    // keys its replay buffers by the bound pair, so bytes from a session
    // attached to one daemon process are never replayed under a restarted
    // deck's agent with the same id.
    const stamped: TerminalChunk = { ...event, deckId: target.deckId, ...(target.incarnation === undefined ? {} : { incarnation: target.incarnation }) };
    if (this.terminalListener) {
      this.terminalListener(stamped);
      return;
    }
    const key = boundAgentKey(target);
    const pending = this.pendingTerminal.get(key) ?? [];
    pending.push(stamped);
    this.pendingTerminal.set(key, pending);
  }

  /**
   * Resolved through the SESSION ID, not the bare agent id the event also
   * carries: the id is minted per attach by the desktop crate, so it names one
   * stream on one deck. Looking the agent up by name would be the same
   * cross-deck collision one layer down.
   */
  private handleTerminalState(event: DesktopTerminalStateDto): void {
    if (event.state === "attached") return;
    const key = this.sessionKeys.get(event.sessionId);
    const session = key === undefined ? undefined : this.sessions.get(key);
    if (
      !key
      || !session
      || session.result.sessionId !== event.sessionId
      || session.result.generation !== event.generation
    ) return;

    this.sessions.delete(key);
    this.sessionKeys.delete(event.sessionId);
    this.stopShownUpdates(event.sessionId);
    this.attached.delete(key);
    this.terminalChannels.delete(key);
    this.deliverTerminal(session.target, {
      agentId: session.target.agentId,
      data: new Uint8Array(),
      stream: event.state,
      operation: "append",
      generation: event.generation,
      message: event.message,
    });
  }

  /**
   * The fleet as the bridge holds it, selected deck first.
   *
   * Built on every emit rather than maintained as an array, because the wire is
   * an upsert stream and the order a listener needs is not the order snapshots
   * arrive in: the selected deck must lead however late its watcher happened to
   * fire. Insertion order carries the rest, which is observed order.
   */
  private fleetView(): DeckFleet {
    const entries = Array.from(this.fleet.entries());
    const selectedAt = entries.findIndex(([deckId]) => deckId === this.selectedDeckId);
    const decks = entries.map(([deckId, deck]) => this.named(deckId, deck));
    /*
      PRD #742 M12: the configured decks with no address, last and never first.
      They are built here rather than held in `fleet` because nothing upserts
      them — the crate restates the whole list on every arrival, so deriving
      them per view is what keeps a row that has just gained a socket path from
      lingering as a ghost beside the real group its new watcher emits.

      Never `fleet[0]`: `selectedDeckId` is a real deck's key, so one of these
      can only lead when the fleet is otherwise empty — which is the loading
      seed's job and not a state the crate produces (`observed_fleet` always
      carries the resolved deck).
    */
    const stated = this.unconfigured;
    const unconfigured = stated ? stated.decks.map((deck) => unconfiguredDeckSnapshot(deck, stated.clientProtocolVersion, stated.clientBuildVersion)) : [];
    const pending = this.pendingDecks();
    /*
      PRD #742 M14: after the decks that answered and before the ones with no
      address, which is the order the three states degrade in — a deck with an
      agent list, then one whose list is still coming, then one that has nowhere
      to get a list from. Never first, for the reason the M12 note gives: every
      single-deck surface binds to `fleet[0]`, and a pending entry has no agents
      and no terminals to bind them to.
    */
    if (selectedAt <= 0) return [...decks, ...pending, ...unconfigured];
    const [selected] = decks.splice(selectedAt, 1);
    return [selected, ...decks, ...pending, ...unconfigured];
  }

  /**
   * `deck` with the name the crate's `observed` list gives it (issue #1426).
   *
   * A deck's own snapshot carries only its address; its name in the shared
   * deck list is a property of the applied settings document, restated on
   * every arrival in `observed` and keyed by the same `deckId`. Joined here, on
   * every view, rather than stored on the snapshot, so a rename shows on the
   * next arrival from ANY deck — the crate emits one after a rename — without
   * waiting for the renamed deck's own watcher. The same object comes back when
   * nothing changes, so a view with no names allocates nothing.
   */
  private named(deckId: string, deck: DeckSnapshot): DeckSnapshot {
    const name = this.observed?.decks.find((entry) => entry.deckId === deckId)?.name || undefined;
    if (deck.connection.name === name) return deck;
    const connection = { ...deck.connection };
    if (name) connection.name = name;
    else delete connection.name;
    return { ...deck, connection };
  }

  /**
   * The observed decks this bridge has not heard from yet, as groups (PRD #742
   * M14).
   *
   * # Derived, never stored
   *
   * Computed per view rather than held, which is what makes the state
   * self-clearing: a deck stops being pending the instant its own snapshot
   * lands in {@link fleet}, with nothing to remember to delete. It is also why
   * this is not a synthesized entry in that map — {@link pruneFleet}
   * deliberately refuses to invent one for an id it has heard nothing about,
   * and a fabricated snapshot in there would be fighting that guard rather than
   * using it. This reads the crate's own statement of what the applied document
   * observes, which is a fact about the document and not a connection state.
   *
   * # Read off `observed` rather than off `fleet`
   *
   * `fleet` is ids, and its unconfigured members are ids too — deriving from it
   * would mean subtracting one list from another and then having nothing to
   * name what was left. Every entry here carries its own label, so a pending
   * group is always nameable, and the unconfigured rows are not in this list at
   * all.
   */
  private pendingDecks(): DeckSnapshot[] {
    const stated = this.observed;
    if (!stated) return [];
    return stated.decks
      .filter((deck) => !this.fleet.has(deck.deckId))
      .map((deck) => pendingDeckSnapshot(deck, stated.clientProtocolVersion, stated.clientBuildVersion));
  }

  /**
   * Drop every deck the crate no longer observes (PRD #742 M5).
   *
   * # Why this is the exact answer M4 could not write
   *
   * A deck LEAVING the observed set produces no event. `apply_selection` ends
   * its watcher and, for `All` -> `local`, does not even take the path that
   * emits — so the departed deck simply stops arriving, which is
   * indistinguishable from a quiet deck. Left alone the bridge keeps its last
   * snapshot and the overview renders its agents, frozen and looking live.
   *
   * `DesktopSnapshotDto.fleet` states membership on EVERY snapshot, and every
   * deck's snapshot carries the same list, so any arrival is enough to prune.
   *
   * # It does not seed
   *
   * A deck named in `fleet` that has not emitted yet is not invented here: this
   * bridge has nothing to render for it and a fabricated entry would be a
   * connection state nobody measured. It appears when its watcher emits, which
   * for a newly started one is immediate.
   *
   * An empty or absent list prunes NOTHING. The crate's invariant is
   * "never empty" (a deck it cannot reach is still an entry carrying a
   * `disconnected` connection), so an empty list is a malformed payload rather
   * than an empty fleet — and acting on it would clear the screen.
   */
  /**
   * Take the crate's statement of which configured decks have no address yet
   * (PRD #742 M12).
   *
   * Replaces rather than merges: the list is a property of the applied
   * document, restated on every snapshot from every deck, so the newest
   * arrival is the whole truth. That is what drops a row the moment `Test
   * connection` fills its socket path in — it leaves this list, and the watcher
   * the crate now spawns for it emits the real group.
   *
   * An ABSENT field changes nothing, and an empty array clears. The two differ
   * on purpose: absent is a DTO literal in a test that says nothing about this,
   * while `[]` is the crate saying every configured deck has an address. This
   * is the opposite reading from {@link pruneFleet}, and for the opposite
   * reason — an empty membership list would blank the screen, whereas an empty
   * unconfigured list is the ordinary, healthy case.
   */
  private adoptUnconfigured(dto: DesktopSnapshotDto): void {
    if (!Array.isArray(dto.unconfigured)) return;
    this.unconfigured = {
      decks: dto.unconfigured,
      clientProtocolVersion: dto.connection.clientProtocolVersion,
      clientBuildVersion: dto.connection.clientBuildVersion,
    };
  }

  /**
   * Take the crate's statement of what the applied document observes, and what
   * each of those decks is called (PRD #742 M14).
   *
   * Replaces rather than merges, and an ABSENT field changes nothing — the same
   * two readings {@link adoptUnconfigured} makes, for the same two reasons. An
   * empty array would be the crate saying it observes nothing, which
   * `connectable_endpoints` cannot answer: it is the one selected endpoint for
   * every selection but `All`, and for `All` the local deck plus the rows with
   * an address.
   *
   * Note an empty list here CANNOT blank the screen the way an empty `fleet`
   * would: this list only ever ADDS groups for decks that have not reported,
   * and every deck that has reported is rendered from {@link fleet} whatever
   * this says.
   */
  private adoptObserved(dto: DesktopSnapshotDto): void {
    if (!Array.isArray(dto.observed)) return;
    this.observed = {
      decks: dto.observed,
      clientProtocolVersion: dto.connection.clientProtocolVersion,
      clientBuildVersion: dto.connection.clientBuildVersion,
    };
  }

  private pruneFleet(observed: readonly string[] | undefined): void {
    if (!Array.isArray(observed) || observed.length === 0) return;
    const keep = new Set(observed);
    this.fleet.forEach((_, deckId) => {
      if (!keep.has(deckId)) this.fleet.delete(deckId);
    });
  }

  async connect(): Promise<DeckFleet> {
    // Reconnect is the user's remedy for a wedged control room, so it has to be
    // able to remedy this too. `useDeckRuntime` memoizes the bridge on `mode`
    // alone and `reconnect()` calls straight into here, so nothing is disposed
    // and nothing is recreated in between.
    this.clearAttachSuppression();
    const invoke = await this.getInvoke();
    const dto = await invoke<DesktopSnapshotDto>("desktop_bootstrap", { options: { startIfMissing: false } });
    /*
      PRD #1790 PR C (journal/restore/221, 222): the bootstrap is ordered by the
      same rule as every watcher snapshot ({@link orderedSnapshot}). A Refresh
      whose answer was read before a snapshot already folded for its deck —
      a newer one from the same process, or one from the process that replaced
      it — returns the fleet as it stands: that fleet already says the deck is
      connected, and replacing it would put back the older coordinator or a
      cleared warning. Nothing below runs for it, because everything below is
      that older answer's statement of the world.
    */
    return this.orderedSnapshot(dto, () => this.adoptBootstrap(dto));
  }

  /** The body of {@link connect} for a bootstrap that is not older than what is shown. */
  private adoptBootstrap(dto: DesktopSnapshotDto): void {
    // PRD #745 M7: connecting attaches NOTHING. It used to attach every agent
    // the daemon owns, so a nine-agent fleet cost nine sockets and nine
    // scrollback replays before a single terminal was on screen. The UI states
    // what it shows through `setShownTerminals`, and that is the only trigger.
    /*
      PRD #742 M8: BEFORE the map, and before the `fleet.clear()` below that
      would take every deck's held history with it. `connect()` used to hand the
      ring to `dto.connection.deckId` whatever deck it actually described, which
      is the reconnect-shaped half of the cross-deck attribution — reconnecting
      while `build-box` is selected handed it the local deck's drawer.
    */
    this.selectedDeckId = dto.fleet?.[0] ?? dto.connection.deckId;
    this.adoptEvidenceDeck(this.selectedDeckId);
    const selected = dto.connection.deckId === this.selectedDeckId;
    const snapshot = mapDesktopSnapshot(
      dto,
      this.fleet.get(dto.connection.deckId),
      selected ? this.evidence : undefined,
      selected ? this.handoffs : undefined,
    );
    this.agentIndex = snapshot.agents;
    /*
      PRD #742 M4 reset membership here because this was the ONLY moment a
      departed deck could be forgotten — the crate emitted no event that said one
      had left. M5 put `fleet` on every snapshot, so forgetting is no longer this
      call's job and `foldSnapshot` does it on every arrival.

      The reset stays anyway, and for a reason that outlives the one it replaced:
      `desktop_bootstrap` is a fresh statement of the whole world, and a
      `connect()` that MERGED would carry a stale deck across a reconnect that
      the user reached for precisely because the app looked wrong. Every
      still-observed deck reinstates itself on its watcher's next emit —
      immediate for a newly established one, bounded by the crate's reconcile
      interval for a quiet one.
    */
    this.fleet.clear();
    this.fleet.set(dto.connection.deckId, snapshot);
    this.adoptUnconfigured(dto);
    this.adoptObserved(dto);
  }

  async reconnectDeck(deckId: string): Promise<DeckFleet> {
    this.clearAttachSuppression(deckId);
    const invoke = await this.getInvoke();
    const foldsBefore = this.foldsOf.get(deckId) ?? 0;
    const reported = () => (this.foldsOf.get(deckId) ?? 0) !== foldsBefore;
    let dto: DesktopSnapshotDto;
    try {
      dto = await invoke<DesktopSnapshotDto>("desktop_reconnect_deck", { deckId });
    } catch (cause) {
      // The crate emits nothing before it refuses, so a snapshot of this deck
      // folded during a refused call is its watcher's report, and newer than
      // the refusal: the deck answers with it rather than with a failure the
      // screen has moved past (PR #2322 review). Only this bridge can tell,
      // because it alone sees each deck's folds; the runtime sees whole fleets.
      if (reported()) return this.fleetView();
      throw cause;
    }
    /*
      The crate EMITS this snapshot before it answers, and the event and the
      answer reach the webview separately. When any snapshot of this deck was
      folded while the call was out, it is either this one already or a newer
      one from the deck's watcher, and folding the answer over it would roll
      the deck back (PR #2322 review). The answer is folded only when nothing
      arrived for the deck, which keeps a bridge whose events are not flowing
      answered too.

      A FOLD, not `connect()`'s reset, either way: the answer is one deck's,
      and every other deck's entry is as true as it was before the click.
    */
    if (reported()) return this.fleetView();
    return this.foldSnapshot(dto);
  }

  /**
   * PRD #1790 PR C: the one ordering rule for everything that shows a deck's
   * snapshot — {@link foldSnapshot} for the watchers and {@link connect} for a
   * Refresh's bootstrap — so the two cannot drift apart (journal/restore/221,
   * 222). `apply` runs only for a snapshot that is not older than what is shown;
   * either way the answer is the fleet as it then stands.
   */
  private orderedSnapshot(dto: DesktopSnapshotDto, apply: () => void): DeckFleet {
    if (!this.staleSnapshot(dto)) apply();
    return this.fleetView();
  }

  /**
   * PRD #1790 PR C: whether `dto` is older than what {@link foldSnapshot} has
   * folded for its deck, and if not, record it as the newest. Call it only
   * through {@link orderedSnapshot}, whose callers cannot discard its answer. Older is read
   * before the newest folded snapshot (`snapshotSeq`), or from a daemon process
   * the deck has been seen replaced by another one since: a process is not
   * replaced by one it replaced. A payload that names neither is not older.
   */
  private staleSnapshot(dto: DesktopSnapshotDto): boolean {
    const deckId = dto.connection.deckId;
    const order = this.snapshotOrder.get(deckId) ?? { displaced: [] };
    const seq = typeof dto.snapshotSeq === "number" && Number.isSafeInteger(dto.snapshotSeq) ? dto.snapshotSeq : undefined;
    const incarnation = dto.connection.incarnation || undefined;
    if (seq !== undefined && order.seq !== undefined && seq < order.seq) return true;
    if (incarnation !== undefined && order.displaced.includes(incarnation)) return true;
    if (incarnation !== undefined && order.incarnation !== undefined && incarnation !== order.incarnation) {
      // Bounded: a deck restarted this often has its oldest processes forgotten.
      order.displaced = [...order.displaced, order.incarnation].slice(-MAX_DISPLACED_INCARNATIONS);
    }
    if (incarnation !== undefined) order.incarnation = incarnation;
    if (seq !== undefined) order.seq = seq;
    this.snapshotOrder.set(deckId, order);
    return false;
  }

  /**
   * Fold one deck's snapshot into the fleet and answer the new whole.
   *
   * The previous snapshot passed to `mapDesktopSnapshot` is THIS DECK'S, never
   * the last one to arrive: it carries the per-agent transcripts forward, and
   * agent ids are per-daemon monotonic integers, so folding deck B's arrival
   * against deck A's previous state would graft one machine's scrollback onto
   * another machine's agent of the same id.
   */
  private foldSnapshot(dto: DesktopSnapshotDto): DeckFleet {
    /*
      PRD #1790 PR C (journal/restore/213, 214): a snapshot read before one
      already folded for this deck, or read from a daemon process this deck has
      since been seen replaced, says nothing newer than what is shown. Folding
      it would put back the replaced process's coordinator, badge and warning
      over its successor's agents, or an older launch warning over a newer
      decision, so it is dropped whole and the fleet stands.
    */
    return this.orderedSnapshot(dto, () => this.applyFold(dto));
  }

  /** The body of {@link foldSnapshot} for a snapshot that is not older than what is shown. */
  private applyFold(dto: DesktopSnapshotDto): void {
    const deckId = dto.connection.deckId;
    this.foldsOf.set(deckId, (this.foldsOf.get(deckId) ?? 0) + 1);
    /*
      PRD #742 M5: the selection comes off the wire now, and it is read BEFORE
      the fold because `selected` below decides which deck gets the evidence
      ring and which deck the hook-event resolver indexes.

      `fleet[0]` is the crate's own `resolve()`, restated on every snapshot. M4
      re-learnt the selection at `connect()` alone, which is why a settings save
      that moved the selection had to re-handshake to be believed.
    */
    if (dto.fleet?.length) this.selectedDeckId = dto.fleet[0];
    this.adoptUnconfigured(dto);
    this.adoptObserved(dto);
    /*
      PRD #742 M8: and the ring follows the selection, rather than being handed
      to whoever the selection now names. Before this the ring was global, so a
      switch to `build-box` mapped its first snapshot carrying every hook event
      recorded while local was selected.
    */
    if (this.selectedDeckId !== undefined) {
      this.adoptEvidenceDeck(this.selectedDeckId);
    }
    /*
      The evidence ring and the handoff edges are the SELECTED deck's — the
      only deck whose events this bridge records at all, since the stamped
      `desktop://daemon-event` filter drops the rest — so they are handed to
      that deck's snapshot and to no other. Passing them to every deck would
      hang one machine's hook history off another machine's snapshot; an
      omitted argument leaves each other deck with whatever it already had,
      which on a first arrival is nothing.
    */
    const selected = deckId === this.selectedDeckId;
    const mapped = mapDesktopSnapshot(
      dto,
      this.fleet.get(deckId),
      selected ? this.evidence : undefined,
      selected ? this.handoffs : undefined,
    );
    this.fleet.set(deckId, mapped);
    /*
      AFTER the set, deliberately: a watcher that is itself being torn down can
      land one last snapshot whose `fleet` — read fresh from the crate's applied
      document — no longer names its own deck. Pruning first would delete the
      entry and then this line would put it straight back. Pruning last drops
      that deck on the emit that announced its own departure.
    */
    this.pruneFleet(dto.fleet);
    // The hook-event resolver is the deck screen's, and the deck screen is
    // single-deck — so it indexes the SELECTED deck alone. Indexing the fleet
    // would let a colliding agent id resolve an event to the wrong machine's
    // agent, which is the same mislabel the composite key exists to stop.
    if (selected) this.agentIndex = mapped.agents;
  }

  async subscribe(onFleet: FleetListener, onTerminal: TerminalListener, onWorktreeKept?: WorktreeKeptListener): Promise<Unsubscribe> {
    const { listen } = await import("@tauri-apps/api/event");
    this.terminalListener = onTerminal;
    this.fleetListener = onFleet;
    this.pendingTerminal.forEach((events) => events.forEach((event) => onTerminal(event)));
    this.pendingTerminal.clear();
    const emit = (dto: DesktopSnapshotDto) => onFleet(this.foldSnapshot(dto));
    const stopSnapshot = await listen<DesktopSnapshotDto>("desktop://snapshot", (event) => {
      // PRD #745 M7: a snapshot reports what the daemon owns, which says nothing
      // about what is on screen — so re-declare the set the UI last declared,
      // NEVER the fleet the snapshot carries. This re-establishes "everything
      // shown is attached" after a daemon `end`/`error` state event dropped one
      // of them, which no re-render can do because a dead session does not
      // change the derived shown set. It is a no-op whenever the invariant
      // already holds: `attachAgents` filters on `attached`.
      //
      // The invariant is "everything SHOWN is attached", not "everything
      // attached is alive" — a warm terminal whose session dies stays dead
      // until it is shown again. Deliberate: nobody is looking at it, and
      // healing it off screen would spend a socket and a scrollback replay for
      // nothing.
      emit(event.payload);
      void this.attachAgents(Array.from(this.shown.values()));
    });
    // The daemon emits a coalesced snapshot after each event, but not every hook
    // event produces one within the coalescing window; republishing the last
    // mapped snapshot keeps the drawer current without waiting for the next.
    const stopDaemonEvent = await listen<unknown>("desktop://daemon-event", (event) => {
      const kept = worktreeKeptNotice(event.payload);
      if (kept) onWorktreeKept?.(kept);
      // PRD #742 M3 stamped every payload with the deck it came from, and this
      // is the reader that stamp was for: the evidence drawer and the handoff
      // rail are the DECK SCREEN's, which DECISION 1 keeps single-deck, so an
      // event from a deck the screen is not on is dropped rather than folded
      // into another machine's drawer. An UNSTAMPED payload is kept — a fixture
      // sends none, and an older crate sent none either.
      if (!this.isSelectedDeckEvent(event.payload)) {
        // PRD #1666 part 3, round 5-wake: except a wake update, folded into
        // the deck it is stamped with, because the agent dashboard's attention
        // counts every connected deck. Only the agent's hold and stall move;
        // the drawer and the rail stay the deck screen's.
        this.foldOtherDeckWakeUpdate(event.payload, onFleet);
        return;
      }
      // Recorded BEFORE the guards below, exactly as it was when the guard was
      // `!latest`: an event that lands before the first snapshot still belongs
      // in the ring, and dropping it would lose the drawer's earliest entries.
      const recorded = this.recordDaemonEvent(event.payload);
      const selectedDeckId = this.selectedDeckId;
      const selected = selectedDeckId === undefined ? undefined : this.fleet.get(selectedDeckId);
      if (selectedDeckId === undefined || selected === undefined) return;
      // PRD #1666 part 3, round 5-wake: a wake update changes the card (its
      // hold, its stall) without waiting for the next snapshot.
      const agents = withWakeUpdate(withDeliveryNotice(selected.agents, event.payload), event.payload);
      if (!recorded && agents === selected.agents) return;
      this.fleet.set(selectedDeckId, { ...selected, agents, evidence: this.evidence, handoffs: this.handoffs });
      onFleet(this.fleetView());
    });
    const stopTerminalState = await listen<DesktopTerminalStateDto>("desktop://terminal-state", (event) => {
      if (event.payload.state === "attached") return;
      if (this.sessionKeys.has(event.payload.sessionId)) {
        this.handleTerminalState(event.payload);
        return;
      }
      /*
        No installed session answers to this id. It can still belong to an
        attach that has not finished installing, and the only identity that
        attach has published yet is the agent NAME — the session id is minted on
        the far side of the await. Matching on the name here is therefore both
        necessary and safe: the queued event is re-checked against the session
        id and generation by `handleTerminalState` once the attach activates, so
        a same-name event from another deck is dropped there rather than acted
        on. Deliberately narrowed to pending attempts for exactly that reason.
      */
      for (const [key, pending] of this.pendingAttachments) {
        if (pending.lifecycle !== this.lifecycle) continue;
        if (this.sessions.has(key)) continue;
        if ((this.shown.get(key) ?? this.warm.get(key))?.agentId !== event.payload.agentId) continue;
        pending.stateEvents.push(event.payload);
      }
    });
    // PRD #882: the daemon changed this agent's applied geometry. Route it to
    // the tile so it reshapes its grid. Gated on the session AND generation
    // matching, exactly like the state listener above: a frame for a session
    // that has been replaced would otherwise resize the tile now showing a
    // different attach.
    const stopTerminalGeometry = await listen<DesktopTerminalGeometryDto>("desktop://terminal-geometry", (event) => {
      // Resolved through the session id, and the deck it answers with is the
      // one that session was CREATED against (issue #1116's open item 4). It
      // used to look the agent up by bare id and notify with the current
      // `selectedDeckId`, so a late frame from the deck the user had just left
      // recorded that machine's dimensions as the new deck's — and the next
      // attach submitted them to it, which the daemon's viewer size policy
      // turns into a real reflow of that PTY and of every other client watching
      // it.
      const key = this.sessionKeys.get(event.payload.sessionId);
      const session = key === undefined ? undefined : this.sessions.get(key);
      if (
        key === undefined
        || !session
        || session.result.sessionId !== event.payload.sessionId
        || session.result.generation !== event.payload.generation
      ) return;
      const target = session.target;
      this.appliedGeometry.set(key, { target, rows: event.payload.rows, cols: event.payload.cols });
      // Same reasoning as the attach path: reshape the live grid synchronously,
      // because output keeps arriving while a React state update waits for its
      // commit, and those bytes were drawn for the new geometry.
      try {
        const terminal = getTerminal(target.deckId, target.agentId, target.incarnation);
        if (terminal && (terminal.cols !== event.payload.cols || terminal.rows !== event.payload.rows)) {
          terminal.resize(event.payload.cols, event.payload.rows);
        }
      } catch {
        // A tile mid-mount can reject a resize; the effect reconciles it.
      }
      this.geometryListeners.forEach((listener) => listener(target.agentId, event.payload.rows, event.payload.cols, target.deckId, target.incarnation));
    });
    return () => {
      stopSnapshot();
      stopDaemonEvent();
      stopTerminalState();
      stopTerminalGeometry();
      if (this.terminalListener === onTerminal) this.terminalListener = undefined;
    };
  }

  async runAction(action: DeckAction): Promise<DeckActionResult> {
    const invoke = await this.getInvoke();
    if (action.type === "start_agent" || action.type === "start_orchestration" || action.type === "stop_agent" || action.type === "stop_orchestration" || action.type === "stop_daemon" || action.type === "allow_build_mismatch") {
      // `desktop_run_action` resolves with `ok: false` for a non-delivered
      // send rather than raising, so the result must be returned, not dropped.
      //
      // `start_agent` carries its target `deckId` through untouched (PRD #1223
      // M3), and so do `stop_agent` and `stop_orchestration` (U4): the crate
      // resolves it against the decks this app observes and
      // refuses anything else, so nothing here may fill it in from the
      // selection.
      //
      // A rejection is rethrown through `actionErrorFrom`: the crate's one
      // structured failure — a launch whose cleanup it could not confirm (PRD
      // #1223 audit F6) — becomes a `LaunchCleanupError`, and every other
      // rejection is rethrown exactly as it arrived.
      let result: DesktopActionResultDto;
      try {
        result = await invoke<DesktopActionResultDto>("desktop_run_action", { action: action satisfies DesktopRunActionDto });
      } catch (cause) {
        throw actionErrorFrom(cause);
      }
      if (action.type === "stop_daemon" && result?.ok !== false) {
        // Issue #1073: the stopped deck's sessions only — the crate detached
        // exactly those, and every other deck's terminals belong to daemons
        // this stop never touched. `shown` is left alone on purpose: it mirrors
        // what the UI is displaying, which a daemon stop does not change, and
        // re-declaring it re-attaches.
        this.forgetDeckSessions(action.deckId);
      }
      // The crate already returned `agentId` for every agent-scoped action and
      // this dropped it, which left a started agent's id — the one thing the
      // caller needs to open its pane — unreadable (#1041).
      const agentId = typeof result?.agentId === "string" ? result.agentId : undefined;
      // G-fix7: a start's answering process travels with the id it minted, so
      // the caller waits for and opens THAT agent, not whichever process lists
      // the id by the time it looks. Present (possibly `undefined`) on a start
      // only; `null` is a deck that named no process.
      const started = action.type === "start_agent" || action.type === "start_orchestration";
      const agentIncarnation = typeof result?.agentIncarnation === "string" ? result.agentIncarnation : undefined;
      return { ok: result?.ok !== false, message: result?.message, ...(agentId === undefined ? {} : { agentId }), ...(started && agentId !== undefined ? { agentIncarnation } : {}) };
    }
    if (action.type === "start_daemon") {
      // Issue #1490: one command for every deck, local or remote. It resolves
      // only once the deck is connected, and rejects with the sentence to show
      // — for a failed start, with its technical detail beside it, rethrown as
      // a `StartDaemonError`.
      let result: StartDaemonResultDto;
      try {
        result = await invoke<StartDaemonResultDto>("desktop_start_daemon", { deckId: action.deckId ?? null });
      } catch (cause) {
        throw startDaemonErrorFrom(cause);
      }
      if (result?.snapshot?.connection?.status !== "connected") {
        throw new Error(result?.snapshot?.connection?.error ?? "The daemon did not become connected.");
      }
      // PRD #745 M7: starting the daemon no longer attaches its whole fleet
      // either — this was the third eager call site, and the one reachable
      // without a snapshot event at all.
      return { ok: true };
    }
    throw new Error("This orchestration control is available in the fixture preview but is not yet exposed by the live daemon.");
  }

  /**
   * Settings live in `desktop.toml`, read and written by the Rust core — never
   * in localStorage, which is invisible to the user, uneditable outside the
   * app, cleared by a webview data reset, and the wrong place for anything
   * #802 later wants to reference.
   *
   * Loading never fails on the Rust side, so a rejection here can only be an
   * IPC-level failure. It **propagates**, like a failed *save* does — the
   * defaults still keep the app usable, but `useDesktopSettings` supplies them
   * rather than this method fabricating a document.
   *
   * That distinction used to not exist and it now matters (issue #845). This
   * method answered a failure with `DEFAULT_DESKTOP_SETTINGS`, mode `system`,
   * which is indistinguishable from a real document saying "follow the OS" —
   * so a caller could not tell "the user chose System" from "we never found
   * out". Since the app now applies the stored choice to the document root
   * *before this bundle runs*, that ambiguity had a visible cost: one dropped
   * IPC call and the effect would clear a Light or Dark palette that had been
   * read successfully, from the same file, seconds earlier. Both callers land
   * on the same defaults either way; only the caller can tell them apart.
   */
  async getSettings(): Promise<DesktopSettingsSnapshotDto> {
    const invoke = await this.getInvoke();
    const snapshot = normalizeDesktopSettingsSnapshot(await invoke<DesktopSettingsSnapshotDto>("desktop_get_settings"));
    this.lastEndpoints = endpointsFingerprint(snapshot.settings);
    return snapshot;
  }

  async saveSettings(settings: DesktopSettingsDto, base?: DesktopSettingsDto): Promise<DesktopSettingsDto> {
    const invoke = await this.getInvoke();
    let raw: DesktopSettingsDto;
    try {
      raw = await invoke<DesktopSettingsDto>("desktop_set_settings", { settings, base });
    } catch (cause) {
      const partial = partialSettingsSave(cause);
      if (!partial) throw cause;
      // Issue #1350's review: the deck edits reached the shared deck list and
      // `desktop.toml` did not. The save failed, but the deck section on disk
      // DID move, so it is recorded and the fleet re-established exactly as for
      // a successful write before the failure is reported.
      const written = await this.afterSettingsWrite(normalizeDesktopSettings(partial.written));
      throw new PartialSettingsSaveError(partial.message, written);
    }
    return this.afterSettingsWrite(normalizeDesktopSettings(raw));
  }

  async subscribeDeckList(listener: (settings: DesktopSettingsDto) => void): Promise<Unsubscribe> {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<unknown>("desktop://deck-list-changed", (event) => {
      const disk = normalizeDesktopSettings(event.payload);
      // Read before a write this bridge already handled: older than what the
      // window holds, so neither its endpoints nor its document are taken.
      if (isOlderSettings(disk, this.lastSettingsRevision)) return;
      this.lastSettingsRevision = newestSettingsRevision(this.lastSettingsRevision, disk);
      // The backend wrote nothing here, but the deck section on disk moved, so
      // it is recorded and the fleet re-established as after a save.
      void this.afterSettingsWrite(disk).then(listener, () => undefined);
    });
  }

  /**
   * What follows a write that reached disk — every successful save, and a
   * partial one: record the endpoints fingerprint, and re-establish the fleet
   * when it moved.
   */
  private async afterSettingsWrite(written: DesktopSettingsDto): Promise<DesktopSettingsDto> {
    this.lastSettingsRevision = newestSettingsRevision(this.lastSettingsRevision, written);
    const fingerprint = endpointsFingerprint(written);
    // An unspecified section is not a change and must not become the baseline
    // either: recording the sentinel would make the NEXT real edit compare
    // against it and re-establish the fleet for nothing.
    const known = fingerprint !== UNSPECIFIED_ENDPOINTS;
    const moved = known && this.lastEndpoints !== undefined && this.lastEndpoints !== fingerprint;
    if (known) this.lastEndpoints = fingerprint;
    /*
      PRD #742 M4 needed this for CORRECTNESS and M5 does not, so the reason is
      rewritten rather than inherited — and the call stays.

      M4's version: the crate emitted no membership signal at all, so unticking a
      deck left its last-known agents frozen on the overview looking live, and
      moving the selection left the app believing the old deck was still the
      selected one. Re-connecting was the only way to learn either, because
      `desktop_bootstrap` was the one place the fleet map was reset and the one
      statement of `resolve()` the frontend ever received.

      M5 put both on the wire: `DesktopSnapshotDto.fleet` names the observed set
      and leads with the selected deck, so `foldSnapshot` prunes and re-learns on
      every arrival, from any deck. The screen is now self-correcting whether or
      not this fires.

      What it still buys is PROMPTNESS, and the number is what makes it worth a
      handshake. The self-correction is bounded by the crate's `RECONCILE_INTERVAL`
      — 5 seconds — because a quiet deck's watcher emits on that timer and the
      `All` -> `local` case takes `apply_selection`'s no-emit path entirely. Five
      seconds of a deck the user just removed still sitting on their overview
      reads as the app ignoring them. One handshake against a deck they are
      actively editing is the cheapest moment this app ever spends one.

      Gated on the section having MOVED, so an appearance save — which sends the
      whole document too — costs no handshake, and `undefined` (nothing read or
      written yet on this bridge) never counts as a move.
    */
    if (moved) {
      const fleet = await this.connect().catch(() => undefined);
      if (fleet) this.fleetListener?.(fleet);
    }
    return written;
  }

  /**
   * PRD #741 M10. The reply is a classified report and is rendered as text, so
   * it is not run through a normaliser: there is no field here a malformed
   * value could reach state or storage through, and the crate has already
   * scrubbed every string it carries. The panel bounds what it renders.
   */
  async testEndpoint(settings: DesktopSettingsDto, selection: string): Promise<EndpointTestReportDto> {
    const invoke = await this.getInvoke();
    return invoke<EndpointTestReportDto>("desktop_test_endpoint", { settings, selection });
  }

  /**
   * Issue #1426. The reply goes through the same normaliser and the same
   * after-write step a save's does: it is the document as it now is on disk,
   * and the rename changed no address, so the fleet is not re-established — the
   * crate emits a snapshot carrying the new name itself.
   */
  async renameDeck(deck: RemoteEndpointDto, name: string): Promise<DesktopSettingsDto> {
    const invoke = await this.getInvoke();
    let raw: DesktopSettingsDto;
    try {
      raw = await invoke<DesktopSettingsDto>("desktop_rename_deck", { deck, name });
    } catch (cause) {
      // The daemon changed since this window loaded it: nothing was renamed, and
      // the crate hands back the list as it is so the window can show it.
      const partial = partialSettingsSave(cause);
      if (!partial) throw cause;
      const written = await this.afterSettingsWrite(normalizeDesktopSettings(partial.written));
      throw new PartialSettingsSaveError(partial.message, written);
    }
    return this.afterSettingsWrite(normalizeDesktopSettings(raw));
  }

  async defaultDeckName(host: string, user?: string): Promise<string> {
    const invoke = await this.getInvoke();
    return invoke<string>("desktop_default_deck_name", { host, user: user || undefined });
  }

  async checkDeckName(name: string, id?: string): Promise<string | null> {
    const invoke = await this.getInvoke();
    const refusal = await invoke<string | null>("desktop_check_deck_name", { name, id });
    return typeof refusal === "string" && refusal ? refusal : null;
  }

  /**
   * The three credential commands (PRD #802 M4), and the one that is absent.
   *
   * There is no `loadSecret` and there must not be. The crate exposes no
   * command that returns a stored credential to this side, because a value
   * reaching here is one `JSON.stringify` from the `localStorage` half of PRD
   * #803's rule. `SecretStore::load` exists Rust-side, where M5's and M7's
   * backends make their network call — which is where the CSP already forces
   * every network hop, so nothing over here needs the value.
   *
   * Nothing is normalised on the way back: `SecretStatusDto` is a boolean plus
   * a sentence the crate has already scrubbed, and there is no field a
   * malformed value could reach state or storage through. The panel bounds what
   * it renders.
   */
  async secretStatus(id: VoiceSecretId): Promise<SecretStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<SecretStatusDto>("desktop_secret_status", { id });
  }

  async storeSecret(id: VoiceSecretId, secret: string): Promise<SecretStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<SecretStatusDto>("desktop_store_secret", { id, secret });
  }

  async forgetSecret(id: VoiceSecretId): Promise<SecretStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<SecretStatusDto>("desktop_forget_secret", { id });
  }

  /**
   * PRD #802 M6 — the screen the webview has stated, held until the next
   * resolve reads it.
   *
   * Held here rather than sent as its own IPC call: a declaration that crossed
   * the boundary on every navigation would be a message per screen change to
   * serve one message per utterance, and the Rust command takes the screen as a
   * parameter anyway. What the seam buys is that `resolveVoice` has one
   * argument — see `DeckBridge.declareVoiceScreen`.
   */
  private voiceScreen: VoiceScreen = "overview";
  /** PRD #1223 — the directory browser declared with that screen, if any. */
  private voiceDirectories: VoiceDirectoriesDto | undefined;
  /** PRD #1223 — the New agent dialog declared with it, while it is open. */
  private voiceNewAgent: VoiceNewAgentDto | undefined;
  /** PRD #1223 — the dialog's deck step for the fleet as it stood. */
  private voiceDeckStep: VoiceDeckChoiceDto[] | undefined;
  /** PRD #1195 — the Deck selector's section as it was rendered. */
  private voiceEndpoints: EndpointSettingsDto | undefined;
  /** PRD #1260 — the dictation mode's target, while the mode is on. */
  private voiceDictation: VoiceDictationTargetDto | undefined;
  /** PRD #1497 — reading mode and the app's speech, as declared. */
  private voiceReading: VoiceReadingStateDto | undefined;
  /** PR #2491 — the agent dashboard's view and Needs you only, as declared. */
  private voiceDashboard: VoiceDashboardDto | undefined;

  declareVoiceScreen(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto, deckStep?: VoiceDeckChoiceDto[], endpoints?: EndpointSettingsDto, dictation?: VoiceDictationTargetDto, reading?: VoiceReadingStateDto, dashboard?: VoiceDashboardDto): void {
    this.voiceReading = reading;
    this.voiceDashboard = dashboard;
    this.voiceScreen = screen;
    this.voiceDirectories = directories;
    this.voiceNewAgent = newAgent;
    this.voiceDeckStep = deckStep;
    this.voiceEndpoints = endpoints;
    this.voiceDictation = dictation;
  }

  async answerVoiceChoice(utterance: string, action: string, offered: VoiceResolvedParamDto[]): Promise<VoiceChoiceAnswerDto> {
    const invoke = await this.getInvoke();
    const answer = await invoke<VoiceChoiceAnswerDto>("desktop_voice_choice", { utterance, action, offered, directories: this.voiceDirectories ?? null, newAgent: this.voiceNewAgent ?? null, deckStep: this.voiceDeckStep ?? null, endpoints: this.voiceEndpoints ?? null });
    /* Rust hands back the entry exactly as offered; the offered one is
       returned, so its identity keeps the keys it was given on the way in. */
    if (answer.kind !== "selected") return answer;
    /* PRD #2374 (PR #2378 review): two offered agents can share an id on two daemons. */
    const candidate = offered.find((entry) => entry.value === answer.candidate.value && entry.deckId === answer.candidate.deckId);
    return candidate ? { kind: "selected", candidate } : { kind: "refused" };
  }

  async answerVoiceNumber(utterance: string, heard: VoiceNumberedListDto, generation: number): Promise<VoiceNumberAnswerDto> {
    const invoke = await this.getInvoke();
    return invoke<VoiceNumberAnswerDto>("desktop_voice_number", { utterance, heard, generation });
  }

  async resolveVoiceQuestion(target: VoiceQuestionTarget, utterance: string, form: QuestionSelectionDto[], awaitingText?: QuestionTextSlotDto, localOnly = false): Promise<QuestionResultDto> {
    const invoke = await this.getInvoke();
    /* PRD #1666 part 2 (G-fix6): the daemon process that listed the agent, so
       a restarted deck's agent under the same id is not read as this one. */
    return invoke<QuestionResultDto>("desktop_voice_question", { deckId: target.deckId, agentId: target.agentId, agent: target.agent, questionId: target.questionId, utterance, form, awaitingText: awaitingText ?? null, localOnly, incarnation: target.incarnation ?? null });
  }

  async sendVoiceAnswer(target: VoiceQuestionTarget, form: QuestionSelectionDto[], confirmedAlways: boolean, lease: string): Promise<AnswerOutcomeDto> {
    const invoke = await this.getInvoke();
    return invoke<AnswerOutcomeDto>("desktop_voice_answer_question", { deckId: target.deckId, agentId: target.agentId, agent: target.agent, questionId: target.questionId, form, confirmedAlways, lease, revision: target.revision ?? null, incarnation: target.incarnation ?? null });
  }

  async cancelVoiceAnswer(lease: string): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<void>("desktop_voice_answer_cancel", { lease });
  }

  async resolveVoice(utterance: string): Promise<VoiceResultDto> {
    const invoke = await this.getInvoke();
    return withDeckIdentityKeys(await invoke<VoiceResultDto>("desktop_voice_resolve", { utterance, screen: this.voiceScreen, directories: this.voiceDirectories ?? null, newAgent: this.voiceNewAgent ?? null, deckStep: this.voiceDeckStep ?? null, endpoints: this.voiceEndpoints ?? null, dictation: this.voiceDictation ?? null, reading: this.voiceReading ?? null, dashboard: this.voiceDashboard ?? null }));
  }

  /**
   * The screen is passed rather than read off {@link declareVoiceScreen}'s
   * held value, which is the one place these two verbs differ deliberately.
   *
   * The declaration exists to fix which screen ONE utterance is judged against
   * across a round trip nobody can order from the webview. A list has no such
   * round trip to be wrong about — the caller knows the screen it is asking for
   * and wants that one — so borrowing the held value would couple the overlay
   * to whether an utterance happened to be in flight.
   */
  async voiceCommands(screen: VoiceScreen, directories?: VoiceDirectoriesDto, newAgent?: VoiceNewAgentDto): Promise<VoiceCommandDto[]> {
    const invoke = await this.getInvoke();
    return invoke<VoiceCommandDto[]>("desktop_voice_commands", { screen, directories: directories ?? null, newAgent: newAgent ?? null });
  }

  async voiceStart(): Promise<VoiceStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<VoiceStatusDto>("desktop_voice_start");
  }

  async voiceStop(onSplit?: () => void): Promise<VoiceTranscriptionDto> {
    const invoke = await this.getInvoke();
    const { Channel } = await import("@tauri-apps/api/core");
    const channel = new Channel<null>();
    channel.onmessage = () => onSplit?.();
    return invoke<VoiceTranscriptionDto>("desktop_voice_stop", { onSplit: channel });
  }

  async voiceStatus(): Promise<VoiceStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<VoiceStatusDto>("desktop_voice_status");
  }

  async voiceCancel(): Promise<VoiceStatusDto> {
    const invoke = await this.getInvoke();
    return invoke<VoiceStatusDto>("desktop_voice_cancel");
  }

  async voiceBoundary(): Promise<boolean> {
    const invoke = await this.getInvoke();
    return invoke<boolean>("desktop_voice_boundary");
  }

  async voiceSpeechPlan(): Promise<SpeechPlanDto> {
    const invoke = await this.getInvoke();
    return invoke<SpeechPlanDto>("desktop_voice_speech_plan");
  }

  async voiceSpeechAudio(text: string): Promise<ArrayBuffer> {
    const invoke = await this.getInvoke();
    // A raw `tauri::ipc::Response` arrives as an ArrayBuffer.
    try {
      return await invoke<ArrayBuffer>("desktop_voice_speech_audio", { text });
    } catch (cause) {
      // A refusal is told apart from a failure, so Auto never answers it
      // with the system voice.
      throw speechAudioError(cause);
    }
  }

  async voiceReadingStart(target: import("./reading").ReadingTarget, onSentence: (sentence: import("./reading").ReadingSentenceDto) => void): Promise<import("./reading").ReadingStartDto> {
    const invoke = await this.getInvoke();
    const { Channel } = await import("@tauri-apps/api/core");
    const channel = new Channel<import("./reading").ReadingSentenceDto>();
    channel.onmessage = onSentence;
    return invoke<import("./reading").ReadingStartDto>("desktop_voice_reading_start", {
      deckId: target.deckId,
      agentId: target.agentId,
      agentLabel: target.label,
      onSentence: channel,
      /* PRD #1666 part 2 (G-fix6): see `resolveVoiceQuestion`. */
      incarnation: target.deckProcess ?? null,
    });
  }

  async voiceReadingStop(session: number): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("desktop_voice_reading_stop", { session });
  }

  async onVoiceReadingConsentOff(listener: () => void): Promise<() => void> {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<null>("desktop://reading-consent-off", () => listener());
  }

  async onVoiceReadingConsentOn(listener: () => void): Promise<() => void> {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<null>("desktop://reading-consent-on", () => listener());
  }

  /**
   * Resolved by composite VALUE, never by object identity: the caller allocates
   * a fresh `{ deckId, agentId }` on every render, so a `Map` keyed on the
   * object would find nothing in production while passing any test that reused
   * one reference.
   */
  /**
   * Issue #953 — one write in flight per terminal, in the order typed.
   *
   * xterm hands over each keystroke as its own chunk, and each chunk is its own
   * `desktop_terminal_write` command. Tauri runs every async command as its own
   * task, so two issued back to back reach the Rust side's writer lock in
   * whichever order the runtime schedules them — the lock serialises the
   * writes but cannot know their order. The driver tier measured the result in
   * the real window: `echo dad-driver-…` typed at WebDriver speed reached bash
   * as `echo dadd-river-…`. So each chunk is issued only once the previous one
   * for the same terminal has been written. A failed write rejects its own
   * caller and does not stall the queue behind it.
   *
   * Each chunk is bound to the session installed when it was ACCEPTED, not the
   * one installed when its turn comes: if that session ends while the chunk
   * waits and the pane reattaches, the chunk was typed into a terminal that no
   * longer exists, and it rejects as not attached rather than landing in the
   * replacement.
   *
   * PRD #1541 — the queue is the accepted SESSION's, not the agent's: a chunk
   * waits only for earlier chunks accepted for the same session. A session
   * whose last write never settles therefore holds back only the chunks typed
   * into it — which reject as not attached once their turn comes — and never
   * the session that replaced it. A re-attach that is handed the same
   * `sessionId` back shares that session's queue, so its order is kept.
   *
   * PRD #1541 — a chunk with a `precondition` asks it when its turn comes,
   * after the previous chunk settled and before `desktop_terminal_write` is
   * invoked; a false answer rejects it with {@link TerminalInputCancelled} and
   * writes nothing, and the chunks behind it go on as usual.
   */
  async sendTerminalInput(target: AgentTarget, data: string, precondition?: () => boolean): Promise<void> {
    /* PRD #1666 part 2 (G-fix6): the session installed for THIS target's
       incarnation, or none — a session attached for a restarted deck's
       successor under the same id is not this agent's terminal. */
    const key = boundAgentKey(target);
    const accepted = this.sessions.get(key);
    const notAttached = () => new Error(`Terminal for ${target.agentId} is not attached.`);
    if (!accepted) throw notAttached();
    const queue = accepted.result.sessionId;
    const previous = this.inputTails.get(queue) ?? Promise.resolve();
    const write = previous.then(async () => {
      const invoke = await this.getInvoke();
      if (this.sessions.get(key) !== accepted) throw notAttached();
      if (precondition && !precondition()) throw new TerminalInputCancelled();
      await invoke("desktop_terminal_write", { sessionId: accepted.result.sessionId, data: Array.from(new TextEncoder().encode(data)) });
    });
    const tail = write.catch(() => undefined);
    this.inputTails.set(queue, tail);
    void tail.then(() => {
      if (this.inputTails.get(queue) === tail) this.inputTails.delete(queue);
    });
    return write;
  }

  onTerminalGeometry(listener: TerminalGeometryListener): () => void {
    this.geometryListeners.add(listener);
    // Replay what is already known: an agent can have been constrained by
    // another client long before this tile mounted, and the push that said so
    // is not repeated. Each entry carries the deck its session was created
    // against, and the daemon process that session was attached on, so the
    // replay names the producer rather than the selection, as a live push does.
    this.appliedGeometry.forEach((geometry) =>
      listener(geometry.target.agentId, geometry.rows, geometry.cols, geometry.target.deckId, geometry.target.incarnation),
    );
    return () => {
      this.geometryListeners.delete(listener);
    };
  }

  async setZoom(level: number): Promise<number> {
    const invoke = await this.getInvoke();
    // Snapped here as well as Rust-side, so the number this resolves with is
    // the number that was applied even though the command also snaps. The
    // command's own snap is the one that matters for safety; this one is so the
    // caller does not have to re-derive it from a reply it would otherwise
    // have to trust.
    return clampZoom(await invoke<number>("desktop_set_zoom", { level: clampZoom(level) }));
  }

  async resizeTerminal(target: AgentTarget, cols: number, rows: number): Promise<void> {
    if (cols < 1 || rows < 1) return;
    /* Keyed by the target's incarnation, so a stale card's size is flushed
       only to a session attached for that incarnation — which a restarted deck
       never has — and never to its successor's (G-fix6). */
    const key = boundAgentKey(target);
    this.pendingResizes.set(key, { cols, rows });
    this.scheduleResize(key);
    await Promise.resolve();
  }

  private scheduleResize(key: string): void {
    if (this.resizeFrames.has(key) || this.resizeInFlight.has(key)) return;
    const frame = window.requestAnimationFrame(() => {
      this.resizeFrames.delete(key);
      void this.flushResize(key);
    });
    this.resizeFrames.set(key, frame);
  }

  private async flushResize(key: string): Promise<void> {
    if (this.resizeInFlight.has(key)) return;
    const lifecycle = this.lifecycle;
    const size = this.pendingResizes.get(key);
    const session = this.sessions.get(key);
    if (!size || !session) return;
    this.pendingResizes.delete(key);
    this.resizeInFlight.add(key);
    try {
      const invoke = await this.getInvoke();
      // The session id carries the deck: the crate resolves the daemon from the
      // endpoint this session was attached over, so a resize can never reach
      // another machine's same-id agent however the selection has moved.
      await invoke("desktop_terminal_resize", { sessionId: session.result.sessionId, cols: size.cols, rows: size.rows });
    } finally {
      if (lifecycle === this.lifecycle) {
        this.resizeInFlight.delete(key);
        if (this.pendingResizes.has(key)) this.scheduleResize(key);
      }
    }
  }

  /**
   * PRD #1223 M4. The deck and the path go through untouched: the crate
   * resolves `deckId` against the decks this app observes, and `path` is the
   * deck's own spelling or the user's typing — nothing here fills either in.
   */
  async listDirectories(deckId: string, path?: string, options?: DeckListingOptions): Promise<DeckDirectoryListing> {
    const invoke = await this.getInvoke();
    // Issue #1240: `options` only when given, so a PRD #1223 listing is the
    // same invoke it always was.
    return invoke<DeckDirectoryListing>("desktop_list_directories", { deckId, path: path ?? null, ...(options ? { options } : {}) });
  }

  /** PRD #2119: the deck, pane, agent and process the confirmation captured, untouched. */
  async generateConfig(deckId: string, agentId: string, paneId: string, incarnation?: string): Promise<GenerateConfigResult> {
    const invoke = await this.getInvoke();
    return invoke<GenerateConfigResult>("desktop_generate_config", { deckId, agentId, paneId, incarnation: incarnation ?? null });
  }

  /** Issue #2454: the deck, pane, agent and process of the agent the user opened. */
  async agentOpened(deckId: string, agentId: string, paneId: string, incarnation?: string): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("desktop_agent_opened", { deckId, agentId, paneId, incarnation: incarnation ?? null });
  }

  async consumeAgentCards(): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("agent_cards_consume");
  }

  async interruptedWorkList(target: InterruptedTarget, git: boolean): Promise<InterruptedReply<InterruptedList>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_list", { deckId: target.deckId, instanceId: target.instance, git }), isInterruptedList);
  }

  async interruptedWorkShow(target: InterruptedTarget, id: string, reportsFrom: number): Promise<InterruptedReply<InterruptedShow>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_show", { deckId: target.deckId, instanceId: target.instance, id, report: null, reportsFrom }), isInterruptedShow);
  }

  async interruptedWorkReclaim(target: InterruptedTarget, id: string, dryRun: boolean): Promise<InterruptedReply<ReclaimOutcome>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_reclaim", { deckId: target.deckId, instanceId: target.instance, id, dryRun }), isReclaimOutcome);
  }

  async interruptedWorkDismiss(target: InterruptedTarget, ids: string[]): Promise<InterruptedReply<DismissOutcome>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_dismiss", { deckId: target.deckId, instanceId: target.instance, ids }), isDismissOutcome);
  }

  async interruptedWorkRestore(target: InterruptedTarget, id: string, agents: string[], mode: RestoreMode, dryRun: boolean): Promise<InterruptedReply<RestoreOutcome>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_restore", { deckId: target.deckId, instanceId: target.instance, id, agents, mode, dryRun }), isRestoreOutcome);
  }

  async interruptedWorkStartOver(target: InterruptedTarget, id: string, agent: string, dryRun: boolean): Promise<InterruptedReply<StartOverOutcome>> {
    const invoke = await this.getInvoke();
    return normalizeInterruptedReply(await invoke<unknown>("interrupted_work_start_over", { deckId: target.deckId, instanceId: target.instance, id, agent, dryRun }), isStartOverOutcome);
  }

  async sendSavedTask(deckId: string, instanceId: string, agentId: string): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const refused = await invoke<unknown>("send_saved_task", { deckId, instanceId, agentId });
    return typeof refused === "string" ? refused : undefined;
  }

  async allowSubstrateHost(deckId: string, host: string, agent?: { agentId: string; incarnation?: string }): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    try {
      const reply = await invoke<unknown>("substrate_allow", { deckId, host, agentId: agent?.agentId ?? null, incarnation: agent?.incarnation ?? null });
      if (typeof reply === "object" && reply !== null && (reply as { state?: unknown }).state === "answered") return undefined;
      const message = typeof reply === "object" && reply !== null ? (reply as { message?: unknown }).message : undefined;
      return typeof message === "string" && message.trim() !== "" ? message : "The deck did not allow the host.";
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }

  async fetchAgentWork(deckId: string, agentId: string, incarnation?: string): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    try {
      const reply = await invoke<unknown>("substrate_fetch_work", { deckId, agentId, incarnation: incarnation ?? null });
      if (typeof reply === "object" && reply !== null && (reply as { state?: unknown }).state === "answered") return undefined;
      const message = typeof reply === "object" && reply !== null ? (reply as { message?: unknown }).message : undefined;
      return typeof message === "string" && message.trim() !== "" ? message : "The deck did not save the agent's work.";
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }

  async projectNote(deckId: string, path: string): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const note = await invoke<unknown>("substrate_project_note", { deckId, path });
    return typeof note === "string" && note.trim() !== "" ? displayText(note, DISPLAY_LIMITS.prompt) : undefined;
  }

  async agentCards(deckId: string): Promise<AgentCardsSnapshot | null> {
    const invoke = await this.getInvoke();
    return normalizeAgentCards(await invoke<unknown>("agent_cards_list", { deckId }));
  }

  /** PRD #2557 — the deck a fleet-view call names when the caller named none: the selected one. */
  private selectedFleetDeck(): string | undefined {
    return this.selectedDeckId;
  }

  async listFleetViews(deckId?: string): Promise<FleetViews> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to list fleet views from");
    const views = normalizeFleetViews(await invoke<unknown>("fleet_views_list", { deckId: target }));
    if (!views) throw new Error(FLEET_VIEWS_UNSUPPORTED);
    return views;
  }

  async fleetViewOpen(open: boolean): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("fleet_view_open", { open });
  }

  async subscribeFleetViews(listener: (views: FleetViews) => void): Promise<Unsubscribe> {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<unknown>("desktop://fleet-views", (event) => {
      const views = normalizeFleetViews(event.payload);
      if (views) listener(views);
    });
  }

  async requestFleetView(dispatcherPaneId: string, force: boolean, deckId?: string): Promise<FleetViewRequestAnswer> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to ask for a fleet view");
    const answer = await invoke<{ asked?: unknown; askedAt?: unknown }>("fleet_view_request", { deckId: target, dispatcherPaneId, force });
    return { asked: answer.asked === true, askedAt: typeof answer.askedAt === "string" ? answer.askedAt : null };
  }

  async sendFleetControl(request: FleetControlRequest, deckId?: string): Promise<{ messageId: string }> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to send the control to");
    try {
      const messageId = await invoke<string>("fleet_view_control", { deckId: target, dispatcherPaneId: request.dispatcherPaneId, revision: request.revision, viewId: request.viewId, sourceComponentId: request.sourceComponentId, text: request.text, values: request.values, requestId: request.requestId });
      return { messageId };
    } catch (error) {
      /* Unanswered is not refused: say so with its own type, without the code in the words shown. */
      if (isFleetControlUnanswered(error)) throw fleetUnanswered(error);
      throw error;
    }
  }

  async sendFleetViewMessage(request: FleetViewMessageRequest, deckId?: string): Promise<{ messageId: string }> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to send the message to");
    try {
      /* Audit round 2's N1: the daemon process whose listing drew the field, as inbox Retry and Cancel carry theirs; the backend sends bound to it. */
      const messageId = await invoke<string>("send_fleet_view_message", { deckId: target, dispatcherPaneId: request.dispatcherPaneId, expectedAgentId: request.expectedAgentId, ...(request.incarnation !== undefined ? { incarnation: request.incarnation } : {}), text: request.text, requestId: request.requestId });
      return { messageId };
    } catch (error) {
      /* As a control's: an answer not read is not a refusal. */
      if (isFleetControlUnanswered(error)) throw fleetUnanswered(error);
      throw error;
    }
  }

  async cancelTypedPress(deliveryId: string, deckId?: string): Promise<void> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to cancel the press on");
    await invoke<null>("cancel_typed_press", { deckId: target, deliveryId });
  }

  async typedPressStatus(requestId: string, deckId?: string, incarnation?: string): Promise<TypedPressStatus> {
    const invoke = await this.getInvoke();
    const target = deckId ?? this.selectedFleetDeck();
    if (target === undefined) throw new Error("no daemon is selected to ask about the press");
    const answer = await invoke<unknown>("typed_press_status", { deckId: target, requestId, ...(incarnation !== undefined ? { incarnation } : {}) });
    return typedPressStatusOf(answer);
  }

  async subscribeAgentCards(listener: (snapshot: AgentCardsSnapshot) => void): Promise<Unsubscribe> {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<unknown>("desktop://agent-cards", (event) => {
      const snapshot = normalizeAgentCards(event.payload);
      if (snapshot) listener(snapshot);
    });
  }

  async invokeCardActionBatch(deckId: string, actionId: string, options: CardBatchOptions): Promise<CardBatchResult> {
    const invoke = await this.getInvoke();
    return invoke<CardBatchResult>("agent_card_invoke_batch", {
      deckId,
      instanceId: options.instanceId ?? "",
      actionId,
      mode: options.mode,
      requestId: options.requestId,
      entries: options.entries,
    });
  }

  async readCardCatalog(deckId: string, instanceId: string | undefined): Promise<EditableCardCatalog> {
    return this.cardCatalogEdit(deckId, null, instanceId);
  }

  async editCardCatalog(deckId: string, edit: CardCatalogEdit, instanceId: string | undefined): Promise<EditableCardCatalog> {
    return this.cardCatalogEdit(deckId, edit, instanceId);
  }

  /**
   * `agent_card_catalog_edit`, its failure an Error carrying the backend's
   * reason. An edit whose answer was lost after it was sent — the backend's
   * reason then says {@link CARD_CATALOG_EDIT_MAY_HAVE_SAVED} — is marked
   * `outcome: "unknown"`, so the editor says it may have been saved instead of
   * that it was not (issue #2399 review 8); every other failure is a refusal,
   * with nothing written. `instanceId` binds the request to that daemon
   * process (PR #2491 review, Qodo 4). A request naming none (`undefined`, or
   * the empty id a snapshot without one normalizes to) is refused here, with
   * nothing invoked, in the backend's own words (PR #2491 audit, A1): missing
   * identity never selects an unbound request.
   */
  private async cardCatalogEdit(deckId: string, edit: CardCatalogEdit | null, instanceId: string | undefined): Promise<EditableCardCatalog> {
    if (!instanceId) throw new Error(edit === null ? CARD_CATALOG_DAEMON_UNNAMED : `${CARD_CATALOG_DAEMON_UNNAMED}; nothing was saved`);
    const invoke = await this.getInvoke();
    try {
      return await invoke<EditableCardCatalog>("agent_card_catalog_edit", { deckId, instanceId, edit });
    } catch (error) {
      const failure = error instanceof Error ? error : new Error(String(error));
      if (edit !== null && failure.message.includes(CARD_CATALOG_EDIT_MAY_HAVE_SAVED)) Object.assign(failure, { outcome: "unknown" });
      throw failure;
    }
  }

  async invokeCardAction(target: AgentCardTarget, actionId: string, options: CardActionOptions): Promise<CardActionResult> {
    const invoke = await this.getInvoke();
    return invoke<CardActionResult>("agent_card_invoke", {
      deckId: target.deckId,
      paneId: target.paneId,
      agentId: target.agentId,
      actionId,
      actionToken: options.actionToken,
      confirm: options.confirm === true,
      text: options.text ?? null,
      requestId: options.requestId ?? newCardRequestId(),
      instanceId: target.instanceId,
    });
  }

  async upgradeDaemon(deckId: string, onEvent: (event: UpgradeEvent) => void): Promise<UpgradeOutcome> {
    // One upgrade per deck at a time from this app, reserved before anything
    // is awaited: a second call while one runs registers no listener at all,
    // so it cannot hear, show or answer the first run's question (PRD #1487,
    // Qodo 4208054166). The crate refuses a second run too.
    if (this.upgradingDecks.has(deckId)) throw new Error(UPGRADE_ALREADY_RUNNING);
    this.upgradingDecks.add(deckId);
    try {
      const invoke = await this.getInvoke();
      const { listen } = await import("@tauri-apps/api/event");
      // Every event of this run carries the id chosen here, before the crate
      // can emit anything, so the listeners hear this run and no other —
      // another deck's, or one a reloaded page left running.
      const attemptId = newUpgradeAttemptId();
      // Settled rather than `Promise.all`, so a listener that did register is
      // removed when the other one fails, instead of outliving the run (PRD
      // #1487, Qodo #14).
      const registered = await Promise.allSettled([
        listen<UpgradeProgressEvent>("desktop://upgrade-progress", (event) => {
          if (event.payload.attemptId === attemptId) onEvent({ type: "progress", ...event.payload });
        }),
        listen<UpgradeDecisionEvent>("desktop://upgrade-decision", (event) => {
          if (event.payload.attemptId === attemptId) onEvent({ type: "decision", ...event.payload });
        }),
      ]);
      const stops = registered.flatMap((result) => (result.status === "fulfilled" ? [result.value] : []));
      const refused = registered.find((result): result is PromiseRejectedResult => result.status === "rejected");
      if (refused) {
        stops.forEach((stop) => stop());
        throw refused.reason;
      }
      try {
        const outcome = await invoke<UpgradeOutcome>("desktop_upgrade_daemon", { deckId, attemptId });
        // When the old daemon may be gone the crate ended this deck's terminal
        // sessions with it; the bridge forgets them too, so the next declaration
        // re-attaches against whatever answers now.
        if (upgradeEndedDeckSessions(outcome)) this.forgetDeckSessions(deckId);
        return outcome;
      } finally {
        stops.forEach((stop) => stop());
      }
    } finally {
      this.upgradingDecks.delete(deckId);
    }
  }

  async decideUpgrade(upgradeId: string, questionId: number, choice: UpgradeChoice): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("desktop_upgrade_decide", { upgradeId, questionId, choice });
  }

  async checkUpgradeAll(): Promise<UpgradeAllPlan> {
    const invoke = await this.getInvoke();
    return invoke<UpgradeAllPlan>("desktop_upgrade_all_check");
  }

  async runUpgradeAll(batchId: string, onEvent: (event: UpgradeAllEvent) => void): Promise<UpgradeAllReport> {
    const invoke = await this.getInvoke();
    const { listen } = await import("@tauri-apps/api/event");
    // As for a single Upgrade: every event of this run carries the id chosen
    // here, so the listeners hear this run and no other (PRD #1487, Qodo
    // 4208054166).
    const attemptId = newUpgradeAttemptId();
    const registered = await Promise.allSettled([
      listen<{ attemptId: string } & UpgradeAllEvent>("desktop://upgrade-all", (event) => {
        if (event.payload.attemptId !== attemptId) return;
        // A restarted deck's sessions are forgotten as soon as its part is
        // over, as after a single Upgrade, not when the whole batch ends:
        // the crate has already detached them and re-sent its snapshot.
        const payload = event.payload;
        if (payload.type === "finished" && payload.report.endsSessions && payload.report.deckId !== undefined) this.forgetDeckSessions(payload.report.deckId);
        onEvent(payload);
      }),
      listen<UpgradeDecisionEvent>("desktop://upgrade-decision", (event) => {
        if (event.payload.attemptId === attemptId) onEvent({ type: "decision", ...event.payload });
      }),
    ]);
    const stops = registered.flatMap((result) => (result.status === "fulfilled" ? [result.value] : []));
    const refused = registered.find((result): result is PromiseRejectedResult => result.status === "rejected");
    if (refused) {
      stops.forEach((stop) => stop());
      throw refused.reason;
    }
    try {
      return await invoke<UpgradeAllReport>("desktop_upgrade_all_run", { batchId, attemptId });
    } finally {
      stops.forEach((stop) => stop());
    }
  }

  async stopUpgradeAll(batchId: string): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("desktop_upgrade_all_stop", { batchId });
  }

  /**
   * Forget every terminal session on `deckId` after its daemon was replaced or
   * stopped — the crate already detached them. Other decks' sessions are
   * untouched, and `shown` is kept on purpose: re-declaring it re-attaches
   * against whatever daemon answers next.
   *
   * An attach still in flight on that deck is cancelled too (issue #1073,
   * Qodo on PR #2259): dropping its pending entry and channel is what makes
   * the post-await guard in the attach detach its late result instead of
   * installing a session for a daemon that is gone. A replay queued behind
   * such an attach (`attachRequested`, which a warm-set eviction can leave
   * while the invocation is still outstanding) was declared against the same
   * daemon and is dropped with it; a later declaration attaches afresh.
   */
  private forgetDeckSessions(deckId: string): void {
    for (const [key, requested] of Array.from(this.attachRequested.entries())) {
      if (requested.deckId === deckId) this.attachRequested.delete(key);
    }
    for (const [key, pending] of Array.from(this.pendingAttachments.entries())) {
      if (pending.deckId !== deckId) continue;
      pending.cancelled = true;
      this.pendingAttachments.delete(key);
      this.attached.delete(key);
      if (this.terminalChannels.get(key) === pending.channel) this.terminalChannels.delete(key);
    }
    for (const [key, session] of Array.from(this.sessions.entries())) {
      if (session.target.deckId !== deckId) continue;
      this.sessions.delete(key);
      this.sessionKeys.delete(session.result.sessionId);
      this.stopShownUpdates(session.result.sessionId);
      this.attached.delete(key);
      this.terminalChannels.delete(key);
      this.warm.delete(key);
    }
    for (const [key, target] of Array.from(this.warm.entries())) {
      if (target.deckId === deckId) this.warm.delete(key);
    }
  }

  async desktopFeatures(): Promise<DesktopFeatures> {
    const invoke = await this.getInvoke();
    return normalizeDesktopFeatures(await invoke<DesktopFeatures>("desktop_features"));
  }

  async newAgentOptions(deckId: string): Promise<NewAgentOptions> {
    const invoke = await this.getInvoke();
    return invoke<NewAgentOptions>("desktop_new_agent_options", { deckId });
  }

  async previewWorktreeClose(deckId: string, paneIds: string[], incarnation?: string): Promise<WorktreeCloseReport> {
    const invoke = await this.getInvoke();
    return invoke<WorktreeCloseReport>("desktop_worktree_close_preview", { deckId, paneIds, incarnation });
  }

  /** PRD #1223 M6. The deck and the path go through untouched, as for {@link listDirectories}. */
  async newAgentOrchestrations(deckId: string, path: string): Promise<NewAgentOrchestrations> {
    const invoke = await this.getInvoke();
    return invoke<NewAgentOrchestrations>("desktop_new_agent_orchestrations", { deckId, path });
  }

  /** PRD #1885. `deckId` is sent only when the target names one; without it the crate takes the selected deck, as the Runs launch does. */
  async projectTrustState(target: ProjectTrustTarget): Promise<ProjectTrust> {
    const invoke = await this.getInvoke();
    return invoke<ProjectTrust>("desktop_project_trust_state", { deckId: target.deckId ?? null, path: target.path, orchestration: target.orchestration });
  }

  async approveProjectTrust(target: ProjectTrustTarget, digest: string): Promise<ProjectTrust> {
    const invoke = await this.getInvoke();
    return invoke<ProjectTrust>("desktop_approve_project_trust", { deckId: target.deckId ?? null, path: target.path, orchestration: target.orchestration, digest });
  }

  /** Issue #2330. */
  async denyTrustRequest(deckId: string, id: number, digest: string): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("desktop_deny_trust_request", { deckId, id, digest });
  }

  /** PRD #1886 part B. */
  async answerAgentPermission(deckId: string, requestId: string, allow: boolean): Promise<AgentPermissionAnswer> {
    const invoke = await this.getInvoke();
    return invoke<AgentPermissionAnswer>("desktop_answer_agent_permission", { deckId, requestId, allow });
  }

  /** PRD #1886 part B — whether the question's dialog is open, for voice. */
  async declareAgentPermissionDialog(open: boolean): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke<null>("desktop_declare_agent_permission_dialog", { open });
  }

  async starPromptLaunch(): Promise<boolean> {
    const invoke = await this.getInvoke();
    /* Only a literal `true` shows the reminder: an answer of any other shape
       (an older crate, a mocked IPC that answers every command alike) must
       not put a dialog over the app. */
    return (await invoke<unknown>("desktop_star_prompt_launch")) === true;
  }

  async starPromptChoose(choice: StarChoice): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const message = await invoke<unknown>("desktop_star_prompt_choose", { choice });
    return typeof message === "string" ? message : undefined;
  }

  async antigravityNoticeStart(command: string | undefined): Promise<NoticeStart> {
    const invoke = await this.getInvoke();
    return noticeStartFrom(await invoke<unknown>("desktop_antigravity_notice_start", { command: command ?? null }));
  }

  async antigravityNoticeChoose(choice: NoticeChoice): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const message = await invoke<unknown>("desktop_antigravity_notice_choose", { choice });
    return typeof message === "string" ? message : undefined;
  }

  async openInstallDocs(): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const message = await invoke<unknown>("desktop_open_install_docs");
    return typeof message === "string" ? message : undefined;
  }

  async openWebPage(url: string): Promise<string | undefined> {
    const invoke = await this.getInvoke();
    const message = await invoke<unknown>("desktop_open_web_page", { url });
    return typeof message === "string" ? message : undefined;
  }

  async dispose(): Promise<void> {
    this.lifecycle += 1;
    const invoke = this.invoke;
    const sessions = Array.from(this.sessions.values());
    this.resizeFrames.forEach((frame) => window.cancelAnimationFrame(frame));
    this.attached.clear();
    this.sessions.clear();
    for (const update of Array.from(this.shownUpdates.values())) update.cutBackoff?.();
    this.sessionKeys.clear();
    this.terminalChannels.clear();
    this.pendingAttachments.clear();
    this.pendingTerminal.clear();
    this.pendingResizes.clear();
    this.resizeFrames.clear();
    this.resizeInFlight.clear();
    // PRD #882: the applied geometries belonged to sessions this dispose just
    // dropped. Keeping them would hand the next attach a stale viewport to
    // declare, which under a smallest-wins policy would shrink the agent to a
    // pane nobody is looking at any more.
    this.appliedGeometry.clear();
    this.geometryListeners.clear();
    this.shown.clear();
    this.warm.clear();
    this.clearAttachSuppression();
    this.terminalListener = undefined;
    if (!invoke) return;
    await Promise.allSettled(sessions.map((session) => invoke("desktop_terminal_detach", { sessionId: session.result.sessionId })));
  }
}

export function selectRuntimeMode(): RuntimeMode {
  const params = new URLSearchParams(window.location.search);
  const configured = import.meta.env.VITE_DECK_TRANSPORT;
  if (params.get("fixture") === "1" || configured === "fixture") return "fixture";
  if (params.get("live") === "1" || configured === "live") return "live";
  return window.__TAURI_INTERNALS__ ? "live" : "fixture";
}

export function createDeckBridge(mode = selectRuntimeMode()): DeckBridge {
  return mode === "live" ? new TauriDeckBridge() : new FixtureDeckBridge();
}
