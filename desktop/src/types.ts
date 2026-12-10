import type { FleetPressStore } from "./lib/fleetPresses";

export type RuntimeMode = "fixture" | "live";

/**
 * The control deck's legacy stand-in for a value the daemon did not report.
 *
 * It is a WORD A SCREEN PRINTS, never a value the model carries for `cwd`. It
 * was both until the M8 audit: `agentFromDto` substituted it for an unreported
 * `cwd` and `toOverviewAgent` reversed it, which made the two sides agree with
 * each other but not with the daemon — `src/agent_pty.rs` accepts any
 * non-empty, bounded, control-free `cwd`, so `"Unavailable"` is a perfectly
 * legal directory name, and an agent launched in one had its real, reported
 * directory silently erased into a blank cell with no hover text. A sentinel
 * spelled in the same alphabet as the data can always be spelled BY the data;
 * `cwd` is optional now, and absence is the thing that cannot be spelled.
 *
 * What remains here is the two FIXTURE-ONLY fields live mode has no source for
 * at all — `model` and `worktree` — plus `AgentTile`'s own footer, which turns
 * an absent `cwd` back into this word at the moment it prints it. No surface
 * matches on it any more.
 */
export const UNREPORTED = "Unavailable";

type ConnectionStatus = "loading" | "connected" | "disconnected" | "error";
type RunHealth = "healthy" | "attention" | "failed" | "idle";
/**
 * The status an agent is shown in. `needs_input` and `idle` are the TUI's
 * Needs Input and Idle (issue #1676): an agent waiting on the user and one that
 * finished its turn are two states, never one. `waiting` is the TUI's Waiting
 * (issue #1757): the agent's turn ended while a command or subagent (issue
 * #2690) it started in that turn still runs — its work is not done, but
 * nothing needs the user.
 */
export type AgentStatus = "queued" | "running" | "needs_input" | "waiting" | "idle" | "passed" | "failed" | "stopped" | "blocked";

/**
 * The daemon's own status words (`DesktopAgentDto["status"]`), which `AgentStatus`
 * merges. A status is SHOWN in these words (`statusWord` in `lib/statusWords.ts`,
 * issue #2411), never in the merged column's.
 */
export type DaemonAgentStatus = "running" | "thinking" | "working" | "compacting" | "waiting_for_input" | "waiting" | "idle" | "error" | "blocked" | "unknown";

/**
 * Issue #714: why an agent is `blocked` — the agent reported that its provider
 * refused it for an exhausted usage limit or credit pool. `detail` is the
 * agent's own error message: agent-controlled text, scrubbed by the crate and
 * rendered through `displayText` like every other such string. `resetsAtMs` is
 * when the provider said the limit resets, when it said.
 */
export type AgentBlocked = {
  kind: "usage_limit" | "credits_depleted" | "unknown";
  detectedAtMs: number;
  detail?: string;
  resetsAtMs?: number;
};
/**
 * PRD #1666: an agent's inbox as the daemon summarises it. `queued` and
 * `fetched` are both still pending — the card counts them together — and
 * `lastAckedAt` is when the agent last acknowledged a message, which is what
 * "delivered" means.
 */
export type AgentInbox = {
  queued: number;
  fetched: number;
  undeliverable: number;
  lastAckedAt?: string;
  /** How a new message would reach the agent: `native`, `turn_end`, `doorbell` or `none`. */
  wake: string;
  component?: string;
  /** PR #1735 fifth review (R5): nothing has woken the agent for its waiting messages. */
  wakeStalled?: boolean;
  /**
   * PRD #1666 part 3, round 5-wake: why the deck holds the doorbell for the
   * waiting messages; `unknown` for a reason a newer deck names.
   */
  wakeHold?: WakeHold;
  /**
   * PRD #1666 part 3 (Q35): why the deck can't check the agent's input box,
   * beside `wakeHold: "cannot_check"` and replaced with it.
   */
  holdDetail?: HoldDetail;
  /** PRD #1666 §6.5: the deck messages waiting on the user's Retry or Cancel. */
  attention?: InboxAttentionItem[];
  /** PRD #1666 §11: why the agent's integration takes no deck messages yet. */
  integration?: "cli_too_old" | "adapter_too_old" | "not_armed" | "refresh_failed" | "refresh_failed_pi" | "hooks_too_old";
  /** PRD #1666 part 2 §2.7: the command that fixes `integration`, when the deck names one. */
  integrationCommand?: string;
  /** PRD #1666 §3: the deck's error recording receipts for this agent. */
  receiptsDegraded?: string;
  /** PRD #1666 §7: delivered messages whose evidence pauses hand-outs. */
  evidencePaused?: number;
  /** PRD #1666 part 3 (R-2): the refusal code the deck gave the agent's own request for its waiting messages. */
  admissionRefused?: string;
  /**
   * PRD #2050: the daemon's sentence about a way the agent runs that the deck
   * cannot fully support, and what to do about it — the same words the TUI's
   * card prints.
   */
  agentNotice?: string;
};
/** PRD #1666 part 3, round 5-wake: the daemon's `WakeHold` wire values. */
export type WakeHold =
  | "possible_draft"
  | "awaiting_prompt"
  | "paste_open"
  | "cannot_type"
  | "not_taken"
  | "uncertain_input"
  | "dialog_during_ring"
  | "needs_fetch"
  | "cannot_check"
  | "no_activity"
  | "unknown";
/**
 * PRD #1666 part 3 (Q35): the daemon's `HoldDetail` — what stopped the check
 * of an agent's input box. `pathComponent` and `filesystem` are display text
 * from the daemon, shown escaped and never run; `unknown` for a cause a newer
 * deck names.
 */
export type HoldDetail = {
  cause: HoldCause;
  pathComponent?: string;
  filesystem?: string;
};
/** PRD #1666 part 3 (Q35): the daemon's `HoldCause` wire values. */
export type HoldCause = "filesystem" | "writable_directory" | "foreign_owner" | "acl" | "export_file" | "io" | "unknown";
/** PRD #1666 part 3 (Q35, core §7): the daemon's `InputHeldCause` wire values. */
export type InputHeldCause =
  | "checking"
  | "check_not_opened"
  | "check_not_returned"
  | "after_your_ctrl_g"
  | "queue_full"
  | "check_blocked"
  | "unknown";
/**
 * PRD #1666 part 3 (Q35): what became of an answer the daemon held, named by
 * the client token its request carried; `unknown` for an outcome a newer deck
 * names, which confirms nothing.
 */
export type AnswerSettlement = {
  questionId: string;
  revision: number;
  clientToken: number;
  outcome: "written" | "partial" | "superseded" | "retired" | "write_failed" | "unknown";
};
/**
 * PRD #1666 §6.4: one deck message an agent card lists for the user to decide
 * on. `revision` is what Retry and Cancel compare on, so a second client
 * acting on the same message is told it was too late.
 */
export type InboxAttentionItem = {
  messageId: string;
  revision: number;
  kind: "uncertain" | "out_of_attempts" | "held_long" | "not_started";
  fromLabel: string;
  subject: string;
  taskId?: string;
};
/** PRD #1666 §6.4: the two user actions on a listed deck message. */
export type InboxActionVerb = "retry" | "cancel";
/** PRD #1666 §2: the daemon's answer to Retry or Cancel. */
export type InboxActionResult = { outcome: string };
/**
 * PRD #2119 — the answer to Generate config: `sent` once the agent's daemon
 * posted the configuration request to its inbox, `unsupported` from a daemon
 * too old to compose one (nothing was sent), or `failed`. `message` is the
 * sentence to show, the same one the TUI shows for that outcome.
 */
export type GenerateConfigResult =
  | { outcome: "sent"; messageId: string; message: string }
  | { outcome: "unsupported" | "failed"; message: string };
/**
 * Issue #1678: the background work an agent left running after its turn ended,
 * as the DAEMON counts it — commands still running in their own session and
 * subagents started and not yet stopped. Present only with at least one count
 * above zero; `sinceMs` is when the oldest counted item started on the daemon's
 * clock, absent when the daemon has no start for any of them. The background
 * aggregate carries counts and an instant, not subagent ids or command lines.
 */
export type AgentBackground = {
  commands: number;
  subagents: number;
  sinceMs?: number;
};
type StageStatus = "queued" | "active" | "passed" | "failed" | "waiting" | "blocked";
/** PR #2491 decision 2026-11-26 — `card` is the agent pane's Card tab, offered where the agent's daemon shows cards. */
export type PanelTab = "terminal" | "card" | "diff" | "checks" | "handoffs" | "artifacts";
/** The part of the Card tab a pane opened at: a card's references `+N` opens it at the references, its actions `+N` at the actions. */
export type CardTabSection = "references" | "actions";

/**
 * Which of `AgentTile`'s two presentations to render (PRD #1105 M1).
 *
 * The grid tile and the agent-pane overlay are the SAME component at two
 * sizes, and this is the one prop the differences are derived from — the whole
 * point of the milestone that introduced it is that there is no
 * `AgentTileOverlay`. A string union rather than an `isOverlay` boolean for
 * three reasons a boolean cannot give: a third presentation (#745's deferred
 * group view) arrives as a member rather than as a second boolean, whose four
 * combinations include one that means nothing; `grep -rn '"overlay"'` finds
 * every derivation; and where a derivation is written as a total map or a
 * checked `switch`, an added member fails to compile instead of silently
 * taking a `false` branch.
 *
 * The values name WHERE the pane appears, not how big it is, because not every
 * difference is dimensional — the Reader launcher's fate is an affordance
 * question, not a size one.
 */
export type AgentPanePresentation = "tile" | "overlay";

export type Verdict = "PASS" | "FIX" | "HUMAN" | "ERROR" | "INFO";

export interface ConnectionView {
  status: ConnectionStatus;
  /**
   * This deck's KEY — the crate's `EndpointIdentity::wire_id()`, an opaque
   * `deck-<16 hex>` token (PRD #742 M5). Every per-deck map, React key and
   * `agentKey` composite is built on it.
   *
   * Optional because the loading and error seeds in `useDeckRuntime` have no
   * deck to name yet — they are placeholders for a fleet that has not arrived.
   * Every deck that came off the wire or out of the fixture carries one, so a
   * consumer keying on it should treat `undefined` as "not a deck", never as a
   * value to fall back to `socketPath` from: falling back is precisely the
   * collision this field exists to remove.
   */
  deckId?: string;
  /**
   * What this deck is CALLED — the crate's `Endpoint::describe()`: a socket path
   * for a local deck, `user@host[:port]` for a remote one.
   *
   * **A label.** It is what the overview prints and what a hover discloses, and
   * it is deliberately NOT unique: two daemons on one host describe identically.
   * `deckId` above is what anything keying on a deck uses.
   */
  socketPath?: string;
  /**
   * A remote deck's NAME in the shared deck list (issue #1426) — what `deckName`
   * shows in place of {@link socketPath}, which stays the deck's address.
   *
   * Carried by the bridge from the crate's `observed`/`unconfigured` lists, by
   * `deckId`, because a deck's own snapshot does not state it. Absent for the
   * local deck and for a remote deck with no usable name.
   */
  name?: string;
  /**
   * This deck is CONFIGURED but has no address yet (PRD #742 M12) — a stored
   * row whose socket path `Test connection` has not filled in.
   *
   * Set only by `unconfiguredDeckSnapshot`, which builds the entry the crate's
   * `DesktopSnapshotDto.unconfigured` describes. It is not a connection state:
   * nothing was contacted and nothing failed, which is exactly why the
   * `disconnected` note — "no deck is listening", "start one, then reconnect" —
   * is the wrong sentence for it and the overview renders its own.
   */
  unconfigured?: boolean;
  /**
   * This deck is in the fleet and HAS NOT REPORTED YET (PRD #742 M14) — a
   * fourth honest state beside connected, disconnected and unconfigured.
   *
   * Set in live mode by `pendingDeckSnapshot` alone, from an entry the crate
   * states on `DesktopSnapshotDto.observed` that no snapshot has arrived for —
   * and by the `fleet` fixture, which holds the state still so it can be
   * looked at. A deck
   * joins the fleet when the settings document is applied and emits its own
   * snapshot only once its watcher has a tunnel, a handshake and an agent
   * list — up to `FORWARD_READY_TIMEOUT` (30s) for a remote deck — so without
   * this the fleet's own TOTAL climbed while the reader watched: `1/1`, then
   * `2/2` a few seconds later, both reading as "everything is fine" and only
   * one of them true.
   *
   * `status` is `"loading"` and never `"disconnected"`, which is the whole
   * distinction: disconnected asserts that something was asked and nothing
   * answered, and here nothing has been asked yet. The flag is what separates
   * it from `useDeckRuntime`'s pre-connect loading seed, which is the app
   * having no deck rather than a deck having no snapshot.
   */
  pending?: boolean;
  message?: string;
  /**
   * PRD #1666 part 2 (G-fix7c) — on a connected deck, the daemon process whose
   * listing this snapshot carries; the same value its agents' `incarnation`
   * holds, stated for the deck so that one listing nobody still names it.
   * Another process than the last one seen means the deck restarted
   * (`lib/restartDrop.ts`). Absent from a deck that names none, and from a
   * snapshot that is not connected.
   */
  incarnation?: string;
  /**
   * The technical half of an incompatible daemon's `message`: the declared
   * compatibility breaks by name, the protocol number on each side and the two
   * builds. A user cannot act on any of it, so it is shown only behind a
   * Technical details disclosure, never in the sentence.
   */
  detail?: string;
  /**
   * Which kind of deck this connection is to (PRD #741 M7): `"local"` for a
   * daemon on this machine, `"remote"` for one reached over an ssh tunnel.
   *
   * Defaulted to `"local"` where a fixture or an older reply says nothing, so a
   * screen that gates a destructive control on it fails safe in the direction
   * that keeps today's behaviour rather than in the direction that enables a
   * button against a machine the user does not own.
   */
  deckKind?: "local" | "remote";
  /**
   * Why Replace daemon is unavailable, when it is — present exactly when
   * `deckKind` is `"remote"`.
   *
   * `Endpoint::require_local("Replace daemon")`'s own sentence, not one written
   * on this side. Replace starts the daemon bundled with this app on *this*
   * machine; a remote deck's remedy is Upgrade. Stop daemon has its own reason,
   * `stopDaemonReason`, since issue #1073 stops a remote deck over the wire.
   */
  localOnlyReason?: string;
  /**
   * Why Stop daemon cannot act on this deck while it answers, when it cannot
   * (issue #1073): a remote deck whose daemon is too old to be stopped from the
   * app. Absent for the local deck, which can always be stopped, and for a deck
   * that is not answering, where no Stop is offered.
   */
  stopDaemonReason?: string;
  /**
   * Why the app is talking to the local deck when the stored selection named
   * another one (PRD #741 M7). "That deck is gone" and "that deck has no socket
   * path yet" are different things to tell a user, and neither is "connected to
   * local".
   */
  selectionFallback?: string;
  /**
   * Why the project-aware surfaces — choosing a project, preparing and launching
   * an orchestration — are unavailable against this deck (PRD #741 M8).
   *
   * The daemon's own sentence, derived from what it ADVERTISED in its `Hello`
   * reply rather than from a version number or a build stamp. Absent means
   * available, so a screen reads absence as "nothing to say" and not as "unknown
   * — better disable it": the desktop crate omits the field only when every verb
   * the launch needs was advertised.
   */
  projectActionsReason?: string;
  /**
   * Why the New agent flow cannot start anything on this deck (PRD #1223) —
   * the crate's sentence for a deck that does not advertise
   * `list-directories`. Browsing is the only way the flow chooses a directory,
   * so the deck step shows such a deck disabled with this reason. Absent means
   * available.
   */
  newAgentReason?: string;
  /**
   * Issue #1240 — the deck honours the directory browser's listing options:
   * Show hidden, symlinked directories and a filter the deck applies before its
   * entry cap. Absent or false browses the deck exactly as PRD #1223 did.
   */
  listingOptions?: boolean;
  /**
   * PRD #2557 — the deck's daemon advertises `fleet-view`: the dashboard may
   * offer Fleet (behind the experimental flag), and list, request and act on
   * its dispatchers' views. Absent or false for an older daemon.
   */
  fleetView?: boolean;
  /** True when a daemon answered Hello but failed protocol/build compatibility. */
  daemonDetected?: boolean;
  /** Honest count reported by Hello; undefined when the daemon could not report it. */
  runningAgentCount?: number;
  /**
   * True when the ONLY thing that failed the handshake is the git-describe build
   * stamp: the wire protocol agreed on both sides, so proceeding is a judgement
   * the user may legitimately make and **Connect anyway** is offered (issue
   * #801). A protocol mismatch never sets it — that check runs first in the
   * desktop crate and is not overridable from anywhere, so a screen must never
   * offer a button for it.
   */
  buildStampMismatchOnly?: boolean;
  /**
   * The two git-describe stamps, carried so the fact that the builds differ
   * stays DISCOVERABLE without being an alert.
   *
   * Since issue #801 the crate connects silently when both stamps name the same
   * release, because by this project's bump policy no compatibility break sits
   * between them — so there is no banner and no message to read. These two are
   * what a hover can still show. Absent in fixture mode, and the daemon's is
   * absent whenever it reported none.
   */
  clientBuildVersion?: string;
  daemonBuildVersion?: string;
  /**
   * PRD #1487 D8 — whether to offer **Upgrade** for this deck, worked out by
   * the desktop crate from the daemon's version (`daemon_upgrade::upgrade_offer`)
   * so nothing here compares versions. Read it through `upgradeOffered`.
   * Absent in fixture scenarios that do not play an older daemon.
   */
  upgradeOffer?: import("./lib/upgrade").UpgradeOffer;
  /**
   * Issue #1490 — why this deck is not connected, and the ONE control to offer
   * for it, decided in Rust (`dot_agent_deck::daemon_start`): render
   * **Start daemon** when `action` is `"start-daemon"` and **Reconnect** when it
   * is `"reconnect"`, never both. Present on a live `"disconnected"` deck;
   * absent otherwise, and in fixture scenarios that do not play one.
   */
  disconnectedReason?: DisconnectedReason;
  /**
   * Issue #1637 — agents whose hooks on this deck run an older
   * `dot-agent-deck` (or, issue #1157, a deck that could not install hooks),
   * each with the daemon's own remedy so this app and the TUI say the same
   * thing. Absent when there is nothing to show.
   */
  hookBinaryNotices?: HookBinaryNotice[];
  /**
   * Issue #2330 — the deck's pending in-deck approval requests: orchestrations
   * it refused to start (an agent's dispatch, a restart, a schedule firing)
   * because they are not approved as their config now reads, oldest first.
   * Every string is escaped by the bridge. Absent when nothing is pending, and
   * from a deck too old to raise them.
   */
  trustRequests?: TrustRequest[];
  /**
   * PRD #1886 part B — the deck's one-time question about agents stopping it:
   * the questions waiting for the user, and the stored answer. Absent from a
   * deck too old to ask, and from one that is not connected.
   */
  agentPermissions?: AgentPermissions;
}

