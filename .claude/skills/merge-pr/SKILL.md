---
name: merge-pr
description: 'Merge one pull request into `main` in this repo, then watch `main` until its CI for that merge has finished, and own a red. Confirms the PR is approved for its current head and every required check passed, runs the overlap check (has `main` changed the PR''s files since its CI ran), merges pinned to the checked head, and waits for the push run of the merge commit. Use whenever you are about to run `gh pr merge` in this repo for any reason, by hand or from inside another skill: `/issue-queue`''s bug-fix units, `/land-prs`, `/code-cleanup` and any other skill that merges point here instead of carrying their own copy. Agents never arm auto-merge (`gh pr merge --auto`) in this repo (CLAUDE.md rule 8); this skill is how they merge.'
user-invocable: true
---

# Merge a pull request, and see `main` through it

A merge is not done when GitHub says `MERGED`. It is done when `main`'s own CI for the merge commit has finished green. Two things make that more than a formality here:

- **Pull requests do not run everything.** `build-macos` runs on pushes to `main`, not on pull requests (`.github/workflows/ci.yml`), so `main`'s run is the first time a merged change is tested on macOS. It fails where Linux passed in about 3% of runs (measured over 545 runs, 2026-10-06 to 10-21), and the ones that were real defects reached `main` only because nothing ran macOS before the merge.
- **A release requires it.** `tag-release.yml` refuses to release a `main` whose CI run is not green, so a red left behind blocks everyone's release, not only yours.

The calling skill decides *whether* to merge: its approval rounds, the stops it applies, its conflict handling. This skill is *how*: the checks right before the merge, the merge itself, and the watch after it. When no skill called this one, the decision is yours, and CLAUDE.md rule 8 still applies in full: never merge your own unapproved PR, and stop for a person when the reviewer's approval says to read the PR first (`needs-human-eye`, a sensitive path in `DENY_PATHS` of `.github/scripts/pr_review_common.py`). A caller running `/issue-queue`'s "Bug-fix units review, fix and merge their own PR" does not stop there: since the maintainer's decision of 2026-12-13 (issue #2793) it merges such an approval and names the sensitive files in its report, as that procedure's steps 2 and 5 say.

## The issues filed from this work

**Before a merge, and before anyone offers a PR to the maintainer for a merge go-ahead**, list the issues filed while the PR was being worked on:

```bash
.claude/skills/merge-pr/filed-issues.sh <n>
```

It prints `FILED=` for each issue created since the branch began that the PR names, or that names the PR or an issue it works on. On PR #2929 it lists #2926 and #2927. For each one, read the reason in the PR body and hold it against the three exceptions in [`pr-create`](../pr-create/SKILL.md#fix-what-you-found-in-this-pr). **An issue from this work without a valid exception sends the PR back to be finished**: do not merge it or offer it until the problem is fixed in it. `not-in-body` on an issue from this work means the reason is missing, unless the body names an open PR that fixes the issue: read that PR to confirm it is open and does.

- **Not sent back**: an issue that only mentions the same work, and the two kinds CLAUDE.md asks for, a quarantine's expiry issue (rule 6) and a `graduate-<feature>` issue (rule 9). Nor is a problem the author left to an open PR that fixes it, or to an issue someone else has claimed, when the PR body names that PR or issue (`pr-create`, same section).
- **`ERROR=` is not a pass.** Run it again; if it keeps failing, report that the check did not run.
- **What it cannot see**: an issue that names neither the PR nor its issue and that the PR does not name, one in another repository, one filed before the branch began (a rebase moves that date forward), and a problem nobody filed. So also read the PR body and the author's report for work described as left for later, and hold it against the same exceptions.

## 1. Right before the merge

