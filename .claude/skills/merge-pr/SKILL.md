---
name: merge-pr
description: 'Merge one pull request into `main` in this repo, then watch `main` until its CI for that merge has finished, and own a red. Checks the approval and the required checks for the current head, runs the overlap check (has `main` changed the PR''s files since its CI ran), merges pinned to that head, and waits for the merge commit''s push run. Also holds the procedure by which a unit gets its own PR reviewed by the agent reviewer, fixes what it raises, and merges it. Use whenever you are about to run `gh pr merge` in this repo, by hand or from another skill, and when your task or the maintainer tells you to take your PR to merged. Agents never arm auto-merge (`gh pr merge --auto`) here (CLAUDE.md rule 8); this skill is how they merge.'
user-invocable: true
---

# Merge a pull request, and see `main` through it

A merge is done when `main`'s own CI run for the merge commit is green, not when GitHub says `MERGED`. Pull requests do not run `build-macos`, so that run is the change's first macOS test, and `tag-release.yml` refuses to release a `main` whose run is not green.

Which part you need:

- **Your own PR, which your task or the maintainer says to take to merged:** start at [Review, fix and merge your own PR](#review-fix-and-merge-your-own-pr). It calls the other sections.
- **Another skill sent you here**, such as `/land-prs`: that skill decides whether to merge, how many rounds to allow and how to handle conflicts. Follow the sections in order.
- **Neither:** the decision is yours and CLAUDE.md rule 8 applies in full. Never merge your own unapproved PR, and stop for a person when the reviewer's approval says to read the PR first (the `needs-human-eye` label, or a path in `DENY_PATHS` of `.github/scripts/pr_review_common.py`).

The history and measurements behind these steps are in [`docs/develop/merge-procedure-history.md`](../../../docs/develop/merge-procedure-history.md).

## The issues filed from this work

**Before a merge, and before anyone offers a PR to the maintainer for a merge go-ahead**, list the issues filed while the PR was being worked on:

```bash
.claude/skills/merge-pr/filed-issues.sh <n>
```

It prints `FILED=` for each issue created since the branch began that the PR names, or that names the PR or an issue it works on. For each one, hold the reason in the PR body against the three exceptions in [`pr-create`](../pr-create/SKILL.md#fix-what-you-found-in-this-pr). **An issue from this work without a valid exception sends the PR back to be finished**: do not merge it or offer it until the problem is fixed in it. `not-in-body` on such an issue means the reason is missing, unless the body names an open PR that fixes the issue; read that PR to confirm it is open and does.

- **Not sent back:** an issue that only mentions the same work; a quarantine's expiry issue (CLAUDE.md rule 6); a `graduate-<feature>` issue (rule 9); and a problem left to an open PR that fixes it, or to an issue someone else has claimed, when the PR body names that PR or issue.
- **`ERROR=` is not a pass.** Run it again; if it keeps failing, report that the check did not run.
- **It cannot see** an issue that names neither the PR nor its issue and that the PR does not name, one in another repository, one filed before the branch began (a rebase moves that date forward), or a problem nobody filed. So also read the PR body and the author's report for work described as left for later, and hold it against the same exceptions.

## 1. Right before the merge

Run [the check above](#the-issues-filed-from-this-work) first. Then read the PR at its current head, not from memory:

```bash
gh pr view <n> --json headRefOid,reviewDecision,mergeStateStatus,statusCheckRollup
gh api repos/vfarcic/dot-agent-deck/rules/branches/main \
  --jq '[.[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context]'
```

- `reviewDecision` is `APPROVED`, for this head. A commit pushed after the approval voids it; a `gh pr update-branch` merge is the measured exception.
- **Every required context passed for this head.** Take the list from the ruleset, because it changes. A job that skipped itself counts as passed, which is how a PR's `build-macos` reports. The rollup holds check runs (`name`, `conclusion`) and commit statuses (`context`, `state`); read both. Right after a push it can hold only the checks that have registered so far, so nothing may be pending and every required context must be present.
- **Nothing is failing, required or not**, that you have not read and can explain. An advisory red does not block the merge, but it is a red you have met (CLAUDE.md rule 6).
- `mergeStateStatus` is not `DIRTY`. Resolve a conflict as the calling skill says, or as [step 4 below](#step-4-resolve-a-merge-conflict) does for your own PR; the approval has to be cast again after that push.

Then run the overlap check below, and merge only on `NO OVERLAP`:

```bash
gh pr merge <n> --squash --match-head-commit <sha>   # the sha on the overlap check's `head` line
gh pr view <n> --json state,mergeCommit --jq '"\(.state) \(.mergeCommit.oid)"'   # MERGED <merge sha>
```

Decide on the read-back, not on the exit code. **Never `--auto`:** on an approved PR with only a non-required check pending it merges on the spot and exits 0. **No `--admin` and no other bypass**, with one exception: `/land-prs` Step 6's merge of a PR held by a stale `CHANGES_REQUESTED`, on the user's explicit instruction. That instruction waives the approval check alone; the overlap check before it and the watch of `main` after it still run.

**Then release the claims the merge ended.** Merging or closing an issue does not remove its `in-progress` label or its assignees, so do this whether the PR said `Closes #<n>` or `Refs #<n>`. [`issue-claim`](../issue-claim/SKILL.md)'s "Release" has the command, which reads the issue number from the head branch (`agent/dispatch-issue-<n>…`, `agent/dispatch-prd-<n>…`), and the rule for which issues to release. That includes issues the author claimed for unrelated problems fixed in the PR, which the branch name does not show.

## The overlap check before a merge

**Every merge runs this check first**, because the ruleset does not require a branch to be up to date: a PR merges on CI that built it against an older `main`, and two PRs that are each green can break `main` together without a textual conflict (issue #1610). It lists the commits `main` gained since the PR branched off that touch any file the PR changes:

```bash
n=<n>
(   # a subshell, so `set -e` ends the check on any failed read and leaves your shell alone
  set -euo pipefail
  git fetch -q origin main "+pull/$n/head:refs/remotes/origin/pr-$n"
  head=$(gh pr view "$n" --json headRefOid --jq .headRefOid)
  [ "$(git rev-parse "origin/pr-$n")" = "$head" ] || { echo "STOP: the fetched ref is not the PR head; run the check again" >&2; exit 1; }
  [ "$(gh pr view "$n" --json changedFiles --jq .changedFiles)" -le 3000 ] || { echo "STOP: over 3000 changed files, more than the files endpoint returns" >&2; exit 1; }
  list=$(gh api "repos/{owner}/{repo}/pulls/$n/files" --paginate --jq '.[] | (.filename, (.previous_filename // empty)) | if test("\n") then error("STOP: a changed path contains a newline") else . end')
  [ -n "$list" ] || { echo "STOP: no changed files read" >&2; exit 1; }
  files=(); while IFS= read -r f; do files+=("$f"); done <<<"$list"
  overlap=$(git log --format='%h %s' "$(git merge-base origin/main "origin/pr-$n")..origin/main" -- "${files[@]}")
  echo "head $head"
  if [ -z "$overlap" ]; then echo "NO OVERLAP"; else echo "OVERLAP:"; echo "$overlap"; fi
)
```

**Only `NO OVERLAP` lets you merge.** `NO OVERLAP` and `OVERLAP:` are verdicts. Anything else (a `STOP:` line, a failed fetch, a failed or partial API read) is a stop, not a pass: run it again, and if it keeps failing, stop and report. Keep the script as it is: it fetches the pull ref because a fork's branch is not on `origin`, uses the paginated endpoint because `gh pr view --json files` stops at 100, and avoids Bash 4 features so that it runs on macOS.

- **`NO OVERLAP`:** merge, pinned with `--match-head-commit <sha>`, where `<sha>` is the one on the check's `head` line and not one read again now, so that a push after the check makes the merge refuse.
- **`OVERLAP:` followed by commits:**
  1. Update the branch with `gh pr update-branch <n>`. If it reports a conflict, resolve it as in section 1. Pull before committing again in any local checkout of the branch.
  2. Wait for Qodo's re-review of the new head, which every push brings, a merge-only one included: run `.claude/skills/pr-create/wait-reviews.sh <n>`, then answer and resolve what it raised as [`pr-create`](../pr-create/SKILL.md) steps 3 and 4 say. On `REVIEWS=incomplete`, go on and report that no re-review was obtained.
  3. Let CI run on the combined head, and confirm the approval still stands (`gh pr view <n> --json reviewDecision`). `gh pr update-branch` was measured not to dismiss it; a hand-pushed commit does, and then it has to be requested again.
  4. Run this check once more.

  **Each update counts against the caller's bound**, which is three for `/land-prs` and for your own PR, because a busy `main` can list a new commit every time. The check after the last allowed update still runs, and `NO OVERLAP` from it merges. If it lists commits again, stop and report them instead of merging.
- **A listed commit that changes only comments or prose still counts**, certainly when a test reads that file. If you judge one harmless, name it in the report; do not skip the check.
- **Run the check again right before every merge.** `--match-head-commit` pins the PR's head, not `main`, so a commit landing between the check and the merge is not caught.

It sees only the files the PR changes, so it misses a break that comes through another file. `main`'s own push CI, which the next section watches, is the backstop. It can also list a commit CI already covered, which costs an unneeded update.

## After the merge: watch `main`'s run

Every push to `main` gets its own `ci.yml` run, and a later push does not cancel it:

```bash
merge=<merge sha from the read-back above>
for _ in $(seq 1 45); do   # minutes
  run=$(gh api "repos/vfarcic/dot-agent-deck/actions/workflows/ci.yml/runs?head_sha=$merge&event=push&branch=main&per_page=1" \
    --jq '.workflow_runs[0] // empty | "\(.id) \(.status) \(.conclusion) \(.html_url)"') || run=""
  case "$run" in *" completed "*) break ;; esac
  sleep 60
done
echo "${run:-no run for $merge}"   # <id> completed success|failure|... <url>
```

The run usually takes 15 to 25 minutes. If it has not finished within the 45-minute bound, report that instead of waiting on. Report a run that never appears too, since nothing else would test the merge. When you merge several PRs in a row, watch each merge commit's run; they run side by side.

- **Green:** the merge is done. Report the merge commit and the run.
- **Red:** it is yours, whoever's change caused it (CLAUDE.md rule 6), and it blocks the next release.

### When the run is red

**Mark the red as yours as soon as you see it**, before you start reading logs:

```bash
gh api "repos/vfarcic/dot-agent-deck/statuses/$merge" -f context=main-red/owner -f state=pending \
  -f description="Owned by the agent that merged #<n>: fixing"
```

Without that status, `main-red-backstop.yml` sends the maintainer a Telegram message once `main` has been red for an hour. A mark counts for two hours after you last set it. Set it again when you open the fix PR, when you merge it, and after any wait longer than half an hour.

**Then find the cause.** Read the failed jobs (`gh run view <id> --log-failed`) and the `load context` block that ends a harness panic. If it reads as contention, rerun the failed jobs once (`gh run rerun <id> --failed`). That rerun is a diagnosis: a test that passes on it is a flaky test you have met, and it still needs a fix, a quarantine, or an open PR that already fixes it ([`verify-pr`](../verify-pr/SKILL.md#flakes-and-quarantine)). Do not quarantine a real failure to make the red go away. When the only failed jobs are `build-macos-*` ones cancelled with "was not acquired by Runner", `rerun-unacquired.yml` reruns them once by itself when attempt 1 ends: watch attempt 2 (`gh run view <id> --json attempt,status,conclusion`).

**Fix it in a PR of its own**, merged through this skill, so that its run is watched in turn. A macOS-only failure can be reproduced on a Mac with `cargo test-fast <test>`. Once `main` is green, set the mark to `-f state=success -f description="Fixed by #<fix PR>"`. A red you fix sends no message.

**When you give up on it, and only then**, send the one message this red gets. Giving up means you cannot fix it in this session, or the fix needs a decision from the maintainer. In this order:

1. Check whether this red already has its message: run `scripts/main-red-backstop.sh` (no `--send`; it only reads). An answer starting `SENT` (the backstop told the maintainer) or `GAVE_UP` (another owner did) means you skip step 3.
2. Open an issue with what you found, and say in your report that you gave up and why.
3. Unless step 1 said not to, send:

   ```bash
   scripts/notify.sh "dot-agent-deck main is RED — gave up: <one-line reason>. <issue URL>"
   ```

4. Set your mark to `-f state=failure -f description="Gave up: <reason>"`, but only when step 1 said not to send or step 3 printed `notify: sent`. When the send was skipped or rejected, leave the pending mark to lapse, so that the backstop sends the message.

A worker in an orchestration never notifies. It does steps 1 and 2 and reports the give-up, its reason and step 1's answer through `work-done`; its orchestrator does steps 3 and 4.

## Review, fix and merge your own PR

**A unit whose work is not a feature takes its PR all the way to merged** (the maintainer's decision of 2026-10-03 for bug fixes, widened on 2026-11-28 to every issue that is not a feature). It fits CLAUDE.md rule 8 because the approval comes from another actor, the agent reviewer. A feature stops at the PR once steps 1 and 2 are done, and does not merge.

**When the maintainer later tells you to merge a PR that stopped, in any words ("merge", "go ahead"), that is the instruction to run this whole procedure on it**: conflicts, bot findings, agent review, merge. Do not ask them to spell it out. The go-ahead settles the class, so a feature PR then merges too.

**A compatibility break found after the go-ahead stops the merge** (the maintainer's decision of 2026-12-28, issue #3059). That is a `.breaking.md` fragment, a `PROTOCOL_VERSION` bump, or a break nobody has marked yet ([`cross-version`](../cross-version/SKILL.md)), when neither the PR body nor your report named it before the go-ahead. Say in the PR body and to the maintainer what breaks, and merge only on a go-ahead given after that.

### What counts as not a feature

- **Not a feature:** a change that restores behaviour the code, its docs or its tests already intend; making a flaky or quarantined test reliable; correcting stale or wrong docs; fixing tooling, CI, repository configuration or a skill; and maintenance that keeps an existing feature working, such as replacing a retiring dependency with its direct successor.
- **A feature:** a new feature or user-visible surface, a change to how an existing feature works that is a product decision, or a PRD. Choosing what replaces a retiring hosted model is a product decision whenever the candidates differ in what users pay, wait for, hear or have recognised: measure the candidates, argue for one in the PR, and stop there.
- **In doubt**, whoever writes the task gives the unit the stop instruction.
- **Check the class again yourself before you merge**, because the work can turn into something else. If it needs a new user-visible behaviour, a `.breaking.md` fragment or a `PROTOCOL_VERSION` bump (CLAUDE.md rule 12), stop at the PR and say why. After a go-ahead, only the break stops you, as above.

**Sensitive files do not stop a non-feature PR** (the maintainer's decision of 2026-12-13, issue #2793). A change to a path in `DENY_PATHS`, or to one of the skills that run review and merge (`issue-queue`, `issue-claim`, `merge-pr`, `pr-create`, `land-prs`, `verify-pr`, `pr-review-queue`, `prd-queue`, `code-cleanup`, `dispatch-base`, `dispatch-shape`, `unit-task`, `cross-version`), merges once the PR is `APPROVED` and its required checks are green, with or without the `needs-human-eye` label. The report names every such file, because that is how the maintainer gets to read them.

### Step 1: Request the agent review

First finish [`pr-create`](../pr-create/SKILL.md) through its hand-off: CI settled, `wait-reviews.sh <n>` run on the current head, and every finding answered and its thread resolved. The reviewer casts no approval until an independent review covers the head. Then:

```bash
gh workflow run pr-review-batch.yml -f pr_number=<n> -f dry_run=false
```

`dry_run` defaults to `true`, which casts no vote. Take the run id from the URL the command prints and watch that run. If it prints none, do not request again: [find the run](../../../docs/develop/ci-on-demand.md#finding-the-run-a-dispatch-started). When several are left, yours is the one whose review jobs name your PR and head, once its `prepare` job is done: `gh run view <id> --json jobs --jq '.jobs[].name'`.

The workflow runs one request at a time and queues up to 100 in order; a waiting run reads `pending`. One PR takes about 5 to 15 minutes and a sweep up to 35, so budget the wait by the runs ahead of yours: `gh run list --workflow pr-review-batch.yml --status pending --limit 100`, plus the one `in_progress`. If your run ends `cancelled`, check that fewer than 100 are pending and request once more. Bound the wait, and report a run that never starts or a request that could not be queued.

### Step 2: Read the verdict

Read the run you requested first. Then decide from the reviewer's own record for the head, because `reviewDecision` sums every review on the PR and can still read `APPROVED` when your run withheld its vote:

```bash
gh pr view <n> --json headRefOid,reviewDecision,reviews,comments,labels
```

**Approved** means all three hold:

- `reviewDecision` reads `APPROVED`;
- a review by `dot-agent-deck-reviewer` (the REST API spells it `dot-agent-deck-reviewer[bot]`) with state `APPROVED` names the current head (`.commit.oid` equals `headRefOid`), or an approval survived a merge-only `gh pr update-branch` in step 3;
- that App posted no `No vote cast` comment naming this head's first eight characters after that review. A later one means a newer run withheld its vote, and the no-vote outcomes below apply.

The reviewer votes at most once per head, so a run that ends in `already reviewed` leaves an existing approval standing, and a new vote needs a new head.

| Outcome | What to do |
|---|---|
| Approved | Go to step 3, whatever files it touches. A feature unit stops here and reports. |
| `CHANGES_REQUESTED` (the verdict text says `REQUEST_CHANGES`) | Fix what it raised, run the gates, push, wait for and answer the review apps again, reply on and resolve each thread, and go back to step 1, within the rounds below. |
| `CHANGES_REQUESTED` naming a **manual obligation**, such as the cross-version test or a lane-2 run whose credential you lack | **Stop for a person.** Another push does not answer it. |
| The App's review on this head reads `DISMISSED` | **Stop for a person.** A person dismissed it, and the reviewer will not vote on that head again. |
| `No vote cast`, verdict `INSUFFICIENT` | **Stop for a person.** |
| `No vote cast` because auto-merge is armed on a sensitive path | **Stop for a person.** Someone else armed it; do not disarm it yourself. |
| `No vote cast` because no independent review covers this head | Run `wait-reviews.sh <n>`. If it reports Qodo `TIMED_OUT`, comment `/review` on the PR and run it again. Then request the agent review once more; requesting before that review exists only repeats the notice. If no independent review arrives within the bound, stop and report. |
| No vote for another reason | Read the run's log, fix the cause (often an unresolved thread, which makes the reviewer skip the PR), and request again. |

**At most three rounds.** Each request for the agent review is one round, and so is each `gh pr update-branch` in step 3. After three, stop and report what is still open.

### Step 3: Merge

1. **List the sensitive files at the current head**, for the report, since a round's push can change them. Read `DENY_PATHS` from both `origin/main` and the PR's head (`git show <ref>:.github/scripts/pr_review_common.py`), and name a changed file that starts with an entry in either copy, so that a PR which removes an entry still reports the files under it. Add changed files in the review-and-merge skills listed above. Read the changed files with their old paths, and report a rename as `old → new`:

   ```bash
   gh api repos/<owner>/<repo>/pulls/<n>/files --paginate --jq '.[] | .filename, (.previous_filename // empty)'
   ```

   Record whether the PR carries `needs-human-eye` as well, but go by the files: the reviewer still approves when adding the label fails.
2. **Run the sections above in order**, from [The issues filed from this work](#the-issues-filed-from-this-work) to the watch of `main`. Stay alive for that watch, and own a red.
3. **Every `gh pr update-branch` the overlap check asks for counts as one of step 2's three rounds**, whether or not the approval survived it. `NO OVERLAP` merges whatever the count; if clearing the listed commits would take a fourth round, stop and report them.
4. **If the approval was dismissed**, by a fix you pushed for a re-review finding for example, go back to step 1.

Merge by no other route: no `--admin`, no bypass.

### Step 4: Resolve a merge conflict

When `mergeStateStatus` reads `DIRTY`: merge `origin/main` into the branch, resolve, run the gates again, push, and go back to step 1. A branch that is only behind `main` is not blocked; the overlap check decides whether that matters.

### Step 5: Confirm and report

Confirm that `gh pr view <n> --json state,mergeCommit` reads `MERGED`, that the issues the PR closes read `CLOSED`, and that `main`'s run for the merge commit is green. Report the merge commit, that run, **the sensitive files it merged** (or that there were none), and whether the PR carried `needs-human-eye`.
