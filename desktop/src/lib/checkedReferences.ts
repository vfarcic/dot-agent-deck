import type { PullRequestChecksDto, PullRequestInfoDto } from "./bridge";
import { isPullRequestUrl, pullRequestFromDto } from "./pullRequest";
import type { AgentPullRequest, CheckedRef } from "../types";

/*
 * Issue #2418 — a pull request or issue reference as the deck checked it
 * against GitHub, drawn: the deck does the looking up (CLAUDE.md rule 18), and
 * nothing here asks anyone anything.
 */

/** What a reported reference shows: a checked badge, or a short text with the reason in its tooltip. */
export type ReferenceView =
  | { kind: "pull_request"; status: "checked" | "stale"; pullRequest: AgentPullRequest; title: string }
  | { kind: "issue"; status: "checked" | "stale"; number: number; state: string; url?: string; title: string }
  | { kind: string; status: "pending" | "unavailable"; text: string; title: string };

/** Why the deck could not check a reference, in a few words. */
const UNAVAILABLE_TEXT: Record<string, string> = {
  no_github_access: "no GitHub access",
  not_found: "not found or private",
  rate_limited: "GitHub rate limit",
  unrecognised: "not a GitHub reference",
  error: "check failed",
};

/** …and in a sentence, for the tooltip. */
const UNAVAILABLE_SENTENCE: Record<string, string> = {
  no_github_access: "the deck's host has no working GitHub login",
  not_found: "GitHub found nothing by that number that the deck's host can see; it may be private",
  rate_limited: "GitHub's rate limit stopped the check; the deck tries again later",
  unrecognised: "it is not a GitHub pull request or issue",
  error: "the check failed",
};

const KIND_WORD: Record<string, string> = { pull_request: "Pull request", issue: "Issue" };

/** A reference's short name: `#123`, or what the agent wrote. */
function referenceName(ref: CheckedRef): string {
  return ref.number !== undefined ? `#${ref.number}` : ref.claim;
}

/**
 * Whether `value` is a github.com issue page this app opens: exactly
 * `https://github.com/<owner>/<repo>/issues/<number>`, the number 1 or more
 * with no leading zero, and at most a trailing `/` after it. No other segment,
 * no query and no fragment; no login and no port other than the default (an
 * explicit `:443` is the same address, and URL parsing drops it). The same
 * rule as `github_page::is_issue_url`.
 */
export function isIssueUrl(value: string): boolean {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return false;
  }
  if (url.protocol !== "https:" || url.hostname.toLowerCase() !== "github.com" || url.port !== "" || url.username !== "" || url.password !== "") return false;
  if (url.search !== "" || url.hash !== "" || value.includes("?") || value.includes("#")) return false;
  return /^\/[^/]+\/[^/]+\/issues\/[1-9][0-9]*\/?$/.test(url.pathname);
}

/**
 * Issue #2616 — whether `value` is the page of one commit on github.com, as the
 * deck builds the address of a default branch's CI: exactly
 * `https://github.com/<owner>/<repo>/commit/<7 to 64 lowercase hex digits>`,
 * with no other segment, no query, no fragment, no login and no port other
 * than the default. The owner and repository follow GitHub's own ASCII
 * grammar (`github_names::is_github_owner` / `is_github_repo_name`), and the
 * address must already be in the form URL parsing would leave it, apart from
 * the host's case and an explicit `:443`: an encoded slash, a non-ASCII
 * name, a dot segment or a backslash is refused rather than normalised into
 * a different page (audit of issue #2616, finding S4). The same rule as
 * `github_page::is_commit_url`; `commitUrlCases.json` is the matrix both are
 * tested against.
 */
export function isCommitUrl(value: string): boolean {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return false;
  }
  if (url.protocol !== "https:" || url.hostname.toLowerCase() !== "github.com" || url.port !== "" || url.username !== "" || url.password !== "") return false;
  if (url.search !== "" || url.hash !== "" || value.includes("?") || value.includes("#")) return false;
  // The address as written, not as parsing repaired it: only the scheme's and
  // host's case and a default port may differ from what parsing kept.
  const written = /^https:\/\/github\.com(?::443)?(\/[^\\]*)$/i.exec(value);
  if (written === null || written[1] !== url.pathname) return false;
  const path = /^\/([A-Za-z0-9-]{1,39})\/([A-Za-z0-9._-]{1,100})\/commit\/[0-9a-f]{7,64}$/.exec(url.pathname);
  if (path === null) return false;
  const [, owner, repo] = path;
  return !owner.startsWith("-") && repo !== "." && repo !== "..";
}

/** The address a checked reference opens, when it is a github.com pull request or issue page. */
export function referenceUrl(ref: Pick<CheckedRef, "url">): string | undefined {
  return ref.url !== undefined && (isPullRequestUrl(ref.url) || isIssueUrl(ref.url)) ? ref.url : undefined;
}

/**
 * Issue #2418 — whether the deck's check of a reference lets it open: checked
 * (a stale check included), with its number and a github.com page. What the
 * badge and the shell each ask before opening it.
 */
export function openableReference(ref: CheckedRef): ref is CheckedRef & { number: number; url: string } {
  return ref.result.status === "checked" && ref.number !== undefined && referenceUrl(ref) !== undefined;
}

function clockOf(at: string): string {
  const parsed = new Date(at);
  return Number.isNaN(parsed.getTime()) ? at : parsed.toLocaleString();
}