/** PRD #1886 part B — one waiting "Let agents stop the deck?" question. */
export interface AgentPermissionRequest {
  /** Verbatim: what an answer names, never shown. */
  requestId: string;
  /** The permission asked for; `stop-deck` is the one there is. */
  key: string;
  /** Verbatim: the asking pane's id, never shown. */
  paneId: string;
  /** The asking pane's name, already one safe line; shown through `paneLabel` again. */
  paneName: string;
  /** The asking pane's folder, as `paneName`, through `folderLabel`. */
  folder: string;
  askedAt: string;
}

/** PRD #1886 part B — a deck's questions and stored answer. */
export interface AgentPermissions {
  /** Moves on every agent's attempt and every answer: a dismissed question opens again when an agent asks again. */
  revision: number;
  requests: AgentPermissionRequest[];
  /** The stored answer; absent while the question is unanswered. */
  stopDeckAllowed?: boolean;
}

/** PRD #1886 part B — the deck's reply to an answer. */
export interface AgentPermissionAnswer {
  /** What the deck now holds: `true` when agents may stop it. */
  allowed: boolean;
  /** Another client answered first, and `allowed` is that answer. */
  alreadyAnswered: boolean;
}

/**
 * Issue #2330 — one pending in-deck approval request. The review for it is
 * the New agent form's, for `orchestration` of the config in `configDir`;
 * `id` and `digest` are its number on its deck and the text it is about,
 * which declining it names.
 */
export interface TrustRequest {
  id: number;
  /** Escaped, for display. */
  project: string;
  /** Verbatim: an identifier the review is opened with, never shown. */
  configDir: string;
  /** Verbatim: an identifier the review is opened with, never shown — the review's own view names it on screen. */
  orchestration: string;
  /** The digest of the text the deck refused. */
  digest: string;
  /** What tried to start it: `dispatch`, a schedule's name, `pane restart`, … Escaped, for display. */
  askedBy: string;
}

/**
 * Issue #1637 — one hook-binary notice, as the daemon reports it.
 *
 * - `"older"`: the hooks run an older release (`version`).
 * - `"unreported"`: the hooks run a copy so old it does not report a version.
 * - `"unprobeable"`: the hooks' copy did not answer when asked its version.
 * - `"ephemeral_location"`: this deck runs from a disk image or a translocated
 *   location and found no installed copy to pin instead, so it installed no
 *   hooks; `binary` is its own path.
 * - `"unknown"`: a reason a newer daemon added.
 */
export interface HookBinaryNotice {
  binary: string;
  agents: string[];
  version?: string;
  daemonVersion: string;
  reason: "older" | "unreported" | "unprobeable" | "ephemeral_location" | "unknown";
  /** What to do, in the daemon's words. Never carries a path or a command. */
  remedy: string;
  /**
   * The command that applies the fix, when there is one, shown after
   * `remedy` and copied by the Copy button. The daemon composes it from
   * trusted data only, and the bridge drops one that a display would alter.
   */
  command?: string;
}

/**
 * Issue #1490 — why a deck the app is not connected to is not connected.
 *
 * - `"not-running"`: no daemon runs at the deck's socket → `action` is
 *   `"start-daemon"`.
 * - `"running-not-connected"`: a daemon runs there and the app is not
 *   connected to it → `"reconnect"`.
 * - `"unknown"`: the app cannot tell (the host is unreachable, ssh refused the
 *   login, the deck is not installed there, or the first check has not
 *   answered yet) → `"reconnect"`, and `message` says why.
 *
 * `message` is the sentence to show, `detail` the technical half for a
 * disclosure, and `host` the machine the daemon runs on as the confirm dialog
 * names it: `"this machine"` for a local deck, `user@host[:port]` for a remote
 * one.
 */
export interface DisconnectedReason {
  kind: "not-running" | "running-not-connected" | "unknown";
  action: "start-daemon" | "reconnect";
  message: string;
  /** What kind of problem, when `kind` is `"unknown"`. */
  failure?: StartDaemonFailure;
  detail?: string;
  host: string;
}

/** Issue #1490 — what stopped a start, or a check of whether a daemon runs. */
export type StartDaemonFailure =
  | "host-unreachable"
  | "auth-failed"
  | "host-key-not-trusted"
  | "not-installed"
  | "too-old"
  | "did-not-answer"
  | "start-failed"
  | "check-failed"
  | "not-checked-yet";

/**
 * One project the DAEMON knows about (PRD #819 M6).
 *
 * It replaced `DeckProject`, which was a locally-invented record — a minted id,
 * a free-typed `cwd`, an orchestration name, notes — persisted under
 * `dot-agent-deck.desktop.projects.v1` and used as the source of truth for the
 * launch working directory. Nothing validated it against the daemon's world, so
 * against a remote daemon it named a directory on the wrong machine.
 *
 * There is no id, because the daemon-canonical `path` IS the identity, and no
 * editable fields, because nothing here is stored: a project is a property of
 * the launch being assembled and dies with it.
 */
export interface DaemonProject {
  /**
   * Daemon-canonical absolute path, byte for byte. Sent back verbatim; never
   * re-spelled, and never rendered — render `displayPath` instead.
   *
   * PRD #819 audit fix (P2, finding 1): the desktop crate used to escape and
   * truncate this value and keep the result as the only copy, so a valid
   * canonical path carrying a control character, or longer than 2048
   * characters, was submitted as a *different* path. Identity and display are
   * now two fields.
   */
  path: string;
  /** `path`, escaped and bounded for rendering. Never sent anywhere. */
  displayPath: string;
  /** The daemon's basename for this project, escaped for rendering. */
  displayName: string;
}

export interface DaemonProjectListing {
  projects: DaemonProject[];
  /**
   * The project most recently active on this daemon — a fact derived from live
   * state, not a remembered preference. Absent when the daemon has nothing
   * live, which is the empty state rather than an error.
   */
  primary?: string;
}

interface DaemonOrchestrationRole {
  /** Identity: matched by name at the launch, and it becomes the pane's label. */
  name: string;
  /** `name`, escaped for rendering. */
  displayName: string;
  start: boolean;
}

export interface DaemonOrchestration {
  /** Identity: this exact string goes back as the launch's orchestration name. */
  name: string;
  /** `name`, escaped for rendering. */
  displayName: string;
  default: boolean;
  roles: DaemonOrchestrationRole[];
}

/**
 * One resolved project: the canonical path, and the orchestrations that project
 * offers. The order is `daemon → project → orchestration` and it is not
 * rearrangeable — the orchestration list comes out of the project's own config, so
 * there is nothing to offer before a project is chosen.
 */
export interface DaemonResolvedProject {
  /** Identity: the canonical spelling the launch must use, byte for byte. */
  path: string;
  /** `path`, escaped and bounded for rendering. Never sent anywhere. */
  displayPath: string;
  /** The canonical path's basename, escaped for rendering. */
  displayName: string;
  orchestrations: DaemonOrchestration[];
  /**
   * The revision these orchestrations were read from, echoed back on the launch
   * so a config edited in between is refused rather than silently launched
   * against.
   */
  configRevision?: string;
}

/**
 * PRD #1223 M4 — one subdirectory of a deck's filesystem, as that deck listed
 * it for the New agent dialog.
 */
export interface DeckDirectoryEntry {
  /**
   * Identity: the canonical path the DAEMON joined, byte for byte — the string
   * entering this directory sends back. Never built here from a parent and a
   * name: the deck's filesystem need not be this machine's.
   */
  path: string;
  /** The entry's name, escaped for rendering. Display-only. */
  displayName: string;
  /** It holds a `.dot-agent-deck.toml` the deck's project reader would open. */
  isProject: boolean;
  /**
   * Issue #1240 — a symlink the deck listed by its target, so {@link path} is
   * where it leads (and need not lie under the listing). Absent means a real
   * directory.
   */
  isSymlink?: boolean;
}

/**
 * Issue #1240 — what the directory browser asks a deck to widen or narrow
 * about one listing. Sent only to a deck whose connection has
 * `listingOptions`; omitted, the listing is PRD #1223's.
 */
export interface DeckListingOptions {
  /** List `.`-named directories too. */
  includeHidden?: boolean;
  /** List symlinks to directories too, by their targets. */
  includeSymlinks?: boolean;
  /** Keep only directories whose name contains this, case-insensitively — applied by the deck before its entry cap. */
  filter?: string;
}

/**
 * One directory on a named deck (PRD #1223 M4), or the deck's answer that it
 * has no listing verb — a deck older than the PRD, which the dialog does not
 * offer at its deck step (`ConnectionView.newAgentReason`). `unsupported` is an
 * outcome, not an error.
 */
export type DeckDirectoryListing =
  | {
    kind: "listing";
    /** Identity: the deck's canonical spelling — what the flow carries from here on. */
    path: string;
    /** `path`, escaped for rendering. Never sent anywhere. */
    displayPath: string;
    /** The parent as the DECK computed it, which is what "up" sends. Absent at the root. */
    parent?: string;
    entries: DeckDirectoryEntry[];
    /** The deck's entry cap or time budget cut the listing short. */
    truncated: boolean;
  }
  | { kind: "unsupported" };

/** One agent registry entry, for the New agent form's agent list (PRD #1223 M4). */
export interface NewAgentOption {
  /** The registry's stable key (`claude`, `opencode`, …). */
  id: string;
  /** The registry's label, escaped for rendering. */
  displayName: string;
  /** What choosing this agent writes into Command. */
  defaultCommand?: string;
}

/**
 * The authoring agents a deck can start (PRD #1223 M7) — the TUI's
 * `schedule` and `dispatcher` Mode options, spelled as the wire spells them. A closed set: the crate refuses any other value rather
 * than starting a plain agent with no seed.
 */
export type AuthoringKind = "schedule" | "dispatcher" | "add-deck";

/**
 * What the New agent form needs to know about one deck (PRD #1223 M4).
 *
 * `deck` is the deck's own answer. `unsupported` is a deck older than the PRD:
 * nothing in it comes from the deck, and `desktopAgents` is the registry
 * compiled into THIS app, which the form labels as such. `lastCommand` is that
 * deck's last New agent command, either way: the deck's own, shared with the
 * TUI, when the deck keeps one (issue #1540), else the one this app last
 * started there.
 */
export type NewAgentOptions =
  | {
    kind: "deck";
    /** The deck host's configured `default_command` — Command's first prefill. */
    defaultCommand?: string;
    /**
     * The deck host's configured `default_dir` (PRD #1223), canonical and
     * vetted by the deck; the directory browser opens here instead of home.
     * Absent when unset or unusable.
     */
    defaultDir?: string;
    agents: NewAgentOption[];
    authoringKinds: string[];
    lastCommand?: string;
    /**
     * Issue #2663: the `agents` ids installed on the deck's host, which the
     * Dashboard's Add a deck picks its agent from. Empty or absent when the
     * deck detected none or predates the field.
     */
    installedAgents?: string[];
    /**
     * PRD #2662 M2: the deck can run a new agent in Substrate — its daemon
     * advertises it and its Substrate settings are complete. The form shows
     * its Run in row only then.
     */
    substrate?: boolean;
  }
  | { kind: "unsupported"; desktopAgents: NewAgentOption[]; lastCommand?: string };