Run [the check above](#the-issues-filed-from-this-work) first. Then read the PR at its current head, not from memory:

```bash
gh pr view <n> --json headRefOid,reviewDecision,mergeStateStatus,statusCheckRollup
gh api repos/vfarcic/dot-agent-deck/rules/branches/main \
  --jq '[.[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context]'
```

- `reviewDecision` is `APPROVED`, for this head. A commit pushed after the approval voids it (`dismiss_stale_reviews_on_push`); a `gh pr update-branch` merge is the measured exception (the overlap check below).
- **Every required context passed for this head.** Take the list from the ruleset, not from this file: it changes. A job that skipped itself counts as passed, which is how a pull request's `build-macos` reports. The rollup holds two shapes: check runs (`name`, `conclusion`) and commit statuses (`context`, `state`), so read both. Right after a push the rollup can hold only the checks that have registered so far: nothing pending, and every required context present.
- **Nothing failing, required or not**, that you have not read and can explain. An advisory red is not a merge blocker, but it is a red you have met (CLAUDE.md rule 6).
- `mergeStateStatus` is not `DIRTY`. A conflict is the calling skill's to resolve (merge `origin/main` into the branch, run the gates, push), and the approval has to be re-cast after that push.

Then run the overlap check below, and merge only on `NO OVERLAP`:

```bash
gh pr merge <n> --squash --match-head-commit <sha>   # the sha on the overlap check's `head` line
gh pr view <n> --json state,mergeCommit --jq '"\(.state) \(.mergeCommit.oid)"'   # MERGED <merge sha>
```

Decide on the read-back, not on the exit code. **Not `--auto`:** CLAUDE.md rule 8 records that `--auto` on an already-approved PR with only a non-required check pending merges on the spot and exits 0. **No `--admin`, no bypass**, with one sanctioned exception: `/land-prs` Step 6's admin merge of a PR held by a stale `CHANGES_REQUESTED`, on the user's explicit instruction. That merge still runs everything else here, the overlap check before it and the watch of `main`'s run after it; only the approval check is waived, and only by that instruction.

**Then release the claim the merge ended, if there is one.** A PR from a dispatched unit's branch (`agent/dispatch-issue-<n>…`, `agent/dispatch-prd-<n>…`) leaves its issue labelled `in-progress` after the merge **whether or not the PR closed it**: closing an issue does not remove its labels or assignees. Release it with [`issue-claim`](../issue-claim/SKILL.md)'s "Release", which has the command that reads the issue number from the head branch and the rule for which issues to release, for an issue the PR left open (`Refs #<n>`) and for one it closed (`Closes #<n>`) alike. That includes the issues the author claimed for unrelated problems fixed in the PR, which the branch name does not show.

## The overlap check before a merge

**Every merge without `--auto` runs this check first, and this skill is where it is written down** (it moved here from `/issue-queue`; `/issue-queue`, `/land-prs` and `/code-cleanup` merge through this skill, and CLAUDE.md rule 8 asks the same of a person merging by hand). `xtask/linkage-check`'s `merge_overlap_check` tests fail when a skill runs `gh pr merge` without naming this check. Auto-merge cannot run it, which is one reason agents never arm it (CLAUDE.md rule 8). The ruleset does not require a branch to be up to date before it merges (`strict_required_status_checks_policy: false`), so a PR merges on CI that built it against an older `main`, and two PRs that are each green can break `main` together without a textual conflict. It happened twice in two days (issue #1610; the incidents are in [`docs/develop/governance.md`](../../../docs/develop/governance.md#the-evidence-behind-claudemd-rule-8)).

**The check.** Right before merging, list the commits `main` gained since the PR branched off that touch any file the PR changes:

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

**It ends in one of three ways, and only one of them lets you merge.** `NO OVERLAP` and `OVERLAP:` are verdicts. Anything else (a `STOP:` line, a failed fetch, a failed or partial API read) ends the check with a non-zero status and no verdict, which is a stop rather than a pass: an empty listing after a failed read proves nothing. Run it again; if it keeps failing, stop and report. It fetches the PR by its pull ref, for the reason `/land-prs` Step 1 gives: a fork's branch is not on `origin`, and an `origin` branch of the same name can be unrelated code. It takes the files from the paginated endpoint (`gh pr view --json files` stops at 100), which returns at most 3000, so a larger PR stops rather than being checked against part of its files. `previous_filename` adds the old path of a file the PR renames, which `main` may still be changing. The file list is read one line per path with a `while read` loop so that the check also runs under macOS's system Bash 3.2, and a path that itself contains a newline, which that loop would split, stops the check.

- **`NO OVERLAP`:** the green CI still holds for the files this PR changes. Merge, pinned with `--match-head-commit <sha>`, where `<sha>` is the one on the check's `head` line, not one read again now, so a push after the check makes the merge refuse.
- **`OVERLAP:` followed by commits:** update the branch with `gh pr update-branch <n>`, which merges `main` into it (when it reports a conflict, follow the calling skill's conflict step instead). Then let CI run on the combined head, confirm the approval still stands (`gh pr view <n> --json reviewDecision`) and request it again if it was dismissed — a `gh pr update-branch` merge was measured not to dismiss an approval (2026-09-07), while a hand-pushed commit does — and run this check once more before merging. **Each update is one round of the calling skill's bound** (for `/issue-queue`'s bug-fix units, one of its step 2's three rounds; `/land-prs` allows three updates per PR): `main` can gain a commit on the PR's files between any two runs, so a skill that re-checks without counting can loop forever. The check after the last update the bound allows still runs, and a `NO OVERLAP` from it merges; only when it lists commits again, so clearing them would take one update more than the bound allows, stop and report the commits it listed rather than merging. Every update is also a push that Qodo re-reviews, so the calling skill waits (bounded) for that re-review and answers it before checking again — `/issue-queue` step 3 and `/land-prs` Step 3 each say how. Any local checkout of the branch is now behind it; pull before committing on it again.
- **A commit that changes only comments or prose** in a file the PR also changes still counts, and certainly when a test reads that file. If you judge one harmless, say so in the report, naming the commit; do not skip the check. In practice the overlap is often `tests/CATALOG.md`.
- **Re-check right before merging, every time.** `main` moves while CI and the review run. `--match-head-commit` pins the PR's head, not `main`, so a commit that lands between this check and the merge is not caught; checking again immediately before the merge narrows that window and does not close it.

**What it catches, and what it does not** (CLAUDE.md rule 17). It catches overlap in the files a PR changes. It counts from the branch's merge-base with `main`, which is at or before the `main` the PR's CI built against, so it can also list commits that CI already covered; that costs an update that was not needed, and no overlapping commit that landed after CI ran is left out. It does **not** catch every semantic conflict, because a break can come through a file the PR does not touch: a new required field breaks a struct literal in whatever file holds one (the #1558 × #1524 incident in [`docs/develop/governance.md`](../../../docs/develop/governance.md#the-evidence-behind-claudemd-rule-8) shows both halves). `main`'s own push CI, which [After the merge](#after-the-merge-watch-mains-run) below waits for, is the backstop for what this misses.

## After the merge: watch `main`'s run

Every push to `main` gets its own `ci.yml` run, and a later push does not cancel an earlier one (its concurrency group is the run id), so the run for your merge commit is yours to watch even when other merges follow it:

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

The bound is 45 minutes; the run takes about 15 to 25 (the full Linux matrix and macOS, on GitHub Actions). When it has not finished by then, report that rather than waiting on. A run that never appears is a finding too, since nothing else would test the merge.

- **Green**: the merge is done. Report the merge commit and the run.
- **Red**: it is yours, whoever's change caused it (CLAUDE.md rule 6), and it blocks the next release. Read the failed jobs (`gh run view <id> --log-failed`) and the `load context` block a harness panic ends with, and rerun the failed job once (`gh run rerun <id> --failed`) if it reads as contention. That rerun is a diagnosis, not an exit: a test that passes on it is a flaky test you have now met, and it still needs a fix or a quarantine as [CLAUDE.md rule 6](../../../CLAUDE.md) says, or an open PR that already fixes it (`gh pr list --search '<test name>'`). A red whose only failed jobs are `build-macos-*` ones cancelled with no runner (GitHub's "was not acquired by Runner" annotation) is rerun for you once by `rerun-unacquired.yml` when attempt 1 ends: watch attempt 2 (`gh run view <id> --json attempt,status,conclusion`) rather than rerunning it yourself. A failure gets a fix PR of its own, merged through this skill, so its own run is watched in turn; a macOS-only one can be reproduced on a Mac with `cargo test-fast <test>`. Do not quarantine to make it go away; CLAUDE.md rule 6 has the conditions for that.

  **Mark the red as yours as soon as you see it**, before you start reading logs:

  ```bash
  gh api "repos/vfarcic/dot-agent-deck/statuses/$merge" -f context=main-red/owner -f state=pending \
    -f description="Owned by the agent that merged #<n>: fixing"
  ```

  That commit status is how `main-red-backstop.yml` knows an agent owns the red. Without one, it sends the maintainer a Telegram message once `main` has been red for an hour (issue #2897). A mark counts for two hours after you last set it, so an agent that dies stops keeping the backstop quiet. Set it again at each step of the fix: when you open the fix PR, when you merge it, and after any wait longer than half an hour. **A red you fix sends nothing.** Once `main` is green again, set the mark to `-f state=success -f description="Fixed by #<fix PR>"` so the commit stops reading as pending.

  **When you give up on it, and only then**, send the one message this red gets. Giving up means you cannot fix it in this session, or the fix needs a decision only the maintainer can make. In this order:

  1. Check whether this red stretch already has its message: run `scripts/main-red-backstop.sh` (no `--send`; it only reads). An answer starting `SENT` (the backstop already told the maintainer) or `GAVE_UP` (another owner of the same stretch did) means you send nothing in step 3.
  2. Open an issue with what you found, and say in your report that you gave up and why.
  3. Unless step 1 said not to, send:

     ```bash
     scripts/notify.sh "dot-agent-deck main is RED — gave up: <one-line reason>. <issue URL>"
     ```

  4. Set your mark to `-f state=failure -f description="Gave up: <reason>"`, which tells the backstop that this red already has its message. Do it only when step 1 said not to send, or when step 3 printed `notify: sent`. When the send was skipped or rejected, leave your pending mark to lapse, so the backstop sends the message instead of nobody.

  A worker in an orchestration does not send it, because its role says never to notify. It does steps 1 and 2 and reports the give-up, its reason, and step 1's answer through `work-done`, and its orchestrator does steps 3 and 4.

A skill that merges several PRs in a row (`/land-prs`) watches each merge commit's run; they run side by side, so the batch costs one wait, not one per PR.
