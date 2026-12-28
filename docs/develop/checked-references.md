# Checked references

The deck checks the pull requests, issues and default-branch CI that an agent's [Brief](fleet-view.md) names against GitHub itself, and shows what GitHub says rather than what an agent wrote. This page holds what a maintainer needs to know about that check: which spellings are read, how the lookups are budgeted, how an answer is validated, and what a client is told. It was built for the agent cards (issue #2418), which issue #3013 removed; the Brief (PRDs #2557 and #3014) uses the same machinery.

Per CLAUDE.md rule 18 the **daemon** does the checking and the desktop draws what it receives.

## What an answer holds

`CheckResult` (`src/reference_check.rs`) is internally tagged on `status`: `{"status":"pending"}`, `{"status":"checked","state":…,"ci":…,"review":…,"title":…,"checked_at":"<RFC 3339>","stale":false,"labels":[{"name":…,"color":…}]}` or `{"status":"unavailable","reason":…,"detail":…}`. The PR lifecycle, CI and review types are `src/pull_request_info.rs`'s, shared with the branch badge rather than duplicated. `kind` on a reference is the **resolved** kind (see [Which values are read](#which-values-are-read-as-references)), not the one the claim was made under.

**An issue's labels.** `CheckResult::Checked` carries `labels: Vec<IssueLabel>`, each `{ name, color? }`, omitted when empty. The labels come from the same `gh issue view` call as the rest (`ISSUE_VIEW_FIELDS` is `number,state,title,url,labels`; no second call). They are repository text, so `labels_of` in `src/reference_check.rs` bounds them: at most `MAX_LABELS` = 20 per reference, in `gh`'s order; each name trimmed, control and bidi characters escaped (`escape_control_and_bidi`), then cut to `MAX_LABEL_NAME_CHARS` = 50 characters (GitHub's own limit); a label with a missing, non-string or blank name is skipped and does not count toward the cap; `color` is kept only when it is exactly six ASCII hex digits, otherwise dropped while the label stays; a `labels` value that is not an array reads as none rather than failing the lookup. Only an answer whose page is an issue keeps `labels`: an issue field whose number GitHub answers as a pull request carries none (a pull request's own labels ride the separate `pull_request_labels`, below). The desktop bounds and checks them again (`checkedRefLabels` in `desktop/src/lib/checkedReferences.ts`), since it does not rely on a daemon it may not have built.