/**
 * Which of the app's experimental surfaces to show (issue #1198) — the Tauri
 * `desktop_features` reply, one field per `features::show_desktop_*` wrapper in
 * the root crate.
 *
 * It is the DESKTOP process's flag and belongs to the app, not to a deck. All
 * `false` is the shipped default. The agent overview, the agent overlay and
 * Settings have no field because they are never gated.
 */
export interface DesktopFeatures {
  showDeck: boolean;
  showProjects: boolean;
  showOrchestrations: boolean;
  showAgentProfiles: boolean;
  /**
   * Issue #1400 — the agent screen's Diff, Checks, Delegations and Artifacts
   * tabs, which a live daemon supplies nothing for today. Off leaves Terminal as the only tab.
   */
  showAgentDetails: boolean;
  /** PRD #2557 — the overview's Fleet mode, the dispatcher's composed view of its work. */
  showFleetView: boolean;
}

/*
 * PRD #2557 — the Fleet view: per dispatcher, the view it composed (A2UI v1.0
 * messages, exactly as it sent them), the deck's own facts for the
 * references it names, and the controls the user pressed. The desktop draws
 * the messages with its own components and decides nothing about them.
 */

/** One control the user pressed, and where its text is now. */
export interface FleetDelivery {
  requestId: string;
  sourceComponentId: string;
  /** Exactly the text sent. */
  text: string;
  sentAt: string;
  /** `unknown` when the daemon named a state this build does not know. */
  state: "queued" | "delivered" | "uncertain" | "not_delivered" | "unknown";
  detail?: string;
  messageId?: string;
  revision?: number;
  /**
   * Issue #2620 — how the press reached the dispatcher (`typed` into its
   * input box, `native` as the user's own message through its integration,
   * or `inbox`) and, on the first two, where it is now (`typedState`), why it
   * waits and why it failed, as the daemon spells them. Absent for a press
   * made with an inbox verb (an older daemon).
   */
  route?: string;
  /** Issue #2620 — on the `inbox` route, why the press went there (`integration_outdated`, `integration_not_connected`, `no_input_signal`, `screen_not_recognised`, `cannot_check_input`). Issue #2736: `cannot_check_input` also rides beside the `typed` route while the deck is posting a typed press to the inbox. */
  inboxReason?: string;
  typedState?: string;
  waitReason?: string;
  failReason?: string;
  /** Issue #2620 — exactly what is typed: the shown text and the line asking for an updated view. */
  typedText?: string;
}

/** A dispatcher's latest view: its revision, when the deck took it, and its messages. */
interface FleetViewSnapshot {
  revision: number;
  /** The view's identity, never reused: a control names it, so a press acts only on the view it was made in. */
  viewId: string;
  composedAt: string;
  messages: unknown[];
}

/** One dispatcher on a deck, with its latest view. */
export interface FleetDispatcher {
  dispatcherPaneId: string;
  agentId: string;
  name: string;
  status: string;
  view: FleetViewSnapshot | null;
  /**
   * Why the desktop did not draw this dispatcher's view: its messages fail
   * the deck's own validator, so `view` is `null`. Short and bounded.
   */
  refused?: string | null;
  /** The deck's facts for each DeckRef and AgentRef in the view, by component id. */
  checkedRefs: Record<string, unknown>;
  /** When the deck last asked it for a view it has not answered. */
  askedAt: string | null;
  notAnswering: boolean;
  deliveries: FleetDelivery[];
  /**
   * Issue #2616 (audit round 2, N1) — the daemon process whose listing this
   * row came from: {@link FleetViews.incarnation}, stamped on each row by the
   * bridge. The row's message field is keyed by it and its message is sent
   * bound to it, so a restarted daemon's dispatcher under the same pane and
   * agent id starts with an empty field and is sent nothing.
   */
  incarnation?: string;
  /**
   * Issue #2620 (PR #2639 review) — whether this row's daemon advertises
   * `typed-presses` ({@link FleetViews.typedPresses}), stamped on each row by
   * the bridge: a press is then typed into the dispatcher's input box, so a
   * button whose text would start with `/`, `!` or `#` cannot be pressed.
   * Absent (an older daemon): the press is posted to its inbox, as before.
   */
  typedPresses?: boolean;
}

/** One deck's fleet views: its dispatchers, and the panes of the agents that belong to none. */
export interface FleetViews {
  deckId?: string;
  /** Issue #2616 (audit round 2, N1) — the daemon process that answered this listing. Absent from a daemon that names none. */
  incarnation?: string;
  /** Issue #2620 (PR #2639 review) — the daemon advertises `typed-presses`: its Fleet presses are typed (or handed to the agent's integration), not posted to its inbox. Absent from an older daemon. */
  typedPresses?: boolean;
  dispatchers: FleetDispatcher[];
  unownedAgents: string[];
  /** Set by the desktop, never by the deck: why the listing shown is not current — the last listing of this deck failed, so this is the one before it. Cleared by the next listing the deck answers. */
  stale?: string;
}

/** A pressed control, as it goes to the deck. */
export interface FleetControlRequest {
  dispatcherPaneId: string;
  revision: number;
  /** The `viewId` of the view the control was pressed in. */
  viewId: string;
  sourceComponentId: string;
  text: string;
  /** What the user chose or typed at each of the button's placeholder paths: a text, or a multiple picker's options. */
  values: Record<string, string | string[]>;
  requestId: string;
}

/** Issue #2616 — what the user typed in a dispatcher's "Message the dispatcher" field, as it goes to the deck. */
export interface FleetViewMessageRequest {
  dispatcherPaneId: string;
  /** The agent id of the dispatcher the field was drawn for: the deck refuses the message when another agent is the dispatcher in that pane now. */
  expectedAgentId: string;
  /**
   * Issue #2616 (audit round 2, N1) — the daemon process whose listing drew
   * the field: the deck sends the message only to that process, never to a
   * successor that reuses the pane and agent id. Held from the listing, never
   * learned again at send time.
   */
  incarnation?: string;
  /** Exactly what the user typed. */
  text: string;
  requestId: string;
}

/** The deck's answer to a request for a fresh view. */
export interface FleetViewRequestAnswer {
  asked: boolean;
  askedAt: string | null;
}

/** Every experimental surface hidden — the shipped default, and what fixture mode answers unless `?experimental=1`. */
export const DEFAULT_DESKTOP_FEATURES: DesktopFeatures = {
  showDeck: false,
  showProjects: false,
  showOrchestrations: false,
  showAgentProfiles: false,
  showAgentDetails: false,
  showFleetView: false,
};

/*
 * PRD #2374 — agent cards, exactly as the daemon computed them
 * (`list-agent-cards`). The desktop computes NOTHING about status, needs-you,
 * action availability or order: it renders these as received. Keys are the
 * daemon's snake_case. Everything under `report`, `fields`, `questions` and
 * an action with `source: "agent"` is another agent's text: render it as
 * text, never as markup, and label it as the agent's.
 */

/** Where a card is grouped: by the dispatcher that started it, its orchestration, or neither. */
interface AgentCardGroup {
  id: string;
  kind: "dispatcher" | "orchestration" | "standalone" | string;
  label: string | null;
}

interface AgentCardRelations {
  dispatcher?: { key: string; name: string } | null;
  orchestration?: { id: string; label: string; role: string; is_orchestrator: boolean } | null;
}

/** What the agent itself last published — the agent's word, not checked by the deck. */
interface AgentCardReport {
  source: "agent";
  status: "working" | "waiting" | "done" | "failed" | string;
  summary: string | null;
  published_at: string;
  revision: number;
}

interface AgentCardField {
  name: string;
  label: string;
  description: string | null;
  type: "text" | "long_text" | "number" | "boolean" | "url" | "list" | "pull_request" | "issue" | string;
  icon: string | null;
  placement: "compact" | "card" | "detail" | string;
  custom: boolean;
  source: "agent" | string;
  value: unknown;
}

interface AgentCardQuestion {
  id: string;
  text: string;
  source: "agent" | string;
  options: { id: string; label: string; action_id: string }[];
  answered: { option_id: string; action_id: string; at: string } | null;
}

/**
 * Issue #2620 — how a card's press reached its agent and where it is now,
 * as the daemon spells them; every field absent for a press made with the
 * inbox verb. `typed_text` is exactly what is typed.
 */
export interface CardTypedLedger {
  route?: string;
  inbox_reason?: string;
  typed_state?: string;
  wait_reason?: string;
  fail_reason?: string;
  typed_text?: string;
}

/** The latest delivery of one prompt action to its agent: its inbox state, and (issue #2620) its typed state. */
interface AgentCardDelivery extends CardTypedLedger {
  message_id: string;
  state: "queued" | "delivered" | "uncertain" | "not_delivered";
  detail: string | null;
  at: string;
}

export interface AgentCardAction {
  id: string;
  label: string;
  kind: "prompt" | "close" | "close_keep_worktree" | "open" | string;
  /** The exact text a prompt action sends; `null` for `reply` and the deck's own actions. */
  prompt: string | null;
  /**
   * Who wrote the exact text of `prompt`, as the daemon decides it: `catalog`
   * (a catalog action) or `agent` (text that is, or quotes, the agent's: a
   * custom action's or a question option's own prompt, and the answer the
   * deck composes from the agent's question and option label); `null` when
   * there is no prompt. Voice sends only a `catalog` prompt directly; any
   * other value, or none, opens the review step.
   */
  prompt_source?: "catalog" | "agent" | string | null;
  text_input: boolean;
  confirm: boolean;
  confirm_detail: string | null;
  icon: string | null;
  placement: "compact" | "card" | "detail" | string;
  custom: boolean;
  source: "catalog" | "agent" | "deck" | string;
  enabled: boolean;
  disabled_reason: string | null;
  /** The latest delivery of THIS definition of the action (its `token`). */
  last_delivery: AgentCardDelivery | null;
  /**
   * The daemon's name for this definition of the action (its label, exact
   * prompt, confirmation and question). A press sends it, and the daemon
   * refuses one whose action changed since (`stale_action`), so a press can
   * only send the text that was shown.
   */
  token: string;
}

/** One action the user invoked on a card: what was sent, exactly, and what became of it. Kept after the report stops offering the action. */
interface AgentCardDeliveryRecord extends CardTypedLedger {
  action_id: string;
  label: string;
  /** The exact text sent: the action's prompt, or the user's reply. */
  text: string;
  token: string;
  outcome: "sent" | string;
  message_id: string;
  state: "queued" | "delivered" | "uncertain" | "not_delivered";
  detail: string | null;
  at: string;
}

/** One agent's card. `key` is `<pane_id>/<agent_id>`; across decks key by `(deckId, instance_id, key)`. */
export interface AgentCardEntry {
  key: string;
  instance_id: string;
  pane_id: string;
  agent_id: string;
  agent_type: string | null;
  name: string;
  status: string;
  needs_you: boolean;
  needs_you_reasons: string[];
  group: AgentCardGroup;
  relations: AgentCardRelations;
  report: AgentCardReport | null;
  fields: AgentCardField[];
  questions: AgentCardQuestion[];
  actions: AgentCardAction[];
  primary_action_id: string;
  facts: { source: "deck"; pull_request: unknown | null };
  /**
   * Issue #2418 — the key of the card that started this one (a dispatcher, or
   * an orchestration's orchestrator), as the daemon linked them; absent for a
   * root. Read only from a daemon that advertises the tree
   * (`AgentCardsSnapshot.tree`).
   */
  parent?: string | null;
  /**
   * Issue #2418 — what the card is, as the daemon worked it out from its own
   * records: `dispatcher`, `orchestrator`, `role` or `agent`. Sent with the
   * tree only; absent from an older daemon.
   */
  kind?: string | null;
  /** Issue #2418 — what is under this card, as the daemon summed it up; absent when nothing is. */
  rollup?: AgentCardRollup | null;
  /** Issue #2418 — the pull requests and issues the agent reported, each beside the deck's own check of it. */
  checked_refs?: AgentCardCheckedRef[];
  /** The actions invoked on this card, newest first (bounded by the daemon). */
  recent_deliveries?: AgentCardDeliveryRecord[];
  revision: number;
  updated_at: string;
}

/**
 * Issue #2418 — every card under one card, at any depth (not the card itself),
 * as the daemon counted them. Status keys are the card's status words.
 */
export interface AgentCardRollup {
  total: number;
  /** The most severe status among them. */
  worst: string;
  /** How many hold each status; a status none holds is absent. */
  counts: Record<string, number>;
  /** How many of them the daemon marks as needing the user. */
  needs_you: number;
}

/**
 * Issue #2418 (D13) — one label of a checked issue: repository text, so
 * untrusted. `color` is GitHub's six hex digits without `#` when the daemon
 * kept one; the app checks it again before drawing with it.
 */
interface AgentCardIssueLabel {
  name: string;
  color?: string;
}

/** Issue #2418 — what the deck's own lookup of a reported reference found, on the daemon's host. */
type AgentCardCheckResult =
  | { status: "pending" }
  | {
    status: "checked";
    /** `open`, `draft`, `merged` or `closed`. */
    state: string;
    ci?: AgentPullRequestChecks;
    review?: string;
    title?: string;
    checked_at: string;
    /** A later lookup failed: this is the last answer that succeeded, not a fresh one. */
    stale: boolean;
    /** An issue's labels, as the daemon bounded them (issue #2418, D13); absent when it has none and for a pull request. */
    labels?: AgentCardIssueLabel[];
  }
  | {
    status: "unavailable";
    /** `no_github_access`, `not_found`, `rate_limited`, `unrecognised` or `error`. */
    reason: string;
    detail?: string;
  }
  /** A result a newer daemon names that this build does not know. */
  | { status: string; [field: string]: unknown };

/** Issue #2418 — a pull request or issue the agent reported in a field, and the deck's check of it. */
export interface AgentCardCheckedRef {
  /** The report field it came from. */
  field: string;
  /** `pull_request` or `issue`. */
  kind: string;
  /** The value as the agent reported it. */
  claim: string;
  repo?: string;
  number?: number;
  /** Its page on github.com, once its repository is known. */
  url?: string;
  result: AgentCardCheckResult;
}

/** One deck's cards (`desktop://agent-cards`, `agent_cards_list`), in the daemon's display order. */
export interface AgentCardsSnapshot {
  deckId: string;
  instanceId: string;
  revision: number;
  entries: AgentCardEntry[];
  catalogErrors: string[];
  /**
   * Issue #2418 — the daemon advertised the card tree: each entry's `parent`,
   * `rollup` and `checked_refs` are its own. `false` (or absent) for an older
   * daemon, whose cards are drawn as roots with no roll-up.
   */
  tree?: boolean;
  /**
   * Issue #2399 — the daemon advertised batch card actions, so the Cards view
   * may offer one action to many of these cards (`invokeCardActionBatch`).
   * `false` (or absent) for an older daemon, which is never sent a batch.
   */
  batch?: boolean;
  /**
   * Issue #2399 (PR #2491 scope extension) — the daemon advertised the card
   * actions editor's request, so the app may read and edit its card actions
   * (`readCardCatalog`, `editCardCatalog`). `false` (or absent) for an older
   * daemon, whose actions the editor shows read-only and sends nothing.
   */
  catalogEdit?: boolean;
}

