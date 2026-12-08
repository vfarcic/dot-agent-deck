import { useCallback, useEffect, useRef, useState } from "react";
import { ownWorkTicket, shownDialogSlot } from "./shownDialogs";

/**
 * PRD #1885 — the desktop half of the trust prompt, `Review project commands`.
 *
 * Before the app starts an orchestration from a project's config (the New
 * agent dialog's orchestration launch and the Runs screen's Activate), it asks
 * the deck that launch goes to whether the orchestration's commands and
 * prompts are approved as they now read. An approved, unchanged one starts as
 * before, with no dialog. Otherwise the review dialog shows what would run and
 * starts nothing while it is open: **Approve and start** approves exactly the
 * text shown (its digest goes back to the deck, which refuses if the config
 * changed meanwhile) and then starts it; **Cancel** starts and stores nothing.
 *
 * The words are the TUI's (`src/trust_prompt.rs`, CLAUDE.md rule 22), and a
 * Rust test in `desktop/src-tauri/src/trust_review.rs` reads this file to keep
 * them so. Every piece of config text arrives already escaped by the bridge
 * (control characters and bidi overrides shown as their escapes), and the
 * dialog renders it as plain text.
 */

/** The dialog's title, the TUI prompt's. */
export const TRUST_TITLE = "Review project commands";
/** What it says of an orchestration nothing was ever approved for. */
export const NOT_APPROVED_BEFORE = "not approved before";
/** What it says of one whose approved text changed. */
export const CHANGED_SINCE_APPROVAL = "changed since you approved it";
/** The sentence above the roles, the TUI prompt's. */
export const TRUST_INTRO = "Starting it runs these commands and gives these prompts to its agents. Approve only what you trust.";
/**
 * The sentence above the roles in the review after a role-commands save
 * (issue #824), whose Approve starts nothing: approving is what lets a later
 * start run them.
 */
export const TRUST_INTRO_APPROVE_ONLY = "Approving lets the next start of this orchestration run these commands and give these prompts to its agents. Approve only what you trust.";
/** The approve button, the TUI's `a approve and start`. */
export const APPROVE_AND_START = "Approve and start";
/** The approve button while the approval is under way. */
export const APPROVING = "Approving…";
/** What the dialog says when the config changed while it was being shown. */
export const TRUST_TEXT_CHANGED_NOTICE = "The project's commands or prompts changed while they were shown, so nothing was approved. This is the new text: review it again.";
/** What voice's approve answers with no review open. */
export const NO_REVIEW_OPEN = "No project commands are waiting for review.";
/** What voice's "start it" answers while a review is open over the New agent form. */
export const REVIEW_FIRST = "Nothing was started: review the project commands first — approve them, or cancel.";
/** What voice's approve answers while an approval is already under way. */
export const REVIEW_APPROVING = "Those project commands are already being approved.";
/**
 * What voice's approve answers when the review on screen is not the one the
 * words were spoken against: it was cancelled and another opened, or its text
 * changed and was shown again, while the words were spoken or after.
 */
export const REVIEW_CHANGED = "Nothing was approved: the project commands on screen changed around the time you spoke. Review them, then approve again.";
/** What voice's approve answers when something is drawn over the review. */
export const REVIEW_COVERED = "Nothing was approved: something is open over the project commands review.";
/** Shown in the dialog while an approval is on its way to the deck. */
export const APPROVAL_IN_FLIGHT_NOTE = "The approval has been sent to the daemon. Cancel now and nothing starts, but the daemon may still record the approval.";
/**
 * Said when the Runs screen's review closes because the selected deck changed
 * under it before Approve and start was pressed. Once it was pressed the
 * approval may already be on the deck: `reviewDeckChangedNotice` says that.
 */
export const REVIEW_DECK_CHANGED = "The project commands review was closed because the selected daemon changed. Nothing was approved or started.";

