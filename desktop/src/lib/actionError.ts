import type { StartDaemonFailure } from "../types";

/**
 * PRD #1223 audit F6 — the one `desktop_run_action` rejection that is not a
 * bare string.
 *
 * `desktop_run_action` rejects with the crate's error sentence for every
 * failure, which is what every `catch` in the webview reads. The exception is a
 * launch that failed AND whose rollback could not confirm that every role it
 * touched is stopped: the crate then rejects with `{ message, unconfirmedStops }`
 * (`DesktopActionError::LaunchCleanup` in `src-tauri/src/dto.rs`), so the
 * roles that may still be running arrive as data. In the prose they are the
 * last clause — after the primary error and every started role's name — and so
 * the first thing a display clamp cuts; the dialog shows them on their own,
 * before the clamped sentence, rather than parsing them back out of it.
 */
export class LaunchCleanupError extends Error {
  /** Every role the launch could not confirm is stopped. Never empty. */
  readonly unconfirmedStops: readonly string[];

  constructor(message: string, unconfirmedStops: readonly string[]) {
    super(message);
    this.name = "LaunchCleanupError";
    this.unconfirmedStops = unconfirmedStops;
  }
}

/**
 * PRD #1790 review R10 — a refused Stop daemon, as the TUI's Stop dialog shows
 * the same refusal (CLAUDE.md rule 22). The crate rejects with
 * `{ message, summary, stopHeldBy }` (`DesktopActionError::StopRefused` in
 * `src-tauri/src/dto.rs`): the daemon's refusal word for word, and one line
 * per agent that holds the stop up with what would become of it. `message`
 * is every line on one string, for a caller that shows only a sentence.
 */
export class StopRefusedError extends Error {
  /** The daemon's refusal, word for word. */
  readonly summary: string;
  /** One line per agent that holds the stop up; possibly empty. */
  readonly heldBy: readonly string[];

  constructor(message: string, summary: string, heldBy: readonly string[]) {
    super(message);
    this.name = "StopRefusedError";
    this.summary = summary;
    this.heldBy = heldBy;
  }
}

/**
 * PRD #2662 M5b — a close that would lose work an agent in Substrate did not
 * hand over (`DesktopActionError::UnsavedWork`). Nothing was stopped: the
 * close dialog asks again with these sentences, as the TUI's does.
 */
export class UnsavedWorkError extends Error {
  /** What closing loses, a sentence per agent. Never empty. */
  readonly lost: readonly string[];
  /** The agent each sentence of {@link lost} is about: what Stop anyway names in its `discard`. */
  readonly lostBy: readonly string[];
  /** What else failed in the same close, for the error line; the question is asked all the same. */
  readonly alsoFailed?: string;

  constructor(lost: readonly string[], lostBy: readonly string[], alsoFailed?: string) {
    super(lost.join(" "));
    this.name = "UnsavedWorkError";
    this.lost = lost;
    this.lostBy = lostBy;
    this.alsoFailed = alsoFailed;
  }
}

/**
 * What a `desktop_run_action` rejection should be rethrown as: a
 * {@link LaunchCleanupError} for the crate's structured launch failure, a
 * {@link StopRefusedError} for a refused Stop daemon, an
 * {@link UnsavedWorkError} for a close that would lose work, and the rejection
 * itself, untouched, for everything else — so no existing caller sees a
 * different value than it did before the structured shapes existed.
 */
export function actionErrorFrom(cause: unknown): unknown {
  if (typeof cause !== "object" || cause === null || cause instanceof Error) return cause;
  const record = cause as Record<string, unknown>;
  if (typeof record.message === "string" && typeof record.summary === "string" && Array.isArray(record.stopHeldBy)) {
    const heldBy = record.stopHeldBy.filter((line): line is string => typeof line === "string");
    return new StopRefusedError(record.message, record.summary, heldBy);
  }
  if (Array.isArray(record.unsavedWork)) {
    const lost = record.unsavedWork.filter((line): line is string => typeof line === "string");
    const lostBy = Array.isArray(record.lostBy) ? record.lostBy.filter((id): id is string => typeof id === "string") : [];
    const alsoFailed = typeof record.alsoFailed === "string" && record.alsoFailed.trim() !== "" ? record.alsoFailed : undefined;
    if (lost.length > 0) return new UnsavedWorkError(lost, lostBy, alsoFailed);
  }
  const stops = record.unconfirmedStops;
  if (typeof record.message !== "string" || !Array.isArray(stops) || stops.length === 0) return cause;
  const names = stops.filter((stop): stop is string => typeof stop === "string");
  if (names.length === 0) return cause;
  return new LaunchCleanupError(record.message, names);
}

/**
 * Issue #1490 — a Start daemon that failed. `desktop_start_daemon` rejects
 * with `{ message, failure, detail }` for a start that failed
 * (`DesktopStartDaemonError::Failed` in `src-tauri/src/dto.rs`), so the
 * technical half — the spawn error, what ssh printed — reaches a disclosure
 * instead of being dropped (PR #1623 review). Every other rejection is the
 * bare sentence it always was.
 */
export class StartDaemonError extends Error {
  /** What kind of problem stopped the start. */
  readonly failure?: StartDaemonFailure;
  /** The technical half, for a disclosure. */
  readonly detail?: string;

  constructor(message: string, failure?: StartDaemonFailure, detail?: string) {
    super(message);
    this.name = "StartDaemonError";
    this.failure = failure;
    this.detail = detail;
  }
}

/**
 * What a `desktop_start_daemon` rejection should be rethrown as: a
 * {@link StartDaemonError} for the crate's structured start failure, and an
 * `Error` carrying the sentence for everything else.
 */
export function startDaemonErrorFrom(cause: unknown): Error {
  if (cause instanceof Error) return cause;
  if (typeof cause === "object" && cause !== null) {
    const record = cause as Record<string, unknown>;
    if (typeof record.message === "string") {
      const failure = typeof record.failure === "string" ? record.failure as StartDaemonFailure : undefined;
      const detail = typeof record.detail === "string" && record.detail.trim() !== "" ? record.detail : undefined;
      return new StartDaemonError(record.message, failure, detail);
    }
  }
  return new Error(String(cause));
}
