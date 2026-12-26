"""Shared helpers for the agent PR reviewer (.github/workflows/pr-review-batch.yml).

Kept in one module on purpose: the check gate, DENY_PATHS and DENY_PRECEDENCE
must not drift between selection and voting. If they did, a pull request could be
selected under one policy and voted on under another — which is not hypothetical,
since DENY_PRECEDENCE was added after exactly that happened to the truncated
`denied_paths` payload.
"""

import json
import re
import subprocess
import sys
import time
from datetime import datetime
from urllib.parse import quote

# The contexts the `main-protected` ruleset requires, as a LAST-RESORT FALLBACK.
#
# The live ruleset is the source of truth and `required_contexts()` below reads
# it at run time; this tuple is only what that falls back to when the API cannot
# be read. It is still a copy, so a linkage-check test pins it against
# `scripts/apply-branch-protection.sh`'s REQUIRED_CHECKS default — what keeps it
# from behaving as a third source of truth is that nothing consults it on a
# healthy run, and the path that does prints a note saying so.
#
# Verified against the live ruleset on 2026-09-15: the legacy branch-protection
# API returns nothing useful here (`required_status_checks` empty, `strict:
# null`), because enforcement moved to a ruleset. `GET /repos/{repo}/rules/
# branches/{branch}` is what reports it, and it agreed with these five and with
# the applier script.
FALLBACK_REQUIRED_CONTEXTS = (
    "build",
    "build-macos",
    "build-windows",
    "security",
    "e2e-deterministic",
)

# Changes touching these need a human to READ them before they merge.
#
# Be precise about what that does and does not promise, because this comment used
# to say "the App must never vote on them" and issue #998 made that false. The App
# does vote on them now: the vote job approves with the specific reason at the top
# of the review body plus a `needs-human-eye` label when auto-merge is DISARMED,
# and declines entirely when it is armed. So the property here is "a human presses
# merge with the reason in front of them", not "the App abstains" — deliberately
# weaker, because abstaining left these pull requests waiting on a second
# maintainer and pushed the author toward an admin bypass that leaves no record at
# all. Issue #998 has the trade.
#
# The reasons differ per path, which is why DENY_PRECEDENCE below exists: the
# reviewer should not be the only reader of a change to its own powers, CLAUDE.md
# is the rubric it judges against, and a protocol change carries a cross-version
# contract obligation (CLAUDE.md rule 12) an agent cannot discharge at all.
DENY_PATHS = (
    ".github/",
    "scripts/apply-branch-protection.sh",
    "greptile.json",
    ".pr_agent.toml",
    "MAINTAINERS.md",
    "CLAUDE.md",
    "src/daemon_protocol.rs",
    # Part of the required Linux verdict lives outside `.github/`:
    # `scripts/ci-changes.sh` decides which Linux jobs `ci.yml` skips, so a PR
    # editing it could make every required Linux check pass having tested
    # nothing.
    "scripts/ci-changes.sh",
)

# The order in which those paths' explanations take precedence, most specific
# first. TWO consumers must agree on it, which is why it lives here beside
# DENY_PATHS rather than next to the prose it selects: the vote job explains a
# pull request by the FIRST match (`deny_reason`), and the selector sorts by this
# before truncating `denied_paths`.
#
# They disagreed until #1000 review: the selector truncated to five paths in the
# GitHub files API's alphabetical order, and `src/daemon_protocol.rs` sorts LAST
# of these prefixes. A protocol change touching five `.github/` files therefore
# lost the protocol path before the vote job ever saw it, so CLAUDE.md rule 12's
# unverifiable cross-version obligation was silently downgraded to the `.github/`
# catch-all and the "Touches:" line never mentioned the protocol at all.
DENY_PRECEDENCE = (
    "src/daemon_protocol.rs",
    ".github/workflows/pr-review",
    ".github/scripts/pr_review_",
    "CLAUDE.md",
    "scripts/apply-branch-protection.sh",
    "MAINTAINERS.md",
    "greptile.json",
    ".pr_agent.toml",
    "scripts/ci-changes.sh",
    ".github/",
)


def deny_sort_key(path):
    """Order a denied path by how specific its explanation is, most specific first.

    Sort by this BEFORE truncating, so the path that governs the explanation is
    never the one dropped. A path matching no prefix sorts last, and ties break on
    the path itself so the order is total and the payload is reproducible.
    """
    for index, prefix in enumerate(DENY_PRECEDENCE):
        if path.startswith(prefix):
            return (index, path)
    return (len(DENY_PRECEDENCE), path)


BAD_CONCLUSIONS = {"failure", "cancelled", "timed_out", "action_required", "stale"}

VERDICT_BLOCK = re.compile(r"```json\s*(\{.*?\})\s*```", re.DOTALL)
SCHEMA = "pr-review/v1"
VERDICTS = {"APPROVE", "REQUEST_CHANGES", "INSUFFICIENT"}

# A verdict is only a verdict if OUR workflow wrote it.
#
# Without this, the transport between the agent and the vote job is
# unauthenticated: this is a public repository, so anyone with a GitHub account
# can comment a forged pr-review/v1 block quoting the pull request's public head
# SHA, and the vote job would cast the required approval with the App
# credential. The same hole is a denial of service — one malformed block from a
# stranger raises out of the selector and kills the sweep.
#
# Two independent conditions, both required. The login can only be produced by
# an Actions run in this repository (a person cannot post as it), and the
# provenance marker is emitted by gh-aw's safe-output for this specific
# workflow, so an unrelated workflow's comment does not qualify either.
TRUSTED_VERDICT_AUTHOR = "github-actions[bot]"
VERDICT_PROVENANCE = "gh-aw-agentic-workflow:"
VERDICT_WORKFLOW_ID = "workflow_id: pr-review"


def _is_trusted_verdict_comment(comment):
    author = ((comment.get("user") or {}).get("login")) or ""
    body = comment.get("body") or ""
    return (
        author == TRUSTED_VERDICT_AUTHOR
        and VERDICT_PROVENANCE in body
        and VERDICT_WORKFLOW_ID in body
    )


class GhError(RuntimeError):
    """A `gh` command that failed. Its own type so a caller can tell a read
    GitHub refused or could not serve apart from a defect in this code, which
    the selector must not swallow (`pr_review_select.py`'s per-PR loop)."""


def gh(*args, check=True):
    """Run gh and return stdout. Raises on failure so nothing fails silently."""
    result = subprocess.run(
        ("gh",) + args, capture_output=True, text=True, check=False
    )
    if check and result.returncode != 0:
        raise GhError(
            f"gh {' '.join(args)} failed ({result.returncode}): {result.stderr.strip()}"
        )
    return result.stdout


