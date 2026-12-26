#!/usr/bin/env python3
"""Select which pull requests the agent reviewer should look at.

Runs before any agent does, on plain `gh` calls only. When nothing is eligible it
emits an empty set and the review job is skipped entirely, so a quiet sweep costs
zero agent tokens — which is the point of doing selection here rather than asking
the agent to find its own work.
"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pr_review_common import (  # noqa: E402
    INTEGRITY_FILTERED_AUTHORS,
    describe_earlier_verdicts,
    pr_changed_paths,
    DENY_PATHS,
    bot_rejection_is_stale,
    check_status,
    deny_sort_key,
    describe_independent_review,
    diff_comparer,
    GhError,
    fail,
    gh_json,
    gh_json_paginated,
    focus_pass_requested,
    independent_review_evidence,
    insufficient_retry_due,
    latest_verdict,
    pr_comments,
    pr_review_comments,
    pr_reviews,
    retry_budget_left,
    trusted_verdicts_at,
    unresolved_threads,
)

# Authors ranked BEHIND the maintainers inside the `max_prs` cap.
#
# This is an ordering, not a gate. It used to be one — Renovate pull requests were
# eligible only when they carried `manual-review` — and that gate is gone (issue
# #1050 review). What it was reaching for was sound: do not spend tokens reviewing
# pull requests that merge without anyone reading them, measured at the time as 27
# of 40 merged Renovate PRs carrying no such label, at a 14h mean.
#
# The label was a PROXY for "a human has to look at this", and the proxy had a
# false-negative class nobody had measured. It is applied by explicit `labels:`
# arrays on individual `renovate.json` packageRules, NOT — as the comment here
# used to claim — by a pull request "not being in an automerge group". npm updates
# outside `site/**` are in no automerge group AND carry no such label, so they were
# held for a human and skipped by the reviewer at the same time: #1018, #1037 and
# #1039 sat for days with green CI and no review, while #1039's sibling #1038 —
# the identical React 19.3.0 bump against `site/package-lock.json` — automerged
# itself the same day.
#
# There is no direct signal to replace the proxy with. Renovate merges through its
# own API call rather than GitHub auto-merge, so `autoMergeRequest` is null on
# every Renovate pull request whether it will automerge or not (measured across
# #1038, #1036, #1017, #1007, #1002 and #1001: zero `auto_merge_enabled` events on
# any of them). So the choice was an inaccurate proxy or no proxy, and no proxy
# wins: the cost of reviewing a pull request that would have merged anyway is one
# model call on a lockfile diff, and the cost of skipping one that would not is
# what those three pull requests did for days.
#
# The ordering survives because dropping the gate makes it MORE load-bearing, not
# less: bot pull requests now reach selection in bulk, and without this they could
# crowd maintainer pull requests out of `max_prs`.
DEPRIORITISED_AUTHORS = {"app/renovate"}


def env(name, default=""):
    return (os.environ.get(name) or default).strip()


def touches_denied(repo, number):
    """The protected paths this pull request touches, most-specific-reason first.

    Sorted rather than left in the API's order, because `denied_paths` is truncated
    before it reaches the vote job and that job explains the pull request by the
    first match. The API returns paths alphabetically, which put `.github/` first
    and `src/daemon_protocol.rs` last — the exact inverse of how severe they are.
    """
    # Streamed, not `gh_json`: past 100 files `gh --paginate` emits one JSON
    # document per page and a single `json.loads` raises. This is the call site
    # closest to that boundary — PR #1035 carries 70 files — and it raises out of
    # the selection loop, so it would take the WHOLE sweep down rather than one
    # pull request. Issue #1050 review.
    files = gh_json_paginated(
        "api", f"repos/{repo}/pulls/{number}/files", "--paginate",
        "--jq", "[.[].filename]",
    )
    denied = [f for f in files if any(f.startswith(p) for p in DENY_PATHS)]
    return sorted(denied, key=deny_sort_key)


def vote_note(author_may_vote, denied):
    """The selection log's note on what the vote job will do with a verdict.

    Issue #1629: this used to read "verdict only" for a deny-listed pull request,
    which stopped being true with #998 -- the vote job votes on one, with a
    `needs-human-eye` marker, unless auto-merge is armed. #1606 was approved that
    way while its selection line said "verdict only", which read as a vote that
    should have been withheld. Only an author outside VOTE_AUTHORS gets a verdict
    and no vote.
    """
    if not author_may_vote:
        return "  (verdict only: author not in VOTE_AUTHORS)"
    if denied:
        return (
            "  (sensitive path: votes with a needs-human-eye marker unless auto-merge "
            f"is armed: {denied[:5]})"
        )
    return ""


def main():
    repo = env("REPO")
    only_pr = env("ONLY_PR")
    # "review" selects pull requests that NEED a verdict; "vote" selects those
    # that HAVE a current one and may be voted on. Two passes, because a verdict
    # produced by this run must still be votable, and a verdict produced by an
    # earlier run must not be orphaned just because it is no longer new.
    mode = env("SELECT_MODE", "review")
    # Issue #1266: a FOCUSED follow-up pass re-reviews a head that already has a
    # verdict, covering only what earlier verdicts did not. Idempotence below
    # would otherwise skip it, which is right for every other caller: the sweep
    # must not pay for a head twice.
    #
    # ONLY_PR is required, and that is the guard rather than a convenience. The
    # flag reaches this script only from a manual `workflow_dispatch`, but an
    # input is a string someone can also set on a sweep, and a focused SWEEP
    # would re-review every eligible head on every run — unbounded spend from one
    # true-ish value. Requiring a single named pull request bounds it to the one
    # the operator asked for.
    focus_unreviewed = focus_pass_requested(env("FOCUS_UNREVIEWED", ""), only_pr)
    review_authors = set(env("REVIEW_AUTHORS").split())
    vote_authors = set(env("VOTE_AUTHORS").split())
    try:
        max_prs = max(1, int(env("MAX_PRS", "5")))
    except ValueError:
        max_prs = 5

    # Live requires ALL of: the repo variable, an event that is allowed to vote,
    # and a dispatch that did not ask for a dry run.
    #
    # The event check is not redundant. A pull_request event carries no dry_run
    # input, so without it live-ness would fall back to the repo variable alone —
    # meaning a temporary pull_request trigger added for testing could cast real
    # approvals. Voting events are named explicitly so that adding any new trigger
    # is inert until someone decides otherwise.
    # A pull_request run can never vote — that keeps a temporary test trigger,
    # or any trigger added later, inert until someone decides otherwise. The
    # schedule CAN vote, which makes PR_REVIEW_LIVE the single honest switch:
    # setting it authorises approvals, including unattended ones on the daily
    # sweep. That is deliberate — one clear switch beats two overlapping guards,
    # where "can it vote?" depended on both the variable and which trigger
    # fired, and someone could reasonably believe voting was off when it wasn't.
    voting_events = {"schedule", "workflow_dispatch"}
    live = (
        env("REPO_LIVE") == "true"
        and env("EVENT_NAME") in voting_events
        and env("DISPATCH_DRY_RUN") != "true"
    )

    owner = repo.split("/")[0]
    prs = gh_json(
        "pr", "list", "--repo", repo, "--state", "open", "--limit", "100",
        "--json", "number,author,isDraft,headRefOid,baseRefName,headRepositoryOwner,reviewDecision",
    ) or []

    # Maintainer pull requests first, so a burst of bot pull requests can never
    # crowd them out of the max_prs cap.
    prs.sort(key=lambda p: p["author"]["login"] in DEPRIORITISED_AUTHORS)

    items, skipped = [], []
    # Advisory reds, per selected pull request. Kept out of `items` on purpose:
    # that list becomes the review job's matrix payload, and this is for the log.
    advisories = {}
    # What the vote job will do with each selected pull request, for the log.
    vote_notes = {}
    # Pull requests that passed the filters needing no API read, and those of
    # them skipped because a read failed (the `except GhError` below).
    readable, unreadable = 0, []
    for pr in prs:
        try:
            number, sha = pr["number"], pr["headRefOid"]
            author = pr["author"]["login"]

            if only_pr and str(number) != only_pr:
                continue
            if pr["isDraft"]:
                skipped.append((number, "draft"))
                continue
            if author not in review_authors:
                skipped.append((number, f"author {author} not in REVIEW_AUTHORS"))
                continue
            if (pr.get("headRepositoryOwner") or {}).get("login") != owner:
                skipped.append((number, "fork"))
                continue
            readable += 1

            if pr.get("reviewDecision") == "CHANGES_REQUESTED":
                # ... unless the only thing holding it is OUR OWN rejection, on a head
                # that has since moved. `dismiss_stale_reviews_on_push` dismisses
                # approvals and not changes-requested, so without this a pull request
                # the reviewer rejected was excluded from the reviewer FOREVER: the
                # author pushes a fix and nothing ever looks again (#1019 needed a
                # manual dismissal to escape). A human's changes-requested still
                # parks it — that is someone else's homework.
                if not bot_rejection_is_stale(pr_reviews(repo, number), sha):
                    skipped.append((number, "changes requested by a reviewer"))
                    continue
                print(f"note #{number}: re-reviewing; my own rejection predates {sha[:8]}")

            # Issue #1086: the gate is the contexts branch protection REQUIRES, read
            # from the live ruleset. It used to be "no check on the head has failed",
            # which made every advisory job a veto — and because this reviewer's
            # approval is what satisfies the required-review rule, an advisory red
            # blocked the only thing that could unblock the merge. PR #1076 lost its
            # approval to a `devbox` job that died on a third-party CDN's 504 with all
            # five required contexts green.
            green, why, advisory = check_status(repo, sha)
            if not green:
                skipped.append((number, why))
                continue
            if advisory:
                advisories[number] = advisory

            open_threads = unresolved_threads(repo, number)
            if open_threads:
                skipped.append((number, f"{open_threads} unresolved review thread(s)"))
                continue

            existing = latest_verdict(repo, number)
            has_current_verdict = bool(existing and existing.get("head_sha") == sha)

            # Issue #1629: an abstention gets ONE more ordinary pass once an
            # independent review covers the head; `insufficient_retry_due` has the
            # bound and why it is safe to count from the comments alone. The budget
            # is checked first because it is one read, and a head with no retry
            # left -- or a settled verdict -- needs none of the evidence reads below
            # (Qodo and Greptile on PR #1765).
            verdicts_at_head = None
            if mode == "review" and has_current_verdict and not focus_unreviewed:
                verdicts_at_head = trusted_verdicts_at(repo, number, sha)
                if not retry_budget_left(verdicts_at_head):
                    # Idempotence: nothing to add for a head that already has a verdict.
                    skipped.append((number, f"already has a verdict for {sha[:8]}"))
                    continue

            # Issue #1754: the review pass computes independent coverage HERE, from
            # the unfiltered API, and hands it to the agent. The agent's own reads go
            # through gh-aw's integrity filter, which on a pull request whose author
            # lacks write access returns the issue comments as an empty list, so
            # Qodo's summary comment -- the artefact that names the head -- is the
            # one it cannot see. The vote pass recomputes this itself.
            evidence = None
            if mode == "review":
                evidence = independent_review_evidence(
                    sha,
                    pr_comments(repo, number),
                    pr_review_comments(repo, number),
                    pr_reviews(repo, number),
                    same_diff=diff_comparer(repo, pr["baseRefName"]),
                )

            if verdicts_at_head is not None:
                if not insufficient_retry_due(verdicts_at_head, evidence):
                    skipped.append((
                        number,
                        f"already has a verdict for {sha[:8]}; its INSUFFICIENT is retried "
                        "once an independent review covers it",
                    ))
                    continue
                print(
                    f"note #{number}: re-reviewing {sha[:8]} once; its only verdict is "
                    f"INSUFFICIENT and {evidence['login']} now covers it"
                )
            if mode == "review" and has_current_verdict and focus_unreviewed:
                # Said out loud because the run costs credits and the operator asked
                # for it: a focused pass is the ONE case where paying twice for a
                # head is the point. What makes it worth paying is that the second
                # verdict covers what the first one declined to, which the agent
                # reads out of the earlier verdict's `covered_paths`.
                print(f"note #{number}: focused re-review of {sha[:8]}; it already has a verdict")
            if mode == "vote" and not has_current_verdict:
                skipped.append((number, f"no current verdict for {sha[:8]}"))
                continue

            denied = touches_denied(repo, number)
            vote_allowed = author in vote_authors and not denied
            # A deny-listed pull request is still SELECTED in vote mode (issue #998):
            # the vote job decides between approving it with a visible attention
            # marker and declining, based on whether auto-merge is armed. Only an
            # author outside VOTE_AUTHORS is dropped here, since nothing downstream
            # would act on it.
            if mode == "vote" and author not in vote_authors:
                skipped.append((number, f"author {author} not in VOTE_AUTHORS"))
                continue

            items.append({
                "number": number,
                "sha": sha,
                "vote_allowed": vote_allowed,
                # Truncated to keep the matrix payload small, and safe to truncate
                # ONLY because touches_denied sorted by deny_sort_key: the governing
                # path is now at index 0, so the vote job's explanation cannot depend
                # on what fell off the end. It still shortens the "Touches:" line on a
                # pull request with more than five protected paths, which is a display
                # limit rather than a lost reason.
                "denied_paths": denied[:5],
            })
            vote_notes[number] = vote_note(author in vote_authors, denied)
            if mode == "review":
                # Only the review job reads it; the vote job recomputes coverage.
                items[-1]["independent_review"] = describe_independent_review(evidence, author)
                if has_current_verdict and evidence and author in INTEGRITY_FILTERED_AUTHORS:
                    # Issue #3031: the filter hides this workflow's own earlier
                    # verdicts from the agent here, so hand over what they left open.
                    items[-1]["independent_review"] += describe_earlier_verdicts(
                        trusted_verdicts_at(repo, number, sha), pr_changed_paths(repo, number)
                    )
            if len(items) >= max_prs:
                break
        except GhError as exc:
            # One pull request GitHub would not answer for is that pull request's
            # problem, not the sweep's. On 2026-11-17 the 14:06 sweep died here:
            # `pulls/2376/files` returned HTTP 500 ("this diff is temporarily
            # unavailable due to heavy server load"), the exception left the loop,
            # `prepare` failed, and no pull request was reviewed that day. Skipping
            # it is the safe direction: it gets no verdict and no vote this run,
            # and the next sweep reads it again. Only a failed `gh` call is caught;
            # a malformed verdict from the trusted author still raises, because a
            # broken reviewer must be loud (`latest_verdict`).
            print(f"::warning::skipped #{pr['number']} this run: {exc}")
            skipped.append((pr["number"], f"could not be read this run: {exc}"))
            unreadable.append(pr["number"])
            continue

    for number, why in skipped:
        print(f"skip #{number}: {why}")
    for item in items:
        print(f"review #{item['number']} @ {item['sha'][:8]}{vote_notes[item['number']]}")
        # Said out loud rather than swallowed: "selected anyway" is a different
        # statement from "nothing was red", and the reader should not have to
        # open the pull request to tell them apart.
        if item["number"] in advisories:
            failures = ", ".join(advisories[item["number"]])
            print(f"note #{item['number']}: advisory (not required, not a gate): {failures}")
    print(f"\nselected {len(items)}, live={live}")

    if only_pr and not items:
        # An explicit request that selects nothing is a mistake worth surfacing,
        # unlike an empty sweep which is the normal quiet case.
        print(f"::warning::#{only_pr} was requested but is not eligible; see skip reasons above")

    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        out.write(f"items={json.dumps(items, separators=(',', ':'))}\n")
        out.write(f"count={len(items)}\n")
        out.write(f"live={'true' if live else 'false'}\n")

    # Skipping an unreadable pull request is right when the others can still be
    # read. When none of them can, GitHub (or this token) is failing for the
    # whole repository, and a green run selecting nothing would hide that
    # (Qodo on #2386). Written after the outputs, so the log above still names
    # every skip.
    if unreadable and len(unreadable) == readable:
        fail(
            f"every eligible pull request ({len(unreadable)}) failed a GitHub read "
            "this run; see the warnings above"
        )


if __name__ == "__main__":
    main()