/**
 * Issue #2330 — a review the deck ASKED for: it refused to start an
 * orchestration (an agent's dispatch, a restart, a schedule firing) because it
 * is not approved as its config now reads, and every attached client shows the
 * review. Approving records the approval and starts nothing here: the refused
 * attempt starts when whoever made it tries again. Deny declines it.
 */
/** The sentence such a review starts with, the TUI's. */
export const REQUEST_INTRO = "The deck refused to start this orchestration because it is not approved as its config now reads. Approve it to let the same attempt start when it is retried.";
/** The label of what asked, the TUI's. */
export const ASKED_BY_LABEL = "Asked by";
/** The approve button of a review the deck asked for (the TUI's `a approve`). */
export const APPROVE = "Approve";
/** The decline button of a review the deck asked for (the TUI's `Esc deny`). */
export const DENY = "Deny";
/** The cancel button of a review the user opened. */
export const CANCEL = "Cancel";
/**
 * How long a review the deck opened on its own ignores `Esc` after it is
 * drawn, so a key the user was already typing elsewhere cannot answer it — the
 * star reminder's guard, and the TUI's (`REQUEST_KEYS_ARM`).
 */
export const REQUEST_KEYS_ARM_MS = 400;

/** What the app says once a request's text is approved, the TUI's status line. */
export function requestApprovedNotice(orchestration: string, askedBy: string): string {
  return `Approved orchestration '${orchestration}'. It starts when ${askedBy} tries again.`;
}

/** What the app says once a request is declined, the TUI's status line. */
export function requestDeniedNotice(orchestration: string): string {
  return `Declined orchestration '${orchestration}'. The deck will not ask about this text again until it restarts.`;
}

/** What the app says when a request's review closes because another client, the CLI or a config change settled it, the TUI's status line. */
export function requestAnsweredElsewhereNotice(orchestration: string): string {
  return `The approval request for orchestration '${orchestration}' was answered elsewhere.`;
}

/**
 * Issue #2511 — the marker saying requests are waiting while something the user
 * is in holds their review back, the TUI's words (`approvals_waiting_label` in
 * `src/trust_prompt.rs`).
 */
export function approvalsWaitingLabel(count: number): string {
  return count === 1 ? "1 approval waiting" : `${count} approvals waiting`;
}

/** The marker's second word, saying what clicking it does. */
export const REVIEW_WAITING = "Review";

/** What voice's "show the approval" answers with no request waiting. */
export const NO_APPROVAL_WAITING = "No approval is waiting.";

/** The deck a review is for, as the dialog labels it. */
export const DECK_LABEL = "Daemon";
/** A role's `start` flag, in the TUI prompt's words (`src/trust_prompt.rs`). */
export const START_LABEL = "start";
export const START_TRUE = "true — the orchestration starts with this role";
export const START_FALSE = "false";
/** A role's `clear` flag, in the TUI prompt's words. */
export const CLEAR_LABEL = "clear";
export const CLEAR_TRUE = "true — restarted before each task";
export const CLEAR_FALSE = "false — keeps running between tasks";

/** The deck's refusal codes this flow reads (`src/daemon_protocol.rs`). */
const NOT_APPROVED_CODE = "not-approved";
export const TRUST_TEXT_CHANGED_CODE = "trust-text-changed";

/** One role as the dialog shows it. Every string but `edit`'s is already escaped. */
export interface ProjectTrustRole {
  name: string;
  /** `changed` or `new` relative to the stored approval. */
  change?: "changed" | "new";
  command: string;
  agent?: string;
  /** The role's `start` flag: the orchestration starts with this role. */
  start: boolean;
  /** The role's `clear` flag: its agent is restarted before each task. */
  clear: boolean;
  /** One string per line. */
  description?: string[];
  /** One string per line. */
  prompt?: string[];
  /** Issue #824: the role as the role-commands editor edits it, NOT escaped (`DesktopRoleEditable`). */
  edit?: RoleEditable;
}

/**
 * Issue #824 — one role's name and command exactly as the config holds them,
 * beside the escaped twins the dialog shows. Escaping cannot be undone (a tab
 * and a literal backslash-t show the same), so the role-commands editor edits
 * and sends these, never the display strings.
 */
