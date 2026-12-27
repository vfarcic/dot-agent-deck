/**
 * PRD #1790 stage 2 — the desktop's interrupted work: the work a deck
 * restart left behind, as each deck's daemon derives it from its work journal.
 *
 * The constants in the "Decision D2" section below are copies of the ones in
 * `src/interrupted_work.rs` (decision D2), so the CLI, the TUI and the desktop
 * say the same thing (CLAUDE.md rule 22); `interruptedWork.test.ts` reads that
 * file and fails when one of them drifts, and checks several helpers'
 * sentences against the Rust helpers'. The desktop-only sentences above that
 * section are the desktop's own, not copies.
 *
 * The types mirror the daemon's own answers (`InterruptedList`,
 * `InterruptedShow`, `ReclaimOutcome`, `DismissOutcome`), which the app's
 * backend passes through as the daemon sent them, snake_case and all.
 */

import { plainPath } from "./displayText";

// ---------------------------------------------------------------------------
// The daemon's answers.
// ---------------------------------------------------------------------------

export type InterruptedItemKind = "unit" | "orchestration" | "agent";

interface InterruptedLastEntry { kind: string; ts_ms: number }

interface InterruptedItemReport {
  report_id: string;
  task_id?: string;
  unit_id?: string;
  kept_until_ms?: number | null;
}

export interface InterruptedProgress {
  attempts: number;
  roles?: string[];
  delegations: number;
  delegations_done: number;
}

type PrFact = "open" | "merged" | "closed" | "none" | "unknown";

export interface InterruptedGitFacts {
  worktree_exists?: boolean | null;
  dirty?: boolean | null;
  unpushed_commits?: number | null;
  branch_exists?: boolean | null;
  pr?: PrFact;
}

export interface InterruptedItem {
  id: string;
  kind: InterruptedItemKind;
  name?: string | null;
  branch?: string | null;
  worktree?: string | null;
  launcher?: string | null;
  last_entry: InterruptedLastEntry;
  reports: InterruptedItemReport[];
  reports_omitted?: number;
  cut?: boolean;
  progress: InterruptedProgress;
  git?: InterruptedGitFacts | null;
  /** PRD #1790 stage 3: the agents that served the item, each with whether it can be restored. Absent from a daemon before stage 3. */
  agents?: ItemAgent[];
  agents_omitted?: number;
}

/**
 * PRD #1790 stage 3 — whether an agent can be restored (`RestoreVerdict`):
 * `resume` with its conversation, `start_over` without it, or `none`. A
 * `kind` this app does not know is a newer daemon's, and reads as unknown.
 */
export type RestoreVerdict =
  | { kind: "resume" }
  | { kind: "start_over"; reason: string }
  | { kind: "none"; reason: string }
  | { kind: string; reason?: string };

/** PRD #1790 stage 3 — one agent of an interrupted item (`ItemAgent`). */
export interface ItemAgent {
  attempt: string;
  name?: string | null;
  agent_type?: string | null;
  role?: string | null;
  folder?: string | null;
  restore: RestoreVerdict;
  /** Issue #3029: the agent started in its place, while it waits at a question of its own before its session starts. Absent otherwise, and from an older daemon. */
  waiting?: WaitingAgent | null;
}

/** Issue #3029 — an agent a restore or start-over started that waits for the person's answer in its pane (`WaitingAgent`). */
interface WaitingAgent {
  attempt: string;
  agent_id: string;
  pane_id: string;
  name?: string | null;
}

/** PRD #1790 stage 3 — which note a restored agent receives first (`RestoreMode`). */
export type RestoreMode = "continue" | "only";

/** One agent a restore or start-over started (`RestoredAgent`). */
export interface RestoredAgent {
  attempt: string;
  agent_id: string;
  pane_id: string;
  name?: string | null;
  first_message_posted?: boolean;
  recorded?: boolean;
}

/** One refusal of a restore or start-over (`RestoreRefused`); `attempt` is `null` for the whole request. */
export interface RestoreRefused {
  attempt?: string | null;
  reason: string;
  message: string;
}

/** The final answer to a restore (`RestoreOutcome`). */
export interface RestoreOutcome {
  dry_run?: boolean;
  restored: RestoredAgent[];
  refused: RestoreRefused[];
  would_restore?: string[];
  git?: InterruptedGitFacts | null;
  /** Issue #3029: agents started that wait at a question of their own; the deck finishes each once it is answered. */
  waiting?: WaitingAgent[];
}

/** The answer to a start-over (`StartOverOutcome`). */
export interface StartOverOutcome {
  dry_run?: boolean;
  started?: RestoredAgent | null;
  refused?: RestoreRefused | null;
  would_start?: boolean;
  git?: InterruptedGitFacts | null;
  /** As {@link RestoreOutcome.waiting}, for its one agent. */
  waiting?: WaitingAgent | null;
}

export interface InterruptedList {
  items: InterruptedItem[];
  incomplete?: boolean;
  omitted?: number;
  /** PRD #1790 — what the daemon's automatic restore after its start did; absent from an older daemon. */
  auto_restore?: AutoRestoreStatus;
}

/** PRD #1790 — where the daemon's automatic restore is. A newer daemon's phase reads as unknown. */
type AutoRestorePhase = "planning" | "running" | "settled" | "held" | "off" | (string & {});

/** PRD #1790 — one agent the automatic restore handled. */
interface AutoRestoreOutcome {
  attempt: string;
  name?: string;
  outcome: "restored" | "started_over" | "not_restored" | "waiting" | (string & {});
  reason?: string;
  message?: string;
  successor_agent?: string;
  /** A started-over unit whose saved task was not sent yet (Send saved task). */
  saved_task_held?: boolean;
}

/** PRD #1790 — the daemon's automatic restore, on the interrupted work list (`InterruptedList.auto_restore`). */
export interface AutoRestoreStatus {
  /** The daemon process it is of: a client shows it only for the process it is connected to. */
  process: string;
  phase: AutoRestorePhase;
  claimed?: string[];
  outcomes?: AutoRestoreOutcome[];
  held?: { reason: string; of_run: string };
  reason?: string;
  /**
   * PRD #1790 (audit B6) — the earlier daemon processes whose stopped agents
   * this start accounts for, once it has decided. Absent while planning and
   * from a daemon that predates it: the notice then covers no stopped agent.
   */
  decided_runs?: string[];
  /** Issue #2862 — the person closed this restart's notice, in either client: none shows it again while this daemon process runs. Absent while open, and from an older daemon. */
  dismissed?: boolean;
}

interface ShownReport {
  report_id: string;
  body?: string | null;
  cut?: boolean;
  error?: string | null;
}

export interface InterruptedShow {
  item: InterruptedItem;
  reports: ShownReport[];
  incomplete?: boolean;
  bodies_omitted?: number;
  reports_from?: number;
  next_reports_from?: number | null;
}

type RefusalReason =
  | "agent-caller" | "bad-request" | "too-large" | "unreadable" | "incomplete-read" | "not-listed" | "ambiguous"
  | "plain-agent" | "no-worktree" | "not-linked-worktree" | "branch-mismatch" | "not-owned" | "newer-run"
  | "owner-unconfirmed" | "still-in-use" | "in-use-unknown" | "not-recorded" | "being-restored" | "waiting-for-answer" | "unknown";