/**
 * PRD #2374 decision 2026-11-24 — one card action as the editor lists it, in
 * the daemon's words: the action in effect (`source` `default` for the deck's
 * own definition, `user` for the user config's), whether a deck default has
 * its name, whether the user's entry overrides that default, and whether the
 * user hid it (a hidden default is listed with the deck's own values).
 */
export interface EditableCardAction {
  name: string;
  label: string;
  description: string;
  prompt: string;
  icon: string | null;
  placement: string;
  confirm: boolean;
  always: boolean;
  source: "default" | "user" | string;
  default: boolean;
  overridden: boolean;
  hidden: boolean;
}

/** A daemon's card actions as the editor lists them, the catalog's problems, and the user config file it reads. */
export interface EditableCardCatalog {
  actions: EditableCardAction[];
  errors: string[];
  user_config: string | null;
}

/** One action as the editor's form sends it: the keys a `[[catalog.actions]]` entry may carry, and nothing else. */
export interface CardActionInput {
  name: string;
  label?: string;
  description: string;
  prompt: string;
  icon?: string;
  placement?: string;
  confirm: boolean;
  always: boolean;
}

/** One change the card actions editor asks a daemon to make to its user catalog. */
export type CardCatalogEdit =
  | { kind: "add"; action: CardActionInput }
  /*
   * Issue #2399 re-review N5: `base` is the action as the editor read it
   * (`null`: it read none); the daemon refuses an edit whose base is not the
   * file's action of that name any more. Left out, the daemon does not check.
   */
  | { kind: "update"; action: CardActionInput; base?: EditableCardAction | null }
  | { kind: "remove" | "hide" | "restore"; name: string; base?: EditableCardAction | null };

/**
 * Issue #2399 — one card a batch names, in the daemon's own words: its pane
 * and the agent generation shown. An `execute` entry also carries the
 * `action_token` and `instance_id` its preview answered.
 */
interface CardBatchEntry {
  pane_id: string;
  agent_id: string;
  action_token?: string;
  instance_id?: string;
}

/**
 * Issue #2399 — how one batch is asked for: `preview` sends nothing and
 * answers what each card would get; `execute` sends to the entries the user
 * confirmed from that preview. `instanceId` is the daemon process that listed
 * the cards (the call is bound to it); `requestId` names the batch.
 */
export interface CardBatchOptions {
  mode: "preview" | "execute";
  entries: CardBatchEntry[];
  requestId: string;
  instanceId?: string;
}

/**
 * Issue #2399 — what happened, or would happen, to one card of a batch, as the
 * daemon answered: `included` (with the exact `prompt` it gets) or `skipped`
 * for a preview; `delivered`, `closed` or `failed` for an execution. A skip or
 * a failure carries a stable `code` and a sentence to show. `unknown` is an
 * execution nobody confirmed, which may or may not have reached the agent. The
 * bridge gives it code `no_answer` when its wait ran out (possibly before the
 * request was written) and `connection_lost` when the connection broke after
 * the request was written; the hook's fallback for a rejected call carries no
 * code. A daemon answers it for an entry of a batch it started and cannot
 * account for: `interrupted` (its run was cut short) or `answer_not_kept` (a
 * repeat of a batch whose outcome for this agent it did not keep).
 */
export interface CardBatchOutcome extends CardBatchEntry {
  outcome: "included" | "skipped" | "delivered" | "closed" | "failed" | "unknown" | string;
  name?: string;
  label?: string;
  kind?: string;
  prompt?: string;
  prompt_source?: string;
  message_id?: string;
  /**
   * A `delivered` entry's delivery state when the daemon answered, as its own
   * card records the same press (`recent_deliveries`): `queued` — the text is
   * in the agent's inbox and the agent has not confirmed it yet. `delivered`
   * is the outcome the press reached, not the agent's receipt.
   */
  state?: string;
  kept_worktree?: string;
  code?: string;
  message?: string;
}

/** Issue #2399 — the daemon's answer to one batch: an outcome per card it named. */
export interface CardBatchResult {
  request_id: string;
  entries: CardBatchOutcome[];
}

/**
 * How one card action is pressed: the `token` of the definition the user was
 * shown (required — the daemon refuses another), `confirm` only after the
 * user confirmed an action that asks for it, `text` only for `reply`, and the
 * press's `requestId` (minted when absent).
 */
export interface CardActionOptions {
  actionToken: string;
  confirm?: boolean;
  text?: string;
  requestId?: string;
}

/** The card the user acted on. */
/**
 * PRD #1790 review R5/R6 — the agent a Send saved task press is for: the deck
 * it is on, its per-daemon id, and the daemon process (`incarnation`) that
 * listed it, carried from the row or card the person pressed.
 */
export interface SavedTaskTarget {
  deckId: string;
  agentId: string;
  incarnation: string | undefined;
}

export interface AgentCardTarget {
  deckId: string;
  instanceId: string;
  paneId: string;
  agentId: string;
}

/**
 * The daemon's answer to a card action. A refusal is `outcome: "refused"`
 * with a stable `code` (`confirm_required`, `action_disabled`, `stale_entry`,
 * `unsupported`, …) and a sentence to show.
 */
export interface CardActionResult {
  request_id: string;
  /** `unknown` (issue #2490): the desktop got no answer, or lost it after the request was sent, so the deck may still deliver it. */
  outcome: "sent" | "closed" | "refused" | "unknown" | string;
  message_id?: string;
  kept_worktree?: string;
  code?: string;
  message?: string;
  entry_revision?: number;
}

/**
 * The orchestrations the New agent form can offer for one directory on one deck
 * (PRD #1223 M6) — that deck's `ResolveProject` answer.
 *
 * `project` carries the deck's canonical path, which is what the launch sends.
 * `not_project` is an ordinary directory: the deck's generic `unresolved`
 * refusal, which is an answer here and not an error. `unsupported` is a deck
 * that cannot launch from this flow — it lacks the project verbs, or cannot
 * start a role with its configured command — and `reason` says which; the form
 * withholds the orchestration chips and shows it.
 */
export type NewAgentOrchestrations =
  | ({ kind: "project" } & DaemonResolvedProject)
  | { kind: "not_project" }
  | { kind: "unsupported"; reason: string };

export interface WorkflowStage {
  id: string;
  label: string;
  agentId?: string;
  status: StageStatus;
  /**
   * FIXTURE-ONLY: no retry counter exists anywhere in the daemon, and live
   * mode once derived this from a hardcoded `1`, so every node claimed an
   * attempt count no daemon tracks (PRD #745 M8).
   */
  attempt?: number;
  enabled: boolean;
}

interface CheckResult {
  id: string;
  name: string;
  status: "passed" | "failed" | "running" | "queued";
  duration?: string;
  command?: string;
}

interface Artifact {
  id: string;
  name: string;
  kind: "file" | "report" | "recording";
  path: string;
}

/**
 * Which top-level surface is mounted. A discriminated union from the start even
 * though it carried only two variants for its first two PRDs, so PRD #745
 * iteration 3's group and single-agent views arrive as added variants rather
 * than as a refactor of a boolean. No router library is warranted for this.
 */
export type DeckView =
  | { kind: "deck" }
  | { kind: "overview" }
  /**
   * PRD #1105 M2 — one agent's pane, OVER the screen it was opened from.
   *
   * The first two variants REPLACE the mounted screen, and `DeckShell` says so
   * in its own doc comment. This one deliberately does not: an overlay that
   * unmounted the screen beneath it would re-declare that screen's shown
   * terminal set, and a nine-tile deck coming back costs five re-attaches and
   * five scrollback replays. So `from` names the base screen to keep mounted
   * underneath, and closing is `setView({ kind: from })`.
   *
   * `from` is also the ONLY record of where back goes. There is no history
   * stack and none is wanted: a view reachable from two screens has to carry
   * which one it came from anyway, and carrying it in the value makes a direct
   * initial agent view — one with no prior navigation at all — close to the
   * right place by construction.
   *
   * `deckId` is here even though nothing in M2/M3/M5 reads it, because the
   * overview merges every observed deck's agents and an agent id is per-daemon
   * monotonic: `agentId` alone names an agent on the selected deck and a
   * DIFFERENT agent on any other. M6's cross-deck switch is what consumes it.
   *
   * `incarnation` is PRD #1666 part 2 (G-fix6): the daemon process that listed
   * the agent when the view was opened, because a restarted deck reuses agent
   * ids too. The view resolves its record only under that incarnation, so a
   * newer snapshot that lists an unrelated agent under the same id is the open
   * agent GONE, never the open agent. The key is absent only on a view nothing
   * has bound yet; `DeckShell` binds every view it is handed
   * (`bindViewIncarnation`), and a key holding `undefined` is a deck that named
   * no process, on which the backend sends no action.
   */
  | {
    kind: "agent"; deckId: string; agentId: string; from: "deck" | "overview"; incarnation?: string;
    /**
     * PR #2491 decision 2026-11-26 — the pane opens on its Card tab rather than
     * on Terminal: set only where the user asked for the card itself (a card's
     * `+N`, voice's "show the coder's card"). Every other way in opens on
     * Terminal.
     */
    cardTab?: boolean;
    /** …and the Card tab scrolled to this part of it, which takes the keyboard. */
    cardSection?: CardTabSection;
  };

/**
 * An agent's tab membership exactly as the daemon reports it, mirroring
 * `DesktopAgentDto.tab`. It is the grouping key for the agent overview, which
 * would otherwise have to reconstruct membership from the role string —
 * everything below already reaches the webview and used to be discarded in
 * `agentFromDto`.
 */
export type AgentTab =
  | { kind: "dashboard" }
  | { kind: "mode"; name: string }
  /**
   * `cwd` is the ORCHESTRATION TAB's own directory, shared by every role pane
   * in the tab and distinct from each pane's `AgentSession.cwd` — an
   * orchestrator and its workers may sit in different per-pane directories
   * while belonging to one orchestration. Optional because the daemon reports
   * it only when the tab declared one (PRD #745 M8).
   */
  | { kind: "orchestration"; name: string; roleIndex: number; roleName: string; isStartRole: boolean; cwd?: string; displayTitle?: string; orchestrationId?: string };

/**
 * A pane the deck knows about.
 *
 * PRD #745 splits this interface in two, and the split is load-bearing rather
 * than cosmetic. The fields marked HONEST are ones the daemon genuinely
 * reports, so a screen may present them as fact. The fields marked
 * FIXTURE-ONLY have no source in daemon state at all — live mode hardcodes
 * them in `agentFromDto` to `"Unavailable"` / `0` / `"—"` — and they
 * exist solely because the existing control deck already renders them for the
 * deterministic fixture. **No new surface may read a FIXTURE-ONLY field**: a
 * design settled against one goes half-empty the moment it meets a real
 * daemon. See `OverviewAgent` in `components/AgentOverview.tsx`, which is the
 * compiler-enforced honest projection.
 */
/**
 * PRD #1541 — the daemon's agent-type identity (`DesktopAgent.agent_type`):
 * snake_case wire values, not names anybody reads. `none` covers an
 * unrecognised command and any type a newer daemon names that this app does
 * not know.
 */
export type AgentTypeId = "claude_code" | "open_code" | "pi" | "codex" | "devin" | "antigravity" | "none";

/**
 * PRD #1541 — whether the agent is in the middle of a turn, from the daemon's
 * status: `working` while it reports thinking, working or compacting, `idle`
 * while it reports idle or waiting for input. Absent when the status says
 * neither (no hook state yet, an error, a block, an unknown status) — the deck
 * did not say, and voice's interrupt treats that as "not working".
 */
export type AgentTurn = "working" | "idle";

/**
 * PRD #1541 — the keys the DECK says interrupt this agent's turn and edit its
 * prompt (`DesktopPromptKeys`, served by the daemon from its own agent
 * registry and bounded by the desktop crate). Each `bytes` is written to the
 * agent's terminal unchanged.
 */
export interface PromptKeys {
  /** Write each step in order, waiting `pauseAfterMs` after each. */
  interrupt: { bytes: string; pauseAfterMs: number }[];
  /**
   * The key that clears the prompt. `per_wrapped_row`: one press per wrapped
   * screen row (Claude Code); `per_line`: one per logical line. Extra presses
   * are harmless, so round up. Never more than `maxPressesPerWrite` in one
   * write, when present, and `pauseBetweenWritesMs` between two writes of
   * one clear, when present (Claude Code reads two writes sent back to back
   * as one, and ignores a read that large).
   */
  clear: {
    bytes: string;
    presses: "per_wrapped_row" | "per_line";
    maxPressesPerWrite?: number;
    pauseBetweenWritesMs?: number;
  };
  /**
   * The key that deletes one character, and the longest single write (in
   * characters) the agent keeps as typed text — absent where no limit was
   * observed. Voice applies its own 800-character ceiling on top (PRD #1541).
   * Never more than `maxPressesPerWrite` deletes in one write, when present,
   * and `pauseBetweenWritesMs` between two writes of one deletion, when
   * present (Antigravity drops deletes from a larger burst, PRD #211).
   */
  deleteChar: { bytes: string; maxLiteralWriteChars?: number; maxPressesPerWrite?: number; pauseBetweenWritesMs?: number };
}

/**
 * PRD #1401 — what the badge shows and opens. `url` is present only when it is
 * a github.com pull request page (`pullRequestFromDto`), so a badge without it
 * opens nothing.
 */
export interface AgentPullRequest {
  number: number;
  url?: string;
  state: import("./lib/bridge").PullRequestState;
  review?: import("./lib/bridge").PullRequestReview;
  /** Issue #1781 — the PR's CI result and how many checks are in each bucket. */
  checks?: AgentPullRequestChecks;
}

export interface AgentPullRequestChecks {
  state: import("./lib/bridge").PullRequestChecksState;
  passing: number;
  failing: number;
  pending: number;
  skipped: number;
}

