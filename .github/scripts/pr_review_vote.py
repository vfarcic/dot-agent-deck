#!/usr/bin/env python3
"""Cast the review the agent asked for, after re-validating everything itself.

This is the only place the App token exists, and it holds it precisely because
the agent must not. It re-checks the head SHA and the required contexts rather
than trusting the selection job, so a pull request that moved while the agent was
thinking is never voted on.

Failure policy: a MISSING or MALFORMED verdict fails the job. An agent that
produced nothing must be visible, not silently treated as "no opinion" — that is
the difference between a reviewer that is off and a reviewer that looks fine.

Issue #998 — sensitive paths. A pull request touching DENY_PATHS used to get no
vote at all, which left it waiting on a second maintainer: the exact situation
this reviewer exists to avoid, pushing the author back toward an admin bypass.
It now depends on whether a human will be the one merging:

  * auto-merge NOT armed -> vote, with the reason stated loudly in the review
    body and a label so the risk is visible from the pull request list.
  * auto-merge ARMED -> no vote, and say so on the pull request. A marker is
    worthless when nobody opens the page, and arming auto-merge is a
    declaration of "merge this without me looking" — on a sensitive path that
    is exactly when this reviewer should decline to be the only reader.

Either way the job now SAYS what it did. Before #998 the reason lived in a
`print()` that went to the workflow log, so a green verdict with no approval
looked like a bug and could only be explained by reading the run.

Issue #1050 - idempotence, which lives HERE and not in the selector. The vote
pass is selected on "has a current verdict", deliberately: that is what keeps a
verdict from an earlier run votable and a transiently-failed vote retryable. The
missing half was a bound, so the daily sweep re-cast the same approval on an
unchanged head twice a day. Every outcome below is now keyed on the head SHA -
the job asks whether it has already acted on THIS head before acting again. It
belongs in this job because the App's own identity is only known here, from the
token step's `app-slug`; the selector holds no App credential and cannot ask who
it is. Cost of that placement is one cheap `gh`-only matrix leg per already-voted
pull request, which is also what preserves the retry: a vote that failed left no
review at that SHA, so the next sweep sees nothing and casts it.
"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pr_review_common import (  # noqa: E402
    DENY_PRECEDENCE,
    already_noticed_at,
    already_reviewed_at,
    checks_green,
    fail,
    gh,
    gh_json,
    gh_ok,
    coverage_gap,
    diff_comparer,
    AUTO_MERGE_ARMED_MARKER,
    independent_review_at,
    changes_signing_job_actions,
    INSUFFICIENT_MARKER,
    INTEGRITY_FILTERED_AUTHORS,
    NO_INDEPENDENT_REVIEW_MARKER,
    SIGNING_ACTIONS_MARKER,
    latest_verdict,
    pr_changed_paths,
    pr_file_patches,
    pr_review_comments,
    trusted_verdicts_at,
    pr_comments,
    pr_reviews,
    stale_own_rejections,
)

ATTENTION_LABEL = "needs-human-eye"

# Why each deny-listed path needs a human, in the words the merger needs to read.
#
# Keyed by prefix, and the PRECEDENCE is DENY_PRECEDENCE in pr_review_common —
# not this dict's insertion order. Ordering lived here until #1000 review, which
# is what let it disagree with the selector's truncation of `denied_paths`; the
# selector now sorts by the same tuple, so one edit moves both. Adding a prefix
# here without adding it there leaves it unreachable, which
# `the_deny_reasons_and_the_precedence_cover_each_other` fails on.
DENY_REASONS = {
    "src/daemon_protocol.rs": (
        "This changes the TUI↔daemon protocol. **CLAUDE.md rule 12 requires a manual "
        "cross-version test** — a previous-release daemon started *with agents under it*, "
        "then this branch's TUI against it, confirming a delegate still routes and hooks "
        "still arrive. `tests/daemon_protocol.rs` cannot cover that: its 28 tests all "
        "compile from one source tree, so they prove the wire shape is self-consistent, "
        "not that an old and a new build interoperate. Nothing I can read tells me whether "
        "that test was run."
    ),
    ".github/workflows/pr-review": (
        "This edits **my own workflow**. I am not a trustworthy reviewer of changes to the "
        "thing that decides what I may approve."
    ),
    ".github/scripts/pr_review_": (
        "This edits **my own selection and voting logic**, including the rules that decide "
        "which pull requests I may approve."
    ),
    "CLAUDE.md": (
        "This edits the **rules I review against**. Approving it would let a pull request "
        "change its own criteria."
    ),
    "scripts/apply-branch-protection.sh": (
        "This edits the script that **reconstructs the branch-protection ruleset**, and "
        "`apply` is a full PUT that deletes every rule it does not emit."
    ),
    "MAINTAINERS.md": "This edits the **record of who the maintainers are**.",
    "greptile.json": "This edits the **other reviewer's configuration**.",
    ".pr_agent.toml": "This edits the **other reviewer's configuration**.",
    "scripts/ci-changes.sh": (
        "This edits the **path classification `ci.yml` uses** to decide which Linux "
        "jobs to skip; a change here can skip the required checks' work."
    ),
    ".github/": (
        "This edits **CI or repository automation**, which is how permissions and gates get "
        "widened."
    ),
}


def deny_reason(paths):
    """The most specific explanation for why these paths need a human.

    Precedence comes from DENY_PRECEDENCE, which the selector also sorts by — so
    the reason cannot depend on which paths survived its `denied_paths` truncation.
    """
    for prefix in DENY_PRECEDENCE:
        if any(p.startswith(prefix) for p in paths):
            return DENY_REASONS[prefix]
    return "This touches a path that requires a human approval."


def auto_merge_armed(repo, pr_number):
    """Read the auto-merge state fresh, at the moment it is about to be acted on.

    Deliberately re-read rather than reused from the step-1 snapshot: several
    network round-trips (the check sweep, the verdict fetch) sit between the two
    points, and arming auto-merge in that window would turn an approval into an
    unattended merge on a sensitive path. This NARROWS the window to one call; it
    does not close it. Nothing here can — GitHub offers no way to approve and
    assert "and auto-merge was not armed" atomically, so a caller arming it
    microseconds after this returns still wins. One call's width is the floor.
    """
    current = gh_json(
        "pr", "view", pr_number, "--repo", repo, "--json", "autoMergeRequest"
    )
    return (current or {}).get("autoMergeRequest") is not None


def add_label(repo, pr_number):
    """Best-effort. Needs `issues: write` on the App; a failure must not lose the vote."""
    if not gh_ok("pr", "edit", pr_number, "--repo", repo, "--add-label", ATTENTION_LABEL):
        print(
            f"#{pr_number}: could not apply the {ATTENTION_LABEL!r} label. The App needs "
            "`issues: write`, and the label must exist. The review body still carries the "
            "reason, so this is a lost signal rather than a lost gate."
        )
        return False
    return True


def clear_label(repo, pr_number):
    """Drop the attention marker when the diff is no longer sensitive.

    The label is applied per-review, but it outlives the diff that earned it: a
    later push can remove every protected path, and the ordinary path would then
    vote normally while the pull request still advertises itself as needing a
    human eye. `--remove-label` on a pull request that does not carry it is a
    no-op that exits 0, so this needs no "is it there" probe.
    """
    gh_ok("pr", "edit", pr_number, "--repo", repo, "--remove-label", ATTENTION_LABEL)


def attention_body(decision, reason, touched, sha, reasons):
    """The review body for a sensitive pull request the App is still voting on.

    Heading and closing both follow `decision`. Submitting `--request-changes`
    under an "Approved" heading told the author the opposite of what was decided,
    precisely when defects had been found, so the two are derived here together
    rather than written once and reused across both verdicts.
    """
    if decision == "APPROVE":
        heading = "## ⚠️ Approved, but read this before merging"
        closing = (
            "I reviewed the diff and found it sound, so this approval satisfies the "
            "required review and you are not waiting on a second maintainer. It is "
            "**not** a statement that the obligation above has been met — I cannot see "
            "whether it has. You are the human in this loop."
        )
    else:
        heading = "## ⚠️ Changes requested — and read this before merging"
        closing = (
            "I reviewed the diff and found the defects above, so this is a rejection "
            "and **not** an approval: it does not satisfy the required review. The "
            "obligation above stands on top of them, and I cannot see whether it has "
            "been met. You are the human in this loop."
        )
    return (
        f"{heading}\n\n{reason}\n\n"
        f"**Touches:** {touched}\n\n"
        f"---\n\nAutomated review (`{decision}`) for `{sha[:8]}`.\n\n{reasons}\n\n"
        f"{closing}"
    )


def comment(repo, pr_number, body):
    gh_ok("pr", "comment", pr_number, "--repo", repo, "--body", body)


def withdraw_stale_rejections(repo, pr_number, sha, app_login, decision):
    """Dismiss my own CHANGES_REQUESTED reviews of older heads (issue #1754).

    Best-effort, like the label: a failed dismissal must not lose the vote that
    may follow it, and it is retried by the next sweep that reaches this head.
    """
    for review_id in stale_own_rejections(pr_reviews(repo, pr_number), sha, app_login):
        dismissed = gh_ok(
            "api", "-X", "PUT",
            f"repos/{repo}/pulls/{pr_number}/reviews/{review_id}/dismissals",
            "-f", f"message=Superseded: my verdict for `{sha[:8]}` is `{decision}`, "
                  "so this rejection of an earlier head no longer stands.",
            "-f", "event=DISMISS",
        )
        print(
            f"#{pr_number}: {'dismissed' if dismissed else 'could NOT dismiss'} my stale "
            f"rejection {review_id}; my verdict for {sha[:8]} is {decision}"
        )


def main():
    repo = os.environ["REPO"]
    pr_number = os.environ["PR_NUMBER"]
    expected_sha = os.environ["EXPECTED_SHA"]
    # The App's own login, as `<app-slug>[bot]`. Supplied by the token step rather
    # than hardcoded, so renaming the App cannot silently un-key the guards below.
    app_login = (os.environ.get("APP_LOGIN") or "").strip()
    vote_allowed = os.environ.get("VOTE_ALLOWED", "").lower() == "true"
    try:
        denied_paths = json.loads(os.environ.get("DENIED_PATHS") or "[]")
    except json.JSONDecodeError:
        denied_paths = []

    # 1. The pull request must not have moved since the agent read it.
    current = gh_json(
        "pr",
        "view",
        pr_number,
        "--repo",
        repo,
        "--json",
        "headRefOid,baseRefName,isDraft,reviewDecision,author",
    )
    if current["headRefOid"] != expected_sha:
        print(
            f"#{pr_number}: head moved {expected_sha[:8]} -> {current['headRefOid'][:8]} "
            "during review; not voting. The next sweep will re-review."
        )
        return
    if current["isDraft"]:
        print(f"#{pr_number}: converted to draft during review; not voting.")
        return
    if current.get("reviewDecision") == "CHANGES_REQUESTED":
        # Exact here, because this job DOES know its own login: re-vote only when
        # every live changes-requested review is mine and predates this head. A
        # human's rejection still stops the vote. Casting a new review supersedes
        # my own earlier one, which is what releases the pull request; it cannot
        # clear anyone else's.
        mine = [
            r
            for r in pr_reviews(repo, pr_number)
            if r.get("state") == "CHANGES_REQUESTED"
        ]
        others = [r for r in mine if (r.get("user") or {}).get("login") != app_login]
        stale = mine and not others and all(
            r.get("commit_id") != expected_sha for r in mine
        )
        if not stale:
            print(f"#{pr_number}: a reviewer requested changes during review; not voting.")
            return
        print(
            f"#{pr_number}: my own rejection predates {expected_sha[:8]}; re-voting on "
            "the new head."
        )

    if not app_login:
        # Fail OPEN and say so. Refusing to vote here would block every merge this
        # reviewer exists to unblock; voting twice is merely noise. See
        # already_reviewed_at() for why that is the right way round.
        print(
            f"::warning title=Agent PR review::#{pr_number}: APP_LOGIN is empty, so I "
            "cannot tell my own past votes apart from anyone else's. Voting without the "
            "per-SHA guard - this may duplicate an approval (issue #1050). Check the "
            "`app-slug` output on the token step."
        )

    # 2. I must not already have voted on this exact head (issue #1050).
    #
    # Before the gates, because it is the cheapest way out and because a head I
    # have already voted on needs no re-verification: the vote that stands was
    # cast against these same contexts at this same SHA.
    if already_reviewed_at(pr_reviews(repo, pr_number), expected_sha, app_login):
        print(
            f"#{pr_number}: already reviewed {expected_sha[:8]}; not voting again. "
            "A push moves the head and makes it votable once more."
        )
        return

    # 3. The gates must still be green, checked here and not taken on trust.
    green, why = checks_green(repo, expected_sha)
    if not green:
        print(f"#{pr_number}: not voting - {why}")
        return

    # 4. There must be a verdict, and it must be for this exact SHA.
    try:
        verdict = latest_verdict(repo, pr_number)
    except ValueError as exc:
        fail(f"#{pr_number}: verdict comment is malformed: {exc}")
        return
    if verdict is None:
        fail(
            f"#{pr_number}: the reviewer produced no verdict comment. The agent step "
            "reported success but wrote nothing - treat this as a broken reviewer, "
            "not as an absent opinion."
        )
        return
    if verdict.get("head_sha") != expected_sha:
        fail(
            f"#{pr_number}: verdict is for {verdict['head_sha'][:8]} but head is "
            f"{expected_sha[:8]}; refusing to apply a stale verdict."
        )
        return
    if str(verdict.get("pr")) != str(pr_number):
        fail(f"#{pr_number}: verdict names pr {verdict.get('pr')}; refusing.")
        return

    decision = verdict["verdict"]
    reasons = "\n".join(f"- {r}" for r in verdict.get("reasons", [])) or "- (none given)"

    # Issue #1266: an APPROVE may now rest on coverage accumulated across
    # SEVERAL focused passes, so verify the union here rather than trusting the
    # agent to have added it up. Before focused passes this check would have
    # been redundant -- APPROVE was a claim about the agent's own reading, and
    # the split deliberately bounds the damage of a diff that talks it into
    # approving. A union is a claim about OTHER comments, and it is checkable
    # from here, so it is checked (Qodo on PR #1268).
    #
    # Refusing is a `fail`, not a downgrade to a notice: an APPROVE whose
    # coverage does not add up means the reviewer and this job disagree about
    # what was read, and that is a broken reviewer rather than a quiet
    # no-vote. Loud beats silent, the same way a malformed verdict is loud.
    if decision == "APPROVE":
        # Issue #1270: what an approval from this workflow now asserts is
        # "nothing is outstanding", and the evidence for that is somebody
        # INDEPENDENT having read this head -- not this workflow, which is the
        # actor being gated. Four agents read every diff here (the author's,
        # the other maintainer's, Qodo's, then this one) and on 2026-09-24 this
        # one contributed zero findings on both pull requests it read, so its
        # job is to adjudicate that evidence rather than to be a fourth reader.
        #
        # Withheld, not refused: "nobody independent has read this head yet" is
        # a reason to wait. A `fail` would turn an ordinary sequencing gap -- a
        # push that outran the reviewer, or a pull request opened before Qodo
        # existed, as #1235 was -- into a red job.
        reviewer = independent_review_at(
            expected_sha,
            pr_comments(repo, pr_number),
            pr_review_comments(repo, pr_number),
            pr_reviews(repo, pr_number),
            same_diff=diff_comparer(repo, current["baseRefName"]),
        )
        if reviewer is None:
            # A no-vote outcome, so it withdraws my stale rejection (#1754) --
            # before the repeat check, since that check returns early.
            withdraw_stale_rejections(repo, pr_number, expected_sha, app_login, decision)
            if already_noticed_at(
                pr_comments(repo, pr_number),
                expected_sha,
                app_login,
                NO_INDEPENDENT_REVIEW_MARKER,
            ):
                print(
                    f"#{pr_number}: no independent review at {expected_sha[:8]}, already "
                    "said so; not repeating it."
                )
                return
            comment(
                repo,
                pr_number,
                f"**No vote cast** for `{expected_sha[:8]}`, even though my verdict was "
                f"`{decision}`.\n\nNo independent review covers this head yet. My approval "
                "reports that nothing is outstanding, and that rests on somebody other than "
                "me having read the code -- so there is nothing here for me to adjudicate."
                "\n\nComment `/review` to ask for one, then re-run this workflow.",
            )
            print(f"#{pr_number}: no independent review at {expected_sha[:8]}; no vote cast.")
            return
        print(f"#{pr_number}: independent review at {expected_sha[:8]} by {reviewer}.")

        # The union check (Qodo on #1268) applies to a verdict that CLAIMS
        # accumulated coverage: a focused pass (#1270), or a review of a pull
        # request whose author the integrity filter applies to. The ordinary
        # gate never asserts it read the diff, so demanding full coverage of it
        # would refuse every approval.
        # `covered_paths` IS the claim, and its PRESENCE is what makes it --
        # keyed on the key, not its truthiness, because `covered_paths: []` is a
        # focused pass claiming it covered nothing, which must fail the union
        # check rather than skip it (Greptile and Qodo on PR #1271).
        #
        # Issue #3031: for a filtered author the claim is REQUIRED, not
        # optional. The agent cannot read the independent review's summary
        # there, so its own read of the whole diff is what stands in for
        # judging it, and an APPROVE that does not claim that read is refused.
        author = (current.get("author") or {}).get("login")
        coverage_required = author in INTEGRITY_FILTERED_AUTHORS
        if "covered_paths" in verdict or coverage_required:
            gap = coverage_gap(
                trusted_verdicts_at(repo, pr_number, expected_sha),
                pr_changed_paths(repo, pr_number),
            )
            if gap:
                shown = ", ".join(gap[:5]) + (f" (+{len(gap) - 5} more)" if len(gap) > 5 else "")
                fail(
                    f"#{pr_number}: APPROVE at {expected_sha[:8]} must cover the whole diff "
                    f"({f'required for {author}, #3031' if coverage_required else 'it claims to'}), "
                    f"but no trusted verdict covers {len(gap)} changed file(s): {shown}. "
                    f"Refusing to vote. A focused pass can add the missing files: "
                    f"gh workflow run pr-review-batch.yml -f pr_number={pr_number} "
                    f"-f focus_unreviewed=true -f dry_run=false"
                )
                return

        # Issue #3031: enforced here, not only asked of the agent, because an
        # approval is all an agent needs to merge this.
        if coverage_required and changes_signing_job_actions(pr_file_patches(repo, pr_number)):
            withdraw_stale_rejections(repo, pr_number, expected_sha, app_login, decision)
            if already_noticed_at(
                pr_comments(repo, pr_number), expected_sha, app_login, SIGNING_ACTIONS_MARKER
            ):
                print(
                    f"#{pr_number}: signing-job action change at {expected_sha[:8]}, already "
                    "said so; not repeating it."
                )
                return
            comment(
                repo,
                pr_number,
                f"**No vote cast** for `{expected_sha[:8]}`, even though my verdict was "
                f"`{decision}`.\n\nAn action that runs beside the Apple signing key changes here "
                "(`actions/download-artifact` or "
                "`actions/upload-artifact` in `release.yml`), and `renovate.json` holds that "
                "for a person to read. It needs a person's approval.",
            )
            print(f"#{pr_number}: signing-job action change; a person must approve.")
            return

    # Issue #1754: a verdict that no longer rejects withdraws my own rejection of
    # an older head. A vote cast below would supersede it anyway, but several
    # branches below cast nothing, and on #1751 an INSUFFICIENT left a fixed
    # rejection blocking the maintainer's approval. Placed AFTER the APPROVE
    # checks, so an approval this job refuses -- a coverage gap fails above --
    # leaves the old rejection standing (Qodo on PR #1765); the no-independent-
    # review branch, which returns above, withdraws it itself. A REQUEST_CHANGES
    # keeps the old one, which its own new rejection supersedes.
    if decision != "REQUEST_CHANGES":
        withdraw_stale_rejections(repo, pr_number, expected_sha, app_login, decision)

    if decision == "INSUFFICIENT":
        # Say it once per head. The verdict is fixed for this SHA, so a re-post
        # carries no new information and only teaches the reader to scroll past it.
        if already_noticed_at(
            pr_comments(repo, pr_number), expected_sha, app_login, INSUFFICIENT_MARKER
        ):
            print(
                f"#{pr_number}: verdict INSUFFICIENT and already said so for "
                f"{expected_sha[:8]}; not repeating it."
            )
            return
        comment(
            repo,
            pr_number,
            f"**No vote cast** for `{expected_sha[:8]}` — my verdict was `INSUFFICIENT`, "
            "meaning I could not review this confidently. This needs a human review; it is "
            "not an approval and not a rejection.",
        )
        print(f"#{pr_number}: verdict INSUFFICIENT - no vote cast, human review needed.")
        return

    # 5. Sensitive paths: whether a human will be the one merging decides this.
    if not vote_allowed:
        reason = deny_reason(denied_paths)
        touched = ", ".join(f"`{p}`" for p in denied_paths[:5]) or "a protected path"
        # Read this last, not from the step-1 snapshot: see auto_merge_armed().
        if auto_merge_armed(repo, pr_number):
            # Only suppress the repeat while auto-merge is STILL armed, which is
            # what keeps the notice's own instruction honest: disarming drops out
            # of this branch entirely and the job votes. Reached only when armed,
            # so the guard can never strand a pull request the reader has acted on.
            if already_noticed_at(
                pr_comments(repo, pr_number),
                expected_sha,
                app_login,
                AUTO_MERGE_ARMED_MARKER,
            ):
                print(
                    f"#{pr_number}: deny-listed, auto-merge still armed, and already said "
                    f"so for {expected_sha[:8]}; not repeating it."
                )
                return
            comment(
                repo,
                pr_number,
                f"**No vote cast** for `{expected_sha[:8]}`, even though my verdict was "
                f"`{decision}`.\n\n{reason}\n\nTouches: {touched}\n\n"
                "**Auto-merge is armed on this pull request.** Approving it would merge it "
                "with no human ever opening the page, and a warning nobody reads is not a "
                "safeguard. Disarm auto-merge and re-run the reviewer if you want my "
                "approval on the record; merge it yourself if you would rather not.",
            )
            print(
                f"#{pr_number}: deny-listed AND auto-merge armed - no vote. "
                f"verdict was {decision}."
            )
            return

        flag = "--approve" if decision == "APPROVE" else "--request-changes"
        labelled = add_label(repo, pr_number)
        body = attention_body(decision, reason, touched, expected_sha, reasons)
        gh("pr", "review", pr_number, "--repo", repo, flag, "--body", body)
        print(
            f"#{pr_number}: cast {decision} for {expected_sha[:8]} with an attention marker "
            f"(label {'applied' if labelled else 'NOT applied'}); touches {denied_paths[:3]}"
        )
        return

    # 6. The ordinary case. Nothing protected is touched at this SHA, so an
    # attention marker from an earlier one is now a lie the pull request list tells.
    clear_label(repo, pr_number)
    body = (
        f"Automated review (`{decision}`) for `{expected_sha[:8]}`.\n\n{reasons}\n\n"
        "This vote was cast by the review App on the verdict linked above. "
        "It is a second opinion, not a substitute for one: any maintainer can "
        "still request changes, and unresolved review threads still block the merge."
    )
    flag = "--approve" if decision == "APPROVE" else "--request-changes"
    gh("pr", "review", pr_number, "--repo", repo, flag, "--body", body)
    print(f"#{pr_number}: cast {decision} for {expected_sha[:8]}")


if __name__ == "__main__":
    main()