interface Refusal { reason: RefusalReason | string; message: string }

type ReclaimVerdict =
  | "removed" | "would-remove" | "kept-dirty" | "kept-holds-worktrees" | "kept-could-not-check" | "remove-failed"
  | "timed-out" | "kept-changed" | "kept-busy" | "kept-could-not-lock" | "refused" | "unknown";

export interface ReclaimOutcome {
  id?: string | null;
  dry_run?: boolean;
  verdict: ReclaimVerdict | string;
  message: string;
  refusal?: Refusal | null;
  worktree?: string | null;
  branch?: string | null;
  unpushed_commits?: number | null;
  nested_worktrees?: string[];
  recorded?: boolean;
}

/** `DismissStopped`: why a dismissal sent in batches stopped, and how many of its ids it did not reach. */
interface DismissStopped {
  reason: "replaced" | "refused" | "failed" | string;
  refusal?: string | null;
  not_sent: number;
}

export interface DismissOutcome {
  dismissed: { id: string; name?: string | null }[];
  refused: { id: string; refusal: Refusal }[];
  refusal?: Refusal | null;
  incomplete?: boolean;
  dismissed_omitted?: number;
  refused_omitted?: number;
  /** Set by the app's bridge when a later batch of a dismissal sent in batches stopped the rest (`DismissOutcome::stopped`). */
  stopped?: DismissStopped | null;
}

/**
 * One answer of a deck's interrupted work verbs (`InterruptedWorkReply` in
 * the desktop crate): the daemon's answer and the process it came from, or
 * `unsupported` — the deck's daemon does not advertise `interrupted-work`, or
 * is no longer the process asked of, and nothing was sent. Shown as nothing.
 */
export type InterruptedReply<T> = { outcome: "answered"; instance: string; answer: T } | { outcome: "unsupported" };

/**
 * Read an interrupted work answer from the app's backend: `{ outcome:
 * "answered", instance, answer }` whose `answer` `isAnswer` accepts, or
 * anything else as `unsupported`, so a malformed or unknown reply shows
 * nothing rather than breaking the dashboard.
 */