export interface AgentSession {
  /** HONEST. Per-daemon monotonic integer, so it is unique only within a daemon. */
  id: string;
  /**
   * PRD #1790 decision D4 — the deck started this dispatched unit over after
   * a restart, without its conversation, and holds its saved task until a
   * person sends it (Send saved task). Absent otherwise.
   */
  savedTaskHeld?: boolean;
  /** HONEST. */
  paneId?: string;
  /** HONEST. Orchestration role name, else the agent type. */
  role: string;
  /** HONEST. */
  displayName: string;
  /**
   * HONEST. The BINARY the daemon says this agent runs — `claude`, `opencode`,
   * `codex` — as reported by the daemon that forked the process (issue #856).
   *
   * Optional, and absence renders as nothing. It is absent whenever the daemon
   * named no binary, which is the only honest answer available: nothing here
   * may fall back to this app's own copy of the agent registry, because that
   * copy is the divergence #856 closed. Same disposition as `lastActivityMs`
   * and `spawnedAtMs`.
   */
  cli?: string;
  /**
   * HONEST. PRD #1541 — the agent type the daemon reports for this agent.
   * Optional so a surface built without it reads "the deck did not say".
   */
  agentType?: AgentTypeId;
  /** HONEST. PRD #1541 — mid-turn or idle, from the daemon's status; see {@link AgentTurn}. */
  turn?: AgentTurn;
  /**
   * HONEST. PRD #1541 — the prompt keys the daemon served for this agent.
   * Absent when the deck has none for it (Devin, an unrecognised agent), is
   * too old to send them, or sent a set the desktop refused — and never filled
   * from a table of this app's own (the issue #856 principle).
   */
  promptKeys?: PromptKeys;
  /** FIXTURE-ONLY — the daemon tracks no model per agent (PRD #745, #633). */
  model: string;
  /** HONEST. */
  status: AgentStatus;
  /**
   * HONEST. The daemon's own status word, before `status` merges Working
   * with Thinking — which the dashboard
   * filter keeps apart (issue #1496). Absent in fixture mode, whose agents
   * have only `status`.
   */
  daemonStatus?: DaemonAgentStatus;
  /**
   * HONEST — the daemon's `lastUserPrompt`, else a restatement of `activeTool`,
   * else a placeholder saying the daemon reported neither.
   *
   * A DISPLAY COPY, sanitised and clamped to `DISPLAY_LIMITS.prompt` by
   * `agentFromDto`'s `taskLine`, because `AgentTile` prints it straight into a
   * DOM text node on the deck, one of the app's two screens. Bounding it at
   * the projection rather than at that one tile is deliberate: nothing sorts,
   * groups or keys on this field, so making it a display copy costs nothing and
   * makes every consumer of it safe by construction rather than by memory.
   * The raw prompt is on {@link AgentSession.lastUserPrompt} for surfaces that
   * want their own budget.
   */
  task: string;
  /**
   * HONEST, and ABSENT when the daemon reported none. NOT a worktree.
   *
   * Optional rather than sentinel-bearing since the M8 audit: it used to carry
   * {@link UNREPORTED}, which the daemon itself can legitimately report as a
   * directory name, so an agent could make its real working directory look
   * unreported by choosing the sentinel's spelling. Absence has no spelling and
   * so cannot be forged. Every surface decides for itself what absence looks
   * like — the overview renders nothing at all, the deck's tile prints
   * {@link UNREPORTED} at its own render seam.
   */
  cwd?: string;
  /** FIXTURE-ONLY — `started_at` is invented on hydration, so a duration lies across a daemon restart. */
  duration: string;
  /** FIXTURE-ONLY — no token accounting in daemon state. */
  tokens: number;
  /** FIXTURE-ONLY — no cost accounting in daemon state. */
  cost: number;
  /** FIXTURE-ONLY — no context-window accounting in daemon state. */
  contextPercent: number;
  /** FIXTURE-ONLY — the daemon has no per-agent worktree or branch field. */
  worktree: string;
  /**
   * HONEST as of M8: live mode projects it from `SessionSnapshot.live_target`'s
   * `writable` half, which the desktop's own DTO used to drop.
   *
   * `"unknown"` is this field's sentinel for "the daemon declared no live
   * target". Unlike the `cwd` sentinel this one CANNOT collide with daemon
   * data — the desktop crate emits only the three mapped strings or omits the
   * key, so no daemon value spells `"unknown"` — and it is reversed to
   * `undefined` at the honest projection (`toOverviewAgent`) so no screen that
   * promises no placeholders can print it. Absence must NOT be read as
   * read-only: the TUI treats a missing `live_target` as the legacy live
   * default.
   */
  writeLease: "read" | "write" | "none" | "unknown";
  /**
   * HONEST. The most recent prompt the operator sent this agent
   * (`SessionSnapshot.last_user_prompt`), surfaced by M8 — the honest
   * replacement for live mode's hardcoded "Task metadata unavailable from
   * daemon". Optional rather than sentinel-bearing: a NEW field can represent
   * absence directly, so there is nothing here for a screen to leak.
   *
   * Free-form, agent-influenced text and the most attacker-shaped string the
   * overview renders, so every display copy goes through `displayText` with
   * `DISPLAY_LIMITS.prompt`.
   */
  lastUserPrompt?: string;
  /**
   * HONEST, and the only field on this interface the daemon did not already
   * send before PRD #745: M9 added `last_activity_ms` to `SessionSnapshot`.
   * Epoch milliseconds — when the daemon last saw this agent do anything.
   *
   * It is here where `duration` is FIXTURE-ONLY, and the difference is the
   * whole reason one shipped and the other did not. `started_at` is invented as
   * `now` on hydration, so a duration built from it resets and lies about
   * long-running work. `last_activity` is a high-water mark of real observed
   * event timestamps that the daemon never re-mints, and when the daemon cannot
   * vouch for it — it persists no session state, so a restart leaves it with
   * none — it is simply ABSENT and every surface renders nothing.
   *
   * Optional rather than sentinel-bearing, like `lastUserPrompt`. Rendering
   * goes through `displayActivity`, which owns the relative wording and refuses
   * to relativise an instant more than a minute in the future rather than
   * printing a negative "ago".
   */
  lastActivityMs?: number;
  /**
   * HONEST. When the daemon spawned this agent's process
   * (`AgentRecord.spawned_at_ms`, PRD #745 M11), as epoch milliseconds.
   *
   * This is the honest replacement for the FIXTURE-ONLY `duration` above, and
   * the reason one exists while the other never crossed the wire. The PRD
   * originally rejected a duration because `SessionState.started_at` is
   * invented as `now` on hydration; the deeper problem is that `started_at` is
   * EVENT-derived at all, so an agent that has never emitted a hook event has
   * no start instant — exactly the agent whose uptime a reader most wants. A
   * spawn is something the daemon DID, so it needs no signal and is never
   * inferred, and when the daemon cannot vouch for one it is simply ABSENT and
   * every surface renders nothing.
   *
   * A restarted worker gets a fresh record and so reads as its CURRENT
   * iteration; a role nobody restarted reads as its whole lifetime. Rendering
   * goes through `displayUptime`, which shares `displayActivity`'s clock-skew
   * rule and forks only the wording.
   */
  spawnedAtMs?: number;
  /**
   * HONEST. Issue #1496 — the authoring kind the daemon recorded for this
   * agent (`AgentRecord.authoring_kind`): a dispatcher or a schedule agent,
   * which is otherwise an ordinary dashboard pane.
   * Absent for every other agent and from a daemon predating the field.
   */
  authoringKind?: AuthoringKind;
  /** HONEST. Issue #714: present only while `status` is `"blocked"`. */
  blocked?: AgentBlocked;
  /**
   * HONEST. PRD #1666: the agent's inbox as the daemon summarises it
   * (`AgentRecord.inbox`). Absent from a daemon predating the inbox and in
   * fixture mode.
   */
  inbox?: AgentInbox;
  /**
   * HONEST. PRD #1666: the deck's notice explaining an `error` status — today a
   * message the deck could not deliver to this agent. A display copy, present
   * only while the daemon reports the agent in error.
   */
  deliveryNotice?: string;
  /**
   * HONEST. PRD #211: the agent's own words for its error or Needs Input — the
   * error a failed turn reported, or what it waits on. A display copy, present
   * only while the daemon reports one of those statuses.
   */
  statusReason?: string;
  /**
   * HONEST. PRD #1631: the question the agent is waiting on, from the daemon's
   * snapshot. Every text field is the agent's own words, scrubbed by the
   * crate; render it through `displayText` like any other free-form string.
   */
  pendingQuestion?: import("./lib/voiceQuestion").PendingQuestionDto;
  /**
   * HONEST. PRD #1666 part 3 (Q35): the deck holds what the user typed into
   * this agent's pane, and why (`SessionSnapshot.input_held`). Absent while it
   * holds nothing, and from a daemon predating the field.
   */
  inputHeld?: InputHeldCause;
  /**
   * HONEST. PRD #1666 part 3 (Q35-20e): typing the deck held for this pane's
   * previous agent generation was discarded when it retired
   * (`AgentRecord.input_discarded`). Absent while there is none to report.
   */
  inputDiscarded?: boolean;
  /**
   * HONEST. PRD #1666 part 3 (Q35): the outcomes of this agent's recently held
   * answers that carried a client token (`SessionSnapshot.answer_settlements`).
   * The voice panel reads only the one naming its own token.
   */
  answerSettlements?: AnswerSettlement[];
  /**
   * HONEST. PRD #1401 — the pull request the daemon found for the branch this
   * agent works on (`SessionSnapshot.pull_request`), shown as the tile's badge.
   * Absent when the daemon knows of none, has no `gh` login, or predates the
   * field; never filled in by this app.
   */
  pullRequest?: AgentPullRequest;
  /**
   * HONEST. PRD #2119 — whether this agent's project already holds a
   * `.dot-agent-deck.toml`, as its daemon reported it. `true` makes Generate
   * config read Update config; `false` and absent (no cwd, or a daemon that
   * predates the field) keep Generate. Never computed by this app.
   */
  projectConfigExists?: boolean;
  /**
   * HONEST. PRD #1790 PR C — why this running agent will not come back after
   * a restart, as its daemon decided from how it was launched: the reason
   * alone (today only "it was started outside the deck's launcher."). The
   * tile shows it after `RESTORE_WARNING_LEAD`, the same sentence as the TUI
   * card. Absent when the daemon did not say so. Never computed by this app.
   */
  restoreWarning?: string;
  /**
   * HONEST. PRD #2662 M2 — where this agent runs when it is not on its deck's
   * machine, as the badge the TUI shows on the card and the pane's top
   * border: `Substrate`, `Substrate · starting`, `Substrate · reconnecting`
   * or `Substrate · link lost`. Absent for a local agent. Never computed by
   * this app.
   */
  placement?: string;
  /**
   * HONEST. Issue #1678: background work still running after the agent's turn
   * ended, copied from the daemon's aggregate and validated at the bridge.
   * Rendering goes through `displayBackgroundWork`, which words it exactly as
   * the TUI card does.
   */
  background?: AgentBackground;
  /** HONEST. */
  rows: number;
  /** HONEST. */
  cols: number;
  /** HONEST. Name of the tool the daemon last reported as active. */
  activeTool?: string;
  /** HONEST. The active tool's detail, when the daemon reported one. */
  activeToolDetail?: string;
  /** HONEST. */
  toolCount: number;
  /**
   * FIXTURE-ONLY, all five. These are deck-internal collections the fixture
   * populates to make the control deck's panels demonstrable; live mode leaves
   * every one of them empty (`agentFromDto`), so a surface that renders one
   * shows nothing at all against a real daemon.
   */
  transcript: string;
  diff: string[];
  checks: CheckResult[];
  handoffIds: string[];
  artifacts: Artifact[];
  /**
   * HONEST. Which daemon owns this agent. Agent ids are per-daemon monotonic
   * integers starting at 1, so two daemons both mint `"1"` — anything keyed by
   * a bare `id` is wrong the moment #742 connects a second daemon. New surfaces
   * key by the composite `(daemonId, id)`; the pre-existing bare-id maps in the
   * bridge, the deck and the terminal registry are #742's to fix.
   */
  daemonId: string;
  /** HONEST. Tab membership as the daemon reported it. Drives grouping. */
  tab: AgentTab;
  /** HONEST. True when the daemon reports this pane as an orchestration role pane. */
  inOrchestration?: boolean;
  /** HONEST. True for the orchestration's start role — the coordinator an operator should message. */
  isStartRole?: boolean;
  /**
   * HONEST. The daemon process that listed this agent (PRD #1666 part 2). A
   * restarted deck numbers its agents from 1 again, so an action on this agent
   * carries this value, captured when the action was offered, and the desktop
   * sends the action only to that process — opening its terminal included.
   * Absent from a deck that names none, and then the desktop sends no action
   * on the agent at all.
   */
  incarnation?: string;
}

export interface EvidenceItem {
  id: string;
  verdict: Verdict;
  title: string;
  summary: string;
  from: string;
  to: string;
  at: string;
  command?: string;
  exitCode?: number;
  reason: string;
  acknowledged: boolean;
  /** Deck-side agent this item is attributed to, when the daemon reported one. */
  agentId?: string;
}

export type Provider = "OpenAI" | "Anthropic" | "OpenCode" | "Custom";
export type PermissionMode = "default" | "read-only" | "workspace-write" | "full-access";
export type ProfileCommandMode = "generated" | "custom";

export interface AgentProfile {
  id: string;
  roleId: string;
  role: string;
  provider: Provider;
  cli: string;
  model: string;
  effort: "low" | "medium" | "high" | "xhigh";
  commandMode: ProfileCommandMode;
  command: string;
  customCommand?: string;
  permissionMode: PermissionMode;
  enabled: boolean;
  savedToProject: boolean;
}

/**
 * PRD #1258 M4 — one watched role's filesystem on a deck's host, as its daemon
 * reports it. A figure the daemon could not read is absent, never zero.
 */
interface HostDiskUsage {
  role: string;
  freeBytes?: number;
  totalBytes?: number;
  /** PRD #1258 — the daemon's level for this filesystem's free space. */
  level?: HostLevel;
}

/**
 * PRD #1258 — how healthy one host reading is, as the deck's daemon judged it
 * against its own thresholds. The app colours from it and never recomputes it;
 * a reading without one (an older daemon, or an absent number) is shown
 * uncoloured, not as `ok`.
 */
export type HostLevel = "ok" | "warn" | "critical";

/** PRD #1258 M4 — a deck's host sample; every reading but the age may be absent. */
export interface HostMetrics {
  disks: HostDiskUsage[];
  loadPerCpu?: number;
  cpuCount?: number;
  memoryUsedBytes?: number;
  memoryAvailableBytes?: number;
  /** PRD #1258 — the daemon's level for {@link loadPerCpu}. */
  loadLevel?: HostLevel;
  /** PRD #1258 — the daemon's level for available memory as a share of the total. */
  memoryLevel?: HostLevel;
  sampledAtMs: number;
  sampleAgeMs: number;
}

/**
 * PRD #1258 M4 — what a deck says about its host: its sample, or that its
 * daemon does not report one (an older build), which the card states as "not
 * available from this deck" rather than as zeros.
 */
export type HostMetricsReport = { status: "available"; metrics: HostMetrics } | { status: "not-available" };

/**
 * Issue #1965 — an orchestration role whose agent exited, as its daemon reported
 * it. `reason` and `headline` are the daemon crate's words, the ones the TUI's
 * card shows; `lastOutput` is the last lines its pane showed, sanitised by the
 * crate and treated as display text here.
 */
export interface EndedRole {
  paneId: string;
  agentId: string;
  roleIndex: number;
  roleName: string;
  orchestrationId?: string;
  /** The orchestration's name and display title, to head its group when no live role of it is left. */
  orchestrationName: string;
  displayTitle?: string;
  reason: string;
  headline: string;
  lastOutput: string[];
  /**
   * PRD #2662 M3 — the badge of a role that ran in Substrate, in the daemon
   * crate's words: `Substrate · link lost` when the deck lost its link for
   * good, `Substrate` when it ended otherwise. Absent for a local role.
   */
  placement?: string;
}