export interface RoleEditable {
  /** The name the config spells: the identity a save names. Never rendered. */
  name: string;
  /**
   * The command as the config spells it, when it can be shown as written:
   * absent when it holds a line break, another control character than tab
   * or a text-direction character, and such a role is edited in the file.
   */
  command?: string;
}

/** The deck's view of one orchestration's commands and prompts. */
export interface ProjectTrustView {
  project: string;
  /** The directory the config was read from, when it is not `project`. */
  configDir?: string;
  orchestration: string;
  state: "approved" | "never_approved" | "changed";
  roles: ProjectTrustRole[];
  removedRoles: string[];
  /** The digest of exactly this text, which an approval carries back. */
  digest: string;
  /**
   * The config revision of the bytes this text was read from. A launch after
   * approving this text uses it, so text re-shown after a change starts
   * against its own revision rather than the one listed before the change.
   */
  configRevision?: string;
}

/** The bridge's answer (`DesktopProjectTrust` in `trust_review.rs`). */
export type ProjectTrust = ({ kind: "review" } & ProjectTrustView) | { kind: "unsupported"; reason: string };

/** Which orchestration of which project, on which deck. `deckId` absent is the selected deck (the Runs screen's launch). */
export interface ProjectTrustTarget {
  deckId?: string;
  path: string;
  orchestration: string;
}

/** The two runtime calls the review needs. Optional on the runtime, and a runtime without them starts nothing. */
export interface ProjectTrustRuntime {
  projectTrustState?: (target: ProjectTrustTarget) => Promise<ProjectTrust>;
  approveProjectTrust?: (target: ProjectTrustTarget, digest: string) => Promise<ProjectTrust>;
}

/** A start the deck refused because the orchestration is not approved: the race the review re-shows for. */
export function isNotApproved(message: string): boolean {
  return message.includes(`${NOT_APPROVED_CODE}:`);
}

/** An approval the deck refused because the text changed since it was shown. */
function isTrustTextChanged(message: string): boolean {
  return message.includes(TRUST_TEXT_CHANGED_CODE);
}

/** The state line's words for `view`, the TUI prompt's. */
export function trustStateWords(view: Pick<ProjectTrustView, "state">): string {
  if (view.state === "never_approved") return NOT_APPROVED_BEFORE;
  if (view.state === "changed") return CHANGED_SINCE_APPROVAL;
  return "approved";
}