export function normalizeInterruptedReply<T>(value: unknown, isAnswer: (answer: unknown) => answer is T): InterruptedReply<T> {
  if (typeof value !== "object" || value === null) return { outcome: "unsupported" };
  const record = value as Record<string, unknown>;
  if (record.outcome !== "answered" || typeof record.instance !== "string" || !isAnswer(record.answer)) return { outcome: "unsupported" };
  return { outcome: "answered", instance: record.instance, answer: record.answer };
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;
/** A list answer: an object with an `items` array. */
export const isInterruptedList = (value: unknown): value is InterruptedList => isRecord(value) && Array.isArray(value.items);
/** A show answer: an `item` and a `reports` array. */
export const isInterruptedShow = (value: unknown): value is InterruptedShow => isRecord(value) && isRecord(value.item) && Array.isArray(value.reports);
/** A reclaim answer: a `verdict` and a `message`. */
export const isReclaimOutcome = (value: unknown): value is ReclaimOutcome => isRecord(value) && typeof value.verdict === "string" && typeof value.message === "string";
/** A dismissal answer: `dismissed` and `refused` arrays. */
export const isDismissOutcome = (value: unknown): value is DismissOutcome => isRecord(value) && Array.isArray(value.dismissed) && Array.isArray(value.refused);
/** A restore answer: `restored` and `refused` arrays. */
export const isRestoreOutcome = (value: unknown): value is RestoreOutcome => isRecord(value) && Array.isArray(value.restored) && Array.isArray(value.refused);
/** A start-over answer: a `started` agent or `null` (the daemon always sends it), and a refusal or `null` when present. */
export const isStartOverOutcome = (value: unknown): value is StartOverOutcome => isRecord(value)
  && "started" in value && (value.started === null || isRecord(value.started))
  && (value.refused === undefined || value.refused === null || isRecord(value.refused));

/** The deck and daemon process a request is for: an item's id belongs to one daemon's state directory. */
export interface InterruptedTarget { deckId: string; instance: string }

/**
 * What the dialog serves to its buttons and its keys — the same calls by
 * either route. Each that can be refused answers the sentence why; reclaim
 * and dismiss answer, once settled, the sentence for their outcome. Each acts
 * on the selected row unless it names an item.
 */
export interface InterruptedDialogControls {
  /** Run the dry run of a reclaim; the reclaim itself waits for {@link confirmReclaim}. */
  reclaim: () => string | Promise<string | undefined>;
  confirmReclaim: () => string | undefined;
  /** Dismiss the selected item now: the Dismiss button's and `d`'s, as the TUI's `d`. */
  dismiss: () => string | Promise<string | undefined>;
  dismissAll: () => string | undefined;
  confirmDismissAll: () => string | undefined;
  select: (id: string) => void;
  /** Open the details of the item `id` names. */
  openDetails: (id: string) => string | undefined;
  /** Show the first page of an item's kept reports: the open details' item, or the selected one. */
  showReports: () => string | undefined;
  nextReports: () => string | undefined;
  previousReports: () => string | undefined;
  /**
   * PRD #1790 stage 3 — open the restore question about the selected item:
   * nothing is sent until one of its choices is confirmed. Answers why not,
   * as the others do.
   */
  askRestore: () => string | undefined;
  /** The question's choices: Restore and continue, Restore only, Start over in this worktree. */
  restoreAndContinue: () => string | undefined;
  restoreOnly: () => string | undefined;
  startOver: () => string | undefined;
  back: () => void;
  close: () => void;
}










/** …while a reclaim or dismissal of this daemon is still waiting for its answer. */
export const INTERRUPTED_WAIT = "Wait for the last action to finish.";
/** …asked for an item's reports when it keeps none. */
export const INTERRUPTED_NO_REPORTS = "That item has no kept reports.";
/** …asked for another page of reports when there is none that way. */
export const INTERRUPTED_NO_NEXT_PAGE = "There is no next page of reports.";
export const INTERRUPTED_NO_PREVIOUS_PAGE = "There is no previous page of reports.";

// ---------------------------------------------------------------------------
// Decision D2: the words (copies of `src/interrupted_work.rs`).
//
// The parity tests (`interruptedWork.test.ts`, and for the automatic
// restore's words `autoRestoreReasons.test.ts` and
// `autoRestoreSentences.test.ts`) read these constants by name, through
// `(words as …)[name]`, which knip does not count as a use. So a constant no
// other module imports carries a `@public` tag, which keeps knip
// (`/code-cleanup`) from reporting it as an unused export: dropping its
// `export` would fail the parity test. A constant that leaves its parity
// test's list loses its tag too, so knip can report it again if nothing
// else uses it.
// ---------------------------------------------------------------------------

export const INTERRUPTED_WORK_TITLE = "Interrupted work";
export const OTHER_AGENTS_GROUP = "Other agents";
export const RECLAIM_ACTION = "Reclaim";
export const RECLAIM_EXPLANATION = "remove its worktree, keep its branch";
export const DISMISS_ACTION = "Dismiss";
export const DISMISS_ALL_ACTION = "Dismiss all";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const KEPT_UNTIL = "kept until";

export const RECLAIM_REMOVED = "Reclaimed: its worktree was removed and its branch kept.";
export const RECLAIM_WOULD_REMOVE = "Reclaim would remove its worktree and keep its branch.";
export const RECLAIM_KEPT_DIRTY = "Kept: its worktree has uncommitted changes. Commit or discard them, then reclaim it again.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_KEPT_HOLDS_WORKTREES = "Kept: other worktrees lie inside its worktree. Remove them first, then reclaim it again.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_KEPT_COULD_NOT_CHECK = "Kept: whether its worktree has uncommitted changes could not be checked.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_REMOVE_FAILED = "Kept: git could not remove its worktree.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_TIMED_OUT = "Removing its worktree did not finish in time; it may still be removed, and the deck records it if it is.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_KEPT_CHANGED = "Kept: its worktree was moved, replaced or switched to another branch while it was being reclaimed, so nothing was removed. List the interrupted work again.";
export const RECLAIM_KEPT_BUSY = "Kept: the deck could not get its repository's worktree lock in time, so nothing was removed. Reclaim it again.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RECLAIM_KEPT_COULD_NOT_LOCK = "Kept: the deck could not take its repository's worktree lock, so nothing was removed.";
export const RECLAIM_NOT_RECORDED = "Its worktree was removed and its branch kept, but the deck could not record it, so it may be listed again.";
export const DISMISSED = "Dismissed.";

/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_AGENT_CALLER = "Refused: this request came from an agent in a deck pane, and reclaiming or dismissing interrupted work is left to the person. Do it from the deck or from a terminal.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_BAD_REQUEST = "Refused: name the items to dismiss, or dismiss all of them.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_TOO_LARGE = "Refused: the request names too many items, or an id that is too long.";
export const REFUSED_UNREADABLE = "Refused: the deck could not read its work journal.";
export const REFUSED_INCOMPLETE_READ = "Refused: the deck could not read its whole work journal, so it cannot be sure of this item.";
export const REFUSED_NOT_LISTED = "No interrupted item has that id, name or branch.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_AMBIGUOUS = "More than one interrupted item matches; use the item's id.";
export const REFUSED_PLAIN_AGENT = "Refused: the deck did not create a worktree for this agent, so there is nothing to reclaim. Dismiss it instead.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_NO_WORKTREE = "Refused: its worktree is not on disk.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_NOT_LINKED_WORKTREE = "Refused: its directory is not a linked Git worktree.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_BRANCH_MISMATCH = "Refused: its worktree has another branch checked out than the one it was started on.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_NOT_OWNED = "Refused: the deck did not create this worktree.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_NEWER_RUN = "Refused: a later run used this worktree, so reclaiming this older item could remove that run's work. Dismiss this item instead.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_OWNER_UNCONFIRMED = "Refused: the deck cannot confirm this worktree is still this item's, for example because an older version of the deck created it. Dismiss this item instead, and remove the worktree with Git if you no longer need it.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_STILL_IN_USE = "Refused: an agent is still running in its worktree.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_IN_USE_UNKNOWN = "Refused: the deck could not tell whether an agent is still running in its worktree.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const REFUSED_NOT_RECORDED = "Refused: the deck could not record the dismissal.";
/** Issue #2780: a dismissal or reclaim of an item whose agents the deck is still bringing back after its restart. */
export const REFUSED_BEING_RESTORED = "Refused: the deck is bringing this item's agents back after its restart. Once they are back, close any you do not want.";
export const REFUSED_WAITING_FOR_ANSWER = "Refused: an agent of this item was started again and is waiting for your answer in its pane. Answer it, or close its pane, then try again.";
export const REFUSED_UNKNOWN = "Refused.";

export const NOTHING_INTERRUPTED = "No interrupted work.";
/** PR #2431 round 4 — a list request failed while an earlier answer is still shown; the reason follows. */
export const LIST_REFRESH_FAILED = "The list could not be refreshed, so it may be out of date.";
export const LIST_INCOMPLETE = "The deck could not read its whole work journal, so an item may be missing or out of date.";
/**
 * Verification finding N4 — the banner of a daemon whose list came back
 * empty but incomplete: there may be work it could not read, so the banner
 * offers Show rather than leaving that daemon with no way in. The TUI's
 * footer row says the same for its daemon.
 */
export const INTERRUPTED_UNREAD = "The deck could not read its whole work journal, so some interrupted work may not be listed.";
export const LABEL_BRANCH = "Branch";
export const LABEL_WORKTREE = "Worktree";
export const LABEL_FOLDER = "Folder";
export const LABEL_STARTED_BY = "Started by";
export const LABEL_LAST_ENTRY = "Last entry";
export const LABEL_GIT = "Git";
export const LABEL_REPORT = "Report";
export const LABEL_PROGRESS = "Progress";
export const ITEM_CUT = "Some of this item's text is too long to show in full.";
export const LABEL_NESTED_WORKTREE = "Holds worktree";
export const REPORT_CUT = "This report is longer than shown; this is its start.";
export const REPORT_UNREADABLE = "This report cannot be shown:";
export const NOTHING_DISMISSED = "Nothing was dismissed.";
export const DISMISS_STOPPED_REPLACED = "the deck daemon was replaced. List the interrupted work again.";
export const DISMISS_STOPPED_FAILED = "the deck daemon did not answer. List the interrupted work again.";
export const UNSUPPORTED = "The running deck daemon does not support interrupted work. Stop it with `dot-agent-deck daemon restart`, then start one from this build: open the TUI, or press Start daemon in the desktop app.";
export const DAEMON_FAILED = "The deck daemon could not answer:";
/** PRD #1790 stage 3: the restore question's words, copies of the Rust constants of the same names. */
export const RESTORE_ACTION = "Restore";
export const RESTORE_AND_CONTINUE = "Restore and continue";
export const RESTORE_ONLY = "Restore only";
export const START_OVER = "Start over in this worktree";
export const RESTORE_AND_CONTINUE_EXPLANATION = "It checks what already happened and carries on where it stopped.";
export const RESTORE_ONLY_EXPLANATION = "It comes back and waits until you tell it to continue.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RESTORE_VERDICT_RESUME = "Can be restored with its conversation.";
export const LABEL_AGENT = "Agent";
export const LABEL_ATTEMPT = "Attempt";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RESTORE_WOULD = "Restore would bring the agent back with its conversation.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RESTORE_PR_OPEN = "Its branch has an open pull request, which the agent may change.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const START_OVER_WOULD = "Start over would start the agent again in this worktree, without its conversation.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RESTART_NOTE_NOT_SENT = "The deck could not give the restored agent its restart note, so it does not know the deck restarted. Tell it before it continues.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const SAVED_TASK_NOT_SENT = "The deck could not give the new agent its saved task. Give it the task yourself.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const RESTORE_NOT_RECORDED = "The deck could not record this, so the item may be listed again. Dismiss it if it is.";
/** @public interruptedWork.test.ts reads it by name (see the note above). */
export const NOTHING_RESTORED = "Nothing was restored.";
export const RESTORE_UNSUPPORTED = "The running deck daemon does not support restoring agents. Stop it with `dot-agent-deck daemon restart`, then start one from this build: open the TUI, or press Start daemon in the desktop app.";
export const NO_AGENT_TO_RESTORE = "This item lists no agent to restore.";
export const MAX_SHOWN_CHARS = 300;
/** `MAX_MESSAGE_CHARS`: the most characters of a whole message shown. */
const MAX_MESSAGE_CHARS = 1000;
/** `MAX_SHOWN_REPORTS`: the most reports one page shows; Previous reports falls back on it with no page to go back to. */
export const MAX_SHOWN_REPORTS = 16;

/** `interrupted_footer`: "N interrupted items from before the restart", singular for one. */
export function interruptedFooter(count: number): string {
  return count === 1 ? "1 interrupted item from before the restart" : `${count} interrupted items from before the restart`;
}

/** `dismiss_all_question`, without the terminal's trailing space. */
export function dismissAllQuestion(count: number): string {
  return `${DISMISS_ALL_ACTION}: ${interruptedFooter(count)}? [y/N]`;
}

/** `kind_label`. */
export function kindLabel(kind: InterruptedItemKind | string): string {
  switch (kind) {
    case "unit": return "Unit";
    case "orchestration": return "Orchestration";
    case "agent": return "Agent";
    default: return displayValue(kind);
  }
}

/** `format_time`: `YYYY-MM-DD HH:MM UTC`. */
export function formatTime(ms: number): string {
  const at = new Date(ms);
  if (!Number.isFinite(ms) || Number.isNaN(at.getTime())) return "an unknown time";
  const two = (n: number) => String(n).padStart(2, "0");
  return `${at.getUTCFullYear()}-${two(at.getUTCMonth() + 1)}-${two(at.getUTCDate())} ${two(at.getUTCHours())}:${two(at.getUTCMinutes())} UTC`;
}

/** `kept_until` (decision D7). */
export function keptUntil(ms: number | null | undefined): string {
  return typeof ms === "number" ? `${KEPT_UNTIL} ${formatTime(ms)}` : "kept, with no removal date yet";
}

/** `report_range_sentence`. */
export function reportRangeSentence(first: number, last: number, total: number): string {
  return first === last ? `Report ${first} of ${total}.` : `Reports ${first} to ${last} of ${total}.`;
}

/** `agents_omitted_sentence` (issue #2751): the agents a reply left out are the ones the restart did not stop first, not the oldest. */
export function agentsOmittedSentence(count: number): string {
  return count === 1 ? "1 more agent is not shown." : `${count} more agents are not shown.`;
}

/** `omitted_sentence`. */
export function omittedSentence(count: number): string {
  return count === 1 ? "1 older item is not shown." : `${count} older items are not shown.`;
}

/** `progress_line`. */
export function progressLine(progress: InterruptedProgress): string {
  const parts = [progress.attempts === 1 ? "1 attempt" : `${progress.attempts} attempts`];
  if (progress.roles?.length) parts.push(`roles ${progress.roles.join(", ")}`);
  if (progress.delegations > 0) {
    parts.push(`${progress.delegations_done} of ${progress.delegations} ${progress.delegations === 1 ? "delegation" : "delegations"} done`);
  }
  return parts.join("; ");
}

/** `git_facts_line`: a fact that could not be read is left out. */
export function gitFactsLine(git: InterruptedGitFacts): string {
  const facts: string[] = [];
  if (git.worktree_exists === true) facts.push("worktree on disk");
  if (git.worktree_exists === false) facts.push("worktree gone");
  if (git.dirty === true) facts.push("uncommitted changes");
  if (git.dirty === false) facts.push("no uncommitted changes");
  if (git.unpushed_commits === 1) facts.push("1 commit on no remote");
  else if (typeof git.unpushed_commits === "number" && git.unpushed_commits > 1) facts.push(`${git.unpushed_commits} commits on no remote`);
  if (git.branch_exists === true) facts.push("branch kept");
  if (git.branch_exists === false) facts.push("branch gone");
  facts.push(git.pr === "open" ? "pull request open" : git.pr === "merged" ? "pull request merged" : git.pr === "closed" ? "pull request closed" : git.pr === "none" ? "no pull request" : "pull request unknown");
  return facts.join(", ");
}

/** `unpushed_sentence` (decision D5): `undefined` when there are none. */
export function unpushedSentence(count: number | null | undefined): string | undefined {
  if (typeof count !== "number" || count <= 0) return undefined;
  return count === 1 ? "1 commit on its branch is on no remote; the branch keeps it." : `${count} commits on its branch are on no remote; the branch keeps them.`;
}

const RECLAIM_SENTENCES: Record<string, string> = {
  removed: RECLAIM_REMOVED,
  "would-remove": RECLAIM_WOULD_REMOVE,
  "kept-dirty": RECLAIM_KEPT_DIRTY,
  "kept-holds-worktrees": RECLAIM_KEPT_HOLDS_WORKTREES,
  "kept-could-not-check": RECLAIM_KEPT_COULD_NOT_CHECK,
  "remove-failed": RECLAIM_REMOVE_FAILED,
  "timed-out": RECLAIM_TIMED_OUT,
  "kept-changed": RECLAIM_KEPT_CHANGED,
  "kept-busy": RECLAIM_KEPT_BUSY,
  "kept-could-not-lock": RECLAIM_KEPT_COULD_NOT_LOCK,
};

const REFUSAL_SENTENCES: Record<string, string> = {
  "agent-caller": REFUSED_AGENT_CALLER,
  "bad-request": REFUSED_BAD_REQUEST,
  "too-large": REFUSED_TOO_LARGE,
  unreadable: REFUSED_UNREADABLE,
  "incomplete-read": REFUSED_INCOMPLETE_READ,
  "not-listed": REFUSED_NOT_LISTED,
  ambiguous: REFUSED_AMBIGUOUS,
  "plain-agent": REFUSED_PLAIN_AGENT,
  "no-worktree": REFUSED_NO_WORKTREE,
  "not-linked-worktree": REFUSED_NOT_LINKED_WORKTREE,
  "branch-mismatch": REFUSED_BRANCH_MISMATCH,
  "not-owned": REFUSED_NOT_OWNED,
  "newer-run": REFUSED_NEWER_RUN,
  "owner-unconfirmed": REFUSED_OWNER_UNCONFIRMED,
  "still-in-use": REFUSED_STILL_IN_USE,
  "in-use-unknown": REFUSED_IN_USE_UNKNOWN,
  "not-recorded": REFUSED_NOT_RECORDED,
  "being-restored": REFUSED_BEING_RESTORED,
  "waiting-for-answer": REFUSED_WAITING_FOR_ANSWER,
};

/** `refusal_sentence`; a reason this app does not know shows the daemon's own words, escaped. */
function refusalText(refusal: Refusal): string {
  return REFUSAL_SENTENCES[refusal.reason] ?? displayValue(refusal.message);
}

/** `interrupted_cli::reclaim_message`: the sentence for a reclaim's outcome. */
export function reclaimMessage(outcome: ReclaimOutcome): string {
  if (outcome.refusal) return refusalText(outcome.refusal);
  if (outcome.verdict === "removed" && !outcome.recorded) return RECLAIM_NOT_RECORDED;
  return RECLAIM_SENTENCES[outcome.verdict] ?? displayValue(outcome.message);
}

/** Whether a dry run says the worktree would be removed: the only verdict Reclaim's confirm is offered for. */
export function wouldRemove(outcome: ReclaimOutcome): boolean {
  return outcome.verdict === "would-remove" && !outcome.refusal;
}

/** The TUI's `dismiss_message`: the sentence for a dismissal's outcome — a refusal of one of its ids, or whether anything was dismissed — then why a dismissal sent in batches stopped, when it did. */
export function dismissMessage(outcome: DismissOutcome): string {
  if (outcome.refusal) return refusalText(outcome.refusal);
  const refused = outcome.refused[0];
  const said = refused ? refusalText(refused.refusal) : outcome.dismissed.length === 0 && !outcome.dismissed_omitted ? NOTHING_DISMISSED : DISMISSED;
  return outcome.stopped ? `${said} ${dismissStoppedSentence(outcome.stopped)}` : said;
}

/** `dismiss_stopped_sentence`: why a dismissal sent in batches stopped. A refused batch was not dismissed; one whose daemon was replaced, or that got no answer, may have been. */
function dismissStoppedSentence(stopped: DismissStopped): string {
  const n = stopped.not_sent;
  const unsure = stopped.reason === "replaced" || stopped.reason === "failed";
  const [one, many] = unsure
    ? ["1 more item may not have been dismissed", "more items may not have been dismissed"]
    : ["1 more item was not dismissed", "more items were not dismissed"];
  const lead = n === 1 ? one : `${n} ${many}`;
  if (stopped.reason === "replaced") return `${lead}: ${DISMISS_STOPPED_REPLACED}`;
  if (stopped.reason === "failed") return `${lead}: ${DISMISS_STOPPED_FAILED}`;
  if (stopped.reason === "refused") return `${lead}. ${REFUSAL_SENTENCES[stopped.refusal ?? ""] ?? REFUSED_UNKNOWN}`;
  return `${lead}.`;
}

// ---------------------------------------------------------------------------
// PRD #1790 stage 3: restoring an agent (copies of `src/interrupted_work.rs`).
// ---------------------------------------------------------------------------

/** `restore_question`. */
export function restoreQuestion(name: string): string {
  return `Restore ${name} with its conversation?`;
}

/** `start_over_question`. */
export function startOverQuestion(name: string): string {
  return `Start ${name} over in this worktree, without its conversation?`;
}

/** `restored_sentence`. */
function restoredSentence(name: string): string {
  return `Restored ${name} with its conversation.`;
}

/** `waiting_sentence` (issue #3029): the answer of a restore or start-over whose agent waits at a question of its own. */
function waitingSentence(name: string): string {
  return `Started ${name}, and it is waiting for your answer in its pane, such as whether to trust its folder. Once you answer, the deck finishes bringing it back.`;
}

/** Issue #3029: an item's agent while the one started in its place waits at a question of its own. */
export const AGENT_WAITING = "Started again, and waiting for your answer in its pane.";

/** `agent_sentence`: {@link AGENT_WAITING}, or the agent's verdict. */
export function agentSentence(agent: ItemAgent): string {
  return agent.waiting ? AGENT_WAITING : restoreVerdictSentence(agent.restore);
}

/** `started_over_sentence`. */
function startedOverSentence(name: string): string {
  return `Started ${name} over in this worktree.`;
}

/*
 * PRD #1790 — the automatic restore's reasons, in the words both clients
 * show (`src/interrupted_work.rs`, word for word; CLAUDE.md rule 22).
 */
/** The deck stopped unexpectedly soon after it last restored agents, so it held. */
export const AUTO_RESTORE_HELD = "The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.";
/**
 * Bringing agents back after a restart is switched off.
 *
 * @public autoRestoreReasons.test.ts reads it by name (see the note above the Decision D2 words).
 */
export const AUTO_RESTORE_OFF = "Bringing agents back after a restart is switched off, so this agent was not brought back.";
/** An agent past the most the deck brings back on its own after a restart. */
export const AUTO_RESTORE_TOO_MANY = "The deck brings back at most 64 agents on its own after a restart, and this one is past that limit.";
/** The deck could not read its record of earlier restarts. */
export const AUTO_RESTORE_STORE_UNREADABLE = "The deck could not read its record of earlier restarts, so it does not bring agents back on its own. They are listed in Interrupted work.";
/** The config file exists and could not be read. */
export const AUTO_RESTORE_CONFIG_UNREADABLE = "The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. They are listed in Interrupted work.";
/**
 * How long until `list` (of the process `instance`) is read again, while it
 * will change by itself, as the TUI's `auto_restore_poll`: a second while the
 * daemon is still bringing agents back, five while all that is left is an
 * agent that waits for the person's answer (issue #3029), which can take
 * hours; `undefined` otherwise.
 */
export function restorePollMs(list: InterruptedList | undefined, instance: string | undefined): number | undefined {
  const auto = list?.auto_restore?.process === instance ? list?.auto_restore : undefined;
  if (auto?.phase === "planning" || auto?.phase === "running") return 1000;
  const waits = (auto?.outcomes ?? []).some((one) => one.outcome === "waiting")
    || (list?.items ?? []).some((item) => item.agents?.some((agent) => agent.waiting));
  return waits ? 5000 : undefined;
}
/** An agent from before the computer restarted. */
export const AUTO_RESTORE_COMPUTER_RESTARTED = "The computer restarted since this agent ran, so the deck did not bring it back.";
/** An agent whose command gives it a task, which an automatic restore would run again (review R1). */
export const AUTO_RESTORE_COMMAND_PROMPT = "The agent's command gives it a task or runs it without you, so the deck did not bring it back on its own: that would run the task again. Restore it yourself if you want it to.";
/** An agent the deck would start over without knowing its old process is gone (audit A4). */
export const AUTO_RESTORE_OLD_PROCESS_UNKNOWN = "The deck cannot tell whether this agent's old process is gone, so it did not start the agent over on its own. Start it over yourself once you know it has stopped.";
/** PRD #2828: an agent whose folder another account can change. Its outcome's message names the folder. */
export const AUTO_RESTORE_FOLDER_OPEN = "Another account on this computer can change the agent's folder, so the deck does not bring the agent back on its own. Restore it yourself, or close the folder to other accounts first.";
/** PRD #2828: a team's agent whose folder is on a disk where no team starts. Its outcome's message names the folder. */
export const RESTORE_TEAM_FOLDER = "The agent belongs to a team, and the deck starts no team on a disk that keeps no file permissions, such as FAT or exFAT. Move the project to a disk formatted with NTFS and start the team there.";
/** PRD #2828: an agent that did not run as administrator, left by a deck that does. */
export const AUTO_RESTORE_ELEVATED = "The deck runs as administrator, and as far as it knows this agent did not, so the deck does not bring it back on its own: it would run as administrator too. Restore it yourself if you want that.";
/** Issue #2780: an agent whose item was no longer listed when the automatic restore came to it. */
export const AUTO_RESTORE_NO_LONGER_LISTED = "It was no longer listed in Interrupted work when the deck came to bring it back, for example because it was dismissed in the meantime. If it is not running, start it again yourself in its folder.";
/**
 * A client's start the deck refuses while it brings that agent back itself.
 *
 * @public autoRestoreSentences.test.ts reads it by name (see the note above the Decision D2 words).
 */
export const AUTO_RESTORE_PENDING = "The deck is bringing this agent back after its restart.";
/** A saved workspace's start of an agent the deck already brought back (review R7). */
export const AUTO_RESTORE_ALREADY_BACK = "This agent is already back after the deck restarted.";
/** An item's details, under an agent the automatic restore started over. */
export const AUTO_RESTORE_OUTCOME_STARTED_OVER = "After the restart the deck started this agent over without its conversation.";
/** An item's details, under an agent the automatic restore did not bring back. */
export const AUTO_RESTORE_OUTCOME_NOT_RESTORED = "After the restart the deck did not bring this agent back on its own.";

const RESTORE_REASON_SENTENCES: Record<string, string> = {
  "agent-cannot-resume": "The agent cannot be restored with its conversation yet.",
  "no-session-id": "The deck does not know which conversation the agent was in.",
  "session-id-invalid": "The conversation id the deck holds for the agent is not one it can resume.",
  "no-launch-record": "The deck has no record of how the agent was started.",
  "ambiguous-record": "The deck's records do not say for certain how the agent was started.",
  "folder-moved": "The agent's folder was moved, is gone, or others can write to it.",
  "folder-unknown": "The deck does not know which folder the agent ran in.",
  "orchestration-later": "Orchestrations come back in a later version.",
  "clear-worker": "This worker starts fresh for each task and was between tasks, so it comes back in its team without its conversation.",
  "role-seat-unknown": "An older version of the deck started this team member without recording its role, so it cannot come back in its team.",
  "default-shell": "The pane ran a shell, not an agent, so there is no conversation to restore.",
  "incomplete-read": "The deck could not read its whole work journal or all its records of how agents were started.",
  "not-interrupted": "The restart did not stop this agent.",
  "not-resumed": "The deck tried to restore the agent's conversation and could not.",
  "old-process-unknown": "The deck cannot tell whether this agent's old process is gone, for example because an older version of the deck started it.",
  restored: "The deck already brought this agent back.",
  "auto-held": AUTO_RESTORE_HELD,
  "auto-off": AUTO_RESTORE_OFF,
  "auto-too-many": AUTO_RESTORE_TOO_MANY,
  "auto-store-unreadable": AUTO_RESTORE_STORE_UNREADABLE,
  "auto-config-unreadable": AUTO_RESTORE_CONFIG_UNREADABLE,
  "command-prompt": AUTO_RESTORE_COMMAND_PROMPT,
  "folder-missing": "The agent's folder is not on disk.",
  "folder-unsafe": "Another account could change the agent's folder, or the path to it.",
  "session-in-use": "Another agent is, or may be, in the agent's conversation.",
  // PRD #1790 PR C: a forecast for an agent its card warns about.
  "outside-launcher": "It was not started through the deck's launcher.",
  "folder-open": AUTO_RESTORE_FOLDER_OPEN,
  "team-folder": RESTORE_TEAM_FOLDER,
  "folder-on-network": "The agent's folder is on the network, and on Windows the deck does not bring an agent back there.",
  "auto-elevated": AUTO_RESTORE_ELEVATED,
  "idle-instance": "This on-demand worker was idle, and a restart brings back only the ones that were not.",
};
const RESTORE_REASON_UNKNOWN = "The agent cannot be restored.";

/** One outcome of the daemon's automatic restore, as the notice and an item's details read it. */
export interface AutoOutcome { attempt: string; name?: string; outcome: string; reason?: string; message?: string }

/**
 * `auto_outcome_reason`: why an automatic outcome started its agent over or
 * left it — the sentence of its reason code when this app knows the code,
 * else the daemon's own message, else none (review R12).
 */
export function autoOutcomeReason(outcome: AutoOutcome): string | undefined {
  if (outcome.outcome === "restored" || outcome.outcome === "waiting") return undefined;
  const code = outcome.reason;
  // The daemon's own words name the folder.
  if ((code === "folder-open" || code === "team-folder") && outcome.message !== undefined) return displayValue(outcome.message);
  let known: string | undefined;
  if (code === "computer-restarted") known = AUTO_RESTORE_COMPUTER_RESTARTED;
  else if (code === "old-process-unknown") known = AUTO_RESTORE_OLD_PROCESS_UNKNOWN;
  else if (code === "no-longer-listed") known = AUTO_RESTORE_NO_LONGER_LISTED;
  else if (code !== undefined && code !== "unknown" && Object.hasOwn(RESTORE_REASON_SENTENCES, code)) known = RESTORE_REASON_SENTENCES[code];
  else if (code !== undefined && code !== "unknown" && Object.hasOwn(RESTORE_REFUSAL_SENTENCES, code)) known = RESTORE_REFUSAL_SENTENCES[code];
  if (known !== undefined) return known;
  if (outcome.message !== undefined) return displayValue(outcome.message);
  return code === undefined ? undefined : RESTORE_REASON_UNKNOWN;
}

/** `auto_outcome_detail`: the line an item's details show under an agent the automatic restore started over or left, and why. */
export function autoOutcomeDetail(outcomes: readonly AutoOutcome[] | undefined, attempt: string): string | undefined {
  const outcome = outcomes?.find((one) => one.attempt === attempt);
  if (outcome === undefined) return undefined;
  const label = outcome.outcome === "started_over" ? AUTO_RESTORE_OUTCOME_STARTED_OVER : outcome.outcome === "not_restored" ? AUTO_RESTORE_OUTCOME_NOT_RESTORED : undefined;
  if (label === undefined) return undefined;
  const why = autoOutcomeReason(outcome);
  return why === undefined ? label : `${label} ${why}`;
}

/** `restore_reason_sentence`: a reason of a newer daemon's reads as unknown. */
export function restoreReasonSentence(reason: string | undefined): string {
  return (reason !== undefined && Object.hasOwn(RESTORE_REASON_SENTENCES, reason) ? RESTORE_REASON_SENTENCES[reason] : undefined) ?? RESTORE_REASON_UNKNOWN;
}

/** `restore_verdict_sentence`. */
export function restoreVerdictSentence(verdict: RestoreVerdict): string {
  if (verdict.kind === "resume") return RESTORE_VERDICT_RESUME;
  if (verdict.kind === "start_over") return `${restoreReasonSentence(verdict.reason)} It can be started again without it: ${START_OVER}.`;
  if (verdict.kind === "none") return restoreReasonSentence(verdict.reason);
  return RESTORE_REASON_UNKNOWN;
}

const RESTORE_REFUSAL_SENTENCES: Record<string, string> = {
  "agent-caller": "Refused: this request came from an agent in a deck pane, and restoring agents is left to the person. Do it from the deck or from a terminal.",
  "bad-request": "Refused: name the agent to start over.",
  unsupported: "Refused: the deck cannot restore agents on this system.",
  unreadable: REFUSED_UNREADABLE,
  "incomplete-read": "Refused: the deck could not read its whole work journal or all its records of how agents were started, so it cannot be sure how the agent was started.",
  "not-listed": REFUSED_NOT_LISTED,
  ambiguous: REFUSED_AMBIGUOUS,
  "not-an-agent": "Refused: that agent is not one of this item's.",
  "not-restorable": "Refused: this agent cannot be brought back that way. Show the item to see what it offers.",
  "ambiguous-record": "Refused: the deck's records do not say for certain how the agent was started.",
  "no-launch-record": "Refused: the deck has no record of how the agent was started.",
  "folder-moved": "Refused: the agent's folder was moved away, or its path now leads to a different folder.",
  "folder-unknown": "Refused: the deck does not know which folder the agent ran in.",
  "folder-missing": "Refused: the agent's folder is not on disk.",
  "folder-unsafe": "Refused: another account could change the agent's folder, or the path to it.",
  "folder-open": AUTO_RESTORE_FOLDER_OPEN,
  "team-folder": RESTORE_TEAM_FOLDER,
  "folder-on-network": "Refused: the agent's folder is on the network, and on Windows the deck does not bring an agent back there. Start the agent again yourself in that folder, or move the project to a disk of this computer.",
  "no-session-id": "Refused: the deck does not know which conversation the agent was in.",
  "session-id-invalid": "Refused: the conversation id the deck holds for the agent is not one it can resume.",
  "still-running": "Refused: the agent's old process, or a process it started, is still running. Stop it first, so two agents do not write to one conversation.",
  "old-process-unknown": "Refused: the deck cannot tell whether the agent's old process is gone: an older version of the deck started it, or the system did not let the deck look. Start it over instead.",
  "already-restoring": "Refused: this agent is already being restored or started over.",
  "shutting-down": "Refused: the deck is shutting down or restarting.",
  "spawn-failed": "Refused: the deck could not start the agent.",
  "not-resumed": "The agent started but did not come back into its conversation, so the deck stopped it before sending it anything. You can start it over in this worktree instead.",
  "startup-question": "The agent asked you something as it started, such as whether to trust its folder, and ended before its conversation came back. Nothing was sent to it. Try again, and answer the question in its pane.",
  "task-unsafe": "Refused: the saved task file cannot be trusted (it is a link, not a plain file, another account's, open to other accounts, or too large).",
  "no-saved-task": "Refused: the unit's saved task is not there.",
  "team-brief": "Refused: the team's lead was not started.",
  "session-in-use": "Refused: another agent the deck runs is in this conversation now, or is being restored into it, or an agent the deck could not confirm it stopped may be in it, so two agents would write to one conversation.",
  "too-many-pending": "Refused: too many restores are waiting for their agents to start. Try again in a minute.",
  "bad-selection": "Refused: the request named an agent twice, named too many agents, or used an id that is too long.",
  "command-prompt": "Refused: the agent's command gives it a task or runs it without you, so the deck does not bring it back on its own. Restore it yourself if you want that task run again.",
  "command-reopens": "Refused: the agent's command reopens an earlier conversation, so starting it over would not start fresh. Start it yourself without that option.",
  "program-not-started": "The deck could not start the agent's program: it may be missing, moved or blocked. The agent's conversation is kept. Once the program starts in a terminal again, try again here.",
  "not-fresh": "The deck could not confirm that the agent started a new conversation rather than its old one, so it stopped the agent before sending it anything.",
  "not-stopped": "The deck stopped the agent it had just started, but could not confirm that all of it stopped. Make sure it is not running before you try again.",
  "pr-open": "Refused: its branch has an open pull request, and starting the agent over would repeat its task beside it. Restore it with its conversation instead, or close the pull request first.",
  "directory-in-use": "Refused: newer work is running in this agent's folder now. Stop it first, so two agents do not work in one folder.",
  "note-refused": "Refused: the deck's inbox cannot take the restart note now, so nothing was started. Try again in a minute.",
  "note-not-delivered": "The agent came back into its conversation, but the deck could not give it its restart note, so it stopped the agent again. The item is still listed; try again.",
  "task-not-delivered": "The agent started over, but the deck could not give it its saved task, so it stopped the agent again. The item is still listed; try again.",
  "not-recorded": "The agent started, but the deck could not record it in its work journal, so it stopped the agent again. The item is still listed; try again.",
  "restore-busy": "Refused: another restore or start over is in progress. Try again in a moment.",
  "team-not-approved": "Refused: the lead's team cannot be used.",
};

/** `restore_refusal_sentence`: a refusal of a newer daemon's reads as {@link REFUSED_UNKNOWN}. */
export function restoreRefusalSentence(reason: string): string {
  return (Object.hasOwn(RESTORE_REFUSAL_SENTENCES, reason) ? RESTORE_REFUSAL_SENTENCES[reason] : undefined) ?? REFUSED_UNKNOWN;
}

/** The name the restore question uses for an agent: its own, or its item's. */
export function agentName(agent: ItemAgent, item: InterruptedItem): string {
  return agent.name ? displayValue(agent.name) : itemName(item);
}

/** Whether a verdict offers a choice in the question: a resume, or a start-over. */
export function offersChoice(verdict: RestoreVerdict): boolean {
  return verdict.kind === "resume" || verdict.kind === "start_over";
}

/** PRD #2828 — whether nobody can bring the agent back in its folder: a team's on a FAT disk, or any on the network. */
const refusedForAll = (verdict: RestoreVerdict): boolean => verdict.kind === "none" && (verdict.reason === "team-folder" || verdict.reason === "folder-on-network");

/**
 * `offers_restore`: whether Restore is offered for `item`. It lists an agent,
 * and not one nobody can bring back in its folder with no other agent to bring
 * back or start over. For any other agent that cannot come back, the question
 * says why.
 */
export function offersRestore(item: InterruptedItem | undefined): boolean {
  const verdicts = item?.agents?.map((agent) => agent.restore) ?? [];
  return verdicts.length > 0 && (verdicts.some(offersChoice) || !verdicts.some(refusedForAll));
}

/**
 * The agent the restore question asks about, as the TUI picks it: the item's
 * first agent that is offered a choice, else its first agent; `undefined`
 * for an item from a daemon that lists no agents.
 */
export function restoreAgent(item: InterruptedItem): ItemAgent | undefined {
  return item.agents?.find((agent) => !agent.waiting && offersChoice(agent.restore)) ?? item.agents?.[0];
}

/** `restore_refusal_text`: the shared sentence for the refusal's code, or the daemon's own words, escaped, for a code this app does not know and for a team's lead, whose message ends with the reason and what to do about it (PRD #2828). */
function restoreRefusalText(refused: RestoreRefused): string {
  if (refused.reason === "team-brief" || refused.reason === "team-not-approved") return displayCut(refused.message, MAX_MESSAGE_CHARS);
  return Object.hasOwn(RESTORE_REFUSAL_SENTENCES, refused.reason) ? RESTORE_REFUSAL_SENTENCES[refused.reason] : displayValue(refused.message);
}

/** `restore_git_note`: {@link RESTORE_PR_OPEN} when the item's branch has an open pull request. */
export function restoreGitNote(git: InterruptedGitFacts | null | undefined): string | undefined {
  return git?.pr === "open" ? RESTORE_PR_OPEN : undefined;
}

/**
 * The TUI's sentence for a restore's answer: `interrupted_cli::render_restore`'s
 * lines, what it prints and then what it warns, on one line. `item` is the item
 * restored: a refused agent is named as its question named it, not by its id.
 */
export function restoreMessage(outcome: RestoreOutcome, item?: InterruptedItem): string {
  const said: string[] = [];
  const warned: string[] = [];
  for (const attempt of outcome.would_restore ?? []) said.push(`${RESTORE_WOULD} ${displayValue(attempt)}`);
  const note = restoreGitNote(outcome.git);
  if (note) said.push(note);
  for (const agent of outcome.restored) {
    said.push(restoredSentence(displayValue(agent.name ?? "")), `${LABEL_ATTEMPT}: ${displayValue(agent.attempt)}`);
    if (!agent.first_message_posted) warned.push(RESTART_NOTE_NOT_SENT);
    if (!agent.recorded) warned.push(RESTORE_NOT_RECORDED);
  }
  const waiting = outcome.waiting ?? [];
  for (const agent of waiting) said.push(waitingSentence(displayValue(agent.name ?? "")), `${LABEL_ATTEMPT}: ${displayValue(agent.attempt)}`);
  for (const refused of outcome.refused) {
    const agent = item?.agents?.find(({ attempt }) => attempt === refused.attempt);
    const who = item && agent ? agentName(agent, item) : typeof refused.attempt === "string" ? displayValue(refused.attempt) : undefined;
    warned.push(who === undefined ? restoreRefusalText(refused) : `${who}: ${restoreRefusalText(refused)}`);
  }
  const acted = outcome.restored.length > 0 || waiting.length > 0 || (outcome.would_restore?.length ?? 0) > 0;
  if (!acted && outcome.refused.length === 0) warned.push(NOTHING_RESTORED);
  return [...said, ...warned].join(" ");
}

/** The TUI's sentence for a start-over's answer (`interrupted_cli::render_start_over`). */
export function startOverMessage(outcome: StartOverOutcome): string {
  if (outcome.refused) return restoreRefusalText(outcome.refused);
  if (outcome.would_start) {
    const note = restoreGitNote(outcome.git);
    return note ? `${START_OVER_WOULD} ${note}` : START_OVER_WOULD;
  }
  if (outcome.waiting) return waitingSentence(displayValue(outcome.waiting.name ?? ""));
  const agent = outcome.started;
  if (!agent) return NOTHING_RESTORED;
  const lines = [startedOverSentence(displayValue(agent.name ?? ""))];
  if (!agent.first_message_posted) lines.push(SAVED_TASK_NOT_SENT);
  if (!agent.recorded) lines.push(RESTORE_NOT_RECORDED);
  return lines.join(" ");
}

/**
 * `restored_cleanly`: whether a restore or start-over brought its agents back
 * with nothing left to tell — none refused, each given its first message and
 * recorded. The dialog then closes on the dashboard that shows the agent, as
 * the TUI's overlay does.
 */
export function restoredCleanly(started: readonly RestoredAgent[], refused: boolean): boolean {
  return !refused && started.length > 0 && started.every((agent) => agent.first_message_posted === true && agent.recorded === true);
}

// ---------------------------------------------------------------------------
// Escaping (`untrusted_text::escape_control_and_bidi`, `display_value`).
// ---------------------------------------------------------------------------

function isControl(code: number): boolean {
  return code <= 0x1f || (code >= 0x7f && code <= 0x9f);
}

function isBidiFormat(code: number): boolean {
  return (code >= 0x202a && code <= 0x202e) || (code >= 0x2066 && code <= 0x2069) || code === 0x200e || code === 0x200f || code === 0x061c;
}

/**
 * `escape_control_and_bidi`: every control and bidi formatting character
 * written as its escape (`\u{1b}`, `\u{202e}`, `\n`), as the CLI and the TUI
 * show it, so none can reorder the text around it or break a line. A line or
 * paragraph separator (`U+2028`, `U+2029`), which a browser breaks a line on,
 * is escaped too.
 */
export function escapeControlAndBidi(value: string): string {
  let out = "";
  for (const ch of value) {
    const code = ch.codePointAt(0) ?? 0;
    if (isControl(code)) {
      out += ch === "\t" ? "\\t" : ch === "\n" ? "\\n" : ch === "\r" ? "\\r" : `\\u{${code.toString(16)}}`;
    } else if (isBidiFormat(code) || code === 0x2028 || code === 0x2029) {
      out += `\\u{${code.toString(16)}}`;
    } else {
      out += ch;
    }
  }
  return out;
}

/** `display_value`: a Windows path in its ordinary spelling, escaped, and cut to {@link MAX_SHOWN_CHARS} characters, ending in `…` when it was. */
export function displayValue(value: string | null | undefined): string {
  return displayCut(value, MAX_SHOWN_CHARS);
}

function displayCut(value: string | null | undefined, max: number): string {
  const chars = [...escapeControlAndBidi(plainPath(value ?? ""))];
  return chars.length > max ? `${chars.slice(0, max).join("")}…` : chars.join("");
}

/**
 * A report body's lines as the TUI shows them: tabs as spaces and each line
 * escaped. The daemon frames a body as untrusted text an agent wrote; it is
 * shown as framed.
 */
export function reportLines(body: string): string[] {
  return body.replace(/\r\n/g, "\n").split("\n").map((line) => escapeControlAndBidi(line.replace(/\t/g, " ")));
}

// ---------------------------------------------------------------------------
// The list, as the TUI shows it.
// ---------------------------------------------------------------------------

/** The items in the order shown: work (units and orchestrations) first, then plain agents ("Other agents", decision D1), each as the daemon listed it. */
export function orderedItems(list: InterruptedList | undefined): InterruptedItem[] {
  if (!list) return [];
  return [...list.items.filter((item) => item.kind !== "agent"), ...list.items.filter((item) => item.kind === "agent")];
}

/** How many items the daemon listed, those it left out included. */
export function listedCount(list: InterruptedList | undefined): number {
  return list ? list.items.length + (list.omitted ?? 0) : 0;
}

/** Whether a daemon's list names work or, being incomplete, may hold work it could not read: what draws its banner. */
export function mayHaveInterrupted(list: InterruptedList | undefined): boolean {
  return listedCount(list) > 0 || list?.incomplete === true;
}

/**
 * PR #2431 review — the item an item's details show: the show's answer when
 * there is one, with the Git facts the list read, since a show answers its
 * item without them. The TUI's details keep them the same way.
 */
export function detailsItem(shown: InterruptedItem | undefined, listed: InterruptedItem | undefined): InterruptedItem | undefined {
  if (!shown) return listed;
  return shown.git || !listed?.git ? shown : { ...shown, git: listed.git };
}

/** An item's name, or its branch, or its id, escaped. */
export function itemName(item: InterruptedItem): string {
  return displayValue(item.name ?? item.branch ?? item.id);
}

/** The label of an item's directory: a plain agent's is a folder the deck did not create. */
export function directoryLabel(item: InterruptedItem): string {
  return item.kind === "agent" ? LABEL_FOLDER : LABEL_WORKTREE;
}

/** "Last entry: <kind>, <time>". */
export function lastEntryLine(item: InterruptedItem): string {
  return `${LABEL_LAST_ENTRY}: ${displayValue(item.last_entry.kind)}, ${formatTime(item.last_entry.ts_ms)}`;
}

/** "Progress: …". */
export function progressFact(item: InterruptedItem): string {
  return `${LABEL_PROGRESS}: ${displayValue(progressLine(item.progress))}`;
}