export interface DeckSnapshot {
  runId: string;
  repo: string;
  /**
   * FIXTURE-ONLY. Nothing tracks a per-agent or per-run git branch daemon-side
   * — the only `git branch` calls in `src/` are deletions in the dispatch flows
   * — so live mode reports nothing here instead of the literal `"Unavailable"`
   * it used to put in the topbar (PRD #745 M8). Reconstructing it would mean a
   * subprocess per agent cwd on the daemon or a desktop-side git call that
   * breaks the local-daemons-only boundary; both are out of scope.
   */
  branch?: string;
  worktree: string;
  connection: ConnectionView;
  health: RunHealth;
  elapsed: string;
  spend: number;
  currentNode: number;
  totalNodes: number;
  paused: boolean;
  /**
   * The daemon's registered-schedule revision (issue #887) — carried solely so
   * `projectsRevision` can key on it, and rendered by nothing.
   *
   * Absent in fixture mode and from a daemon that reports none. See
   * `DesktopSnapshotDto.scheduleRevision` for what the number is and how it may
   * be compared.
   */
  scheduleRevision?: number;
  /**
   * The crate's applied selection is All Decks (#1083), so this snapshot is the
   * local deck's only because the plumbing needs one. The deck screen reads it
   * to show "Select a deck" instead. Absent in fixture mode.
   */
  allDecks?: boolean;
  /**
   * PRD #1258 M4 — this deck's host, from its own daemon. Absent until the
   * deck has answered, and for a deck that is not connected. Absent in fixture
   * mode.
   */
  hostMetrics?: HostMetricsReport;
  stages: WorkflowStage[];
  agents: AgentSession[];
  /**
   * Issue #1965 — the orchestration roles whose agent exited and whose pane
   * nobody closed yet, which `agents` no longer lists. Absent from a daemon
   * that does not report them, and in fixture mode.
   */
  endedRoles?: EndedRole[];
  evidence: EvidenceItem[];
  /** Live delegation edges (handoff-visibility PRD D2), newest first. */
  handoffs: HandoffEdge[];
}

/**
 * Every deck the app is observing right now, one snapshot each (PRD #742 M4).
 *
 * # Selected deck first, and never empty
 *
 * The desktop crate's observed set is `[resolve().endpoint]` for every
 * selection except `All`, and for `All` it LEADS with the local deck — which is
 * what `All` resolves to. So the first entry is always the deck the
 * single-deck surfaces talk to, and there is always at least one: a deck the
 * app cannot reach is still an entry, carrying a `disconnected` connection and
 * no agents. That is the distinction the whole fleet view rests on — "no
 * agents" and "we cannot see the agents" are different statements, and an
 * absent entry could not tell them apart.
 *
 * # Keyed by `connection.deckId`
 *
 * That token is the crate's `EndpointIdentity::wire_id()`, and it is the same
 * value `daemonId` is derived from — so an entry here and the agents inside it
 * agree on identity by construction rather than by care.
 *
 * **It was `connection.socketPath` until PRD #742 M5**, which is `describe()` —
 * a label that renders neither the remote socket path, the identity file nor
 * the jump host. Two decks differing only in one of those folded into ONE entry
 * here and their agents shared a `daemonId`; the composite `(daemonId,
 * agentId)` key could not separate them, because the key component was the
 * collision.
 *
 * # Membership is exact, and comes from the wire
 *
 * `DesktopSnapshotDto.fleet` lists the observed decks on every snapshot, so a
 * deck that LEAVES the observed set is dropped on the next arrival from any
 * deck. M4 could only approximate this by resetting at `connect()`, because
 * nothing on the stream said a deck had gone.
 */
export type DeckFleet = DeckSnapshot[];

/** One delegation's lifecycle, driven by the daemon's handoff events. */
export interface HandoffEdge {
  /** The delegated message's inbox id (`m-…`), PRD #1666. */
  id: string;
  toRole: string;
  orchestration?: string;
  taskPreview?: string;
  /**
   * delegated → delivered → done is the healthy path; failed (the message was
   * not delivered) is terminal and carries `reason`. `respawned` marks that the
   * worker was restarted for this delegation (expected for clear=true roles).
   */
  status: "delegated" | "delivered" | "failed" | "done";
  respawned: boolean;
  reason?: string;
  /** The worker report that marked this edge done, so a redelivered report marks nothing else. */
  reportId?: string;
  /** Wall-clock of the newest event applied to this edge (HH:MM:SS). */
  at: string;
}

export type DeckAction =
  | { type: "pause_run" }
  | { type: "resume_run" }
  | { type: "approve_run" }
  | { type: "advance_fixture" }
  /**
   * Start the daemon of deck `deckId` (issue #1490), on this machine or on a
   * remote deck's host over ssh, then connect to it. Absent means the selected
   * deck. Resolves once the deck is connected; rejects with the sentence to
   * show otherwise.
   */
  | { type: "start_daemon"; deckId?: string }
  /**
   * Stop the daemon of the deck `deckId` names (issue #1073) — on the overview,
   * the card it was pressed on, which need not be the selected deck. Required,
   * for `stop_agent`'s reason: the crate refuses a stop that names no deck.
   */
  | { type: "stop_daemon"; deckId: string; force?: boolean }
  /**
   * Connect anyway (issue #801). `deckId` names the deck whose refusal the
   * user pressed it on (issue #1472); the crate connects to THAT deck and
   * rejects with the reason when it still cannot. Absent means the selected
   * deck.
   */
  | { type: "allow_build_mismatch"; deckId?: string }
  /**
   * The Runs screen's launch. It sends no task: the deck composes a
   * coordinator context with no task section and the coordinator waits for
   * the user to type one into its pane, as under the TUI's `Ctrl+n`.
   * `displayTitle` is the run's name — absent when the form's Name is empty, so
   * the run takes the orchestration's name, as `start_orchestration`'s does.
   */
  | { type: "activate_orchestration"; deckId?: string; name: string; displayTitle?: string; cwd: string; rows: number; cols: number; configRevision?: string }
  /**
   * Start one plain agent on the deck `deckId` names (PRD #1223 M3) — the
   * wire `connection.deckId` of the target, captured once when the user picks
   * the deck. Required, and never defaulted to the selected deck: under All
   * Decks the selection resolves to the local deck (#1083), which is exactly
   * the wrong answer on the overview. A deck the app is not observing is
   * refused and nothing starts anywhere. The new agent's id comes back as
   * `DeckActionResult.agentId`.
   *
   * `authoringKind` (PRD #1223 M7) starts an authoring agent instead, whose
   * seed the deck composes and delivers once the agent is ready. It needs a
   * `cwd` and a resolved `command` — a blank one would start the deck's
   * default shell, which cannot act on a seed — and a deck that cannot compose
   * the seed refuses it and starts nothing.
   */
  | { type: "start_agent"; deckId: string; command?: string; cwd?: string; displayName?: string; rows?: number; cols?: number; authoringKind?: AuthoringKind; runsIn?: "substrate" }
  /**
   * Launch one of a project's orchestrations on the deck `deckId` names, the
   * TUI's way (PRD #1223 M6): no task prompt, `displayTitle` (the form's Name)
   * as the run's title — absent when the Name is empty, so the run takes the
   * orchestration's name — and every role started with the command its config
   * gives it, on the deck. `path` and `orchestration` are the deck's own
   * spellings from `newAgentOrchestrations`. The START role's id comes back as
   * `DeckActionResult.agentId`.
   *
   * Not `activate_orchestration`, which is the Runs screen's launch and keeps its own
   * form rules.
   */
  | { type: "start_orchestration"; deckId: string; path: string; orchestration: string; displayTitle?: string; configRevision?: string; rows?: number; cols?: number }
  | { type: "retry_stage"; stageId: string }
  /**
   * PRD #1223 U4 — stop one agent on the deck `deckId` names, which the crate
   * resolves as it resolves a start's: never from the selection, so an agent on
   * another deck can be stopped from the overview under All Decks.
   */
  | { type: "stop_agent"; deckId: string; agentId: string; incarnation?: string; keepWorktree?: boolean }
  /**
   * PRD #1223 U4 — close a whole orchestration: stop every one of `roles` on the
   * deck `deckId` names, concurrently. There is no orchestration-wide daemon
   * verb; this is `stop_agent` fanned out, as the TUI's Ctrl+W closes a tab's
   * panes. A role whose stop the deck refused or did not answer is named in the
   * rejection, which arrives as a `LaunchCleanupError`; `name` is what it is
   * named as.
   */
  | { type: "stop_orchestration"; deckId: string; roles: { agentId: string; name: string; incarnation?: string }[]; keepWorktree?: boolean }
  | { type: "rename_agent"; agentId: string; displayName: string; incarnation?: string };

/**
 * Whether an agent's pane takes input. The terminal reads `history-only` and
 * `no-live-target` off the agent's write lease (`lib/terminalInput.ts`).
 */
export type SendResult =
  | "applied"
  | "queued"
  | "stale"
  | "wrong-session"
  | "history-only"
  | "no-live-target"
  | "ambiguous"
  | "unknown";

/** What `desktop_run_action` reports back. */
export interface DeckActionResult {
  ok: boolean;
  message?: string;
  /**
   * The id of the agent the action acted on — for `start_agent`, the one the
   * target deck just minted (PRD #1223 M3). Unique only within that deck, so
   * it means nothing without the `deckId` the action was sent with: a
   * consumer keys it as `(deckId, agentId)`, never alone.
   */
  agentId?: string;
  /**
   * PRD #1666 part 2 (G-fix7): for a start, the daemon process that answered
   * it — the one that minted {@link agentId}. The key is present on every
   * start's result (holding `undefined` for a deck that named no process) and
   * absent on every other action's. A consumer waiting for the started agent
   * to be listed, or opening it, matches `(deckId, agentId, agentIncarnation)`:
   * a restarted deck lists an unrelated agent under the same id, and that one
   * is not the agent this start made.
   */
  agentIncarnation?: string;
}

export interface OrchestrationLaunchConfig {
  /** The daemon's own spelling of the orchestration name, submitted verbatim. */
  name: string;
  /**
   * The daemon-canonical project path, straight off the resolved selection.
   * PRD #819 M6: never typed into this form and never derived from the app's
   * own environment — the only two sources are a path the daemon listed and a
   * path the user pasted into the project picker, which the daemon then
   * resolved and re-spelled.
   */
  cwd: string;
  /**
   * The escaped twins of `name` and `cwd`, for the confirmation dialog and the
   * result notice (PRD #819 audit fix). Carried on the config so the screen
   * that renders them does no lookup of its own; both are destructured off
   * before the action is dispatched, the way `roleCount` is, so neither
   * reaches the daemon.
   *
   * The builder falls back to the identity if it somehow has no orchestration
   * to take a label from, which cannot happen while the launch button is
   * enabled — `canLaunch` requires one — and is a worse-label fallback rather
   * than a blank one if it ever does.
   */
  displayName: string;
  displayPath: string;
  /**
   * The run's name (issue #1044), submitted as the daemon's run title. Absent
   * when the form's Name is empty — the TUI's rule — so the run takes the
   * orchestration's name. Unlike the two display twins above it DOES reach the
   * daemon, and is kept off the text nodes the same way any title is.
   */
  displayTitle?: string;
  /**
   * How many roles the orchestration starts, for the confirmation and the
   * result notice. Issue #824: the deck runs each with the command the
   * project's `.dot-agent-deck.toml` gives it, so the launch carries no
   * commands of its own; destructured off before the action is dispatched.
   */
  roleCount: number;
  rows: number;
  cols: number;
  /** The revision the selection resolved against, if the daemon reported one. */
  configRevision?: string;
}

export interface TerminalChunk {
  agentId: string;
  /**
   * PRD #1105 security audit — the deck whose daemon produced these bytes, as
   * the bridge knew it at delivery time.
   *
   * Stamped by the producer rather than inferred by the consumer, because the
   * bridge learns the selected deck off `DesktopSnapshotDto.fleet[0]`
   * synchronously while React state is a commit behind it. Optional so a
   * producer that cannot name a deck stays valid; the runtime then falls back
   * to the deck it currently believes is selected, which is what a bare-id
   * producer implicitly meant.
   */
  deckId?: string;
  /**
   * PRD #1666 part 2 (G-fix7): the daemon process whose attach produced these
   * bytes — the incarnation of the session's target, stamped by the bridge
   * with the deck. A restarted deck reuses agent ids, so the runtime files
   * the chunk under the bound pair, and a viewport for a successor with the
   * same id never reads the previous process's output. Absent is a deck that
   * named no process, which is its own key.
   */
  incarnation?: string;
  data: Uint8Array;
  stream: "output" | "end" | "error";
  operation: "append" | "replace";
  generation?: number;
  message?: string;
}

export interface TerminalBuffer {
  data: Uint8Array;
  baseOffset: number;
  generation?: number;
}

/**
 * The direct PTY-byte path, addressed by the COMPOSITE `(deckId, agentId)`.
 *
 * PRD #1105's security audit is why the deck travels here. Buffers used to be
 * keyed by bare agent id, and nothing cleared them when the selected deck moved
 * — so mounting a viewport for deck B's `planner` read deck A's retained
 * buffer and wrote up to a megabyte of another machine's output into the new
 * xterm, under B's correctly resolved heading. See {@link agentKey}.
 */
export interface TerminalFeed {
  /**
   * `incarnation` (PRD #1666 part 2, G-fix7) is the daemon process the agent
   * was listed by: buffers are keyed by `boundAgentKey`, so a restarted deck's
   * agent with the same id has a backlog of its own and never the previous
   * process's. Required, so every reader says which process it is reading.
   */
  get(deckId: string | undefined, agentId: string, incarnation: string | undefined): TerminalBuffer | undefined;
  subscribe(deckId: string | undefined, agentId: string, incarnation: string | undefined, listener: (buffer: TerminalBuffer) => void): () => void;
}

/**
 * One agent on one deck — the whole identity of a terminal seam, passed as a
 * value rather than assembled from a bare id and whatever deck happens to be
 * selected when the call lands.
 *
 * # Why this is a parameter and not something the bridge can look up
 *
 * Every terminal verb used to take a bare `agentId` and resolve the daemon
 * through the process-global selected endpoint. Agent ids are per-daemon
 * monotonic integers, so `"planner"` names an agent on every deck: with the
 * agent pane able to attach a terminal on a deck that is NOT the selected one,
 * a bare id routes this client's keystrokes to whichever machine happens to be
 * selected at the instant the write lands. Issue
 * [#1116](https://github.com/vfarcic/dot-agent-deck/issues/1116) is two audit
 * rounds of that one shape — identity read from mutable current selection at
 * use time rather than captured at creation.
 *
 * # It is compared BY VALUE, never by reference
 *
 * Nothing may key a `Map` on a `AgentTarget` object. The same target is
 * re-allocated on every render — `{ deckId: agent.daemonId, agentId: agent.id }`
 * is a fresh object each time — so an identity-keyed lookup passes a test that
 * happens to reuse one object and fails in production. {@link agentKey} is the
 * one way to turn a target into a key.
 */
export interface AgentTarget {
  deckId: string;
  agentId: string;
  /**
   * PRD #1666 part 2: the daemon process the agent was listed by, for an
   * action that must not reach a restarted deck's agent with the same id.
   */
  incarnation: string | undefined;
}

/**
 * Issue #1234 — one failed action's roles whose stop could not be confirmed.
 * `id` is minted by the runtime per rejection, so two warnings naming the same
 * roles are still two warnings, dismissed separately.
 */