def gh_ok(*args):
    """Run gh, return True on success. For best-effort calls where a failure
    must be visible but must not abort the caller — `gh(..., check=False)`
    returns stdout, and a failed command's stdout is empty, not distinguishable
    from a successful one that printed nothing."""
    result = subprocess.run(("gh",) + args, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        print(f"gh {' '.join(args)} failed ({result.returncode}): {result.stderr.strip()}")
        return False
    return True


def gh_json(*args):
    out = gh(*args).strip()
    return json.loads(out) if out else None


def concat_json_documents(text):
    """Parse a stream of back-to-back JSON documents into one flat list.

    `gh api --paginate --jq FILTER` applies the filter to EACH PAGE and
    concatenates the results, so a request that spans pages emits several JSON
    documents rather than one and a single `json.loads` raises `Extra data`.

    The page size is **100** — `gh` appends `per_page=100` to a paginated request
    unless the caller sets it, verified with `GH_DEBUG=api`. Not 30, which is
    GitHub's default for an unpaginated call and the number this comment said
    before it was measured; the distinction decides whether a 70-file pull request
    is near the boundary or past it.

    `--slurp` is gh's own answer to this and cannot be used here: it is refused in
    combination with `--jq` ("the `--slurp` option is not supported with `--jq` or
    `--template`"), and dropping `--jq` would pull entire comment and review
    bodies through for every pull request on every sweep.

    A single-page response has exactly one document and comes back unchanged,
    which is what makes this safe at the call sites that have never yet paged.
    """
    text = (text or "").strip()
    if not text:
        return []
    decoder = json.JSONDecoder()
    items, index = [], 0
    while index < len(text):
        value, index = decoder.raw_decode(text, index)
        items.extend(value if isinstance(value, list) else [value])
        while index < len(text) and text[index] in " \t\r\n":
            index += 1
    return items


def gh_json_paginated(*args):
    """`gh_json` for a `--paginate --jq '[...]'` call. See concat_json_documents."""
    return concat_json_documents(gh(*args))


# Memoised per process. One sweep asks about a dozen pull requests and re-reading
# the ruleset for each would buy nothing, so this is two API calls per run rather
# than two per pull request.
_REQUIRED_CACHE = {}


def default_branch(repo):
    """The branch a pull request here merges into, from the API rather than a
    hardcoded "main".

    `gh`, not `gh_json`: `--jq` on a string field prints it UNQUOTED, so `main`
    is not valid JSON and `json.loads` raises on it.
    """
    return gh("api", f"repos/{repo}", "--jq", ".default_branch").strip()


def required_contexts(repo):
    """The status checks branch protection actually requires, read from the live
    ruleset.

    Derived rather than hardcoded because the enforced list has already moved
    once: the legacy branch-protection API this repository's tooling was written
    against now returns an empty `required_status_checks` with `strict: null`,
    and enforcement lives in the `main-protected` ruleset instead. Reading it per
    run means the gate does not have to be kept in step with the ruleset by hand
    — which is what makes it reasonable to gate on the required contexts ALONE
    (see classify_check_runs) instead of on every check on the head.

    Asked about the DEFAULT branch, and about nothing else, in both the selection
    and the vote job — so both ask the same question rather than each inventing
    its own, which is the drift this module exists to prevent. A pull request
    targeting some other branch is therefore judged against `main`'s contexts.
    That errs strict: no ruleset targets a feature branch here today, so deriving
    per base branch would ask LESS of a stacked pull request than of an ordinary
    one, and every pull request in this repository targets the default branch
    anyway.

    Falls back to FALLBACK_REQUIRED_CONTEXTS, loudly, when the API cannot be
    read. Fail-closed on an unreadable ruleset would mean a reviewer that
    silently selects nothing at all, which is the outage this whole gate exists
    to avoid.

    A ruleset that requires NOTHING is a different case and is taken at its word
    (PR #1097 review). Falling back to the five there would reintroduce this
    issue one level up: the reviewer would hold out for checks GitHub no longer
    requires, and an advisory red would again withhold the approval. The cost of
    believing it is that the gate then admits a head with a failing build, so it
    is announced with a `::warning::` rather than passed over — the silent half
    is what `ALLOW_NO_REQUIRED_CHECKS` in the applier script exists to prevent,
    and a warning is the same remedy.
    """
    if repo in _REQUIRED_CACHE:
        return _REQUIRED_CACHE[repo]
    contexts = None
    try:
        target = default_branch(repo)
        if target:
            rules = gh_json_paginated(
                "api", f"repos/{repo}/rules/branches/{target}", "--paginate",
                "--jq", "[.[] | select(.type == \"required_status_checks\")"
                        " | .parameters.required_status_checks[]? | .context]",
            )
            # Several rulesets can apply to one branch; the union is what the
            # merge button waits for. Order is fixed so the log line is stable.
            contexts = tuple(sorted({c for c in rules if c}))
            if contexts:
                # Said out loud once per run: the gate is now data rather than a
                # constant, so a reader debugging a skip needs to see what it was.
                print(f"required contexts, from the {target!r} ruleset: {list(contexts)}")
            else:
                print(
                    "::warning::branch protection requires no status checks on "
                    f"{target!r}, so the review gate is checking none — a head with "
                    "a failing build is now eligible. Restore the contexts with "
                    "scripts/apply-branch-protection.sh if this was not deliberate."
                )
    except (OSError, RuntimeError, ValueError, KeyError, TypeError) as exc:
        print(f"::warning::could not read the required contexts from the ruleset: {exc}")
    if contexts is None:
        print(
            "note: falling back to the hardcoded required contexts "
            f"{list(FALLBACK_REQUIRED_CONTEXTS)} — the live ruleset reported none"
        )
        contexts = FALLBACK_REQUIRED_CONTEXTS
    _REQUIRED_CACHE[repo] = contexts
    return contexts


def _newest_key(run):
    """Order two check runs sharing a name, newest last. PR #1097 review.

    This used to be positional — the loop below overwrote per name, keeping
    whichever entry came last — under a comment asserting that "re-runs append".
    They do not, and the assertion was backwards: `GET /commits/{sha}/check-runs`
    returns NEWEST FIRST, measured on `4afd7498`: all six of its duplicated
    names carry their later `started_at` and higher `id` at the LOWER index —
    indices 11 to 16 of the response hold the newer run of each pair and 17 to
    22 the older, with no exception.
    So the old loop kept the OLDEST run for every such name, and a check
    re-run from red to green went on reading as red — which on a required
    context is this issue's own symptom, arrived at by a different route.

    Keyed on the data rather than on arrival order, so it does not matter which
    way the endpoint sorts, or whether it keeps sorting that way. `started_at` is
    ISO-8601 UTC and sorts lexicographically; `id` breaks a tie and rises with
    creation. A run missing both sorts oldest, so a synthetic or partial record
    never displaces a real one.
    """
    return (run.get("started_at") or "", run.get("id") or 0)


def classify_check_runs(runs, required):
    """Decide whether a head is mergeable-green. Pure, so it is testable.

    Returns `(green, why, advisory_failures)`.

    Gates on the REQUIRED contexts and nothing else (issue #1086). It used to
    reject any failed check run on the head, required or not, as a fail-closed
    hedge against the ruleset requiring a context this module did not list — and
    that hedge cost more than it bought. Branch protection deliberately leaves
    the other jobs out of its required list, so they do not hold the merge
    button; but the reviewer's approval IS what satisfies the required-review
    rule, so refusing to review on an advisory red blocked the only thing that
    could unblock the merge. Measured on PR #1076: all five required contexts
    green, `devbox` red on a 504 from a third-party CDN inside someone else's
    action, and the approval withheld. The hedge is answered rather than merely
    accepted: `required_contexts()` reads the live ruleset each run, so the list
    is not one a human has to remember to update.

    A required context that produced no check run at all is still NOT success,
    and `skipped` still is — both unchanged from before, the second because a
    required job may legitimately skip on a path filter.

    Advisory failures are returned rather than swallowed, so the log says which
    red the gate deliberately ignored instead of leaving the reader to guess.
    """
    by_name = {}
    for run in runs or ():
        name = run["name"]
        current = by_name.get(name)
        if current is None or _newest_key(run) > _newest_key(current):
            by_name[name] = run
    required = tuple(required)
    advisory = [
        f"{name}={run.get('conclusion')}"
        for name, run in sorted(by_name.items())
        if name not in required
        and (run.get("conclusion") or "").lower() in BAD_CONCLUSIONS
    ]
    for name in required:
        run = by_name.get(name)
        if run is None or run.get("status") != "completed":
            return False, f"required context {name!r} has not concluded", advisory
        if run.get("conclusion") not in ("success", "skipped"):
            return (
                False,
                f"required context {name!r} concluded {run.get('conclusion')!r}",
                advisory,
            )
    why = "all required contexts green"
    if advisory:
        why += f" (ignoring advisory failure(s): {', '.join(advisory)})"
    return True, why, advisory


# A commit status's `state`, as the check-run conclusion `classify_check_runs`
# reads. `pending` is a run still going, so it maps to no conclusion.
_STATUS_CONCLUSION = {"success": "success", "failure": "failure", "error": "failure"}


def statuses_as_runs(statuses):
    """Commit statuses in the shape of check runs, so one gate reads both. Pure.

    Not every service reports as a check run: some post a commit STATUS, which
    `GET /commits/{sha}/check-runs` never returns. Read from check runs alone, a
    required status context would look as if it never reported and the reviewer
    would select nothing. `gh pr checks` lists both
    kinds; this is the same merge for the reviewer. A status's context is its
    name, and `updated_at` orders repeats of one context the way `started_at`
    orders re-runs.
    """
    runs = []
    for st in statuses or ():
        state = (st.get("state") or "").lower()
        conclusion = _STATUS_CONCLUSION.get(state)
        runs.append({
            "name": st.get("context"),
            "status": "in_progress" if conclusion is None else "completed",
            "conclusion": conclusion,
            "started_at": st.get("updated_at") or st.get("created_at"),
            "id": st.get("id"),
        })
    return runs


def check_status(repo, sha):
    """`checks_green` plus the advisory failures the gate ignored."""
    runs = gh_json_paginated(
        "api", f"repos/{repo}/commits/{sha}/check-runs", "--paginate",
        # `started_at` and `id` are what _newest_key orders re-runs by; without
        # them a re-run is decided by the endpoint's sort order, which is not
        # ours to rely on.
        "--jq", "[.check_runs[] | {name, status, conclusion, started_at, id}]",
    )
    statuses = gh_json_paginated(
        "api", f"repos/{repo}/commits/{sha}/statuses", "--paginate",
        "--jq", "[.[] | {context, state, created_at, updated_at, id}]",
    )
    return classify_check_runs((runs or []) + statuses_as_runs(statuses), required_contexts(repo))


def checks_green(repo, sha):
    """True when every context branch protection requires has succeeded.

    The vote job's own re-validation, unchanged in what it asks: it re-fetches
    the head's check runs itself rather than trusting the selection job. What
    moved under it is the policy both jobs share — required contexts only — and
    it has to move in both or a pull request is selected under one rule and
    voted on under another, which is the drift this module exists to prevent.
    The ignored advisory reds are named in the returned reason, so the vote
    job's log still shows them.
    """
    green, why, _advisory = check_status(repo, sha)
    return green, why


def unresolved_threads(repo, pr_number):
    """Count unresolved review threads. Greptile's findings arrive as these.

    A pull request with open threads is not ready: `required_review_thread_resolution`
    blocks its merge regardless of approvals, so reviewing it spends tokens on a
    verdict that cannot help, and voting on it would be an approval that changes
    nothing. Only available over GraphQL.
    """
    owner, name = repo.split("/")
    query = (
        "query($o:String!,$n:String!,$p:Int!){repository(owner:$o,name:$n){"
        "pullRequest(number:$p){reviewThreads(first:100){nodes{isResolved}}}}}"
    )
    data = gh_json(
        "api", "graphql", "-f", f"query={query}", "-F", f"o={owner}", "-F", f"n={name}",
        "-F", f"p={pr_number}",
        "--jq", "[.data.repository.pullRequest.reviewThreads.nodes[]|select(.isResolved==false)]|length",
    )
    return int(data or 0)


def parse_verdict(body):
    """Extract and validate a pr-review/v1 verdict from a comment body.

    Returns the dict, or None when the body carries no verdict block. Raises
    ValueError when a block is present but malformed — a malformed verdict is a
    loud failure, never a silent skip.
    """
    matches = VERDICT_BLOCK.findall(body or "")
    if not matches:
        return None
    if len(matches) > 1:
        raise ValueError("comment contains more than one json block")
    try:
        data = json.loads(matches[0])
    except json.JSONDecodeError as exc:
        raise ValueError(f"verdict block is not valid JSON: {exc}") from exc
    if data.get("schema") != SCHEMA:
        return None
    if data.get("verdict") not in VERDICTS:
        raise ValueError(f"unknown verdict {data.get('verdict')!r}")
    if not isinstance(data.get("head_sha"), str) or len(data["head_sha"]) != 40:
        raise ValueError("verdict head_sha is missing or not a full 40-char SHA")
    return data


def trusted_verdicts_at(repo, pr_number, sha):
    """Every trusted `pr-review/v1` verdict written for exactly this head SHA.

    `latest_verdict` answers "what is the current verdict"; this answers "what
    has been covered so far", which needs all of them, because a focused pass
    accumulates coverage across runs (issue #1266).

    Same trust filter, same reason. A malformed block from the trusted author
    still raises, exactly as it does there: a broken reviewer must be loud.
    """
    comments = gh_json_paginated(
        "api", f"repos/{repo}/issues/{pr_number}/comments", "--paginate",
        "--jq", "[.[] | {id, body, created_at, user: {login: .user.login}}]",
    )
    out = []
    for comment in comments:
        if not _is_trusted_verdict_comment(comment):
            continue
        verdict = parse_verdict(comment.get("body"))
        if verdict is not None and verdict.get("head_sha") == sha:
            out.append(verdict)
    return out


def pr_changed_paths(repo, number):
    """Every file the pull request touches, as repo-relative paths."""
    # Paginated for the same reason `touches_denied` is: past 100 files
    # `gh --paginate` emits one JSON document per page and a single json.loads
    # raises -- here that would take down the vote rather than one file.
    return gh_json_paginated(
        "api", f"repos/{repo}/pulls/{number}/files", "--paginate",
        "--jq", "[.[].filename]",
    )


RELEASE_WORKFLOW = ".github/workflows/release.yml"
_ARTIFACT_ACTION = re.compile(r"^[+-].*actions/(?:download|upload)-artifact\b", re.MULTILINE)


def changes_signing_job_actions(files):
    """Does this diff change an artifact action in release.yml? (issue #3031)

    Those two actions run in the job that holds the Apple signing key, so
    `renovate.json` holds their updates for a person to read. A toolchain bump
    edits release.yml too and is not this. `files` are `{filename, patch}` rows;
    GitHub omits `patch` when it is too large, and an unreadable patch of that
    file counts as a change, since the check cannot rule one out.
    """
    for row in files:
        if row.get("filename") == RELEASE_WORKFLOW:
            patch = row.get("patch")
            return not patch or bool(_ARTIFACT_ACTION.search(patch))
    return False


def pr_file_patches(repo, number):
    """`{filename, patch}` for every file the pull request touches."""
    return gh_json_paginated(
        "api", f"repos/{repo}/pulls/{number}/files", "--paginate",
        "--jq", "[.[] | {filename, patch}]",
    )


# Issue #1270: who counts as an INDEPENDENT review of a pull request.
#
# Not this workflow (it is the actor being gated), not the pull request's own
# author, and not a human pasting a verdict — the point is that some reviewer
# other than the approver looked at this exact code. Today that is Qodo, with
# Greptile alongside it while its credits last.
#
# Adding a name here widens what may satisfy the gate, so it is a list in code
# rather than a repository variable: it shows up in a diff and is reviewed.
INDEPENDENT_REVIEWERS = ("qodo-code-review[bot]", "greptile-apps[bot]")

# Issue #2564: a summary comment that names the head is not yet a FINISHED
# review for the reviewers listed here, as `(settle_seconds,
# first_review_settle_seconds)`. On a push after the first, Qodo moves the
# head marker in its "Code Review by Qodo" comment to the new head usually
# within a minute, and posts that head's findings up to about 12 minutes later
# (issue #2507: 130 of its 340 inline findings on 150 PRs came 47 s to 714 s
# after the comment first named their head). So the comment counts only once
# it was never edited and is `first_review_settle_seconds` old (a PR's first
# review, which Qodo posts in one step), or its last edit is `settle_seconds`
# old. A finding on the head ends the wait sooner, through the inline shape.
#
# The rule and its numbers are #2544's `settle_minutes` and
# `first_review_settle_minutes` for Qodo in
# `.claude/skills/pr-create/reviewers.json`, which `wait-reviews.sh` reads. They
# are COPIED here rather than read from there, on purpose: `.claude/` is not in
# DENY_PATHS, so a gate that read that file would let a pull request this
# workflow may approve unattended relax the gate that approval rests on. Same
# reason INDEPENDENT_REVIEWERS is a list in code. A linkage-check test pins the
# two copies together, so they cannot drift silently.
#
# Greptile is absent: it reviews once, when the PR opens, and posts its summary
# when the review is complete (reviewers.json's note on it).
SUMMARY_SETTLE_SECONDS = {"qodo-code-review[bot]": (15 * 60, 1 * 60)}

# Issue #3008: `(review title, summary title)` for a reviewer that posts two
# comments able to name a head, of which only the first is a review of it. Qodo's
# "PR Summary by Qodo" named #2938's head while its code review had failed, and on
# three heads of #2732 and #2919 it named a changed diff 15 to 44 minutes before
# the code review did. So the summary counts only as a stand-in, under the rule
# `wait-reviews.sh` applies since issue #3000: see `_summary_stands_in`.
#
# Copied from reviewers.json's `contains` and `summary_contains` for the reason
# above, and pinned by the same linkage-check test. Matched as the comment's
# HEADING, where `wait-reviews.sh` looks anywhere in the body: Qodo also posts
# replies that quote a finding, and a summary can describe a change to this very
# rule, so either can contain the other comment's title.
REVIEW_AND_SUMMARY_TITLES = {
    "qodo-code-review[bot]": ("Code Review by Qodo", "PR Summary by Qodo"),
}

# How Qodo's review comment closes, naming the commit it reviewed.
_REVIEWED_COMMIT = re.compile(
    r"<!-- https://github\.com/[^/\s]+/[^/\s]+/commit/([0-9a-f]{40}) -->"
)


def _epoch(timestamp):
    """A GitHub ISO-8601 timestamp as epoch seconds, or None when unreadable."""
    if not isinstance(timestamp, str) or not timestamp:
        return None
    try:
        return datetime.fromisoformat(timestamp.replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def _summary_settled(login, comment, now):
    """Has this summary comment sat long enough to be a finished review? (#2564)

    True for a reviewer without a settle rule. For one with a rule, a comment
    whose timestamps cannot be read is NOT settled: the safe direction is a
    withheld vote, never an approval resting on a review that may be unfinished.
    """
    rule = SUMMARY_SETTLE_SECONDS.get(login)
    if rule is None:
        return True
    settle, first_review_settle = rule
    created = _epoch(comment.get("created_at"))
    updated = _epoch(comment.get("updated_at"))
    if created is None or updated is None:
        return False
    if created == updated and now - created >= first_review_settle:
        return True
    return now - updated >= settle


def _is_titled(comment, title):
    """Does this comment open with `title` as its heading?"""
    return (comment.get("body") or "").lstrip().startswith(f"<h3>{title}</h3>")


def _summary_stands_in(sha, login, comments, now, same_diff):
    """The older commit whose review still covers `sha`, or None (issue #3008).

    After a push that leaves the pull request's diff unchanged, such as a
    rebase, Qodo can name the new head in its summary comment alone. The summary
    then stands in for the review it already made, when all of these hold:

      * no review comment names the head: once one does, it decides;
      * the summary names the head, and its last edit is the settle period old
        (no first-review grace, which is for a review posted in one step);
      * a review comment names the commit it reviewed, so a review that failed
        or has not landed does not pass, and has itself settled, because its
        marker moves to a commit before that commit's review is finished (#2564);
      * `same_diff(reviewed, sha)` says the diff is the same at both. It is
        asked last because it costs two reads; without one the answer is no.
    """
    review_title, summary_title = REVIEW_AND_SUMMARY_TITLES[login]
    mine = [c for c in comments if ((c.get("user") or {}).get("login")) == login]
    reviews = [c for c in mine if _is_titled(c, review_title)]
    if same_diff is None or any(sha in c["body"] for c in reviews):
        return None
    reviewed = [(m, c) for c in reviews for m in _REVIEWED_COMMIT.findall(c["body"])]
    if not reviewed:
        return None
    older, review = reviewed[-1]
    if not _summary_settled(login, review, now):
        return None
    settle, _first_review_settle = SUMMARY_SETTLE_SECONDS[login]
    for comment in mine:
        updated = _epoch(comment.get("updated_at"))
        if (
            _is_titled(comment, summary_title)
            and sha in comment["body"]
            and updated is not None
            and now - updated >= settle
        ):
            return older if same_diff(older, sha) else None
    return None


def normalised_diff(raw):
    """A pull request's own change, less what a rebase moves. Pure; takes bytes.

    Returns `(lines, blobs)`. `lines` is the diff without the line numbers of its
    hunks and without blob ids, except a binary file's, which are all that shows
    its content changed. `blobs` maps `(file header, base blob)` to the resulting
    blob. Blob ids are cut to seven characters, because GitHub abbreviates the
    same id to different lengths in two compares.

    The same normalisation as `read_diff` in `wait-reviews.sh`; keep the two in
    step. Bytes, because a diff need not be UTF-8 and decoding with universal
    newlines would hide a change of line endings.
    """
    lines, blobs = [], {}
    file_header, held = b"", None
    for line in raw.split(b"\n"):
        if line.startswith(b"index "):
            base, _, result = line.split(b" ")[1].partition(b"..")
            held = (base[:7], result[:7])
            blobs[file_header, held[0]] = held[1]
            continue
        if line.startswith(b"diff --git "):
            file_header = line
        if held and line.startswith(b"Binary files "):
            lines.append(b"index " + b" ".join(held))
        held = None
        lines.append(re.sub(rb"^@@ -[0-9,]+ \+[0-9,]+ @@", b"@@", line))
    return lines, blobs


def diffs_match(raw_a, raw_b):
    """Do two compare diffs make the same change? Pure (issue #3008).

    The same changed lines, context lines and hunk headings, and, for a file whose
    base version is the same in both, the same resulting blob: repeated text can
    make two different edits print the same lines. An empty diff matches nothing,
    since it shows no reviewed change.

    What it can still miss is an edit moved, in a push that also changes that
    file's base, between two places with identical context and hunk heading.
    """
    if not raw_a.strip() or not raw_b.strip():
        return False
    lines_a, blobs_a = normalised_diff(raw_a)
    lines_b, blobs_b = normalised_diff(raw_b)
    return lines_a == lines_b and all(
        blobs_b.get(key, result) == result for key, result in blobs_a.items()
    )


# What GitHub answers for a compare it will never serve: a commit it no longer
# has, or a diff over its size limit.
_COMPARE_REFUSED = re.compile(r"\(HTTP (404|406|422)\)")


def diff_comparer(repo, base):
    """`same_diff(a, b)` for a pull request into `base`, over `gh`.

    A compare GitHub refuses for good is "not shown to be unchanged", so the head
    waits for a review. Any other failure raises `GhError` like every other read
    here: the selector skips the pull request for this run and the vote job goes
    red, and neither records an answer nobody read.
    """
    def compare(sha):
        args = (
            "gh", "api", f"repos/{repo}/compare/{quote(base, safe='')}...{sha}",
            "-H", "Accept: application/vnd.github.diff",
        )
        result = subprocess.run(args, capture_output=True, check=False)
        if result.returncode != 0:
            why = result.stderr.decode(errors="replace").strip()
            raise GhError(f"{' '.join(args)} failed ({result.returncode}): {why}")
        return result.stdout

    def same_diff(a, b):
        try:
            return diffs_match(compare(a), compare(b))
        except GhError as exc:
            if not _COMPARE_REFUSED.search(str(exc)):
                raise
            print(f"note: cannot compare {a[:8]} with {b[:8]}, so its diff counts as changed: {exc}")
            return False

    return same_diff


def independent_review_at(sha, comments, review_comments, reviews, now=None, same_diff=None):
    """Did an independent reviewer look at THIS head? The reviewer's login, or None.

    The vote job's question, answered by `independent_review_evidence`, which
    also says where the evidence is.
    """
    evidence = independent_review_evidence(
        sha, comments, review_comments, reviews, now, same_diff
    )
    return evidence["login"] if evidence else None


def independent_review_evidence(
    sha, comments, review_comments, reviews, now=None, same_diff=None
):
    """Did an independent reviewer look at THIS head, and through what? (issue #1270)

    Returns `{"login", "artefact"}` or None. `artefact` names the shape that
    matched -- "submitted review", "inline review comment" or "summary
    comment", the last with the older reviewed commit when it only stands in.

    `same_diff(reviewed, sha)` answers whether the pull request's diff is the
    same at two commits (`diff_comparer`); it is called only when Qodo's summary
    is the one thing that could cover the head, and without it that never does.

    Issue #1754 is why the artefact is returned rather than only the login: the
    selector hands this to the agent, which had been re-deriving coverage and
    getting it wrong. On #1751 it read Qodo's one submitted review, anchored at
    the first commit, as Qodo's entire coverage, twice, while Qodo's summary
    comment named the head. Naming the artefact tells it where to look.

    Issue #1847 is why its URL is NOT returned. The URL carries the artefact's
    id, and on a pull request whose author lacks write access the agent used
    that id to read a comment gh-aw's integrity filter had withheld from its
    list read -- a bypass of the filter, which gh-aw's threat detection flagged
    as prompt injection on #1842. The maintainer chose to close that route
    rather than widen the filter, so the agent gets what it needs to NAME the
    artefact in an INSUFFICIENT, and no handle to fetch it by.

    Three shapes count, because the two products express it differently:

      * a submitted review whose `commit_id` is the head — Greptile's shape;
      * an inline review comment whose ORIGINAL_commit_id is the head — how a
        finding arrives. `original_commit_id` and not `commit_id`: GitHub
        RE-ANCHORS `commit_id` to the current head for a comment that still
        applies, so an old finding reports today's SHA and would satisfy this
        gate without its author having read one new line. Measured 2026-09-24
        on #1235 — a Greptile comment created on the 22nd against `1540db0f`
        reported `commit_id=e4596523`, the head pushed minutes earlier;
      * an issue comment by such a reviewer whose body NAMES the head SHA —
        Qodo's shape, because it edits one summary comment in place as new
        commits land rather than posting a new one. Measured 2026-09-24 on
        #1268: the comment's `created_at` sat two commits behind the head while
        its body cited the head SHA, so `created_at` is not the freshness
        signal and a timestamp comparison would read as stale. Naming the head
        is necessary but, for Qodo, not enough (issue #2564): the marker moves
        to a new head before that head's review is finished, so the comment
        counts only once it has settled (`SUMMARY_SETTLE_SECONDS`), judged
        against `now`, epoch seconds, which defaults to the current time. For
        Qodo it must also be the code review comment: its "PR Summary by Qodo"
        counts only as a stand-in after a push that left the diff unchanged
        (issue #3008, `_summary_stands_in`).

    A REPLY in a review thread (`in_reply_to_id` set) does not count as the
    inline shape: it answers a thread rather than reviewing the head, and
    #2544's signal for a finished Qodo review excludes replies for that reason.

    Absence is not a defect — it means nobody independent has read this head
    yet, which is a reason to withhold an approval rather than to refuse the
    pull request.
    """
    if not sha:
        return None
    if now is None:
        now = time.time()

    def found(login, artefact):
        return {"login": login, "artefact": artefact}

    for review in reviews or ():
        login = ((review.get("user") or {}).get("login")) or ""
        # A PENDING review is a draft its author has not submitted. `pr_reviews`
        # already carries the state, and counting an unsubmitted one would let
        # unfinished evidence unlock an approval (Qodo on PR #1271).
        if review.get("state") == "PENDING":
            continue
        if login in INDEPENDENT_REVIEWERS and review.get("commit_id") == sha:
            return found(login, "submitted review")
    for comment in review_comments or ():
        login = ((comment.get("user") or {}).get("login")) or ""
        # `original_commit_id` is where the comment was WRITTEN; `commit_id`
        # follows the head. See the docstring -- reading the latter makes this
        # gate vacuous on any pull request that ever received an inline finding.
        if (
            login in INDEPENDENT_REVIEWERS
            and comment.get("original_commit_id") == sha
            and comment.get("in_reply_to_id") is None
        ):
            return found(login, "inline review comment")
    for comment in comments or ():
        login = ((comment.get("user") or {}).get("login")) or ""
        titles = REVIEW_AND_SUMMARY_TITLES.get(login)
        if (
            login in INDEPENDENT_REVIEWERS
            and (titles is None or _is_titled(comment, titles[0]))
            and sha in (comment.get("body") or "")
            and _summary_settled(login, comment, now)
        ):
            return found(login, "summary comment")
    for login in REVIEW_AND_SUMMARY_TITLES:
        reviewed = _summary_stands_in(sha, login, comments or (), now, same_diff)
        if reviewed:
            return found(
                login,
                f"summary comment (its code review is of {reviewed[:8]}, and the pull "
                "request's diff is unchanged since)",
            )
    return None


# Issue #3031. The rubric's section title is quoted in it, and
# `the_renovate_path_is_wired_from_the_selector_to_the_rubric` pins the two.
RENOVATE_PATH_NOTE = (
    " (Renovate opened this pull request, so review it under the rubric's section "
    '"A pull request Renovate opened")'
)


def describe_independent_review(evidence, author=None):
    """The one line the agent is handed about independent coverage (issue #1754).

    Written for the agent's prompt, so it states the finding and where it came
    from, and says outright when there is none -- an empty string would read as
    "nobody computed this", which is a different statement.

    For an `author` the integrity filter applies to, the line also says which
    rubric section governs the review (issue #3031), so the agent does not work
    that out from the pull request's own content. A head with no coverage gets
    no such note: the answer there is INSUFFICIENT whoever opened it.
    """
    if not evidence:
        return (
            "none: no submitted review, inline review comment or summary comment by "
            f"{' or '.join(INDEPENDENT_REVIEWERS)} covers this head SHA (a Qodo "
            "code review comment naming the head counts only once it has settled, "
            "issue #2564, and its PR summary only when the diff is unchanged since the "
            "commit it reviewed, issue #3008)"
        )
    # No URL, and no id (issue #1847): see `independent_review_evidence`.
    line = f"{evidence['login']}, through its {evidence['artefact']}"
    if author in INTEGRITY_FILTERED_AUTHORS:
        line += RENOVATE_PATH_NOTE
    return line


# Issue #1629: how many automatic re-reviews one head may get after an
# INSUFFICIENT. One, so a coin-flip abstention stops costing a manual review
# while a head that keeps abstaining stops being re-reviewed after its second
# verdict. A focused pass (#1266) remains the manual remedy beyond that.
#
# The bound counts VERDICTS, not attempts (Qodo on PR #1765): a retry run that
# dies before emitting -- the credit cap, the wall clock -- leaves the count
# where it was, so the next sweep tries again. That is the same bargain a first
# review already strikes, since a head with no verdict is re-selected by every
# sweep, and it is bounded the same way: by the two scheduled sweeps a day.
INSUFFICIENT_RETRIES_PER_HEAD = 1

# Issues #1847 and #3031: the pull request authors, among REVIEW_AUTHORS in
# pr-review-batch.yml, that gh-aw's integrity filter applies to: accounts
# without write access to this repository. On a pull request one of them
# opened, the filter empties the agent's issue-comments read, so the agent
# cannot judge Qodo's summary comment. Such a pull request is reviewed under the
# rubric's "A pull request Renovate opened" section instead: the agent reads the
# whole diff itself, and the vote job refuses an APPROVE whose `covered_paths`
# do not reach every changed file. The independent review is still required;
# the vote job reads it from the unfiltered API.
#
# Keep this the one place that names them. `vfarcic` owns the repository and
# `prageethw` read back `write` on 2026-11-04, so Renovate is the only such
# author today. Before adding another, note that the rubric's section is written
# for dependency updates.
INTEGRITY_FILTERED_AUTHORS = frozenset({"app/renovate"})


def insufficient_retry_due(verdicts_at_head, evidence):
    """Should the sweep review a head again although it already has a verdict?

    The selector's idempotence skips any head with a verdict, which is right
    for every verdict but an abstention: an INSUFFICIENT on a trivial pull
    request then sat until a person approved it or a push minted a new head
    (#1605, #1608 and #1609 waited two days). So a head gets another ordinary
    pass when, and only when, all of these hold:

      * every trusted verdict at this head is INSUFFICIENT -- a REQUEST_CHANGES
        or an APPROVE is an answer, and re-asking would buy a second opinion
        nobody wanted;
      * it has had at most INSUFFICIENT_RETRIES_PER_HEAD retries, counted as the
        verdicts beyond the first, so the bound holds across sweeps without any
        state of its own -- the verdict comments are the state;
      * an independent review covers the head now (`evidence`), because the
        abstention the rubric REQUIRES is "nothing independent has read this
        head", and re-running into that answer would spend a call to repeat it.

    `verdicts_at_head` must already be filtered to trusted verdicts at this
    head, which is what `trusted_verdicts_at` returns.
    """
    return bool(evidence) and retry_budget_left(verdicts_at_head)


def retry_budget_left(verdicts_at_head):
    """The half of `insufficient_retry_due` that needs no coverage evidence.

    Split out so the selector can rule a head out on the one read of its
    verdicts before paying three more for the evidence.
    """
    if not verdicts_at_head:
        return False
    if any(v.get("verdict") != "INSUFFICIENT" for v in verdicts_at_head):
        return False
    return len(verdicts_at_head) <= INSUFFICIENT_RETRIES_PER_HEAD


def coverage_gap(verdicts, changed_paths):
    """Issue #1266: changed files no TRUSTED verdict claims to have deep-read.

    Empty means the union covers the diff. Anything in it is a file the union
    does not reach, and an `APPROVE` resting on that union is therefore an
    approval of code nobody read.

    This exists because the union rule would otherwise live only in the agent's
    prompt (Qodo's finding on PR #1268). Before focused passes, `APPROVE` was a
    claim about the agent's OWN reading, and the agent/vote split bounded the
    damage to "a diff that talks the agent into approving is approved". A union
    is different in kind: it is a claim about OTHER comments, and it is
    mechanically checkable from here — so checking it costs one comparison and
    removes a whole class of unearned approval, including the agent simply
    miscounting.

    `verdicts` must already be filtered to trusted comments. That filter is
    `_is_trusted_verdict_comment`, and it is not "the bot posted it": every
    Actions workflow shares that login, so it also requires this workflow's
    provenance marker and id (Greptile's finding on the same PR). A verdict with
    no `covered_paths`, or a malformed one, contributes NOTHING rather than an
    assumed everything.
    """
    covered = set()
    for verdict in verdicts:
        paths = verdict.get("covered_paths")
        if not isinstance(paths, list):
            continue
        covered.update(p for p in paths if isinstance(p, str))
    return sorted(set(changed_paths) - covered)


# Issue #3031: how much of the earlier verdicts the coverage line may carry.
EARLIER_PATHS_SHOWN = 200
EARLIER_REASONS_CHARS = 4000
_PLAIN_PATH = re.compile(r"[A-Za-z0-9._/@+-]+")


def describe_earlier_verdicts(verdicts, changed_paths):
    """What this workflow's earlier verdicts at this head left open (#3031).

    The agent normally reads its own earlier verdicts from the issue comments,
    and the integrity filter empties that list on a filtered author's pull
    request. So a second pass there is told which files are still uncovered and
    why each earlier pass did not approve. The reasons matter as much as the
    files: a pass that covered everything but could not settle a behaviour must
    not be followed by an approval that never heard of it.

    `verdicts` must already be trusted ones at this head (`trusted_verdicts_at`).
    A changed path with unusual characters is counted, not printed, because a
    file name is the pull request's own text and this line goes into a prompt.
    """
    gap = coverage_gap(verdicts, changed_paths)
    plain = [p for p in gap if _PLAIN_PATH.fullmatch(p)]
    shown = plain[:EARLIER_PATHS_SHOWN]
    if gap:
        files = "do not cover these changed files: " + ", ".join(shown)
        if len(gap) > len(shown):
            files += f" (and {len(gap) - len(shown)} more, not listed)"
    else:
        files = "cover every changed file"
    reasons = " | ".join(
        " ".join(str(r).split())
        for v in verdicts
        for r in (v.get("reasons") if isinstance(v.get("reasons"), list) else [])
    )
    if len(reasons) > EARLIER_REASONS_CHARS:
        reasons = reasons[:EARLIER_REASONS_CHARS] + " [cut short]"
    return (
        f"; {len(verdicts)} earlier verdict(s) by this workflow at this head {files}; "
        f"their reasons: {reasons or '(none given)'}"
    )


def focus_pass_requested(flag, only_pr):
    """Issue #1266: is this a FOCUSED follow-up pass over one head?

    True only for a manual dispatch that (a) asked for it and (b) named a single
    pull request. Both halves are load-bearing:

      * the flag alone would let a SWEEP re-review every eligible head on every
        run, since a focused pass deliberately bypasses the already-has-a-verdict
        idempotence that keeps a quiet sweep free. That is unbounded spend from
        one true-ish value;
      * `only_pr` alone is the ordinary manual single-PR review, which must keep
        its idempotence.

    The comparison is exact against `"true"`. A workflow input arrives here as a
    string, and GitHub writes booleans as lowercase `true`/`false`; anything else
    ("True", "1", "yes", a typo) is NOT an instruction to spend credits twice on
    one head, so it reads as off. Failing closed costs a re-run with the right
    value; failing open costs a bill nobody asked for.
    """
    return flag == "true" and bool(only_pr)


def latest_verdict(repo, pr_number):
    """Newest pr-review/v1 verdict written by OUR workflow, or None.

    Comments from anyone else are discarded before being parsed at all, so a
    forged or malformed block from an untrusted commenter can neither become
    authoritative nor raise. A malformed verdict from the trusted author still
    raises — that is a broken reviewer and must be loud, not silently skipped.
    """
    comments = gh_json_paginated(
        "api", f"repos/{repo}/issues/{pr_number}/comments", "--paginate",
        "--jq", "[.[] | {id, body, created_at, user: {login: .user.login}}]",
    )
    trusted = [c for c in comments if _is_trusted_verdict_comment(c)]
    for comment in sorted(trusted, key=lambda c: c["created_at"], reverse=True):
        verdict = parse_verdict(comment.get("body"))
        if verdict is not None:
            return verdict
    return None


# The marker every no-vote notice carries, so the job can recognise its own.
#
# Every notice opens with this and quotes the short head SHA -- an INSUFFICIENT
# verdict, a deny-listed pull request whose auto-merge is armed, and since #1270
# a head no independent review has read. Author plus marker plus SHA is what
# makes a notice identifiable as ALREADY POSTED FOR THIS HEAD; the reason marker
# below is what tells two of them apart, and `already_noticed_at` wants both.
NO_VOTE_MARKER = "**No vote cast**"

# Per-reason discriminators, so one no-vote notice cannot suppress another at
# the same head (issue #1270; found by Qodo and Greptile on PR #1271). Every
# no-vote branch owns one, each appears verbatim in its own notice body and in
# no other, and `already_noticed_at` REQUIRES one -- a new branch that forgets
# to mint a marker fails at the call rather than silently sharing another
# branch's key, which is exactly how this defect arrived.
NO_INDEPENDENT_REVIEW_MARKER = "No independent review covers this head"
INSUFFICIENT_MARKER = "my verdict was `INSUFFICIENT`"
AUTO_MERGE_ARMED_MARKER = "**Auto-merge is armed on this pull request.**"
SIGNING_ACTIONS_MARKER = "An action that runs beside the Apple signing key changes here"


def already_reviewed_at(reviews, sha, app_login):
    """True when `app_login` has already cast a review on this exact head.

    This is the bound that was missing (issue #1050). The vote pass is selected on
    "has a current verdict" and deliberately NOT on "has not been reviewed" — that
    is what keeps a verdict from an earlier run votable and a transiently-failed
    vote retryable — so without a per-SHA guard the daily sweep re-cast the same
    approval twice a day for as long as the head sat still.

    Keyed on `commit_id` and NOT on review state, which decides two cases:

      * a push moves the head, so the old reviews carry an old `commit_id` and the
        new head is votable. That is the case that must keep working, and it is
        the reason a SHA is the right key rather than a timestamp.
      * a review the App cast and a human then DISMISSED still counts as cast.
        Re-casting it would fight the human who dismissed it, and this job is a
        second opinion rather than an authority over one.

    An empty `app_login` returns False — fail OPEN, deliberately. The failure mode
    of fail-open is a duplicate approval, which is the noise this fixes; the
    failure mode of fail-closed is a reviewer that silently approves nothing,
    which blocks every merge it was added to unblock. The caller says so loudly.
    """
    if not app_login:
        return False
    return any(
        (review.get("user") or {}).get("login") == app_login
        and review.get("commit_id") == sha
        for review in reviews or ()
    )


def already_noticed_at(comments, sha, app_login, reason_marker):
    """True when `app_login` has already posted a no-vote notice for this head.

    The comment-only outcomes re-posted on the same cadence and for the same
    reason as the duplicate reviews, so they take the same key: author, marker,
    and the short SHA the notice itself quotes.

    `reason_marker` is part of that key and is REQUIRED, because a notice is
    identified by its reason as well as its head: an armed-auto-merge warning
    and a no-independent-review notice are different instructions to the reader,
    and neither may stand in for the other.

    Note which branch this must NOT suppress. The armed-auto-merge notice tells
    the reader to disarm auto-merge and re-run, so it has to stay re-runnable
    INTO A VOTE. It does, because that path re-reads the armed state first and
    only consults this predicate while still armed; once disarmed the job falls
    through to voting, where no review exists at this SHA and `already_reviewed_at`
    lets it through. Fail-open on an empty login, as above.
    """
    if not app_login:
        return False
    short = (sha or "")[:8]
    if not short:
        return False
    return any(
        (comment.get("user") or {}).get("login") == app_login
        and NO_VOTE_MARKER in (comment.get("body") or "")
        and short in (comment.get("body") or "")
        # `reason_marker` keys the notice by WHY no vote was cast. Without it two
        # different reasons at one head collide: #1270's no-independent-review
        # notice suppressed the armed-auto-merge warning that tells the
        # maintainer to disarm, and the INSUFFICIENT notice, leaving a stale
        # explanation in place and the reader with no instruction (Qodo and
        # Greptile on PR #1271). It is required rather than defaulted: the
        # collision came from a branch that did not pass one.
        and reason_marker in (comment.get("body") or "")
        for comment in comments or ()
    )


def bot_rejection_is_stale(reviews, sha):
    """True when the newest BOT changes-requested review sits on an older head.

    The reviewer could reject a pull request and then never look at it again.
    `reviewDecision` stays `CHANGES_REQUESTED` until the review is dismissed or
    superseded — GitHub's `dismiss_stale_reviews_on_push` dismisses APPROVALS
    only — and both the selector and the vote job skip on that decision, so a
    rejected pull request was permanently excluded from its own reviewer. The
    author pushed a fix and nothing came back. Measured on #1019: the rejection
    stayed pinned to `5f76cfdd` while the head moved to `47ce8906`, and it took a
    manual dismissal to unstick it.

    Keyed on BOT authorship, not on the App's login, because the selector holds
    no App credential and cannot ask who it is. That is sound here for a reason
    rather than by luck: a human's changes-requested must keep parking the pull
    request (it is someone else's homework, and re-deriving a verdict talks over
    them mid-fix), and the other reviewing bots post `COMMENTED` rather than
    `CHANGES_REQUESTED`. That last clause said "the only other bot" while there
    were two -- Qodo joined Greptile on 2026-09-23 -- so it is worth having the
    evidence rather than the quantifier: across the reviews on #1235, #1257,
    #1259, #1265, #1268, #1271, #1274 and #1276 on 2026-09-24, Qodo and Greptile
    posted 7 `COMMENTED` reviews each and no `CHANGES_REQUESTED` between them.
    A third app that did reject would have its rejection treated as stale once
    the head moved, which is the same bargain this function already strikes with
    its own. The vote job, which does know its own login, is stricter still.

    Dismissed reviews are ignored: a dismissal has already released the pull
    request, so it is not what is holding it.
    """
    rejections = [
        r for r in reviews or () if r.get("state") == "CHANGES_REQUESTED"
    ]
    # ANY human rejection parks it, at any age and whatever a bot also said.
    # Looking only at the bot ones and ignoring the rest was the first version of
    # this, and its own test caught it: a human rejection sitting beside a stale
    # bot one read as "stale", which would have re-reviewed over a maintainer.
    if any((r.get("user") or {}).get("type") != "Bot" for r in rejections):
        return False
    if not rejections:
        return False
    return all(r.get("commit_id") != sha for r in rejections)


def stale_own_rejections(reviews, sha, app_login):
    """The ids of `app_login`'s live CHANGES_REQUESTED reviews on an older head.

    Issue #1754. A new review from the same account supersedes its earlier one,
    so a fresh vote releases a stale rejection by itself -- but only when a vote
    is CAST. The no-vote outcomes (INSUFFICIENT, no independent review, armed
    auto-merge on a sensitive path) cast nothing, so the old CHANGES_REQUESTED
    went on holding `reviewDecision` although the reviewer's current verdict
    no longer rejected anything. On #1751 the rejection from `c1d3c1da`, both
    of whose points had been fixed, outlived an INSUFFICIENT at `c99a7f00`,
    blocked the maintainer's approval, and the pull request merged with
    `--admin`. The vote job dismisses what this returns.

    Keyed on the App's own login, never on bot-ness: dismissing anyone else's
    rejection would be this job overruling a reviewer. An empty `app_login`
    returns nothing -- fail CLOSED here, unlike `already_reviewed_at`, because
    the failure mode of guessing is dismissing a review that is not ours. A
    review already DISMISSED is not live and is left alone; one on this very
    head is the current rejection, not a stale one.
    """
    if not app_login:
        return []
    return [
        r.get("id")
        for r in reviews or ()
        if (r.get("user") or {}).get("login") == app_login
        and r.get("state") == "CHANGES_REQUESTED"
        and r.get("commit_id") != sha
        and r.get("id") is not None
    ]


def pr_reviews(repo, pr_number):
    """Every review on a pull request, paginated.

    `--paginate` is load-bearing, and so is parsing its output as a STREAM. The
    endpoint pages at 100 under `gh --paginate`, and a pull request that collects
    that many reviews would otherwise push the App's own past votes off the first
    page — silently defeating the guard on exactly the long-lived pull requests it
    matters most on. Past that boundary `gh` emits one document per page, which is
    why this goes through `gh_json_paginated` rather than `gh_json`.
    """
    return gh_json_paginated(
        "api", f"repos/{repo}/pulls/{pr_number}/reviews", "--paginate",
        # `id` is what a dismissal addresses (`stale_own_rejections`, #1754).
        "--jq", "[.[] | {id, commit_id, state, user: {login: .user.login, type: .user.type}}]",
    )


def pr_comments(repo, pr_number):
    """Every issue comment on a pull request, paginated. Same paging reason.

    `created_at` and `updated_at` are what tell `independent_review_evidence`
    whether Qodo's summary comment has settled (issue #2564).
    """
    return gh_json_paginated(
        "api", f"repos/{repo}/issues/{pr_number}/comments", "--paginate",
        "--jq", "[.[] | {body, created_at, updated_at, user: {login: .user.login}}]",
    )


def pr_review_comments(repo, pr_number):
    """Every INLINE review comment, paginated. Same paging reason as its siblings.

    `original_commit_id` is what makes these useful to `independent_review_at`:
    it is the commit the finding was WRITTEN against, so it answers "did
    somebody independent look at THIS head" without parsing anyone's prose.

    `commit_id` is fetched too, and is deliberately NOT that answer: GitHub
    moves it to the current head for a comment that still applies, so it says
    where a finding is displayed rather than what its author read.
    """
    return gh_json_paginated(
        "api", f"repos/{repo}/pulls/{pr_number}/comments", "--paginate",
        # `in_reply_to_id`: a reply answers a thread rather than reviewing the
        # head, so it is not inline coverage (issue #2564).
        "--jq", "[.[] | {commit_id, original_commit_id, in_reply_to_id, body, "
        "user: {login: .user.login}}]",
    )


def fail(message):
    print(f"::error title=Agent PR review::{message}", file=sys.stderr)
    sys.exit(1)