/** How one reported reference is drawn, from the deck's check of it. */
export function referenceView(ref: CheckedRef): ReferenceView {
  const kindWord = KIND_WORD[ref.kind] ?? ref.kind.replace(/_/g, " ");
  const name = referenceName(ref);
  const result = ref.result;
  if (result.status === "checked" && ref.number !== undefined && typeof result.checked_at === "string") {
    const stale = result.stale === true;
    const when = clockOf(result.checked_at);
    const freshness = stale ? `Last checked ${when}; the latest check failed, so this may be out of date.` : `Checked by the deck ${when}.`;
    const title = `${kindWord} ${name}${typeof result.title === "string" ? `: ${result.title}` : ""}. ${freshness} The agent said: ${ref.claim}`;
    const state = typeof result.state === "string" ? result.state : "unknown";
    if (ref.kind === "pull_request") {
      const dto = { number: ref.number, url: ref.url, state, review: result.review, checks: result.ci as PullRequestChecksDto | undefined } as unknown as PullRequestInfoDto;
      const pullRequest = pullRequestFromDto(dto);
      if (pullRequest) return { kind: "pull_request", status: stale ? "stale" : "checked", pullRequest, title };
    } else {
      return { kind: "issue", status: stale ? "stale" : "checked", number: ref.number, state, url: referenceUrl(ref), title };
    }
  }
  if (result.status === "pending") {
    return { kind: ref.kind, status: "pending", text: `${name} · checking…`, title: `The deck has not looked ${name} up yet.` };
  }
  const reason = result.status === "unavailable" && typeof result.reason === "string" ? result.reason : "error";
  const detail = result.status === "unavailable" && typeof result.detail === "string" ? result.detail : undefined;
  const sentence = UNAVAILABLE_SENTENCE[reason] ?? reason.replace(/_/g, " ");
  return {
    kind: ref.kind,
    status: "unavailable",
    text: `${name} · ${UNAVAILABLE_TEXT[reason] ?? reason.replace(/_/g, " ")}`,
    title: `${kindWord} "${ref.claim}" was not checked: ${sentence}.${detail ? ` (${detail})` : ""}`,
  };
}

/** Issue #2418 (D13) — one issue label as a card draws it: its name, and its colour only when that is six hex digits. */
export interface IssueLabelView {
  name: string;
  /** Six lowercase hex digits, no `#`; absent for a label drawn neutral. */
  color?: string;
}

/**
 * Issue #2418 (D13; round 2, R2-A2) — the most labels kept for one
 * reference, and the most characters of a label's name: the daemon's own caps
 * (`MAX_LABELS`, `MAX_LABEL_NAME_CHARS` in `src/reference_check.rs`).
 */
const MAX_ISSUE_LABELS = 20;
const MAX_ISSUE_LABEL_NAME_CHARS = 50;
/** How many entries of a `labels` array are looked at, unusable ones included, before the rest are ignored. */
const MAX_ISSUE_LABEL_ENTRIES_SCANNED = MAX_ISSUE_LABELS * 5;

/**
 * PRD #2557 (review of 2026-11-28, finding 5) — a checked pull request's or
 * issue's labels, in the daemon's order. The Fleet view draws them beside a
 * DeckRef, where a pull request's labels say why the deck reads it as needing
 * a person (`needs-human-eye`).
 *
 * The daemon already bounds and validates them; this checks again, since they
 * are repository text and the desktop does not rely on a daemon it may not
 * have built (issue #2418, R2-A2): at most `MAX_ISSUE_LABEL_ENTRIES_SCANNED`
 * entries are looked at, a label without a usable name is skipped, a name is
 * cut to `MAX_ISSUE_LABEL_NAME_CHARS` characters, at most `MAX_ISSUE_LABELS`
 * are kept, and a colour that is not exactly six hex digits is dropped, so the
 * label is drawn neutral. A stale check keeps the labels it last read.
 */
export function checkedRefLabels(ref: CheckedRef): IssueLabelView[] {
  if ((ref.kind !== "issue" && ref.kind !== "pull_request") || ref.result.status !== "checked") return [];
  const labels = (ref.result as { labels?: unknown }).labels;
  if (!Array.isArray(labels)) return [];
  const kept: IssueLabelView[] = [];
  const scanned = Math.min(labels.length, MAX_ISSUE_LABEL_ENTRIES_SCANNED);
  for (let index = 0; index < scanned && kept.length < MAX_ISSUE_LABELS; index += 1) {
    const label: unknown = labels[index];
    if (typeof label !== "object" || label === null) continue;
    const { name, color } = label as { name?: unknown; color?: unknown };
    if (typeof name !== "string") continue;
    const cut = cutLabelName(name);
    if (cut === "") continue;
    kept.push({ name: cut, ...(typeof color === "string" && /^[0-9a-fA-F]{6}$/.test(color) ? { color: color.toLowerCase() } : {}) });
  }
  return kept;
}

/** A label's name, trimmed and cut to `MAX_ISSUE_LABEL_NAME_CHARS` characters, without reading past what that needs. */
function cutLabelName(name: string): string {
  // A character is at most two UTF-16 units, so four times the limit in
  // units holds at least twice the limit in characters: enough to cut at the
  // limit without splitting a very long name into characters first.
  const start = name.length - name.trimStart().length;
  const head = name.slice(start, start + MAX_ISSUE_LABEL_NAME_CHARS * 4);
  return Array.from(head).slice(0, MAX_ISSUE_LABEL_NAME_CHARS).join("").trimEnd();
}