const RUNTIME_CANNOT_REVIEW = "Nothing was started: this app cannot review the orchestration's commands and prompts here.";

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * What asking first decided. `review` means the dialog is now showing, and
 * nothing has started. `approved` carries the deck's view it answered with,
 * whose `configRevision` is the revision of the text it found approved: a
 * caller that resolved the project earlier launches with that one (issue
 * #824 re-review R1), since a save may have moved the file since.
 */
export type TrustCheck = { kind: "approved"; view: ProjectTrustView } | { kind: "review" } | { kind: "refused"; reason: string };

/** What starts once the shown text is approved: given the deck's view of what it approved. */
export type ApprovedStart = (approved: ProjectTrustView) => Promise<void> | void;

/** Issue #2330 — the deck's own request a review answers: its number on that deck, and what asked. */
interface ReviewRequest {
  id: number;
  askedBy: string;
}

/** How a review is shown: the deck's name, and the deck's request when the deck asked for it. */
export interface ReviewDisplay {
  deckName?: string;
  request?: ReviewRequest;
  /**
   * Issue #824 — the review the role-commands editor offers after a save:
   * approving records the approval and starts nothing, so its button is
   * Approve rather than Approve and start.
   */
  approveOnly?: boolean;
}

/** The review on screen: what it shows, and what approving it starts. */
export interface ShownReview {
  /** This review's own number, never reused: what an approval is bound to. */
  id: number;
  target: ProjectTrustTarget;
  /** The deck's name, shown so the user knows which deck they approve on. */
  deckName?: string;
  /** Issue #2330 — set when the deck asked for this review: Deny declines the request, and approving starts nothing. */
  request?: ReviewRequest;
  /** Issue #824 — approving starts nothing: the role-commands editor's review after a save. */
  approveOnly?: boolean;
  view: ProjectTrustView;
  start: ApprovedStart;
  busy: boolean;
  error?: string;
  notice?: string;
}

/**
 * The identity of exactly the review on screen: its number and the digest of
 * the text it shows. An approval spoken or clicked against one token approves
 * nothing once the token on screen is another — the review was cancelled and
 * another opened, or its text changed and was shown again.
 */
export function reviewToken(review: Pick<ShownReview, "id" | "view">): string {
  return `${review.id}:${review.view.digest}`;
}

/**
 * What the Runs screen says when `review` closes because the selected deck
 * changed. Before Approve and start was pressed, nothing was approved or
 * started. While the approval is on its way (`busy`), nothing starts either,
 * but the deck it was sent to may still record it — so the sentence names
 * that deck, and its `detail` gives the command that takes the approval back
 * (a detail, because the toast clips its sentence and a clipped command is no
 * use).
 */
export function reviewDeckChangedNotice(review: Pick<ShownReview, "busy" | "deckName"> & { view: Pick<ProjectTrustView, "project" | "orchestration"> }): { message: string; detail?: string } {
  if (!review.busy) return { message: REVIEW_DECK_CHANGED };
  const deck = review.deckName === undefined ? "the daemon it was sent to" : `daemon ${review.deckName}`;
  return {
    message: `The project commands review was closed because the selected daemon changed. Nothing was started, but the approval already sent may still be recorded on ${deck}`,
    detail: `to undo it, run dot-agent-deck trust revoke ${review.view.project} --orchestration ${review.view.orchestration} on that daemon's host`,
  };
}

/** Numbers every review the app shows, so no two share a token. */
let reviewsShown = 0;

/**
 * The one review the app can show at a time, for voice's `approve_project_commands`:
 * the dialog publishes its token and its approve while it is on screen, and
 * the voice surface reads the token when an utterance is DECLARED. One at a
 * time because the dialog is modal.
 */
interface PublishedReview {
  token: string;
  approve: () => string | undefined;
}
const slot = shownDialogSlot<PublishedReview>("trustReview");

/** The token of the review on screen, or `undefined` with none (read when an utterance is declared; voice is told each change as it is published, `lib/shownDialogs.ts`). */
export function shownReviewToken(): string | undefined {
  return slot.shown()?.token;
}

/**
 * Voice's approve: approve the review on screen when it is the one `declared`
 * names — the token read when the utterance was declared — or say why not. An
 * utterance declared with no review open (`undefined`) approves nothing either.
 */
export function approveShownReview(declared: string | undefined): string | undefined {
  const published = slot.shown();
  if (!published) return NO_REVIEW_OPEN;
  if (declared !== published.token) return REVIEW_CHANGED;
  return published.approve();
}

/** Publish the review on screen; answers the unpublish, which only takes back its own. */
export function publishReview(review: PublishedReview): () => void {
  return slot.publish(review);
}

/**
 * The review flow, for a screen that starts orchestrations.
 *
 * `check(target, start)` asks the deck first. It answers `approved` (the caller
 * starts, exactly as before), `refused` with the sentence to show (the deck is
 * older than this app, or the question failed), or `review`: the dialog is now
 * showing, nothing has started, and `start` runs only after the user's Approve
 * and start has been recorded by the deck — given the deck's view of what it
 * approved, whose `configRevision` is the one to launch with. Cancel drops it:
 * nothing is started and nothing is stored. A caller whose start the deck
 * still refused with `not-approved` (the config changed between the check and
 * the start) calls `check` again, which shows the new text.
 *
 * **The commit point is the start, not the approval.** Cancel stays available
 * while an approval is on its way to the deck, and the dialog says so: a
 * cancelled, replaced or unmounted review starts nothing when the deck's answer
 * arrives, although the deck may already have recorded the approval. Every
 * continuation checks that the review it was asked for is still the one shown.
 */
export function useProjectTrustReview(runtime: ProjectTrustRuntime) {
  const [shown, setShown] = useState<ShownReview>();
  /* The review on screen, written synchronously with every change, so a
     continuation that resumes after an await reads what is shown NOW rather
     than what the last render saw. */
  const active = useRef<ShownReview | undefined>(undefined);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      active.current = undefined;
    };
  }, []);

  const show = useCallback((next: ShownReview | undefined) => {
    active.current = next;
    if (mounted.current) setShown(next);
  }, []);

  const check = useCallback(async (target: ProjectTrustTarget, start: ApprovedStart, display?: ReviewDisplay): Promise<TrustCheck> => {
    if (!runtime.projectTrustState || !runtime.approveProjectTrust) return { kind: "refused", reason: RUNTIME_CANNOT_REVIEW };
    let answer: ProjectTrust;
    try {
      answer = await runtime.projectTrustState(target);
    } catch (cause) {
      return { kind: "refused", reason: `Nothing was started: the orchestration's approval could not be checked (${messageOf(cause)}).` };
    }
    if (answer.kind === "unsupported") return { kind: "refused", reason: answer.reason };
    const { kind: _kind, ...view } = answer;
    if (view.state === "approved") return { kind: "approved", view };
    if (!mounted.current) return { kind: "refused", reason: RUNTIME_CANNOT_REVIEW };
    reviewsShown += 1;
    show({ id: reviewsShown, target, ...(display?.deckName === undefined ? {} : { deckName: display.deckName }), ...(display?.request === undefined ? {} : { request: display.request }), ...(display?.approveOnly ? { approveOnly: true } : {}), view, start, busy: false });
    return { kind: "review" };
  }, [runtime, show]);

  const cancel = useCallback(() => {
    show(undefined);
  }, [show]);

  /**
   * Approve the review on screen — only when it is still the one `expected`
   * names, when given (the dialog passes the token it rendered).
   */
  const approve = useCallback(async (expected?: string) => {
    const asked = active.current;
    if (!asked || asked.busy || !runtime.approveProjectTrust || !runtime.projectTrustState) return;
    if (expected !== undefined && expected !== reviewToken(asked)) return;
    /* Whether the review this approval was asked for is still on screen. */
    const still = () => mounted.current && active.current?.id === asked.id;
    const update = (next: ShownReview) => { if (still()) show(next); };
    update({ ...asked, busy: true, error: undefined, notice: undefined });
    /* PR #2733 review, round 4 — an approval a voice command asked for is
       that command's own work until the review closes or shows the deck's
       answer, so voice does not take the review closing for a change behind
       the user's back (`lib/shownDialogs.ts`). The launch after it is not. */
    const finish = ownWorkTicket();
    try {
      const answer = await runtime.approveProjectTrust(asked.target, asked.view.digest);
      if (!still()) return;
      if (answer.kind === "unsupported") {
        update({ ...asked, busy: false, error: answer.reason });
        return;
      }
      const { kind: _kind, ...view } = answer;
      if (view.state !== "approved") {
        update({ ...asked, view, busy: false, notice: TRUST_TEXT_CHANGED_NOTICE });
        return;
      }
      show(undefined);
      finish();
      await asked.start(view);
    } catch (cause) {
      if (!still()) return;
      const message = messageOf(cause);
      if (isTrustTextChanged(message)) {
        try {
          const fresh = await runtime.projectTrustState(asked.target);
          if (!still()) return;
          if (fresh.kind === "review") {
            const { kind: _kind, ...view } = fresh;
            update({ ...asked, view, busy: false, notice: TRUST_TEXT_CHANGED_NOTICE });
            return;
          }
        } catch {
          // Said below, with the deck's own refusal.
        }
      }
      update({ ...asked, busy: false, error: message });
    } finally {
      finish();
    }
  }, [runtime, show]);

  return { shown, check, approve, cancel };
}
