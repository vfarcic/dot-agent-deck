---
name: land-prs
description: Land every open PR the user has not excluded — resolve merge conflicts, get stale approvals re-cast by the agent reviewer, and squash-merge each PR once it is approved and green — then report exactly what is left and why. Use when asked to merge the open PRs, land what is ready, clear the PR backlog before a release, or as the first step of "make a release" (tag-release calls it). It never approves anything, and merges an unapproved PR only in the one admin case Step 6 describes, on the user's explicit instruction.
user-invocable: true
---

# Land the open PRs

The goal is **every open PR merged, except the ones the user excludes**. A PR that cannot merge yet is a problem to fix, not a row to skip: resolve its conflict, request its dismissed approval again, wait for its pending check. What this skill does not decide for the user is in Step 6.

The incidents behind these steps are in [`docs/develop/dependency-policy.md`](../../../docs/develop/dependency-policy.md#the-land-prs-step-3-incidents-2026-09-26-and-27).

## What this skill never does

- **Approve a PR, or merge one that is not approved** (CLAUDE.md rule 8). The one exception is Step 6's stale change request, on the user's explicit instruction; there is no other `--admin`.
- **Force-push.** Conflicts are resolved with a merge commit on top of the PR branch.
- **Rewrite a PR's substance.** It resolves conflicts and does mechanical upkeep, including the narrow adaptations Step 4 names. A finding that needs a code change goes to a unit (Step 6).
- **Merge a PR the user excluded, or one whose unit is still working.** Ask which are still in progress if you do not know: an `APPROVED` PR can still have an agent pushing to it.

## Step 0 — Read the rules back

```bash
gh api repos/{owner}/{repo}/rules/branches/main --jq '.[]|{type, p:.parameters}'
# the required contexts, which Step 1's buckets are checked against
gh api repos/{owner}/{repo}/rules/branches/main \
  --jq '[.[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context]'
```

Take the required contexts from this every run, because the list changes. These steps assume one approving review, `dismiss_stale_reviews_on_push: true`, `required_review_thread_resolution: true` and `strict_required_status_checks_policy: false`; if the API says otherwise, trust it and update this file. Two consequences follow:

- **A branch that is only behind `main` is not blocked**; a real conflict is. The overlap check covers the risk in being behind (Step 3).
- **A push of new commits to a PR dismisses its approval**, so every conflict you resolve costs a re-review and the merge order matters.

## Step 1 — Take stock

```bash
gh pr list --state open --limit 100 --json number,title,reviewDecision,mergeStateStatus,mergeable,author,headRefName,headRefOid
```

For each PR also read its unresolved thread count ([`pr-create`](../pr-create/SKILL.md#4-answer-and-resolve-every-finding) has the query; a failed read is unknown, not zero), its required checks (`gh pr checks <n> --required`, held against Step 0's list: every context present for the head, a self-skipped one counting as passed) and its non-required checks (`gh pr checks <n>`). Then put every PR, minus the user's exclusions, in exactly one bucket:

| Bucket | Test | Action |
|---|---|---|
| Ready | `APPROVED`, `CLEAN`, 0 unresolved, every required context passed, every failing or pending **non-required** check explained, and [`merge-pr`](../merge-pr/SKILL.md#the-issues-filed-from-this-work)'s check of the issues filed from its work passed | merge (Step 3) |
| Unfinished | that check sends it back | Step 6, as a finding that needs code |
| Conflicting | `mergeable: CONFLICTING` | resolve (Step 4), then re-review |
| Needs review | `REVIEW_REQUIRED`, green, 0 unresolved | request review (Step 5) |
| Checks running | a required check pending | wait, then re-bucket |
| Unresolved threads | any unresolved thread | Step 6 |
| Failing CI | a required check failed | Step 6 |
| Changes requested | `CHANGES_REQUESTED` | Step 6 |

**`UNKNOWN` is not a bucket.** GitHub recomputes mergeability after `main` moves. Poll until it settles; never read it as blocked or as clean.

**A failing or pending non-required check needs an explanation before you merge past it.** GitHub merges past one (`UNSTABLE`), but it can be the only sign that a merge would break `main`. Merge past it only once you can say it is unrelated to this PR, such as the same failure on `main` or a known flake that re-ran green, and say so in the report. That clears the PR, not the red (CLAUDE.md rule 6): unless it is already quarantined or an open PR fixes it, first give the red an owner, a unit or the user (Step 6), and name the owner in the report. The PR does not wait for that fix to land.

**Address every PR by its PR ref, never by `origin/<headRefName>`:** a fork's branch is not on `origin`, and an `origin` branch of the same name can be unrelated code. Run `git fetch origin +pull/<n>/head:refs/remotes/origin/pr-<n>`, with the leading `+` so that the ref follows a force-push. Confirm that `git rev-parse origin/pr-<n>` equals `gh pr view <n> --json headRefOid --jq .headRefOid`, and use `origin/pr-<n>` everywhere below. Never read a failed fetch as "no conflicts".

Show the user the table before acting, with the exclusions and what you will do per bucket.

## Step 2 — Look for duplicated fixes before resolving anything

PRs dispatched from the same base often carry **the same fix** for a red they each met, and the first to merge makes every other copy a conflict. The sign is one file conflicting in several PRs. Recognise it up front, so that Step 4 resolves them the same way.

## Step 3 — Merge order

**Decide the order by simulating it, not by guessing from file lists**, because two PRs editing the same file usually merge cleanly. `git merge-tree` answers it and touches no working tree:

```bash
git fetch origin
c=$(git rev-parse origin/main)
# stack EVERY PR you intend to land, in the order it will merge — the ready
# ones first, then the ones awaiting review — so the awaiting ones are tested
# against each other too
for x in <PRs, in merge order>; do
  git fetch -q origin "+pull/$x/head:refs/remotes/origin/pr-$x"
  h=$(git rev-parse "origin/pr-$x")
  [ "$h" = "$(gh pr view "$x" --json headRefOid --jq .headRefOid)" ] || { echo "#$x: fetched ref is not the PR head"; exit 1; }
  # capture first, then test merge-tree's OWN exit status: piping it into
  # `head` would test head's status and let a conflict read as clean
  if out=$(git merge-tree --write-tree "$c" "$h"); then
    c=$(git commit-tree "$(printf '%s\n' "$out" | head -1)" -p "$c" -p "$h" -m "sim #$x")
    echo "#$x stacks cleanly"
  else
    echo "#$x conflicts with what is stacked before it"   # do not stack it; it goes to Step 4
  fi
done
git update-ref refs/heads/sim/integration "$c"
```

Include the PRs that still await review, as the comment says: two of them can each merge cleanly on top of the ready ones and still conflict with each other.

**Then build and test the stacked result before anyone reviews or merges anything**, because PRs that merge cleanly can still break each other. Check out `sim/integration` detached in the land worktree (Step 4) and run CLAUDE.md rule 2's clippy command, `cargo test-fast`, and the desktop `pnpm test` and typecheck.

**Batch what the simulation clears.** Merging one PR does not dismiss another's approval, so every PR that stacks cleanly and passes on the integration build can be reviewed in one sweep and merged back to back. Only the PRs the simulation flags need a push. Merge one PR at a time and re-read every remaining PR's `mergeable` after each merge. Then:

1. **Merge every ready PR that makes no awaiting-review PR conflict**, now.
2. **A ready PR that would make an awaiting-review PR conflict:** if that review is already in flight, hold the ready one until it lands. If it has not been requested yet, merge the ready one and resolve the other before sending it.
3. **Two ready PRs that conflict with each other:** merge one, then resolve the other; or stack the second onto the first beforehand, so that the resolution is done and gated once.
4. **A stacked PR still needs a push and a re-review after its base is squash-merged**, and can go `CONFLICTING` the moment the base lands. Merge `main` into it keeping its own side in the hunks both edited (it already contains the base's content), and check that `git diff origin/main HEAD` shows only its own changes. When `main`'s tree is identical to the base's final head (`git rev-parse origin/main^{tree}` against `git rev-parse <A-head>^{tree}`), run `git merge -s ours origin/main` instead; `cmp <(git diff origin/main HEAD) <(git diff <A-head> <B-head-before>)` proves the diff is unchanged, and the gates that passed on that tree still hold.
5. **Review a stack bottom-up.** Hold the upper PR's review until its base is approved, because a change to the base means merging it into the upper PR again. A stacked PR's diff shows the base's changes too, so route a finding about the base's code to the base PR while it is open, or to a follow-up issue once it has merged, and resolve it on the upper PR with a pointer.
6. **A rename or sweep PR lands last.** Every PR that merges after it and uses an old name breaks without a conflict marker. Land the others, merge `main` into the sweep once more, run its gates again, and merge it.

**Merge each PR through [`merge-pr`](../merge-pr/SKILL.md)**, whose "The overlap check before a merge" applies as written, with these additions:

- **At most three updates per PR in this run.** If the check after the third update still lists commits, leave the PR unmerged and report it with those commits.
- **One narrowing:** a listed commit does not count when it is the squash of a PR stacked *before* this one in the `sim/integration` build and merged in this run, because that build already ran the gates on the two together. Any other listed commit counts, whoever merged it. The trade is that the integration build does not run `build-macos`, `build-windows` or `e2e-deterministic`.
- When an update dismisses the approval, request it again (Step 5). When a re-review finding needs a fix this run will not make, leave the PR unmerged and report it (Step 6).
- **Watch `main`'s run for every merge in the batch**, and fix a red before the next batch and before any release.

**After every batch, build `main` before doing anything else:** `git fetch origin`, check out `origin/main` detached in the land worktree, and run the same gates as on the integration build. If it is broken, fix `main` first with its own small PR, reviewed on its own (`pr_number=<fix>`), not in a sweep. Until then the gates of every branch you merge `main` into prove nothing, and every other PR goes red on its next push. Once the fix has merged, **merge `main` into each affected PR and push**. `gh run rerun` does not help, because it rebuilds the same merge commit. Sweep for reviews after that.

**`main` also moves from outside this run**: other sessions, the user, and Renovate, which merges some updates itself. Re-read `main` before each merge, and list the open PRs again after every batch. When a PR's premise is about `main`'s state (a revert, a fix for a red), check that premise again first; a non-required check that fails on the PR and passes on `main` is the tell. Rework or close such a PR rather than merge it.

## Step 4 — Resolve conflicts

**Work in a sibling worktree** (CLAUDE.md rule 14), never in the main checkout, which every dispatched unit is cut from. Use a **detached** checkout of the PR's head, so that it does not matter whether its branch is checked out elsewhere:

```bash
git fetch origin
[ -d ../<repo>-land ] || git worktree add --detach ../<repo>-land origin/main
cd ../<repo>-land
git fetch -q origin "+pull/<n>/head:refs/remotes/origin/pr-<n>"
git switch --detach "origin/pr-<n>"
git merge origin/main              # resolve the conflicts (rules below)
git add <each resolved file>
git diff --name-only --diff-filter=U   # must print nothing
git commit --no-edit               # completes the merge; nothing is pushed without it
# gates (below), then:
# same-repository PR only (isCrossRepository is false) — see below for a fork
git push origin "HEAD:$(gh pr view <n> --json headRefName --jq .headRefName)"
```

The push is refused if the branch moved meanwhile; fetch again and redo the merge.

**Never push a fork PR's resolution to `origin`**, where it would create or move an unrelated branch. Check `gh pr view <n> --json isCrossRepository,maintainerCanModify` first. For a fork with `maintainerCanModify` true, push to the head repository; otherwise ask its author:

```bash
git push "$(gh pr view <n> --json headRepositoryOwner,headRepository --jq '"https://github.com/\(.headRepositoryOwner.login)/\(.headRepository.name).git"')" "HEAD:<headRefName>"
```

Resolution rules:

- **`CONTRACT_BREAKS` in `src/daemon_protocol.rs` is append-only.** When both sides appended, keep `main`'s entries first and the branch's after them, and never drop or edit one.
- **A duplicated fix (Step 2):** take `main`'s copy with `git checkout origin/main -- <file>`, but only after confirming that the branch's hunks in that file are nothing but the duplicate, and that nothing else in the branch calls a helper it added there (`git grep` the branch, excluding that file).
- **Do not use `git merge -X theirs`.** It keeps the branch's non-conflicting hunks and so half-applies a fix.
- **Two sides that each reworked the same test fixture:** keep the structure on `main` and port the branch's additions onto it. Read both sides before editing.
- **A call site the other PR made stale** (a new argument, a new return type) is resolution when the correct value follows from the other PR's own definition. Say in the commit which definition decided it. Anything that needs judgement about behaviour goes to a unit.

Before pushing, run `cargo xtask affected-checks --run` and the tests covering what the conflict touched, plus **the desktop `pnpm test` and typecheck whenever the PR or the merged-in `main` touches `desktop/`**, because `cargo test-fast` does not run vitest. A gate that fails after a clean merge is a clash between two PRs: that is code, so it goes to a unit (Step 6). The push dismisses the approval, so the PR moves to "Needs review".

Several PRs can share the worktree, but finish one merge (commit or `git merge --abort`) before switching.

**If the permission classifier refuses an edit,** stop on that PR, leave the merge in progress, and tell the user which file and what the resolution would be. Do not reach the same edit through another tool.

## Step 5 — Get approvals re-cast

The approving actor is the agent reviewer. [`merge-pr`](../merge-pr/SKILL.md#step-1-request-the-agent-review) says how to request it for one PR and [how to read its verdict](../merge-pr/SKILL.md#step-2-read-the-verdict). For a batch:

- **Wait for CI on each PR's current head first**, because the reviewer skips a PR whose required checks have not concluded. `gh pr checks` can still show the previous head's results right after a push, so read the head with `gh pr view <n> --json headRefOid` and wait for `gh run list --commit <sha> --workflow ci.yml` to report `completed`.
- **After each push, wait for and answer the review apps** with `.claude/skills/pr-create/wait-reviews.sh <n>`, as [`pr-create`](../pr-create/SKILL.md) steps 3 and 4 say. An unresolved thread makes the reviewer skip the PR.
- **Then dispatch one sweep** rather than one run per PR:

  ```bash
  gh workflow run pr-review-batch.yml -f dry_run=false
  ```

  Keep `-f dry_run=false`; the default casts no vote. The reviews run one after another, a few minutes per PR. A sweep also covers PRs you are not landing, and an approval is not a merge, so the exclusions stay yours to hold.
- **For a stack, review bottom-up, one PR at a time** (`-f pr_number=<n>`), each after the previous PR has merged. A small loop may do this unattended: wait for CI, request the review, wait for it, and merge only when the PR is `MERGEABLE` and `APPROVED` with no unresolved thread, a clean `merge-tree` against `main` and `NO OVERLAP`. It stops at the first PR that is not.
- **An `INSUFFICIENT` is retried once:** the next sweep that finds an independent review covering that head reviews it again, so dispatch one more sweep. After a second one, read its `reasons`. For a large PR, dispatch a focused pass (`-f pr_number=<n> -f focus_unreviewed=true -f dry_run=false`); otherwise it goes to Step 6.

An approved PR goes back to Step 3. A `REQUEST_CHANGES` goes to Step 6.

## Step 6 — What needs someone else

Report these; do not work around them.

- **A person's `CHANGES_REQUESTED`** is theirs to lift, and the agent reviewer skips such a PR. Say what they asked for, and whether it still applies on the current `main`. If it no longer applies and they are unavailable, the user decides. **Do not dismiss the review, and do not reopen the PR as a new one.** On the user's explicit instruction to merge anyway:
  1. Confirm that the required checks are green, no thread is unresolved and the PR merges cleanly.
  2. Run "The overlap check before a merge" from [`merge-pr`](../merge-pr/SKILL.md#the-overlap-check-before-a-merge). If it lists anything, update the branch, wait for CI, run it again, and **ask the user again**, because the code they told you to merge has changed.
  3. Write the reason to a file: which blocker it was, why it no longer applies, and that the review was left standing.
  4. Run `gh pr merge <n> --squash --admin --match-head-commit <sha> --body-file <reason.md>`, with `<sha>` from the check's `head` line, then watch `main`'s run as for any other merge.

  That is the one sanctioned use of `--admin`. It waives the approval and nothing else.
- **A `REQUEST_CHANGES` naming a manual obligation**, such as the cross-version test, is addressed to a person. A green check is not an answer to it.
- **Unresolved threads, and findings that need code:** hand the PR to a unit through `/pr-review-queue`, or tell the user when it is a single PR. The unit must not open a new PR. Its worktree is cut from `main`, so tell it to run `git fetch origin +pull/<n>/head:refs/remotes/origin/pr-<n> && git switch --detach origin/pr-<n>`, commit there, `git push origin HEAD:<headRefName>` (a fork's push goes to the fork, as in Step 4), and stop without requesting review.
- **A trivial rule violation** the reviewer requested changes on, such as a Scenario comment that is too long or a hard-wrapped paragraph: fix it yourself on the branch, run the gates, push, and say so in a PR comment. Anything that changes behaviour is not trivial.
- **A thread that needs facts only the user has**, such as what they saw on a machine you cannot reach: never write the result yourself. Ask, and leave the thread open until they answer.
- **A failing required check** that is not a conflict artefact goes to a unit or the user.
- **A red you met that no PR owns**, such as a flake that re-ran green or a check that fails on `main` too: search first (`gh pr list --search '<test name>'`), since an open PR that fixes it is its owner. Otherwise it goes to a unit whose task says to fix or quarantine it (CLAUDE.md rule 6) and to say which. Name it in the report either way.
- **Anything credentialed** (lane 2, a real release).

## Step 7 — Report

Per PR: merged, with the squash SHA, or the bucket it is still in and the one thing it is waiting on. Then the totals, and whether anything left blocks a release. If `tag-release` called this skill, say plainly whether it should proceed.