**Mergeability, pull request labels and the verdict (PRD #2557).** The pull request lookup also asks for `mergeable`, `mergeStateStatus` and `labels` (`PR_VIEW_FIELDS`), and `CheckResult::Checked` carries three optional fields, each omitted when empty: `merge_state` (`PullRequestMergeState`: `clean`, `behind`, `blocked`, `dirty`, `draft`, `has_hooks`, `unstable`, from `mergeStateStatus`, or `dirty` when only `mergeable` says `CONFLICTING`; absent while GitHub reports `UNKNOWN`), `pull_request_labels` (bounded by `labels_of` exactly as an issue's; `labels` stays issue-only) and `verdict` (`PullRequestVerdict`, a pull request lookup only). The verdict is computed in the daemon by `verdict` in `src/reference_check.rs`, first match wins: `merged`, `closed`, `draft`, `conflicts`, `ci_failing` (even while another check runs), `changes_requested`, `ci_running`, `needs_person` (a label in `NEEDS_PERSON_LABELS`, today `needs-human-eye`, matched without case), `needs_review` (review required, or `BLOCKED` for a reason the deck does not read), `ready_to_merge`.

**The default branch's CI (PRD #2557).** `WantedRefs.main_ci` names repositories whose default-branch CI is wanted: one `gh api graphql` call (`MAIN_CI_QUERY`) reads the default branch's name, its newest commit and GitHub's rollup of every check on it, mapped to `MainCiState` (`passing`, `failing`, `running`, `none`). It runs under the same `JobPool` lane, token bucket, rate-limit cooldown, queue bound, refresh interval, failure backoff and `GH_TIMEOUT` as the reference lookups: the CI scheduler shares the references' `Budget` (`Scheduler::sharing_budget`). `check_main_ci` is its projection half and answers a `MainCiResult` shaped like `CheckResult`.

## Which values are read as references

`src/github_refs.rs` does the reading, with no I/O:

- Accepted spellings are `#123`, `owner/repo#123`, and `https://github.com/<owner>/<repo>/pull/<n>` or `…/issues/<n>` with at most a trailing `/`. No other host, port, userinfo, extra segment, query or fragment; owner and repository in GitHub's characters; the number positive decimal without a leading zero. Anything else is `unrecognised`: not looked up and not linked.
- **A URL decides its own kind.** For `#123` and `owner/repo#123` the kind is the one the view gave; a URL names `/pull/` or `/issues/`, and that wins, so a pull request URL given as an issue is checked as a pull request.

**`#123` resolves against the composing agent's current folder.** `src/fleet_view_store.rs` takes the live session's reported directory (`AppState::live_session_cwd_for`, matched by pane and generation), else the folder the deck started the agent in, and the monitor resolves that folder's GitHub `origin` the way the branch badge does. A folder with no GitHub `origin` makes a bare `#N` `unrecognised`.

## The lookups, and their budget

`src/reference_check.rs` splits the work so that **no network work runs while a view is being read**: the listing reads cached answers (`ReferenceChecks::view`) and records which references and folders it wanted (`set_wanted`), and a background monitor, like the branch badge's, does the `git` probes and the `gh` calls:

- a pull request: `gh pr view <n> --repo <owner/name> --json …`;
- an issue: `gh issue view <n> --repo <owner/name> --json …`. GitHub numbers issues and pull requests in one sequence and `gh issue view` answers a pull request's number too, with a `/pull/` URL. `parse_issue_reference` accepts that answer's URL and lifecycle state, but the reference stays an issue: `check_reference` keeps the issue kind and replaces only the URL and the result, and the issue lookup brings no CI checks or review, so the client shows an issue badge, which can read merged. A pull request URL in the original claim is different: `GithubReference::parse` takes the kind from the URL, so that reference is looked up and shown as a pull request.

It shares the branch badge's refresh policy (`fetch_due`, `DOT_AGENT_DECK_PR_REFRESH_SECS`, 60 s by default): an open one is re-read every interval, a merged or closed one is frozen unless its CI checks are still running (`checks_still_running`, shared with the badge), and then only for `TERMINAL_PENDING_CHECKS_WINDOW` (2 h) after it turned terminal, and a failure backs off for five intervals (`failure_backoff`). Each `gh` is bounded by `GH_TIMEOUT` (30 s).

Because an agent controls how many references its view names, admission is bounded independently of the refresh policy:

| bound | value | where |
| --- | --- | --- |
| token bucket | burst of `LOOKUP_BURST` = 16, then one lookup per `LOOKUP_REFILL_EVERY` = 3 s (at most about 1200 an hour, a quarter of GitHub's 5000) | `Budget` |
| daemon-wide pause after a `rate_limited` answer | `RATE_LIMIT_COOLDOWN` = 5 min, for every reference | `Cooldown` |
| started and unfinished lookups | `MAX_QUEUED_LOOKUPS` = 8, oldest-due first (entry's `fetched_at`, else first-wanted time), so new references cannot starve refreshes | `Scheduler::plan` |
| share of the `gh`/`git` job bound | a lane of `REFERENCE_LANE_PERMITS` = 2 of the shared 4, so the branch badge's monitor keeps the other 2 | `JobPool::with_lane` |
| entries for references no view names now | kept `retired_ttl` = max(30 min, the failure backoff), at most `MAX_RETIRED` = 512 | `Scheduler` |

The cooldown is checked twice: at admission, and again when a queued job first runs, after it holds its permits (`gated`). A job held by the cooldown releases its permits without running `gh`, refunds its token (`Scheduler::deferred`) and keeps its place for the first plan after the pause. A lookup already running when another answers `rate_limited` finishes.

The retired set is what keeps a failing or terminal reference from being looked up again by clearing and re-publishing it: naming a reference again restores its retry deadline, its terminal answer or its last value. Entries for which no lookup has finished are dropped rather than retired (a lookup still running when its entry is dropped records its answer when it finishes), and past `MAX_RETIRED` the entries that protect nothing (no answer, no failure inside its backoff) go first, then oldest. Repository names compare case-insensitively, so `O/R#1` and `o/r#1` share one cache entry.

## The answer has to name the page that was asked for

A `gh` answer's URL is what a client later opens, so it is validated, not trusted: `answered_page` requires a github.com page URL (`ResolvedReference::from_github_url`, the same strict parser as for claims, URL form only), the same number, a `/pull/` page for a pull request answer (`/pull/` or `/issues/` for an issue answer), and the same repository, case-insensitively. The canonical URL is what the entry carries.

**A renamed or transferred repository is not followed.** GitHub redirects the lookup and answers with the new repository's URL, which fails the same-repository check, so the reference reads `unavailable` with reason `error` and the log says "gh answered a page of another repository". Following the rename would need a further lookup to prove the new name is the same repository rather than an answer pointing somewhere else, so the agent has to name the repository as it is called now.

The desktop repeats a narrower check before it opens anything: `openableReference` and `isIssueUrl`/`isPullRequestUrl` in TypeScript, `github_page::is_issue_url` in Rust (one rule in both: exactly `https://github.com/<owner>/<repo>/issues/<n>`, optional trailing `/`, no query or fragment), and the shell opens a reference only while the connected deck still lists that checked reference.

## What a client is told, and what only the log is told

A reference that cannot be checked carries a reason: `no_github_access`, `not_found` (GitHub cannot tell missing from private, so it is labelled "not found or private"; a 403 "Resource not accessible by personal access token" or "… by integration" is `not_found` too, since `gh` is logged in but that login cannot see the repository), `rate_limited` (a 403 for a secondary rate limit or abuse detection included: `classify_gh_failure` checks the rate-limit phrases before the others, and a 403 matching none of the phrases is `error`), `unrecognised` or `error`; before the first lookup finishes it is `pending`; a last-known answer kept after a later failure is `checked` with `stale: true`.

The `detail` sent to clients is **one fixed sentence per reason** (`unavailable_detail`), never `gh`'s output:

| reason | `detail` |
| --- | --- |
| `no_github_access` | gh is missing or not logged in on the deck's host |
| `not_found` | not found, or private to the deck's GitHub login |
| `rate_limited` | GitHub rate limit reached on the deck's host |
| `error` | the deck's host could not check it; the deck's log says why |

`gh`'s stderr can hold tokens in URLs and home paths, and an answer reaches remote clients, so the full diagnostic stays on the daemon's host: the monitor logs it once per failure run, escaped.

## Tests

Reference reading in `src/github_refs.rs`; scheduling, budget, cooldown, label bounding and answer validation in `src/reference_check.rs`; the desktop's reading in `desktop/src/lib/checkedReferences.test.ts`. The Brief's own entries are under `fleet-view/` in `tests/CATALOG.md`.