export interface CleanupWarningEntry {
  id: number;
  stops: readonly string[];
  /**
   * The deck the failed action was sent to, as a display label (`deckName`),
   * resolved when it failed. The warning outlives the screen and the selection
   * it was raised under, so "this deck" would name whichever deck is selected
   * when it is read. Absent only when that deck was not in the fleet.
   */
  deck?: string;
}

export interface DeckRuntimeState {
  mode: RuntimeMode;
  /**
   * The deck every SINGLE-DECK surface is bound to — the deck screen, its
   * terminals, and every action. Identical to `fleet[0]` (PRD #742 M4), and
   * kept as its own member because "the selected deck" is what these screens
   * mean and reading it as an index would put the invariant at each call site.
   */
  snapshot: DeckSnapshot;
  /**
   * Every deck the app is observing, selected first (PRD #742 M4). One entry
   * under every selection but `All`, where it is the whole configured fleet.
   *
   * The agent overview renders one group per entry. Nothing else does: a tile's
   * terminal is always the selected deck's, because an attach costs one
   * connection and one daemon-side task PER VISIBLE TILE and attach streams
   * carry no stream id, so N decks of rows is cheap and N decks of live
   * terminals is not (PRD #742 DECISION 1).
   */
  fleet: DeckFleet;
  terminalData: Record<string, TerminalBuffer>;
  /** Direct PTY-byte path that bypasses React state; absent in tests/fixture. */
  terminalFeed?: TerminalFeed;
  error?: string;
  /**
   * Issue #1234 — every unconfirmed-stop warning not yet dismissed, oldest
   * first: one per action that rejected with a `LaunchCleanupError`.
   *
   * Deliberately NOT part of `error`. That is the single latest failure, and
   * the next failure, the next action and `reconnect()` all replace or clear
   * it — so a warning that roles may still be running, carried beside it,
   * could be replaced in the same React batch it was set in and never reach
   * a frame. An entry here is removed by {@link dismissCleanupWarning} and by
   * nothing else. Optional so render-only test runtimes need not carry it; the
   * real runtime always does.
   */
  cleanupWarnings?: readonly CleanupWarningEntry[];
  /** Remove one entry of {@link cleanupWarnings} — the user's explicit dismissal. */
  dismissCleanupWarning?: (id: number) => void;
  /**
   * Drop the last action's error (issue #1046). The cleanup warnings are
   * untouched — see {@link cleanupWarnings}.
   *
   * Required rather than optional: the toast in `App.tsx` renders on
   * `notice || error`, so a runtime that cannot clear `error` produces a toast
   * whose dismiss button silently does nothing — which is exactly the bug this
   * closes, and a fake that omits this member should stop type-checking.
   */
  clearError: () => void;
  runAction: (action: DeckAction) => Promise<DeckActionResult>;
  /** Best-effort close hint; render-only runtimes may omit it. */
  previewWorktreeClose?: import("./lib/worktreeClose").WorktreeClosePreview;
  worktreeKept?: readonly import("./lib/worktreeClose").WorktreeKeptEntry[];
  dismissWorktreeKept?: (id: number) => void;
  /**
   * PRD #1487 M5 — upgrade the daemon of the deck `deckId` names: **Upgrade**
   * on a remote deck, **Replace daemon** on the local one. `onEvent` hears the
   * stages and the live-agent question for THIS run; the promise resolves with
   * the outcome (including "kept running" and "failed while …", which are
   * answers, not errors) and rejects only when the upgrade could not start.
   *
   * Optional, and absence is a real state: a render-only test runtime offers
   * no upgrade rather than a button that does nothing.
   */
  upgradeDaemon?: (deckId: string, onEvent: (event: import("./lib/upgrade").UpgradeEvent) => void) => Promise<import("./lib/upgrade").UpgradeOutcome>;
  /** Answer question `questionId` of the upgrade `upgradeId`. */
  decideUpgrade?: (upgradeId: string, questionId: number, choice: import("./lib/upgrade").UpgradeChoice) => Promise<void>;
  /**
   * Issue #1600: Upgrade all — `check` every remote deck, `run` the batch it
   * returned (each daemon's question answered with `decideUpgrade`), and
   * `stop` starting decks after the current one. Absent where the bridge has
   * no batch, and the Dashboard then offers no Upgrade all.
   */
  upgradeAll?: {
    check: () => Promise<import("./lib/upgradeAll").UpgradeAllPlan>;
    run: (batchId: string, onEvent: (event: import("./lib/upgradeAll").UpgradeAllEvent) => void) => Promise<import("./lib/upgradeAll").UpgradeAllReport>;
    stop: (batchId: string) => Promise<void>;
  };
  /** PRD #1666 §6.4: Retry or Cancel one listed deck message; absent where no daemon can answer. */
  inboxAction?: (target: AgentTarget, item: { paneId: string; messageId: string; revision: number }, verb: InboxActionVerb) => Promise<InboxActionResult>;
  /**
   * PRD #2119 — ask agent `agentId` in pane `paneId`, on the deck `deckId`
   * names and as the daemon process `incarnation` that listed it, to generate
   * the project's `.dot-agent-deck.toml`. Absent where no daemon can answer, and
   * the screens then offer no Generate config.
   */
  generateConfig?: (deckId: string, agentId: string, paneId: string, incarnation?: string) => Promise<GenerateConfigResult>;
  /**
   * Issue #2454 — tell the daemon the user opened agent `agentId` in pane
   * `paneId` on deck `deckId` (as the daemon process `incarnation` listed it),
   * which clears the "Needs you" its card report raised. Absent where no
   * daemon can answer.
   */
  agentOpened?: (deckId: string, agentId: string, paneId: string, incarnation?: string) => Promise<void>;
  /**
   * PRD #2374 — each deck's agent cards, by deck id, as its daemon last sent
   * them. A deck whose daemon has no cards has no key here. Absent where the
   * bridge offers no cards (a render-only test runtime).
   */
  agentCards?: Readonly<Record<string, AgentCardsSnapshot>>;
  /**
   * PRD #2557 — each deck's fleet views, by deck id, exactly as its daemon
   * listed them: read when Fleet opens and pushed on a fleet-view doorbell.
   * Absent while the bridge offers none.
   */
  fleetViews?: Readonly<Record<string, FleetViews>>;
  /** PRD #2557 — re-read every fleet-view-capable deck's fleet views. Sends nothing to any agent. */
  listFleetViews?: () => Promise<void>;
  /**
   * PRD #2557 — say whether Fleet is on screen. While it is not, the backend
   * re-reads fleet views only on a fleet-view doorbell (not when an agent
   * starts or ends, nor on its reconciliation tick). Asks no agent anything.
   */
  fleetViewOpen?: (open: boolean) => void;
  /**
   * PRD #2557 — ask the dispatcher in `dispatcherPaneId` for a fresh view;
   * `force` is the user's Refresh. `deckId` is needed only when more than one
   * deck lists a dispatcher in that pane; without it the deck that lists it
   * is asked.
   */
  requestFleetView?: (dispatcherPaneId: string, force: boolean, deckId?: string) => Promise<FleetViewRequestAnswer>;
  /** PRD #2557 — send a pressed control's exact text to its dispatcher; `deckId` as for `requestFleetView`. */
  sendFleetControl?: (request: FleetControlRequest, deckId?: string) => Promise<{ messageId: string }>;
  /** Issue #2616 — send what the user typed in a dispatcher's "Message the dispatcher" field to that dispatcher; `deckId` as for `requestFleetView`. */
  sendFleetViewMessage?: (request: FleetViewMessageRequest, deckId?: string) => Promise<{ messageId: string }>;
  /** Issue #2620 — cancel a press the deck has not typed yet, by the delivery id its listing shows, on deck `deckId`. Rejects with the deck's reason. */
  cancelTypedPress?: (deliveryId: string, deckId: string) => Promise<void>;
  /**
   * Issue #2620 (review D1) — Check again: ask deck `deckId` what it
   * answered the press or message `requestId`, bound to the daemon process
   * it went to (`incarnation`, when known). A lookup only: nothing is sent,
   * whatever it answers. Rejects when the deck could not be asked, which
   * says nothing about the press.
   */
  typedPressStatus?: (requestId: string, deckId: string, incarnation?: string) => Promise<TypedPressStatus>;
  /**
   * PRD #2557 — the Fleet presses the deck has not confirmed, held here
   * rather than by the overview so that leaving the dashboard and coming back
   * keeps an unconfirmed press and its disabled button (round 15 of the
   * 2026-11-28 review). Reconciled with every listing. It also holds every
   * dispatcher's message field (`messages`, PR #2622 review).
   */
  fleetPresses?: FleetPressStore;
  /**
   * PRD #2374 — start consuming agent cards: the first call asks the backend
   * for them, after which `agentCards` is pushed and read; later calls do
   * nothing. Called by the surface that renders the cards when it mounts
   * (`OverviewModeSwitch`). Absent where `agentCards` is.
   */
  consumeAgentCards?: () => void;
  /** PRD #2374 — invoke one action of one card; the daemon resolves, refuses or performs it. */
  invokeCardAction?: (target: AgentCardTarget, actionId: string, options: CardActionOptions) => Promise<CardActionResult>;
  /** Issue #2399 — preview or execute one action on many cards of one deck; the daemon checks and performs each as a single press. */
  invokeCardActionBatch?: (deckId: string, actionId: string, options: CardBatchOptions) => Promise<CardBatchResult>;
  /**
   * PRD #2374 decision 2026-11-24 — read one daemon's card actions for the
   * editor. Rejects with the reason it could not. Bound to daemon process
   * `instanceId` (PR #2491 audit, A1/A2): a process that replaced it, or no
   * process named, is sent nothing and the read rejects.
   */
  readCardCatalog?: (deckId: string, instanceId: string | undefined) => Promise<EditableCardCatalog>;
  /**
   * PRD #2374 decision 2026-11-24 — change one daemon's card actions; answers
   * them after the change, or rejects with the daemon's reason (nothing
   * written). Bound to daemon process `instanceId`, the one whose list the
   * edit was made from (PR #2491 audit, A1/A2): a process that replaced it,
   * or no process named, is sent nothing and the edit rejects.
   */
  editCardCatalog?: (deckId: string, edit: CardCatalogEdit, instanceId: string | undefined) => Promise<EditableCardCatalog>;
  /**
   * PRD #1790 stage 2 — each deck's interrupted work (what a restart of its
   * daemon left behind), the dialog that lists it, and the calls that act on
   * it. Absent where the bridge offers none (a render-only test runtime).
   */
  interruptedWork?: import("./hooks/useInterruptedWork").InterruptedWorkRuntime;
  /**
   * PRD #1790 decision D4 — send the agent `target` names the saved task its
   * deck held when it started the agent over after a restart. `target` is the
   * row's own deck and daemon process (review R5/R6): nothing is sent to
   * another deck, nor to a process that replaced the one that listed it.
   * Settles with `undefined` once sent, or the sentence saying why it was
   * not. Absent where the bridge offers none.
   */
  sendSavedTask?: (target: SavedTaskTarget) => Promise<string | undefined>;
  sendTerminalInput: (target: AgentTarget, data: string, precondition?: () => boolean) => Promise<void>;
  resizeTerminal: (target: AgentTarget, cols: number, rows: number) => Promise<void>;
  /**
   * PRD #882 — the geometry the daemon has APPLIED per agent, keyed by
   * `boundAgentKey({ deckId, agentId, incarnation })`: the deck since PRD
   * #1105's security audit, and the daemon process since PRD #1666 part 2
   * (G-fix7), so a restarted deck's agent under the same id never inherits the
   * previous process's grid.
   *
   * **The deck is part of that key since PRD #1105's security audit.** Nothing
   * evicts an entry per agent, so a pane opened for deck B's `planner` applied
   * deck A's grid, and an attach that won the race against the pane's first fit
   * submitted A's cached dimensions to B — transiently reflowing B's PTY, and
   * every other viewer attached to it, from a viewport on another machine.
   *
   * A terminal must render at this, not at the size of its own tile: a PTY has
   * one window size, so the daemon sizes each agent to the smallest pane among
   * every client attached and larger panes pad the remainder.
   *
   * Optional, and absence is a real state rather than an oversight — the browser
   * preview has no daemon, and a live runtime has nothing here until the first
   * attach answers. A tile with no entry keeps whatever its own fit produced,
   * which is the correct answer when nothing is disagreeing with it.
   */
  appliedGeometry?: Record<string, { rows: number; cols: number }>;
  /**
   * States the whole set of agents whose terminal is on screen (PRD #745 M7).
   * A screen that mounts terminals calls this once per render commit with every
   * shown target; a screen that mounts none calls it with `[]`. Attach follows
   * this and nothing else, so a screen that renders no output opens no PTYs
   * either.
   *
   * A target rather than a bare id since PRD #1105's cross-deck pane: the
   * overview can show one deck's agents while a pane holds a terminal on
   * another, and both declarations travel in the same array.
   */
  setShownTerminals: (targets: AgentTarget[]) => Promise<void>;
  /**
   * Reconnect the deck named by `deckId` and no other (issue #1994), or, with
   * no id, re-establish the whole fleet (the dashboard's Refresh).
   */
  reconnect: (deckId?: string) => Promise<void>;
  /**
   * PRD #819 M6: the projects the connected daemon knows about. There is no
   * client-side list to fall back to — an unreachable daemon means no projects
   * to offer, which is an honest answer and not a reason to guess one.
   */
  listProjects: () => Promise<DaemonProjectListing>;
  /**
   * Resolve ONE path — one the daemon listed, or one the user pasted. The reply
   * carries the daemon's canonical spelling, which is the string every later
   * request uses.
   */
  resolveProject: (path: string) => Promise<DaemonResolvedProject>;
  /**
   * PRD #1223 M4 — list one directory on the deck `deckId` names: a path that
   * deck listed, one the user typed, or its home directory when `path` is
   * absent. Resolves `unsupported` for a deck without the verb; rejects with
   * the deck's or the app's own refusal otherwise.
   *
   * **Optional, and absence is a real state**, for the voice members' reason:
   * several render-only test runtimes have no deck to ask, and a runtime
   * without these two offers no New agent flow rather than a dialog that
   * cannot load.
   */
  listDirectories?: (deckId: string, path?: string, options?: DeckListingOptions) => Promise<DeckDirectoryListing>;
  /** PRD #1223 M4 — what the New agent form needs to know about the deck `deckId` names. */
  newAgentOptions?: (deckId: string) => Promise<NewAgentOptions>;
  /**
   * PRD #1223 M6 — the orchestrations the New agent form can offer for `path`
   * on the deck `deckId` names. Optional for the reason the two above are; a
   * runtime without it offers no orchestration chips.
   */
  newAgentOrchestrations?: (deckId: string, path: string) => Promise<NewAgentOrchestrations>;
  /**
   * PRD #1885 — whether an orchestration's commands and prompts are approved
   * on the deck its launch goes to, and the text the review dialog shows when
   * they are not; and the user's approval of exactly that text. Optional for
   * the reason the three above are, and a runtime without them starts no
   * orchestration (`useProjectTrustReview` refuses).
   */
  projectTrustState?: (target: import("./lib/projectTrust").ProjectTrustTarget) => Promise<import("./lib/projectTrust").ProjectTrust>;
  approveProjectTrust?: (target: import("./lib/projectTrust").ProjectTrustTarget, digest: string) => Promise<import("./lib/projectTrust").ProjectTrust>;
  /**
   * Issue #824 — whether the deck `deckId` names can write a project's role
   * commands (`undefined`), or the sentence the role-commands editor shows,
   * read-only, when it cannot; and the write itself, from the config revision
   * the editor read. Optional for the reason the two above are; a runtime
   * without them keeps the editor read-only.
   */
  projectRoleCommandsSupport?: (deckId: string) => Promise<string | undefined>;
  setProjectRoleCommands?: (target: import("./lib/roleCommands").RoleCommandsTarget, expectedRevision: string, roles: import("./lib/roleCommands").RoleCommandEdit[]) => Promise<import("./lib/projectTrust").ProjectTrust>;
  /**
   * Issue #2330 — decline the in-deck approval request `id` of the deck
   * `deckId` names, about the text `digest` names (the deck declines only
   * when its request `id` is about that text). Optional for the reason the two above are; a runtime
   * without it shows no request.
   */
  denyTrustRequest?: (deckId: string, id: number, digest: string) => Promise<void>;
  /**
   * PRD #1886 part B — answer the deck `deckId`'s question `requestId`:
   * `allow` lets agents stop the deck from now on. The deck stores it for
   * good. Optional for the reason the ones above are; a runtime without it
   * shows no question.
   */
  answerAgentPermission?: (deckId: string, requestId: string, allow: boolean) => Promise<AgentPermissionAnswer>;
  /** PRD #1886 part B — tell voice whether the question's dialog is open, so its two spoken answers are offered exactly then. */
  declareAgentPermissionDialog?: (open: boolean) => Promise<void>;
  /**
   * PRD #2174 — whether this launch shows the star reminder, and the user's
   * choice in it. Optional for the reason the two above are; a runtime
   * without them never shows the reminder.
   */
  starPromptLaunch?: () => Promise<boolean>;
  starPromptChoose?: (choice: import("./lib/starPrompt").StarChoice) => Promise<string | undefined>;
  /**
   * PRD #211 — whether a New agent start of a command shows the Antigravity
   * notice, and the user's choice in it. Optional for the same reason; a
   * runtime without them never shows the notice.
   */
  antigravityNoticeStart?: (command: string | undefined) => Promise<import("./lib/antigravityNotice").NoticeStart>;
  antigravityNoticeChoose?: (choice: import("./lib/antigravityNotice").NoticeChoice) => Promise<string | undefined>;
  /**
   * Issue #2663 — open the installation docs in the user's browser, for Add a
   * deck's "no supported agent" note. Resolves the sentence to show when the
   * browser did not open. Optional: a runtime without it leaves the link to
   * the webview.
   */
  openInstallDocs?: () => Promise<string | undefined>;
  /**
   * PRD #2737 — open an `http` or `https` address in the user's browser, for a
   * button of a dispatcher's Fleet page. Resolves the sentence to show when
   * the browser did not open. Optional: a runtime without it opens nothing.
   */
  openWebPage?: (url: string) => Promise<string | undefined>;
  /** The desktop app's own settings, and where they live (PRD #803). */
  getSettings: () => Promise<import("./lib/bridge").DesktopSettingsSnapshotDto>;
  /**
   * Persist the whole document; resolves to what was written. `base` is the
   * document the edit was made against, so only the edit is written (#828).
   */
  saveSettings: (
    settings: import("./lib/bridge").DesktopSettingsDto,
    base?: import("./lib/bridge").DesktopSettingsDto,
  ) => Promise<import("./lib/bridge").DesktopSettingsDto>;
  /**
   * Issue #2663 — the settings document each time the deck list changes
   * outside this app, already in force on the backend. Optional: a runtime
   * without it shows the deck list it loaded and saved.
   */
  subscribeDeckList?: (
    listener: (settings: import("./lib/bridge").DesktopSettingsDto) => void,
  ) => Promise<() => void>;
  /**
   * Test one deck end to end and resolve with a named state (PRD #741 M10).
   *
   * Rejects only when the call itself could not be made: a deck that failed is
   * a report, not an exception, because "your ssh config has never seen this
   * host's key" and "the deck over there is not running" are different things
   * for a user to do next.
   */
  testEndpoint: (
    settings: import("./lib/bridge").DesktopSettingsDto,
    selection: string,
  ) => Promise<import("./lib/bridge").EndpointTestReportDto>;
  /**
   * PRD #2662 — a deck's Substrate settings and connection check, asked of
   * that deck's daemon. Optional: a render-only runtime offers no Substrate
   * controls.
   */
  substrate?: import("./lib/substrate").SubstrateApi;
  /**
   * Whether a credential is stored, without reading it (PRD #802 M4).
   *
   * There is deliberately no counterpart that READS one: PRD #803's rule is
   * that a secret goes in neither `desktop.toml` nor `localStorage`, and a
   * value reaching this side is one `JSON.stringify` from the second half of
   * that. The backends that need the value make their call Rust-side, which is
   * where the CSP already forces every network hop.
   *
   * Never rejects for "I could not find out" — that arrives as `problem`,
   * which is a different answer from "nothing is stored".
   */
  secretStatus: (
    id: import("./lib/bridge").VoiceSecretId,
  ) => Promise<import("./lib/bridge").SecretStatusDto>;
  /**
   * Replace a stored credential, resolving with the new status.
   *
   * **Rejects when the store failed**, so a failure can never render as a
   * saved key — which is the outcome PRD #802 M4 is written against.
   */
  storeSecret: (
    id: import("./lib/bridge").VoiceSecretId,
    secret: string,
  ) => Promise<import("./lib/bridge").SecretStatusDto>;
  /** Forget a stored credential. Rejects when the store failed. */
  forgetSecret: (
    id: import("./lib/bridge").VoiceSecretId,
  ) => Promise<import("./lib/bridge").SecretStatusDto>;
  /**
   * Deck naming (issue #1426): rename a stored deck, derive the name an added
   * one would get, and check a name against the shared library's rule.
   *
   * Optional, like the voice seam below: a runtime without them renders the
   * Daemons settings with no name field and no rename, and an added deck takes
   * the name the library derives when it is saved.
   */
  renameDeck?: (deck: import("./lib/bridge").RemoteEndpointDto, name: string) => Promise<import("./lib/bridge").DesktopSettingsDto>;
  defaultDeckName?: (host: string, user?: string) => Promise<string>;
  checkDeckName?: (name: string, id?: string) => Promise<string | null>;
  /**
   * Voice control (PRD #802 M6): resolve one utterance into an outcome carrying
   * the sentence to show, and drive the microphone that can produce one.
   *
   * **All six are optional, and absence is a real state rather than an
   * oversight.** A runtime with no `resolveVoice` cannot run a voice command at
   * all, so the surface offers no Voice control for it — the same reasoning the
   * microphone gets one layer down, where `available: false` renders no mic
   * rather than a broken-looking one. A control that opened onto a panel with
   * nothing behind it would be worse than its absence, and several of this app's
   * render-only test runtimes are exactly that shape.
   *
   * `declareVoiceScreen` states which screen a command would run against. It is
   * a declaration rather than a parameter of `resolveVoice` because the mounted
   * screen is the one piece of live state that exists ONLY in the webview; see
   * `DeckBridge.declareVoiceScreen` for the whole of that seam.
   */
  declareVoiceScreen?: (screen: import("./lib/bridge").VoiceScreen, directories?: import("./lib/bridge").VoiceDirectoriesDto, newAgent?: import("./lib/bridge").VoiceNewAgentDto, endpoints?: import("./lib/bridge").EndpointSettingsDto, dictation?: import("./lib/bridge").VoiceDictationTargetDto, reading?: import("./lib/bridge").VoiceReadingStateDto, dashboard?: import("./lib/bridge").VoiceDashboardDto) => void;
  resolveVoice?: (utterance: string) => Promise<import("./lib/bridge").VoiceResultDto>;
  /**
   * PRD #1261 — answer a pending numbered choice, locally
   * (`DeckBridge.answerVoiceChoice`). Optional like the rest: a panel on a
   * runtime without it answers with `answerChoiceLocally`, the webview's port
   * of the same rule.
   */
  answerVoiceChoice?: (utterance: string, action: string, offered: import("./lib/bridge").VoiceResolvedParamDto[]) => Promise<import("./lib/voiceChoice").VoiceChoiceAnswerDto>;
  /**
   * PR #1451 round 3, change 3 — answer a bare number against the numbered
   * list on screen, locally (`DeckBridge.answerVoiceNumber`). Optional like
   * the rest: a panel on a runtime without it answers with
   * `answerNumberLocally`, the webview's port of the same rule.
   */
  answerVoiceNumber?: (utterance: string, heard: import("./lib/voiceNumbers").VoiceNumberedListDto, generation: number) => Promise<import("./lib/voiceNumbers").VoiceNumberAnswerDto>;
  /**
   * PRD #1631 — an utterance said while the agent on screen waits on a
   * question (`DeckBridge.resolveVoiceQuestion`), and the send of a whole
   * answered form (`DeckBridge.sendVoiceAnswer`). Optional like the rest: a
   * panel on a runtime without them treats nothing as an answer.
   */
  resolveVoiceQuestion?: (target: import("./lib/voiceQuestion").VoiceQuestionTarget, utterance: string, form: import("./lib/voiceQuestion").QuestionSelectionDto[], awaitingText?: import("./lib/voiceQuestion").QuestionTextSlotDto, localOnly?: boolean) => Promise<import("./lib/voiceQuestion").QuestionResultDto>;
  sendVoiceAnswer?: (target: import("./lib/voiceQuestion").VoiceQuestionTarget, form: import("./lib/voiceQuestion").QuestionSelectionDto[], confirmedAlways: boolean, lease: string) => Promise<import("./lib/voiceQuestion").AnswerOutcomeDto>;
  /** PRD #1631 (audit A8): cancel the lease an answer is being sent under (`DeckBridge.cancelVoiceAnswer`). */
  cancelVoiceAnswer?: (lease: string) => Promise<void>;
  /**
   * Every command in the table, annotated for one screen (PRD #802 D7) — what
   * the discovery overlay lists.
   *
   * Optional alongside the rest of the voice members and for the same reason:
   * a runtime that cannot resolve an utterance has no vocabulary worth showing,
   * and several render-only test runtimes are exactly that shape. A dispatch of
   * `list_commands` against such a runtime is refused before it runs, and the
   * surface says the command is not wired to anything in this build — which is
   * literally what is true.
   */
  voiceCommands?: (
    screen: import("./lib/bridge").VoiceScreen,
    directories?: import("./lib/bridge").VoiceDirectoriesDto,
    newAgent?: import("./lib/bridge").VoiceNewAgentDto,
  ) => Promise<import("./lib/bridge").VoiceCommandDto[]>;
  /** Open the microphone. Rejects with the not-configured sentence when transcription is off. */
  voiceStart?: () => Promise<import("./lib/bridge").VoiceStatusDto>;
  /**
   * Close the microphone and transcribe what it heard. No audio crosses the
   * boundary. `onSplit` is called once the backend has split the recording,
   * before it transcribes (PRD #1631).
   */
  voiceStop?: (onSplit?: () => void) => Promise<import("./lib/bridge").VoiceTranscriptionDto>;
  /**
   * What the microphone is doing, and whether one is offered at all.
   *
   * Polled between a start and a stop, because it is the only way the surface
   * learns the length cap ended the recording on its own.
   */
  voiceStatus?: () => Promise<import("./lib/bridge").VoiceStatusDto>;
  /** Abandon a recording without transcribing it. Idempotent and never refused. */
  voiceCancel?: () => Promise<import("./lib/bridge").VoiceStatusDto>;
  /**
   * Issue #2740 — a fresh capture boundary: start the next utterance on the
   * open microphone, dropping what it holds so far, only when not one frame of
   * it has risen out of the room. Answers whether it did.
   */
  voiceBoundary?: () => Promise<boolean>;
  /** PRD #1497 D9 — how the next spoken sentence is to be said. */
  voiceSpeechPlan?: () => Promise<import("./lib/bridge").SpeechPlanDto>;
  /** PRD #1497 D9 — the Commands connection's speech audio for `text`. */
  voiceSpeechAudio?: (text: string) => Promise<ArrayBuffer>;
  /** PRD #1497 M5 — start reading one agent; see `DeckBridge.voiceReadingStart`. */
  voiceReadingStart?: (target: import("./lib/reading").ReadingTarget, onSentence: (sentence: import("./lib/reading").ReadingSentenceDto) => void) => Promise<import("./lib/reading").ReadingStartDto>;
  /** PRD #1497 M5 — end a reading session. */
  voiceReadingStop?: (session: number) => Promise<void>;
  /** PRD #1497 — a save from any window turned reading's switch off; see `DeckBridge.onVoiceReadingConsentOff`. */
  onVoiceReadingConsentOff?: (listener: () => void) => Promise<() => void>;
  /** PRD #1497 — a save left reading's switch on; see `DeckBridge.onVoiceReadingConsentOn`. */
  onVoiceReadingConsentOn?: (listener: () => void) => Promise<() => void>;
  /**
   * Scale the whole window, terminals included (PRD #744).
   *
   * Applying only — the level is persisted through `saveSettings`, behind a
   * coalescer, because a held zoom key would otherwise rewrite `desktop.toml`
   * once per key repeat. Resolves to the level actually applied, which is the
   * caller's level snapped to the ladder.
   *
   * A no-op outside the Tauri window: a browser has its own zoom, and there is
   * no webview to scale.
   */
  setZoom: (level: number) => Promise<number>;
  /**
   * Issue #1198 — which of the app's experimental surfaces this window shows,
   * read ONCE when the runtime starts (see {@link desktopFeaturesOf}).
   *
   * Optional, and `undefined` reads as every surface hidden: before the answer
   * arrives, when the bridge has no such method, and when the call is refused.
   * The flag defaults OFF, and an unanswered question must not show a surface.
   */
  desktopFeatures?: DesktopFeatures;
}

/**
 * The features a runtime carries, with a missing answer read as the shipped
 * default (issue #1198). Every gated call site reads through this, so it reads
 * `features.showDeck` rather than guarding `undefined` itself.
 */
export function desktopFeaturesOf(runtime: Pick<DeckRuntimeState, "desktopFeatures">): DesktopFeatures {
  return runtime.desktopFeatures ?? DEFAULT_DESKTOP_FEATURES;
}

/**
 * Issue #2620 (review D1) — what Check again learned about one press from a
 * lookup that sends nothing: the deck took it (`accepted`), refused it
 * (`refused`, `message` says why), holds no answer for it (`unknown`: it
 * never took it, or no longer remembers it), restarted since it
 * (`restarted`), or cannot be asked (`unsupported`: its daemon predates
 * typed presses). `typedState` is the press's state now when the deck still
 * holds it.
 */
export interface TypedPressStatus {
  outcome: "accepted" | "refused" | "unknown" | "restarted" | "unsupported";
  message?: string;
  typedState?: string;
}
